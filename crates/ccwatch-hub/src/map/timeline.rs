//! 타임라인 (`timeline(from, to)`): 세션별 상태 구간 (docs/tasks/m6.md §1.3).
//!
//! 구간은 전이 사이를 잇고 `[from, to]`로 자릅니다. 마지막 구간의 끝은 다음 전이
//! 또는 `min(to, 지금)`입니다. 그 위에 읽을 때의 두 규칙을 겹칩니다(구조의
//! `snapshot`과 같습니다).
//!
//! - `waiting_input` 구간이 `idle_after`보다 길면 그 뒤를 `idle` 구간으로 나눕니다.
//! - 기기가 `offline`인 동안 살아 있는 상태의 구간은 `unknown`으로 덮습니다.
//!   `dead`는 끊겨도 그대로입니다.
//!
//! # 어느 줄을 넣는가
//!
//! `ended` 구간은 돌려주지도 그리지도 않습니다. 줄은 세션이 끝난 시각에서 그냥
//! 멈춥니다(끝난 뒤의 오래된 회색 막대는 아무것도 알려 주지 못합니다). 그래서
//! 창 안에 `ended`가 아닌 구간이 하나라도 있어야 줄이 됩니다. 창 안의 구간이
//! 모두 `dead`인 줄은 창이 시작하기 전에 이미 죽어 있었다면 뺍니다. 죽은 시각이
//! 창 안에 있으면(창에서 죽는 모습이 보이면) 넣습니다. `all`이면 창 내내 죽어
//! 있던 줄도 넣습니다.
//!
//! 임시 실행(headless)도 줄이 됩니다(2026-12-14 설계 §3). 같은 기기에서 보이는
//! 대화형 조상이 있는 임시 실행만 조상 줄 아래 갈래로 접히고, 조상이 없는 것은
//! 제 줄을 갖습니다. 접힌 막대만으로는 작업 중인 임시 실행이 지나치기 쉬워서입니다.
//!
//! `working` 구간에는 그동안 쓴 도구 이름을 **나온 순서대로 중복 없이**
//! [`TOOLS_SHOWN`]개까지 싣습니다. 넘치면 마지막에 `"+N"`을 더합니다. 도구
//! 호출 하나하나를 점으로 찍지는 않습니다. 구간에 몰려 있어 읽을 수 없기
//! 때문입니다.
//!
//! 구간은 끝을 열어 두고(`[from, to)`) 도구 호출은 양 끝을 닫아 셉니다. 상태를
//! 바꾼 사건은 그 전이와 같은 시각에 일어나는데, 그 순간은 이미 새 구간의
//! 것이기 때문입니다.
//!
//! # 제목과 메시지 ("M6 후속")
//!
//! 줄마다 제목([`Lane::title`])이 있습니다. 이름, 없으면 마지막 프롬프트의 첫 줄,
//! 그것도 없으면 `프로젝트 · id8` 차례로 정하는 규칙은 한 함수([`session_title`])에
//! 있어 구조 맵도 같은 글을 쓸 수 있습니다.
//!
//! 줄마다 메시지([`Lane::messages`])가 있습니다. 대화의 흐름을 보여 주는 세 종류의
//! 이벤트(`UserPromptSubmit`·`Stop`·`Notification`)이 시각순으로, 창 `(from, to]`
//! 안에서 온 것입니다. 구간과 달리 줄 전체의 것이어서 구간에 붙이지 않습니다. 한
//! 줄에 [`MESSAGES_MAX`]개를 넘으면 **최근 것만** 남기고 그 사실을
//! [`Lane::messages_capped`]에 적습니다.

use std::collections::HashMap;
use std::collections::HashSet;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::state::DisplayState;
use ccwatch_core::state::SessionState;
use serde::Serialize;
use time::Duration;

use super::id8;
use super::session_title;
use crate::activity::ItemBody;
use crate::activity::ItemKind;
use crate::store::SessionKind;

/// 한 번에 볼 수 있는 기간의 상한입니다. 넘으면 400입니다.
pub const MAX_RANGE: Duration = Duration::days(7);

/// `to`만 줬거나 아무것도 주지 않았을 때의 기간입니다.
pub const DEFAULT_RANGE: Duration = Duration::hours(6);

/// `working` 구간에 적는 도구 이름의 수입니다. 넘치면 마지막에 `"+N"`을 더합니다.
pub const TOOLS_SHOWN: usize = 8;

/// 한 줄에 실을 수 있는 메시지의 수입니다. 넘으면 최근 것만 남기고
/// [`Lane::messages_capped`]에 알립니다.
pub const MESSAGES_MAX: usize = 500;

/// `GET /api/v1/timeline`의 응답 본문입니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Timeline {
    /// 기간의 시작입니다. 구간은 여기서 자릅니다.
    pub from: Timestamp,
    /// 기간의 끝입니다. 지금보다 늦으면 구간은 지금에서 끝납니다.
    pub to: Timestamp,
    /// 기록 시작 시각입니다. 남아 있는 전이 가운데 가장 이른 시각입니다.
    pub recorded_since: Option<Timestamp>,
    /// 최근 `working` 구간이 있는 줄 먼저, 그다음 기기 → 프로젝트 → 첫 구간 시작
    /// 순입니다(2026-12-14 설계 §3).
    pub lanes: Vec<Lane>,
}

/// 줄에 그리는 메시지의 종류입니다. 어느 이벤트에서 왔는지도 정합니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    /// 사용자가 Claude에 보낸 메시지입니다(`UserPromptSubmit`).
    User,
    /// Claude의 응답이 끝난 것입니다(`Stop`).
    Assistant,
    /// Claude가 사용자에게 알리거나 묻는 것입니다(`Notification`).
    Notice,
    /// 다른 Claude 세션에서 받은 메시지입니다(M9 3단계).
    SessionMessage,
}

/// 줄에 실리는 메시지 하나입니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    /// 봉투의 `ts`입니다.
    pub at: Timestamp,
    /// 종류입니다.
    pub kind: MessageKind,
    /// 글입니다. 사용자 메시지는 프롬프트의 앞부분(이미 가림 처리됨), 알림은 제목과
    /// 내용, 세션 메시지는 보낸 세션의 제목(모르면 없음, 본문 앞부분은 절대 싣지 않음)
    /// 입니다. 수집이 꺼져 있거나 글이 없으면 응답에 없습니다. 응답 완료에는 늘 없습니다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

impl Message {
    /// 이벤트에서 뽑은 항목의 내용([`ItemBody`])으로 줄의 메시지를 만듭니다.
    ///
    /// 대화의 흐름 세 종류(사용자 메시지·응답 완료·알림)만 줄에 실리고, 그 밖의
    /// 항목(도구 호출·승인 요청·세션 시작 끝·서브에이전트)은 `None`입니다. 어느
    /// 이벤트가 어느 글을 가지는지는 흐름 보기의 항목과 한 곳
    /// ([`crate::activity::item_body`])에서 정합니다.
    ///
    /// 링크가 없는 옛 기록이라도 `<cross-session-message`로 시작하는 `UserPromptSubmit`은
    /// 사용자 메시지가 아니라 `SessionMessage`로 바꾸고 본문 앞부분은 버립니다.
    pub(crate) fn from_body(at: Timestamp, body: ItemBody) -> Option<Self> {
        let kind = match body.kind {
            ItemKind::User => {
                if body
                    .value
                    .as_deref()
                    .is_some_and(|text| text.trim_start().starts_with("<cross-session-message"))
                {
                    return Some(Self {
                        at,
                        kind: MessageKind::SessionMessage,
                        text: None,
                    });
                }
                MessageKind::User
            }
            ItemKind::Assistant => MessageKind::Assistant,
            ItemKind::Notice => MessageKind::Notice,
            _ => return None,
        };
        Some(Self {
            at,
            kind,
            text: body.value,
        })
    }
}

/// 세션 한 개의 줄입니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Lane {
    /// 세션 id입니다.
    pub session_id: String,
    /// 세션 id의 앞 8자입니다.
    pub id8: String,
    /// 기기 이름입니다.
    pub host: String,
    /// 현재 세션 행의 `project`입니다.
    pub project: Option<String>,
    /// 세션 이름입니다. 없으면 `None`입니다.
    pub name: Option<String>,
    /// 줄의 제목입니다. 이름, 없으면 마지막 프롬프트의 첫 줄, 그것도 없으면
    /// `프로젝트 · id8`입니다([`session_title`]). 그림의 줄 이름은 이 글입니다.
    pub title: String,
    /// 시각순입니다. 구간 사이에 빈틈이 없습니다. 단, 세션이 `ended`였던 사이는
    /// 비어 있습니다(끝난 구간은 돌려주지 않고, 이어 가기로 다시 살아나면 그 뒤부터
    /// 이어집니다).
    pub segments: Vec<Segment>,
    /// 창 `(from, to]` 안의 메시지입니다. 시각순이고 [`MESSAGES_MAX`]개를 넘으면
    /// 최근 것만 있습니다. 없으면 응답에 없습니다. 창의 끝은 구간과 같이
    /// `min(요청한 끝, 지금)`입니다.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<Message>,
    /// 메시지가 [`MESSAGES_MAX`]개를 넘어 앞의 것을 덜어냈으면 참입니다. 넘지
    /// 않았으면 응답에 없습니다.
    #[serde(skip_serializing_if = "is_false")]
    pub messages_capped: bool,
    /// 세션의 종류입니다(M9 3단계). 대화형이면 응답에 없습니다.
    #[serde(skip_serializing_if = "SessionKind::is_interactive")]
    pub kind: SessionKind,
    /// 부모 세션 id입니다(M9 3단계). 없으면 응답에 없습니다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    /// 이 줄(부모) 아래로 접힌 하위 실행들입니다(M9 3단계). `headless=all`이거나
    /// 자식이 없으면 비어 있고 응답에 없습니다.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Lane>,
    /// 숨긴 유령 세션의 줄인지입니다(2026-12-14 설계 §1). 점선 테두리와 낮은
    /// 불투명도로 그립니다. 아니면 응답에 없습니다.
    #[serde(skip_serializing_if = "is_false")]
    pub ghost: bool,
}

/// 응답에서 거짓인 값을 뺄 때 씁니다(`skip_serializing_if`). 참인 값만 남습니다.
fn is_false(flag: &bool) -> bool {
    !*flag
}

/// 상태가 한결같던 구간입니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Segment {
    /// 구간의 시작입니다(포함).
    pub from: Timestamp,
    /// 구간의 끝입니다(미포함).
    pub to: Timestamp,
    /// 구간의 화면 상태입니다.
    pub state: DisplayState,
    /// `working` 구간 동안 쓴 도구 이름입니다. 나온 순서대로 중복 없이
    /// [`TOOLS_SHOWN`]개까지이고, 더 있으면 마지막에 `"+N"`입니다. `working`이
    /// 아니거나 호출이 없으면 응답에 없습니다.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
}

/// 세션의 전이 한 행입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionChange {
    /// 상태에 들어간 시각입니다.
    pub at: Timestamp,
    /// 들어간 상태입니다.
    pub state: SessionState,
}

/// 기기의 접속·끊김 한 행입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostChange {
    /// 기기의 id입니다.
    pub host_id: i64,
    /// 허브가 바뀈을 본 시각입니다.
    pub at: Timestamp,
    /// `online`이 되었으면 참, `offline`이 되었으면 거짓입니다.
    pub online: bool,
}

/// 도구 호출 한 번입니다(`PreToolUse`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolUse {
    /// 봉투의 `ts`입니다.
    pub at: Timestamp,
    /// 도구 이름입니다(`tool_name`).
    pub tool: String,
}

/// 한 세션의 재료입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionHistory {
    /// 숨긴 유령 세션인지입니다(2026-12-14 설계 §1). `show=ghosts`로 읽을 때만
    /// 참으로 넘어옵니다.
    pub ghost: bool,
    /// 세션 id입니다.
    pub session_id: String,
    /// 세션이 도는 기기의 id입니다.
    pub host_id: i64,
    /// 기기 이름입니다.
    pub host: String,
    /// 현재 세션 행의 `project`입니다.
    pub project: Option<String>,
    /// 현재 세션 행의 이름입니다.
    pub name: Option<String>,
    /// 현재 세션 행의 마지막 프롬프트 앞부분(`last_prompt_excerpt`)입니다. 이미
    /// 가림 처리된 글이고 없으면 `None`입니다.
    pub last_prompt: Option<String>,
    /// 세션의 종류입니다(M9 3단계).
    pub kind: SessionKind,
    /// 부모 세션 id입니다(M9 3단계).
    pub parent_session_id: Option<String>,
    /// 기간을 그리는 데 필요한 전이들입니다. 창 시작 때의 상태를 정하는 행
    /// (`from` 또는 그 전의 마지막 행)과 창 안의 행들이고, **기록한 차례**로
    /// 와 있습니다.
    pub transitions: Vec<SessionChange>,
    /// 창 안의 `PreToolUse`입니다. 차례로 와 있습니다.
    pub tools: Vec<ToolUse>,
    /// 창 안의 메시지(`UserPromptSubmit`·`Stop`·`Notification`)입니다. 시각순으로
    /// 와 있습니다.
    pub messages: Vec<Message>,
}

/// [`timeline`]의 재료입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineInput {
    /// 기간의 시작입니다.
    pub from: Timestamp,
    /// 기간의 끝입니다.
    pub to: Timestamp,
    /// 지금입니다. `to`가 지금보다 늦으면 구간은 지금에서 끝납니다.
    pub now: Timestamp,
    /// 기록 시작 시각입니다.
    pub recorded_since: Option<Timestamp>,
    /// 창이 시작하기 전에 이미 죽어 있던 세션(창 안의 구간이 모두 `dead`인 줄)도
    /// 넣습니다. 거짓이면 그런 줄은 뺍니다.
    pub all: bool,
    /// 참이면 임시 실행을 접지 않고 세션마다 한 줄로 둡니다(M9 3단계, `headless=all`).
    pub headless_all: bool,
    /// `waiting_input`이 `idle`이 되는 시간입니다.
    pub idle_after: Duration,
    /// 이 이름의 기기 줄만 그립니다. `None`이면 모두입니다.
    pub host: Option<String>,
    /// 이 프로젝트의 줄만 그립니다. `None`이면 모두입니다.
    pub project: Option<String>,
    /// 후보 세션들입니다(전이가 하나 이상 있는 세션).
    pub sessions: Vec<SessionHistory>,
    /// 기기의 접속·끊김입니다. 기록한 차례로 와 있습니다.
    pub hosts: Vec<HostChange>,
}

/// 기간의 상태 구간을 만듭니다.
///
/// 줄이 되려면 창 안에 `ended`가 아닌 구간이 하나라도 있어야 합니다(`ended` 구간은
/// 돌려주지 않습니다). 창 안의 구간이 모두 `dead`인 줄은 창 안에서 죽은 적이 없으면
/// (창이 시작하기 전에 이미 죽어 있었다면) 뺍니다. `all`이면 그런 줄도 넣습니다.
/// 기간은 이미 [`check_range`](super::check_range)로 검사된 것으로, 거꾸로 주어지면
/// 빈 타임라인일 뿐입니다.
pub fn timeline(input: TimelineInput) -> Timeline {
    let end = input.to.min(input.now);
    // 창에 구간이 없거나 걸러진 중간 임시 실행을 거쳐서도 보이는 대화형 조상을 찾을 수
    // 있도록 후보 전체의 `(세션 id → (기기 이름, 부모 세션 id))` 표를 먼저 만듭니다.
    let all_parents: HashMap<String, (String, Option<String>)> = input
        .sessions
        .iter()
        .map(|s| {
            (
                s.session_id.clone(),
                (s.host.clone(), s.parent_session_id.clone()),
            )
        })
        .collect();
    let mut lanes: Vec<Lane> = Vec::new();
    for session in input.sessions {
        if input
            .host
            .as_deref()
            .is_some_and(|host| host != session.host)
        {
            continue;
        }
        if input
            .project
            .as_deref()
            .is_some_and(|project| Some(project) != session.project.as_deref())
        {
            continue;
        }
        let offline = offline_periods(&input.hosts, session.host_id, input.from, input.to);
        let mut segments: Vec<Segment> = Vec::new();
        // 창 안에서 죽은 적이 있는지입니다. 창의 시작에서 잘린 죽음은 셈하지 않습니다.
        let mut died_inside = false;
        for (index, change) in session.transitions.iter().enumerate() {
            // 다음 전이까지, 마지막이면 `min(to, 지금)`까지입니다.
            let until = session
                .transitions
                .get(index + 1)
                .map_or(end, |next| next.at);
            // 시각이 거슬러 가거나 같은 전이는 길이가 0입니다. 건너뛰면 같은 시각의
            // 전이 가운데 마지막 것만 남습니다.
            if until <= change.at || change.at >= input.to {
                continue;
            }
            let from = change.at.max(input.from);
            let to = until.min(input.to);
            if from >= to {
                continue;
            }
            let before = segments.len();
            cut(
                from,
                to,
                change,
                input.idle_after,
                &offline,
                &session.tools,
                &mut segments,
            );
            // 창의 시작에서 잘린 구간은 창 안에서 죽은 것이 아닙니다. 죽은 전이의
            // 시각으로 가립니다(정확히 창의 시작에 죽은 것은 창 안의 일입니다).
            died_inside |= change.state == SessionState::Dead
                && change.at >= input.from
                && segments.len() > before;
        }
        if segments.is_empty() || dead_all_along(&segments, died_inside, input.all) {
            continue;
        }
        let id8 = id8(&session.session_id);
        // 창의 끝은 구간과 같이 `min(to, 지금)`입니다. 지금 뒤의 메시지는 표시할 자리가
        // 없습니다.
        let (messages, messages_capped) = lane_messages(&session.messages, input.from, end);
        lanes.push(Lane {
            title: session_title(
                session.name.as_deref(),
                session.last_prompt.as_deref(),
                session.project.as_deref(),
                &id8,
            ),
            session_id: session.session_id.clone(),
            id8,
            host: session.host,
            project: session.project,
            name: session.name,
            segments,
            messages,
            messages_capped,
            kind: session.kind,
            parent_session_id: session.parent_session_id,
            children: Vec::new(),
            ghost: session.ghost,
        });
    }
    lanes.sort_by(|a, b| {
        // 최근 `working` 구간이 있는 줄이 먼저 옵니다(2026-12-14 설계 §3). 실제
        // 작업이 화면 위로 오게 하기 위해서입니다. 없는 줄은 맨 뒤입니다.
        working_key(b).cmp(&working_key(a)).then_with(|| {
            a.host
                .cmp(&b.host)
                .then_with(|| a.project.is_none().cmp(&b.project.is_none()))
                .then_with(|| a.project.cmp(&b.project))
                .then_with(|| {
                    a.segments
                        .first()
                        .zip(b.segments.first())
                        .map_or(std::cmp::Ordering::Equal, |(x, y)| x.from.cmp(&y.from))
                })
                .then_with(|| a.session_id.cmp(&b.session_id))
        })
    });
    let lanes = fold_lanes(lanes, &all_parents, input.headless_all);
    Timeline {
        from: input.from,
        to: input.to,
        recorded_since: input.recorded_since,
        lanes,
    }
}

/// 줄의 정렬 열쇠입니다: 가장 최근 `working` 구간의 (끝, 시작) 시각(초). `working`
/// 구간이 없으면 `None`입니다(맨 뒤).
///
/// 지금 작업 중인 줄들은 끝이 모두 창의 끝이므로, 더 최근에 작업을 **시작한** 줄이
/// 위로 옵니다.
fn working_key(lane: &Lane) -> Option<(i64, i64)> {
    lane.segments
        .iter()
        .filter(|segment| segment.state == DisplayState::Working)
        .map(|segment| (segment.to.unix_timestamp(), segment.from.unix_timestamp()))
        .max()
}

/// 타임라인의 줄에서 임시 실행을 접습니다(M9 3단계, 2026-12-14 설계 §3).
///
/// - `headless_all`이 참이면 아무것도 접지 않습니다.
/// - 거짓이면 임시 실행 가운데 같은 기기에서 가장 가까운 보이는 대화형 조상이 있는
///   것만 그 조상의 `children`으로 접힙니다. 조상이 없는 것은 제 줄을 갖습니다.
///   접힌 갈래만으로는 작업 중인 임시 실행이 지나치기 쉽기 때문입니다.
///
/// 줄의 차례는 들어온 그대로입니다(정렬은 [`timeline`]이 이미 했습니다). 조상에
/// 접히는 것만 빼고 모두 제 자리에 있으므로 최근 작업 순서가 그대로 보입니다.
fn fold_lanes(
    lanes: Vec<Lane>,
    all_parents: &HashMap<String, (String, Option<String>)>,
    headless_all: bool,
) -> Vec<Lane> {
    if headless_all {
        return lanes;
    }
    let interactive_by_id: HashMap<String, String> = lanes
        .iter()
        .filter(|lane| !lane.kind.is_headless())
        .map(|lane| (lane.session_id.clone(), lane.host.clone()))
        .collect();

    let mut entries: Vec<Lane> = Vec::new();
    let mut children_by_parent: HashMap<String, Vec<Lane>> = HashMap::new();

    for lane in lanes {
        if !lane.kind.is_headless() {
            entries.push(lane);
            continue;
        }
        let mut ancestor: Option<String> = None;
        let mut seen: HashSet<&str> = HashSet::new();
        seen.insert(lane.session_id.as_str());
        let mut cursor = lane.parent_session_id.as_deref();
        while let Some(parent_id) = cursor {
            if !seen.insert(parent_id) {
                break;
            }
            if interactive_by_id
                .get(parent_id)
                .is_some_and(|host| host == &lane.host)
            {
                ancestor = Some(parent_id.to_owned());
                break;
            }
            cursor = all_parents
                .get(parent_id)
                .filter(|(host, _)| host == &lane.host)
                .and_then(|(_, next)| next.as_deref());
        }
        match ancestor {
            Some(parent_id) => children_by_parent.entry(parent_id).or_default().push(lane),
            // 보이는 대화형 조상이 없는 임시 실행은 백그라운드 묶음이 아니라 제 줄로
            // 둡니다.
            None => entries.push(lane),
        }
    }

    for entry in &mut entries {
        if let Some(kids) = children_by_parent.remove(&entry.session_id) {
            entry.children = kids;
        }
    }

    entries
}

/// 창 `(from, to]` 안의 메시지 가운데 최근 [`MESSAGES_MAX`]개와, 앞의 것을 덜어냈는지
/// 입니다.
///
/// `messages`는 시각순으로 와 있습니다([`SessionHistory::messages`]). 창 밖의
/// 메시지는 세지도 않습니다. 남은 것은 차례를 지킵니다(오래된 것부터).
fn lane_messages(messages: &[Message], from: Timestamp, to: Timestamp) -> (Vec<Message>, bool) {
    let inside: Vec<&Message> = messages
        .iter()
        .filter(|message| message.at > from && message.at <= to)
        .collect();
    let capped = inside.len() > MESSAGES_MAX;
    let kept = &inside[inside.len().saturating_sub(MESSAGES_MAX)..];
    (
        kept.iter().map(|message| (*message).clone()).collect(),
        capped,
    )
}

/// 창 내내 죽어 있던 줄인지 알려 줍니다(기본에서는 뺍니다).
///
/// `segments`는 비어 있지 않습니다. `ended`가 아닌 구간이 하나라도 있으면 거짓입니다
/// (`ended` 구간은 이미 빠져 있습니다). 구간이 모두 `dead`이면 죽은 시각이 창 안에
/// 있을 때만(`died_inside`) 살아 남습니다. `all`이면 늘 거짓입니다.
fn dead_all_along(segments: &[Segment], died_inside: bool, all: bool) -> bool {
    if all
        || died_inside
        || segments
            .iter()
            .any(|segment| segment.state != DisplayState::Dead)
    {
        return false;
    }
    true
}

/// 구간 `[from, to)` 하나를 `idle` 규칙과 기기 규칙으로 나눠 `out`에 붙입니다.
///
/// `change`는 그 구간으로 들어간 전이입니다. `ended` 구간은 붙이지 않습니다.
fn cut(
    from: Timestamp,
    to: Timestamp,
    change: &SessionChange,
    idle_after: Duration,
    offline: &[(Timestamp, Timestamp)],
    tools: &[ToolUse],
    out: &mut Vec<Segment>,
) {
    // `idle`이 되는 순간은 창에서 잘리기 전의 시작에서 셉니다. 창의 시작에서 잘린
    // 구간이라도 이미 입력 대기가 오래됐을 수 있기 때문입니다. 어느 시각이든
    // `state_since + idle_after <= 지금`이면 `idle`이라는 점이 `DisplayState::derive`와
    // 같습니다.
    let deadline = change.at.checked_add(idle_after);
    let waiting = change.state == SessionState::WaitingInput;
    // 나누는 지점이 구간 안에 있을 때만 둘로 나눕니다.
    let split = match deadline {
        Some(deadline) if waiting && from < deadline && deadline < to => Some(deadline),
        _ => None,
    };
    if let Some(deadline) = split {
        push(
            out,
            from,
            deadline,
            SessionState::WaitingInput,
            offline,
            tools,
        );
        push(out, deadline, to, SessionState::Idle, offline, tools);
        return;
    }
    let state = match deadline {
        // 구간 전체가 이미 `idle_after`를 넘었습니다.
        Some(deadline) if waiting && deadline <= from => SessionState::Idle,
        _ => change.state,
    };
    push(out, from, to, state, offline, tools);
}

/// `[from, to)`를 기기 규칙으로 나눠 `out`에 붙입니다.
///
/// `ended`는 붙이지 않습니다(줄은 끝난 시각에서 멈춥니다). `dead`는 그대로입니다.
/// 살아 있는 상태는 기기가 `offline`인 동안 `unknown`이 됩니다. `offline`은 정렬된
/// 겹치지 않는 구간으로 `[from, to]` 안으로 잘려 있습니다.
fn push(
    out: &mut Vec<Segment>,
    from: Timestamp,
    to: Timestamp,
    state: SessionState,
    offline: &[(Timestamp, Timestamp)],
    tools: &[ToolUse],
) {
    if from >= to {
        return;
    }
    if state == SessionState::Ended {
        return;
    }
    if state == SessionState::Dead {
        out.push(straight(from, to, state, tools));
        return;
    }
    let mut cursor = from;
    for (offline_from, offline_to) in offline {
        let cut_from = (*offline_from).max(cursor);
        let cut_to = (*offline_to).min(to);
        if cut_from >= cut_to {
            continue;
        }
        if cursor < cut_from {
            out.push(straight(cursor, cut_from, state, tools));
        }
        out.push(Segment {
            from: cut_from,
            to: cut_to,
            state: DisplayState::Unknown,
            tools: Vec::new(),
        });
        cursor = cut_to;
    }
    if cursor < to {
        out.push(straight(cursor, to, state, tools));
    }
}

/// 끊김과 상관없는 구간 하나입니다. `working`에만 도구 이름이 있습니다.
fn straight(from: Timestamp, to: Timestamp, state: SessionState, tools: &[ToolUse]) -> Segment {
    Segment {
        from,
        to,
        state: DisplayState::from_session(state),
        tools: match state {
            SessionState::Working => tools_between(tools, from, to),
            _ => Vec::new(),
        },
    }
}

/// `[from, to]`에 일어난 도구 호출에서 이름을 나온 순서대로 중복 없이 뽑습니다.
fn tools_between(tools: &[ToolUse], from: Timestamp, to: Timestamp) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for tool in tools {
        if tool.at < from || tool.at > to || names.contains(&tool.tool) {
            continue;
        }
        names.push(tool.tool.clone());
    }
    if names.len() > TOOLS_SHOWN {
        let more = names.len() - TOOLS_SHOWN;
        names.truncate(TOOLS_SHOWN);
        names.push(format!("+{more}"));
    }
    names
}

/// `host_id`가 기간 `[from, to]` 안에서 `offline`이던 구간들입니다.
///
/// 기록한 접속 전이가 하나도 없던 동안은 끊긴 것으로 봅니다. 하트비트를 받은 적이
/// 없으면 기기는 `offline`이고 그 세션은 `unknown`입니다(§6.3). 마지막 전이가
/// `offline`이면 기간의 끝까지 이어집니다.
fn offline_periods(
    changes: &[HostChange],
    host_id: i64,
    from: Timestamp,
    to: Timestamp,
) -> Vec<(Timestamp, Timestamp)> {
    let mut periods = Vec::new();
    let mut since = Some(from);
    for change in changes.iter().filter(|change| change.host_id == host_id) {
        if change.online {
            if let Some(start) = since.take()
                && start < change.at
            {
                periods.push((start, change.at.min(to)));
            }
        } else if since.is_none() {
            since = Some(change.at.max(from));
        }
    }
    if let Some(start) = since
        && start < to
    {
        periods.push((start, to));
    }
    periods
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 기준 시각(초)입니다. 시각은 모두 `T0 + n초`입니다.
    const T0: i64 = 1_700_000_000;
    /// 입력 대기가 30분이면 `idle`입니다(설정의 기본값).
    const IDLE: Duration = Duration::minutes(30);
    /// 하루입니다(초).
    const DAY: i64 = 86_400;

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid")
    }

    fn change(secs: i64, state: SessionState) -> SessionChange {
        SessionChange {
            at: at(T0 + secs),
            state,
        }
    }

    fn tool(secs: i64, name: &str) -> ToolUse {
        ToolUse {
            at: at(T0 + secs),
            tool: name.to_owned(),
        }
    }

    fn history(session: &str, transitions: Vec<SessionChange>) -> SessionHistory {
        SessionHistory {
            ghost: false,
            session_id: format!("{session}-0123-4567"),
            host_id: 1,
            host: "mac-b".to_owned(),
            project: Some("~/working/a/b".to_owned()),
            name: Some(session.to_owned()),
            last_prompt: None,
            kind: SessionKind::Interactive,
            parent_session_id: None,
            transitions,
            tools: Vec::new(),
            messages: Vec::new(),
        }
    }

    /// 이름과 마지막 프롬프트를 바꾼 세션입니다. 0초부터 작업 중입니다.
    fn titled(session: &str, name: Option<&str>, last_prompt: Option<&str>) -> SessionHistory {
        SessionHistory {
            name: name.map(str::to_owned),
            last_prompt: last_prompt.map(str::to_owned),
            ..history(session, vec![change(0, SessionState::Working)])
        }
    }

    /// 메시지 하나입니다. 시각은 `T0 + secs`입니다.
    fn message(secs: i64, kind: MessageKind, text: Option<&str>) -> Message {
        Message {
            at: at(T0 + secs),
            kind,
            text: text.map(str::to_owned),
        }
    }

    /// 열흸 전부터 연결된 기기 하나가 있는 입력입니다. 접속·끊김을 시험하는
    /// 시험은 `hosts`를 따로 둡니다.
    fn input(from: i64, to: i64, sessions: Vec<SessionHistory>) -> TimelineInput {
        TimelineInput {
            from: at(T0 + from),
            to: at(T0 + to),
            now: at(T0 + DAY),
            recorded_since: Some(at(T0 - DAY)),
            all: false,
            headless_all: false,
            idle_after: IDLE,
            host: None,
            project: None,
            sessions,
            hosts: vec![beat(-10 * DAY, true)],
        }
    }

    /// 기기 1이 `T0 + secs`에 접속(`online`)하거나 끊긴(`!online`) 행입니다.
    fn beat(secs: i64, online: bool) -> HostChange {
        HostChange {
            host_id: 1,
            at: at(T0 + secs),
            online,
        }
    }

    /// 줄 하나의 구간을 (시작, 끝, 상태 이름)으로 줄입니다. 시각은 `T0`부터의 초입니다.
    fn shapes(lane: &Lane) -> Vec<(i64, i64, &'static str)> {
        lane.segments
            .iter()
            .map(|segment| {
                (
                    segment.from.unix_timestamp() - T0,
                    segment.to.unix_timestamp() - T0,
                    segment.state.as_str(),
                )
            })
            .collect()
    }

    #[test]
    fn segments_run_from_each_transition_to_the_next_and_are_clipped() {
        // 입력 대기는 1_400초라 `idle`(30분)이 되지 않습니다.
        let history = history(
            "s",
            vec![
                change(0, SessionState::Working),
                change(600, SessionState::WaitingInput),
                change(2_000, SessionState::Working),
            ],
        );
        // 창이 첫 전이 앞에서 시작하고 마지막 전이 뒤에서 끝납니다. 전이가 없던 앞은
        // 그리지 않고(세션이 아직 없었습니다) 뒤는 `to`까지 이어집니다.
        let wide = timeline(input(-300, 5_400, vec![history.clone()]));
        assert_eq!(wide.lanes.len(), 1);
        assert_eq!(
            shapes(&wide.lanes[0]),
            [
                (0, 600, "working"),
                (600, 2_000, "waiting_input"),
                (2_000, 5_400, "working")
            ]
        );
        // 창이 한 구간의 한가운데에 있으면 그 부분만 남습니다. 창의 시작 전 마지막
        // 전이(`waiting_input`)가 상태를 정합니다.
        let narrow = timeline(input(700, 800, vec![history.clone()]));
        assert_eq!(shapes(&narrow.lanes[0]), [(700, 800, "waiting_input")]);
        // 창이 두 구간에 걸칩니다. 잘린 구간은 창의 경계에서 시작하고 끝납니다.
        let straddling = timeline(input(500, 2_100, vec![history]));
        assert_eq!(
            shapes(&straddling.lanes[0]),
            [
                (500, 600, "working"),
                (600, 2_000, "waiting_input"),
                (2_000, 2_100, "working")
            ]
        );
        // 응답의 `from`·`to`는 요청 그대로입니다.
        assert_eq!(
            (straddling.from, straddling.to),
            (at(T0 + 500), at(T0 + 2_100))
        );
    }

    #[test]
    fn the_last_segment_ends_at_to_or_now_whichever_is_earlier() {
        let session = vec![history("s", vec![change(0, SessionState::Working)])];
        // `to`가 지금보다 늦으면 지금에서 끝납니다.
        let future = TimelineInput {
            now: at(T0 + 1_000),
            ..input(0, 5_400, session.clone())
        };
        assert_eq!(shapes(&timeline(future).lanes[0]), [(0, 1_000, "working")]);
        // `to`가 지금보다 이르면 `to`에서 끝납니다.
        let past = timeline(input(0, 500, session));
        assert_eq!(shapes(&past.lanes[0]), [(0, 500, "working")]);
    }

    #[test]
    fn a_long_wait_is_split_into_idle() {
        // 입력 대기는 창 시작 한 시간 전에 시작됐습니다. 30분부터 `idle`입니다.
        let waiting = vec![history(
            "s",
            vec![change(-3_600, SessionState::WaitingInput)],
        )];
        // 창이 이미 `idle`이 된 뒤에 시작하면 모두 `idle`입니다.
        let late = timeline(input(-60, 600, waiting.clone()));
        assert_eq!(shapes(&late.lanes[0]), [(-60, 600, "idle")]);
        // 창이 입력 대기 중에 시작하면 경계에서 나뉩니다. 경계는 창의 시작이 아니라
        // 상태에 들어간 시각에서 셉니다.
        let early = timeline(input(-2_000, 600, waiting.clone()));
        assert_eq!(
            shapes(&early.lanes[0]),
            [(-2_000, -1_800, "waiting_input"), (-1_800, 600, "idle")]
        );
        // `idle_after`가 끝나기 전이면 나뉘지 않습니다. 정확히 `idle_after`에 걸치는
        // 창은 길이가 0인 `idle`을 만들지 않습니다.
        let short = timeline(input(-3_600, -1_800, waiting));
        assert_eq!(shapes(&short.lanes[0]), [(-3_600, -1_800, "waiting_input")]);
        // 1초라도 더 지나면 `idle`이 생깁니다.
        let edge = timeline(input(
            -3_600,
            -1_799,
            vec![history(
                "s",
                vec![change(-3_600, SessionState::WaitingInput)],
            )],
        ));
        assert_eq!(
            shapes(&edge.lanes[0]),
            [(-3_600, -1_800, "waiting_input"), (-1_800, -1_799, "idle")]
        );
    }

    #[test]
    fn only_a_wait_becomes_idle() {
        // 다른 살아 있는 상태는 아무리 오래돼도 `idle`이 아닙니다. 기기는 열흘 전부터
        // 연결돼 있습니다.
        let sessions = vec![
            history("w", vec![change(-DAY, SessionState::Working)]),
            history("a", vec![change(-DAY, SessionState::NeedsApproval)]),
            history("e", vec![change(-DAY, SessionState::Errored)]),
            history("s", vec![change(-DAY, SessionState::Starting)]),
        ];
        let lanes = timeline(input(-DAY, 0, sessions)).lanes;
        let states: Vec<&str> = lanes
            .iter()
            .map(|lane| lane.segments[0].state.as_str())
            .collect();
        // 최근 `working` 구간이 있는 줄(`w`)이 먼저이고, 나머지는 기기 → 프로젝트 →
        // 첫 구간 시작 → 세션 id 순입니다(`a`·`e`·`s`).
        assert_eq!(states, ["working", "needs_approval", "errored", "starting"]);
        for lane in lanes {
            assert_eq!(lane.segments.len(), 1, "{}", lane.session_id);
        }
    }

    #[test]
    fn offline_hosts_cover_live_states_with_unknown() {
        let hosts = vec![beat(-3_600, true), beat(300, false), beat(900, true)];
        // 죽은 세션은 창의 시작 전에 죽었습니다. 기본에서는 창 내내 죽어 있던 줄이라
        // 빠지므로(아래 `a_lane_dead_all_along_is_hidden_unless_all`), 여기서는 죽은
        // 뒤 창 안에서 다시 살아나게 하여 두 규칙을 함께 봅니다.
        let sessions = vec![
            history(
                "s",
                vec![
                    change(-600, SessionState::Working),
                    change(1_200, SessionState::Ended),
                ],
            ),
            // 죽은 세션은 끊겨도 그대로입니다(§6.3). 1_500에 다시 살아납니다.
            history(
                "d",
                vec![
                    change(-500, SessionState::Dead),
                    change(1_500, SessionState::Starting),
                ],
            ),
        ];
        let timeline = timeline(TimelineInput {
            hosts,
            ..input(-100, 2_000, sessions)
        });
        let by_id = |suffix: &str| {
            timeline
                .lanes
                .iter()
                .find(|lane| lane.name.as_deref() == Some(suffix))
                .expect("a lane")
        };
        // 끝난 구간은 돌려주지 않습니다. 줄은 끝난 시각에서 멈춥니다.
        assert_eq!(
            shapes(by_id("s")),
            [
                (-100, 300, "working"),
                (300, 900, "unknown"),
                (900, 1_200, "working"),
            ]
        );
        // 죽은 세션은 끊겨도 그대로입니다(§6.3). 창 앞에서 시작한 구간은 창의 시작에서
        // 잘립니다. 끊김(300~900)이 `dead`를 덮지 않습니다.
        assert_eq!(
            shapes(by_id("d")),
            [(-100, 1_500, "dead"), (1_500, 2_000, "starting")]
        );
    }

    #[test]
    fn a_lane_dead_all_along_is_hidden_unless_all() {
        // 창이 시작하기 전에 죽은 세션입니다. 창 안의 구간은 `dead` 하나뿐입니다.
        let gone = vec![history(
            "d",
            vec![
                change(-3_000, SessionState::Working),
                change(-2_000, SessionState::Dead),
            ],
        )];
        // 기본에서는 빼고 `all`이면 넣습니다. 창 앞에서 시작한 구간은 창의 시작에서
        // 잘립니다.
        assert!(timeline(input(0, 1_000, gone.clone())).lanes.is_empty());
        let all = timeline(TimelineInput {
            all: true,
            ..input(0, 1_000, gone)
        });
        assert_eq!(shapes(&all.lanes[0]), [(0, 1_000, "dead")]);

        // 창이 죽기 전에 시작하면 죽는 모습이 보이므로 기본에서도 넣습니다.
        let dying = vec![history(
            "d",
            vec![
                change(-3_000, SessionState::Working),
                change(200, SessionState::Dead),
            ],
        )];
        assert_eq!(
            shapes(&timeline(input(0, 1_000, dying.clone())).lanes[0]),
            [(0, 200, "working"), (200, 1_000, "dead")]
        );
        // 정확히 창의 시작에 죽었으면 창 안에서 죽은 것입니다.
        let at_start = timeline(input(200, 1_000, dying));
        assert_eq!(shapes(&at_start.lanes[0]), [(200, 1_000, "dead")]);

        // 죽은 뒤 창 안에서 살아났으면 창 안에 `dead`가 아닌 구간이 있습니다.
        let revived = vec![history(
            "d",
            vec![
                change(-2_000, SessionState::Dead),
                change(500, SessionState::Starting),
            ],
        )];
        assert_eq!(
            shapes(&timeline(input(0, 1_000, revived)).lanes[0]),
            [(0, 500, "dead"), (500, 1_000, "starting")]
        );

        // 죽은 구간이 창보다 앞에만 있으면(그 뒤로 다른 구간이 이어졌으면) 창 안에
        // 죽은 구간이 없으므로 `all`과 상관없이 넣습니다.
        let earlier = vec![history(
            "d",
            vec![
                change(-3_000, SessionState::Dead),
                change(-2_000, SessionState::Working),
            ],
        )];
        assert_eq!(
            shapes(&timeline(input(0, 1_000, earlier)).lanes[0]),
            [(0, 1_000, "working")]
        );
    }

    #[test]
    fn an_ended_lane_stops_where_it_ended() {
        // 두 셋: 일하다가 창 안에서 끝난 세션, 창이 시작하기 전에 끝난 세션.
        let worked = history(
            "w",
            vec![
                change(0, SessionState::Starting),
                change(10, SessionState::Working),
                change(100, SessionState::Ended),
            ],
        );
        let ended_before = history(
            "e",
            vec![
                change(-3_000, SessionState::Working),
                change(-2_000, SessionState::Ended),
            ],
        );
        // 끝난 구간은 어디에도 없습니다. 줄은 끝난 시각에서 멈춥니다.
        let shown = timeline(input(0, 1_000, vec![worked.clone(), ended_before.clone()]));
        let names: Vec<&str> = shown
            .lanes
            .iter()
            .map(|lane| lane.name.as_deref().expect("named"))
            .collect();
        assert_eq!(
            names,
            ["w"],
            "a session that ended before the window has no lane"
        );
        assert_eq!(
            shapes(&shown.lanes[0]),
            [(0, 10, "starting"), (10, 100, "working")]
        );
        // `all`은 죽은 줄에만 쓰이므로 끝난 세션을 되살리지 않습니다.
        let all = timeline(TimelineInput {
            all: true,
            ..input(0, 1_000, vec![worked, ended_before])
        });
        assert_eq!(all.lanes.len(), 1);
        // 창이 끝난 시각을 지나도(지금까지) 그대로입니다.
        let wide = timeline(input(
            -50,
            5_400,
            vec![history(
                "w",
                vec![
                    change(0, SessionState::Starting),
                    change(10, SessionState::Working),
                    change(100, SessionState::Ended),
                ],
            )],
        ));
        assert_eq!(
            shapes(&wide.lanes[0]),
            [(0, 10, "starting"), (10, 100, "working")]
        );
        // 창이 끝난 뒤에만 있으면 줄이 없습니다.
        let after = timeline(input(
            200,
            1_000,
            vec![history(
                "w",
                vec![
                    change(0, SessionState::Working),
                    change(100, SessionState::Ended),
                ],
            )],
        ));
        assert!(after.lanes.is_empty());
    }

    #[test]
    fn a_revived_session_has_a_gap_where_it_was_ended() {
        // 끝났다가 같은 id로 이어 갑니다(resume). 끝나 있던 사이는 비어 있습니다.
        let session = history(
            "s",
            vec![
                change(0, SessionState::Starting),
                change(10, SessionState::Working),
                change(100, SessionState::Ended),
                change(150, SessionState::Starting),
                change(160, SessionState::Working),
            ],
        );
        let lane = timeline(input(0, 300, vec![session])).lanes.remove(0);
        assert_eq!(
            shapes(&lane),
            [
                (0, 10, "starting"),
                (10, 100, "working"),
                (150, 160, "starting"),
                (160, 300, "working")
            ],
            "nothing between 100 and 150"
        );
        // 창이 끝나 있던 사이에만 있으면 줄이 없습니다.
        let between = timeline(input(
            110,
            140,
            vec![history(
                "s",
                vec![
                    change(0, SessionState::Working),
                    change(100, SessionState::Ended),
                    change(150, SessionState::Starting),
                ],
            )],
        ));
        assert!(between.lanes.is_empty());
    }

    #[test]
    fn a_host_without_a_recorded_heartbeat_counts_as_offline() {
        // 접속 전이가 하나도 없는 기기의 살아 있는 세션은 `unknown`입니다.
        let bare = timeline(TimelineInput {
            hosts: Vec::new(),
            ..input(
                0,
                100,
                vec![history("s", vec![change(0, SessionState::Working)])],
            )
        });
        assert_eq!(shapes(&bare.lanes[0]), [(0, 100, "unknown")]);
        // 첫 하트비트 전도 끊긴 것입니다. 하트비트가 오면 그 뒤는 상태 그대로입니다.
        let first_beat = timeline(TimelineInput {
            hosts: vec![beat(40, true)],
            ..input(
                0,
                100,
                vec![history("s", vec![change(0, SessionState::Working)])],
            )
        });
        assert_eq!(
            shapes(&first_beat.lanes[0]),
            [(0, 40, "unknown"), (40, 100, "working")]
        );
        // 마지막이 끊김이면 기간의 끝까지 이어집니다. 같은 끊김이 두 번 적혀도
        // 앞선 시각을 지킵니다.
        let gone = timeline(TimelineInput {
            hosts: vec![beat(40, false), beat(60, false)],
            ..input(
                0,
                100,
                vec![history("s", vec![change(0, SessionState::Working)])],
            )
        });
        assert_eq!(shapes(&gone.lanes[0]), [(0, 100, "unknown")]);
        // 끊김이 먼저 적혀 있어도 그 앞은 하트비트를 모르므로 창의 시작부터 끊긴
        // 것입니다. 다시 연결된 뒤만 상태 그대로입니다.
        let back = timeline(TimelineInput {
            hosts: vec![beat(40, false), beat(60, true)],
            ..input(
                0,
                100,
                vec![history("s", vec![change(0, SessionState::Working)])],
            )
        });
        assert_eq!(
            shapes(&back.lanes[0]),
            [(0, 60, "unknown"), (60, 100, "working")]
        );
        // 창 안에 하트비트가 한 번도 없으면(연결된 적이 없거나 창 뒤에야 왔다면)
        // 창 전체가 `unknown`입니다. 창 뒤의 하트비트는 창을 되살리지 않습니다.
        let later = timeline(TimelineInput {
            hosts: vec![beat(150, false), beat(160, true)],
            ..input(
                0,
                100,
                vec![history("s", vec![change(0, SessionState::Working)])],
            )
        });
        assert_eq!(shapes(&later.lanes[0]), [(0, 100, "unknown")]);
    }

    #[test]
    fn the_offline_cover_cuts_a_waiting_period_in_place() {
        // 입력 대기 → 끊김 → 다시 연결. 돌아온 뒤에도 입력 대기가 이어지고, 30분이
        // 지나면 `idle`입니다.
        let timeline = timeline(TimelineInput {
            hosts: vec![beat(-10_000, true), beat(100, false), beat(200, true)],
            ..input(
                0,
                3_000,
                vec![history(
                    "s",
                    vec![change(-1_000, SessionState::WaitingInput)],
                )],
            )
        });
        assert_eq!(
            shapes(&timeline.lanes[0]),
            [
                (0, 100, "waiting_input"),
                (100, 200, "unknown"),
                (200, 800, "waiting_input"),
                (800, 3_000, "idle")
            ]
        );
    }

    #[test]
    fn tools_are_unique_in_order_and_capped() {
        let names = [
            "Bash",
            "Edit",
            "Bash",
            "Read",
            "Write",
            "Grep",
            "Glob",
            "WebFetch",
            "Task",
            "TodoWrite",
            "Edit",
            "NotebookRead",
            "MultiEdit",
            "KillShell",
            "SlashCommand",
        ];
        // 서로 다른 도구가 13개 나왔고 `Bash`·`Edit`는 거듭 나왔습니다.
        let tools: Vec<ToolUse> = names
            .iter()
            .enumerate()
            .map(|(index, name)| tool(10 + index as i64, name))
            .collect();
        let session = SessionHistory {
            tools,
            ..history(
                "s",
                vec![
                    change(0, SessionState::Working),
                    change(1_000, SessionState::NeedsApproval),
                ],
            )
        };
        let lane = timeline(input(0, 2_000, vec![session])).lanes.remove(0);
        assert_eq!(lane.segments.len(), 2);
        let working = &lane.segments[0];
        assert_eq!(
            working.tools,
            [
                "Bash", "Edit", "Read", "Write", "Grep", "Glob", "WebFetch", "Task", "+5"
            ],
            "eight in order of first use, then how many more"
        );
        assert_eq!(TOOLS_SHOWN, 8);
        // `working`이 아닌 구간에는 도구가 없습니다.
        assert!(lane.segments[1].tools.is_empty());
    }

    #[test]
    fn tools_stay_inside_their_working_segment_and_count_both_ends() {
        // 작업 중인 사이에 승인 대기가 끼었습니다. 도구는 제각기 자기 구간에만
        // 붙습니다.
        let session = SessionHistory {
            tools: vec![
                tool(0, "Bash"),
                tool(500, "Read"),
                tool(600, "Edit"),
                tool(900, "Grep"),
                tool(1_000, "Glob"),
            ],
            ..history(
                "s",
                vec![
                    change(0, SessionState::Working),
                    change(500, SessionState::NeedsApproval),
                    change(600, SessionState::Working),
                    change(1_000, SessionState::WaitingInput),
                ],
            )
        };
        let lane = timeline(input(0, 2_000, vec![session])).lanes.remove(0);
        let tools: Vec<&Vec<String>> = lane.segments.iter().map(|segment| &segment.tools).collect();
        assert_eq!(
            tools,
            [
                &vec!["Bash".to_owned(), "Read".to_owned()],
                &Vec::<String>::new(),
                &vec!["Edit".to_owned(), "Grep".to_owned(), "Glob".to_owned()],
                &Vec::<String>::new(),
            ],
            "a call at a boundary belongs to the segment it starts or ends"
        );
        // 호출이 없는 작업 구간, 창 밖의 호출, 빈 이름은 적지 않습니다.
        let quiet = SessionHistory {
            tools: vec![tool(-1, "Early"), tool(3_000, "Late")],
            ..history("q", vec![change(0, SessionState::Working)])
        };
        let lane = timeline(input(0, 1_000, vec![quiet])).lanes.remove(0);
        assert!(lane.segments[0].tools.is_empty());
    }

    #[test]
    fn an_offline_cover_leaves_no_tools_on_the_unknown_part() {
        let session = SessionHistory {
            tools: vec![tool(10, "Bash"), tool(150, "Read"), tool(250, "Edit")],
            ..history("s", vec![change(0, SessionState::Working)])
        };
        let lane = timeline(TimelineInput {
            hosts: vec![beat(-10_000, true), beat(100, false), beat(200, true)],
            ..input(0, 300, vec![session])
        })
        .lanes
        .remove(0);
        let tools: Vec<&Vec<String>> = lane.segments.iter().map(|segment| &segment.tools).collect();
        assert_eq!(lane.segments.len(), 3);
        assert_eq!(
            tools,
            [
                &vec!["Bash".to_owned()],
                &Vec::<String>::new(),
                &vec!["Edit".to_owned()],
            ],
            "the call during the blackout belongs to no working segment"
        );
    }

    #[test]
    fn lanes_are_filtered_by_host_and_project() {
        let mut other = history("t", vec![change(0, SessionState::Working)]);
        other.host = "mac-c".to_owned();
        other.host_id = 2;
        other.project = Some("~/working/c/d".to_owned());
        let mut bare = history("u", vec![change(0, SessionState::Working)]);
        bare.project = None;
        let sessions = vec![
            history("s", vec![change(0, SessionState::Working)]),
            other,
            bare,
        ];
        let ids = |lanes: Vec<Lane>| -> Vec<String> {
            lanes
                .into_iter()
                .map(|lane| lane.name.expect("named"))
                .collect()
        };
        // 걸러내지 않으면 모두 나오고 기기 → 프로젝트 순입니다(`mac-b`가 먼저).
        assert_eq!(
            ids(timeline(input(0, 100, sessions.clone())).lanes),
            ["s", "u", "t"]
        );
        let by_host = timeline(TimelineInput {
            host: Some("mac-c".to_owned()),
            ..input(0, 100, sessions.clone())
        });
        assert_eq!(ids(by_host.lanes), ["t"]);
        let by_project = timeline(TimelineInput {
            project: Some("~/working/a/b".to_owned()),
            ..input(0, 100, sessions.clone())
        });
        assert_eq!(ids(by_project.lanes), ["s"]);
        // 없는 값은 빈 타임라인일 뿐입니다.
        let none = timeline(TimelineInput {
            host: Some("linux-a".to_owned()),
            ..input(0, 100, sessions)
        });
        assert!(none.lanes.is_empty());
    }

    #[test]
    fn lanes_with_a_more_recent_working_segment_come_first() {
        // 두 기기 모두 열흘 전부터 연결돼 있어야 상태가 `unknown`으로 덮이지 않습니다.
        let beats = vec![
            beat(-10 * DAY, true),
            HostChange {
                host_id: 2,
                at: at(T0 - 10 * DAY),
                online: true,
            },
        ];
        let on = |host: &str, host_id: i64, project: Option<&str>, start: i64, name: &str| {
            let mut session = history(name, vec![change(start, SessionState::Working)]);
            session.host = host.to_owned();
            session.host_id = host_id;
            session.project = project.map(str::to_owned);
            session
        };
        let sessions = vec![
            on("mac-b", 1, Some("~/working/b/b"), 50, "late-b"),
            on("mac-b", 1, Some("~/working/a/a"), 60, "late-a"),
            on("mac-b", 1, Some("~/working/a/a"), 40, "early-a"),
            on("mac-c", 2, None, 0, "bare"),
            on("mac-c", 2, Some("~/working/z/z"), 70, "z"),
        ];
        let names: Vec<String> = timeline(TimelineInput {
            hosts: beats.clone(),
            ..input(0, 100, sessions)
        })
        .lanes
        .into_iter()
        .map(|lane| lane.name.expect("named"))
        .collect();
        // 모두 창의 끝까지 작업 중이므로 더 최근에 작업을 시작한 줄이 위로 옵니다.
        assert_eq!(names, ["z", "late-a", "late-b", "early-a", "bare"]);

        // 창 안에서 작업이 끝난 줄은 그 마지막 작업이 최근일수록 위로 옵니다. 작업
        // 구간이 하나도 없는 줄(`never`)은 맨 뒤입니다.
        let worked = |name: &str, from: i64, to: i64| {
            history(
                name,
                vec![
                    change(from, SessionState::Working),
                    change(to, SessionState::WaitingInput),
                ],
            )
        };
        let sessions = vec![
            worked("old", 0, 10),
            worked("recent", 60, 90),
            history("never", vec![change(0, SessionState::WaitingInput)]),
            worked("middle", 20, 50),
        ];
        let names: Vec<String> = timeline(input(0, 100, sessions))
            .lanes
            .into_iter()
            .map(|lane| lane.name.expect("named"))
            .collect();
        assert_eq!(names, ["recent", "middle", "old", "never"]);
    }

    #[test]
    fn lanes_without_working_segments_keep_the_host_project_order() {
        // `working` 구간이 하나도 없으면 기기 → 프로젝트 → 첫 구간 시작 → 세션 id
        // 순서가 그대로 줄의 순서입니다.
        let on = |host: &str, host_id: i64, project: Option<&str>, start: i64, name: &str| {
            let mut session = history(name, vec![change(start, SessionState::WaitingInput)]);
            session.host = host.to_owned();
            session.host_id = host_id;
            session.project = project.map(str::to_owned);
            session
        };
        let sessions = vec![
            on("mac-b", 1, Some("~/working/b/b"), 50, "late-b"),
            on("mac-b", 1, Some("~/working/a/a"), 60, "late-a"),
            on("mac-b", 1, Some("~/working/a/a"), 40, "early-a"),
            on("mac-c", 2, None, 0, "bare"),
            on("mac-c", 2, Some("~/working/z/z"), 70, "z"),
        ];
        let names: Vec<String> = timeline(input(0, 100, sessions))
            .lanes
            .into_iter()
            .map(|lane| lane.name.expect("named"))
            .collect();
        assert_eq!(names, ["early-a", "late-a", "late-b", "z", "bare"]);
    }

    #[test]
    fn zero_length_and_backward_pieces_are_dropped() {
        // 같은 시각의 전이가 잇달아 오면 마지막 것만 남습니다.
        let same = timeline(input(
            0,
            100,
            vec![history(
                "s",
                vec![
                    change(0, SessionState::Working),
                    change(0, SessionState::NeedsApproval),
                ],
            )],
        ));
        assert_eq!(shapes(&same.lanes[0]), [(0, 100, "needs_approval")]);
        // 늦게 온 이벤트로 시각이 거슬러 갔습니다. 죽음 뒤에 온 정정(`ended`)이
        // 앞선 시각을 적는데, 차례로 보면 길이가 0인 죽음과 (돌려주지 않는) 끝난
        // 구간일 뿐입니다.
        let backwards = timeline(input(
            -1_000,
            1_000,
            vec![history(
                "s",
                vec![
                    change(-900, SessionState::Working),
                    change(0, SessionState::Dead),
                    change(-300, SessionState::Ended),
                ],
            )],
        ));
        assert_eq!(
            shapes(&backwards.lanes[0]),
            [(-900, 0, "working")],
            "the dead piece ends before it starts and the ended piece is not returned"
        );
        // 전이가 없는 세션과 창 밖에만 있는 세션은 줄이 되지 않습니다.
        let none = timeline(input(0, 100, vec![history("s", Vec::new())]));
        assert!(none.lanes.is_empty());
        let ahead = timeline(input(
            0,
            100,
            vec![history("s", vec![change(100, SessionState::Working)])],
        ));
        assert!(
            ahead.lanes.is_empty(),
            "a transition at `to` starts nothing"
        );
    }

    #[test]
    fn the_json_has_lanes_and_segments_without_empty_tools() {
        let session = SessionHistory {
            tools: vec![tool(10, "Bash")],
            ..history(
                "s",
                vec![
                    change(0, SessionState::Working),
                    change(50, SessionState::WaitingInput),
                ],
            )
        };
        let timeline = timeline(input(0, 100, vec![session]));
        let json = serde_json::to_value(&timeline).expect("serializable");
        assert_eq!(
            json,
            serde_json::json!({
                "from": at(T0).to_string(),
                "to": at(T0 + 100).to_string(),
                "recorded_since": at(T0 - DAY).to_string(),
                "lanes": [{
                    "session_id": "s-0123-4567",
                    "id8": "s-0123-4",
                    "host": "mac-b",
                    "project": "~/working/a/b",
                    "name": "s",
                    "title": "s",
                    "segments": [
                        {"from": at(T0).to_string(), "to": at(T0 + 50).to_string(),
                         "state": "working", "tools": ["Bash"]},
                        {"from": at(T0 + 50).to_string(), "to": at(T0 + 100).to_string(),
                         "state": "waiting_input"},
                    ],
                }],
            })
        );
        assert_eq!(DEFAULT_RANGE, Duration::hours(6));
    }

    #[test]
    fn a_lane_is_titled_by_the_name_then_the_last_prompt_then_the_project() {
        let bare = SessionHistory {
            project: None,
            ..titled("bare", None, None)
        };
        let sessions = vec![
            titled(
                "named",
                Some("  빌드 <실패> & \"수정\"  "),
                Some("무시되는 글"),
            ),
            titled("prompted", None, Some("\n  \n첫 줄입니다 \n둘째 줄")),
            titled("blank", Some(" \t "), Some("  앞이 공백인 줄")),
            SessionHistory {
                project: Some("~/working/tools/ccwatch/".to_owned()),
                ..titled("project", None, None)
            },
            bare,
        ];
        let lanes = timeline(input(0, 100, sessions)).lanes;
        let title = |id: &str| {
            lanes
                .iter()
                .find(|lane| lane.session_id == format!("{id}-0123-4567"))
                .map(|lane| lane.title.as_str())
                .unwrap_or_else(|| panic!("no lane for {id}"))
        };
        // 이름이 있으면 이름(앞뒤 공백만 뗀 것)이고 마지막 프롬프트는 보지 않습니다.
        assert_eq!(title("named"), "빌드 <실패> & \"수정\"");
        // 이름이 없거나 공백뿐이면 마지막 프롬프트의 첫 번째 비어 있지 않은 줄입니다.
        assert_eq!(title("prompted"), "첫 줄입니다");
        assert_eq!(title("blank"), "앞이 공백인 줄");
        // 둘 다 없으면 `프로젝트 · id8`이고 프로젝트마저 없으면 id8뿐입니다.
        assert_eq!(title("project"), "ccwatch · project-");
        assert_eq!(title("bare"), "bare-012");
        // `name`은 그대로입니다. 제목은 이름을 고치지 않습니다.
        assert_eq!(
            lanes
                .iter()
                .find(|lane| lane.title.starts_with("빌드"))
                .map(|lane| lane.name.as_deref()),
            Some(Some("  빌드 <실패> & \"수정\"  "))
        );
    }

    /// 줄의 메시지를 (시각, 종류, 글)으로 옮깁니다. 시각은 `T0`부터의 초입니다.
    type Shown = Vec<(i64, MessageKind, Option<String>)>;

    #[test]
    fn messages_come_from_the_same_mapping_as_the_flow_items() {
        use crate::activity::item_body;

        let data = |pairs: &[(&str, &str)]| -> serde_json::Map<String, serde_json::Value> {
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), serde_json::json!(value)))
                .collect()
        };
        // 대화의 흐름 세 종류만 줄의 메시지이고, 종류와 글은 흐름 보기의 항목과
        // 같은 곳에서 정해집니다.
        let prompt = data(&[("prompt_excerpt", "  프롬프트  "), ("prompt_id", "p")]);
        let body = item_body("UserPromptSubmit", Some(&prompt)).expect("an item");
        assert_eq!(
            Message::from_body(at(T0 + 10), body),
            Some(message(10, MessageKind::User, Some("프롬프트")))
        );
        // 링크가 없는 옛 기록이라도 `<cross-session-message` 머리글이 있으면 사용자 메시지가
        // 아니라 `SessionMessage`로 바꾸고 본문 앞부분은 버립니다.
        let cross = data(&[(
            "prompt_excerpt",
            "<cross-session-message from=\"s1\" from-name=\"보낸이\">\n비밀 본문",
        )]);
        let body = item_body("UserPromptSubmit", Some(&cross)).expect("an item");
        assert_eq!(
            Message::from_body(at(T0 + 11), body),
            Some(message(11, MessageKind::SessionMessage, None))
        );
        let body = item_body("Stop", None).expect("an item");
        assert_eq!(
            Message::from_body(at(T0 + 20), body),
            Some(message(20, MessageKind::Assistant, None))
        );
        let notice = data(&[
            ("title", "권한이 필요합니다"),
            ("message", "Bash 를 쓰려고 합니다"),
        ]);
        let body = item_body("Notification", Some(&notice)).expect("an item");
        assert_eq!(
            Message::from_body(at(T0 + 30), body),
            Some(message(
                30,
                MessageKind::Notice,
                Some("권한이 필요합니다 — Bash 를 쓰려고 합니다")
            ))
        );
        // 글이 없는 사용자 메시지(하네스가 넣은 메시지·수집 꺼짐)도 글 없는 메시지입니다.
        let body = item_body(
            "UserPromptSubmit",
            Some(&data(&[("prompt_kind", "system")])),
        )
        .expect("an item");
        assert_eq!(
            Message::from_body(at(T0), body),
            Some(message(0, MessageKind::User, None))
        );
        // 그 밖의 항목(도구 호출·승인 요청·세션 시작·끝·서브에이전트)은 줄에 실지 않습니다.
        for event in [
            "SessionStart",
            "SessionEnd",
            "StopFailure",
            "PermissionRequest",
            "PreToolUse",
            "SubagentStart",
            "SubagentStop",
        ] {
            let body = item_body(event, None).expect("an item");
            assert!(Message::from_body(at(T0), body).is_none(), "{event}");
        }
        // 긴 글도 여기서는 자르지 않습니다. 자르는 일은 그리는 쪽이 합니다.
        let long = "가".repeat(300);
        let notice = data(&[("title", long.as_str())]);
        let body = item_body("Notification", Some(&notice)).expect("an item");
        assert_eq!(
            Message::from_body(at(T0), body).and_then(|message| message.text),
            Some(long)
        );
    }

    fn shown(input: TimelineInput) -> Shown {
        timeline(input)
            .lanes
            .remove(0)
            .messages
            .into_iter()
            .map(|message| (message.at.unix_timestamp() - T0, message.kind, message.text))
            .collect()
    }

    #[test]
    fn messages_stay_inside_the_window_and_keep_their_order() {
        let session = SessionHistory {
            messages: vec![
                message(-5, MessageKind::User, Some("창 전")),
                // 창은 `(from, to]`입니다. 시작과 같은 시각은 밖, 끝과 같은 시각은 안입니다.
                message(0, MessageKind::User, Some("시작에 걸침")),
                message(10, MessageKind::User, Some("첫 프롬프트")),
                message(20, MessageKind::Assistant, None),
                message(30, MessageKind::Notice, Some("권한이 필요합니다")),
                message(100, MessageKind::User, Some("끝에 걸침")),
                message(101, MessageKind::Assistant, None),
            ],
            ..history("s", vec![change(0, SessionState::Working)])
        };
        assert_eq!(
            shown(input(0, 100, vec![session.clone()])),
            [
                (10, MessageKind::User, Some("첫 프롬프트".to_owned())),
                (20, MessageKind::Assistant, None),
                (
                    30,
                    MessageKind::Notice,
                    Some("권한이 필요합니다".to_owned())
                ),
                (100, MessageKind::User, Some("끝에 걸침".to_owned())),
            ],
            "time order is kept and the kinds come through as they are"
        );
        // 끝이 지금보다 늦으면 구간과 같이 지금에서 끝납니다. 지금 뒤의 메시지는 없습니다.
        let future = TimelineInput {
            now: at(T0 + 25),
            ..input(0, 200, vec![session.clone()])
        };
        assert_eq!(
            shown(future)
                .into_iter()
                .map(|(secs, _, _)| secs)
                .collect::<Vec<_>>(),
            [10, 20]
        );
        // 메시지가 없으면 빈 벡터이고, 창 밖에만 있어도 같습니다.
        assert!(
            shown(input(
                0,
                100,
                vec![history("q", vec![change(0, SessionState::Working)])]
            ))
            .is_empty()
        );
        assert!(shown(input(200, 300, vec![session])).is_empty());
        // 줄이 빠지면(창 내내 죽어 있던 줄) 메시지도 돌아오지 않습니다.
        let gone = SessionHistory {
            messages: vec![message(50, MessageKind::User, Some("글"))],
            ..history(
                "g",
                vec![
                    change(-3_000, SessionState::Working),
                    change(-2_000, SessionState::Dead),
                ],
            )
        };
        assert!(timeline(input(0, 1_000, vec![gone])).lanes.is_empty());
    }

    #[test]
    fn messages_are_capped_at_the_newest_five_hundred() {
        assert_eq!(MESSAGES_MAX, 500);
        let count = MESSAGES_MAX + 2;
        let session = SessionHistory {
            // 0초부터 `MESSAGES_MAX + 1`초까지 하나씩입니다.
            messages: (0..count)
                .map(|index| {
                    message(
                        i64::try_from(index).expect("small"),
                        MessageKind::User,
                        Some(&format!("프롬프트 {index}")),
                    )
                })
                .collect(),
            ..history("s", vec![change(0, SessionState::Working)])
        };
        let lane = timeline(input(-1, 10_000, vec![session.clone()]))
            .lanes
            .remove(0);
        assert!(lane.messages_capped, "two were left out");
        assert_eq!(lane.messages.len(), MESSAGES_MAX);
        // 최근 것만 남고 차례는 그대로입니다(가장 이른 것이 앞).
        assert_eq!(lane.messages[0].text.as_deref(), Some("프롬프트 2"));
        assert_eq!(
            lane.messages
                .last()
                .and_then(|message| message.text.clone()),
            Some(format!("프롬프트 {}", count - 1))
        );
        // 창 밖의 것은 세지 않습니다. 창을 좁혀 창 안이 상한 이하이면 덜어내지 않습니다.
        let lane = timeline(input(3, 10_000, vec![session])).lanes.remove(0);
        assert!(!lane.messages_capped);
        assert_eq!(lane.messages.len(), MESSAGES_MAX - 2);
        assert_eq!(lane.messages[0].text.as_deref(), Some("프롬프트 4"));
    }

    #[test]
    fn the_json_has_the_title_and_messages_only_when_there_are_any() {
        // 한 줄의 응답 키들입니다(차례대로).
        fn keys(json: &serde_json::Value) -> Vec<&str> {
            json.as_object()
                .expect("an object")
                .keys()
                .map(String::as_str)
                .collect()
        }
        // 메시지가 없는 줄에는 `messages`·`messages_capped`가 없습니다.
        let quiet = serde_json::to_value(timeline(input(
            0,
            100,
            vec![history("q", vec![change(0, SessionState::Working)])],
        )))
        .expect("serializable");
        assert_eq!(
            keys(&quiet["lanes"][0]),
            [
                "session_id",
                "id8",
                "host",
                "project",
                "name",
                "title",
                "segments"
            ]
        );
        assert_eq!(quiet["lanes"][0]["title"], "q");

        // 제목은 이름 → 프롬프트 첫 줄 → 프로젝트 차례이고, 메시지는 종류·시각·글입니다.
        let session = SessionHistory {
            messages: vec![
                message(10, MessageKind::User, Some("  프롬프트\n  둘째 줄  ")),
                message(20, MessageKind::Assistant, None),
                message(30, MessageKind::Notice, Some("제목 — 내용")),
                message(40, MessageKind::User, None),
            ],
            ..titled("p", None, Some("  \n프롬프트 첫 줄\n둘째 줄"))
        };
        let json =
            serde_json::to_value(timeline(input(0, 100, vec![session]))).expect("serializable");
        let lane = &json["lanes"][0];
        assert_eq!(lane["name"], serde_json::Value::Null);
        assert_eq!(lane["title"], "프롬프트 첫 줄");
        // 글은 저장된 그대로입니다(가림 처리는 이미 끝난 글). 다듬는 일은 그리는 쪽이 합니다.
        assert_eq!(
            lane["messages"],
            serde_json::json!([
                {"at": at(T0 + 10).to_string(), "kind": "user", "text": "  프롬프트\n  둘째 줄  "},
                {"at": at(T0 + 20).to_string(), "kind": "assistant"},
                {"at": at(T0 + 30).to_string(), "kind": "notice", "text": "제목 — 내용"},
                {"at": at(T0 + 40).to_string(), "kind": "user"},
            ])
        );
        assert!(lane.get("messages_capped").is_none());

        // 상한을 넘으면 최근 것만 남고 `messages_capped: true`가 있습니다.
        let many = SessionHistory {
            messages: (0..=MESSAGES_MAX)
                .map(|index| {
                    message(
                        i64::try_from(index).expect("small"),
                        MessageKind::Assistant,
                        None,
                    )
                })
                .collect(),
            ..history("m", vec![change(0, SessionState::Working)])
        };
        let json =
            serde_json::to_value(timeline(input(-1, 10_000, vec![many]))).expect("serializable");
        let lane = &json["lanes"][0];
        assert_eq!(
            lane["messages"].as_array().expect("messages").len(),
            MESSAGES_MAX
        );
        assert_eq!(lane["messages_capped"], true);
    }

    #[test]
    fn headless_children_fold_under_parent_and_headless_all_restores_flat_lanes() {
        let parent = history("parent", vec![change(0, SessionState::Working)]);
        let mk_child = |id: &str, start: i64, end_at: Option<i64>, pid: Option<&str>| {
            let mut tr = vec![change(start, SessionState::Working)];
            if let Some(e) = end_at {
                tr.push(change(e, SessionState::Ended));
            }
            SessionHistory {
                kind: SessionKind::Headless,
                parent_session_id: pid.map(|p| format!("{p}-0123-4567")),
                ..history(id, tr)
            }
        };
        let sessions = vec![
            parent,
            mk_child("c1", 10, None, Some("parent")),
            mk_child("c2", 20, Some(40), Some("parent")),
            mk_child("c3", 30, Some(50), Some("parent")),
            mk_child("g1", 35, None, Some("c1")),
            mk_child("bg1", 15, Some(45), None),
            mk_child("bg2", 55, None, None),
        ];

        // 기본 접기: 조상 없는 임시 실행 제 줄 2개 + 부모 1줄(children 4개). 줄은
        // 최근 작업 순서대로 bg2(55초부터 작업 중) → parent(0초부터 작업 중) →
        // bg1(45초에 끝남)입니다.
        let folded = timeline(input(0, 100, sessions.clone()));
        assert_eq!(folded.lanes.len(), 3);
        let ids: Vec<&str> = folded
            .lanes
            .iter()
            .map(|lane| lane.session_id.as_str())
            .collect();
        assert_eq!(ids, ["bg2-0123-4567", "parent-0123-4567", "bg1-0123-4567"]);
        let child_ids: Vec<&str> = folded.lanes[1]
            .children
            .iter()
            .map(|c| c.session_id.as_str())
            .collect();
        // 접힌 자식도 정렬된 차례를 그대로 이어받습니다(최근 작업 순서).
        assert_eq!(
            child_ids,
            [
                "g1-0123-4567",
                "c1-0123-4567",
                "c3-0123-4567",
                "c2-0123-4567",
            ]
        );

        // `headless_all = true`: 7줄 모두 평평하게, children 없음.
        let flat = timeline(TimelineInput {
            headless_all: true,
            ..input(0, 100, sessions)
        });
        assert_eq!(flat.lanes.len(), 7);
        assert!(flat.lanes.iter().all(|l| l.children.is_empty()));
    }
}
