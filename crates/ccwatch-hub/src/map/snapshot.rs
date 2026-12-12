//! 시점의 구조 (`snapshot(at)`): 기기 → 프로젝트 → 세션 (docs/tasks/m6.md §1.3).
//!
//! 두 길이가 있고 둘 다 [`assemble`] 한 곳에서 묶습니다. 어느 세션을 넣을지도
//! 두 모드가 같은 함수([`hidden`])로 정합니다.
//!
//! - [`live`]: `at`이 없거나 지금이면 `/api/v1/sessions`·`/api/v1/hosts`의 행에서
//!   그대로 옮깁니다. 상태를 다시 계산하지 않으므로 목록과 값이 어긋날 수 없습니다.
//!   `pending_action`은 여기에만 있습니다.
//! - [`past`]: `at`이 과거이면 세션마다 `at` 또는 그 전의 마지막 전이, 기기마다
//!   마지막 접속 전이로 만듭니다. `idle`·`unknown`은 전이를 보기로 옮겨
//!   [`DisplayState::derive`]에 넘겨 목록과 **같은 함수**로 정합니다. `working`인
//!   세션의 도구는 그때까지 마지막으로 부른 도구입니다([`past_tool`]).
//!
//! 포함 규칙은 두 모드가 같습니다. `ended`는 빼고, `dead`는 기준 시각(지금의 구조는
//! 지금, 과거 시점은 `at`)으로부터 [`DEAD_WINDOW`] 안에 죽은 것만 넣습니다. 죽은
//! 시각은 세션의 `state_since`입니다. 목록은 오래된 죽은 세션까지 모두 보이므로
//! 지금의 구조가 목록보다 적게 나올 수 있지만, 보이는 세션의 값은 목록과 같습니다.
//!
//! 정렬은 기기 이름순, 프로젝트는 그 안의 가장 급한 세션 순([`DisplayState::sort_rank`]),
//! 세션은 `sort_rank` 다음 `state_since` 오래된 순입니다.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::state::DisplayState;
use ccwatch_core::state::SessionState;
use ccwatch_core::state::SessionView;
use serde::Serialize;
use serde_json::Value;
use time::Duration;

use super::id8;
use super::session_title;
use crate::links::MatchedBy;
use crate::store::SessionKind;

/// 죽은 세션을 기본 구조에 넣는 기간입니다. 기준 시각(지금의 구조는 지금, 과거
/// 시점은 `at`)으로부터 이 안에 죽은 것만 넣습니다(`?all=1`이면 모두). 두 모드가
/// 같은 [`hidden`]으로 정합니다.
pub const DEAD_WINDOW: Duration = Duration::hours(24);

/// 구조 맵에 메시지 경로(엣지)로 포함할 링크의 기간입니다(기준 시각 `at` 전 24시간).
pub const LINK_WINDOW: Duration = Duration::hours(24);

/// 시점 `at`의 구조입니다. `GET /api/v1/map`의 응답 본문입니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Snapshot {
    /// 보는 시각입니다. `live`이면 `server_time`과 같습니다.
    pub at: Timestamp,
    /// 응답을 만든 허브 시각입니다.
    pub server_time: Timestamp,
    /// 기록 시작 시각입니다. 남아 있는 전이 가운데 가장 이른 시각입니다. 전이가
    /// 하나도 없으면 `None`입니다.
    pub recorded_since: Option<Timestamp>,
    /// 지금의 모습이면 참입니다. `pending_action`은 이때만 채워집니다.
    pub live: bool,
    /// 기기 이름순입니다.
    pub hosts: Vec<HostGroup>,
    /// 기준 시각 `at` 전 24시간의 세션 사이 메시지 경로입니다(M9 3단계 B).
    /// `links=0`이거나 경로가 없으면 비어 있고 응답 JSON에서 생략합니다.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub edges: Vec<MapEdge>,
    /// 맵에 없는 보낸 쪽(외부 노드·화면 밖 세션)의 이름 목록입니다(오름차순, 중복 없음).
    /// 외부에서 온 경로가 없으면 비어 있고 응답 JSON에서 생략합니다.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub external_senders: Vec<String>,
}

/// 구조 맵 엣지의 한쪽 끝점입니다(M9 3단계 B).
///
/// 결정적 정렬을 위해 `Ord`를 구현합니다(`Session` → `Background` → `External`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EdgeEndpoint {
    /// 구조 맵에 그려진 세션 카드입니다(접힌 하위 실행은 부모 카드에 붙습니다).
    Session {
        /// 세션 id입니다.
        session_id: String,
    },
    /// 해당 기기의 "백그라운드 실행" 카드입니다.
    Background {
        /// 기기 이름입니다.
        host: String,
    },
    /// 구조 맵에 없는 보낸 쪽을 묶는 글로벌 "외부" 상자입니다.
    External,
}

/// 구조 맵에서 두 끝점 사이에 묶인 세션 사이 메시지 경로입니다(M9 3단계 B).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MapEdge {
    /// 보낸 쪽 끝점입니다.
    pub from: EdgeEndpoint,
    /// 받은 쪽 끝점입니다.
    pub to: EdgeEndpoint,
    /// 툴팁에 적는 보낸 쪽 이름입니다(프롬프트 본문을 쓰지 않음).
    pub from_label: String,
    /// 툴팁에 적는 받은 쪽 이름입니다(프롬프트 본문을 쓰지 않음).
    pub to_label: String,
    /// 기간 안에 이 방향으로 오간 메시지 건수입니다.
    pub count: usize,
    /// 가장 마지막 메시지의 시각입니다(UTC).
    pub last_ts: Timestamp,
    /// 묶인 링크 가운데 신뢰도가 가장 높은 매칭 규칙입니다.
    /// `None`이면 점선으로 그립니다.
    pub best_matched_by: MatchedBy,
}

/// 구조 맵 엣지 계산에 넘기는 링크 한 건의 재료입니다(DB 행에서 필요한 필드만 옮김).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapLink {
    /// 받은 메시지의 시각입니다.
    pub ts: Timestamp,
    /// 받는 세션 id입니다.
    pub receiver_session: String,
    /// 보낸 세션 id입니다(외부 노드면 `None`).
    pub sender_session: Option<String>,
    /// 보낸 쪽 표시 이름표입니다.
    pub sender_label: String,
    /// 매칭 규칙입니다.
    pub matched_by: MatchedBy,
}

/// 부모 카드나 기기의 백그라운드 묶음으로 접힌 하위 실행의 요약입니다(M9 3단계).
///
/// 구조 맵은 프롬프트 본문을 내보내지 않으므로 `titles`는 이름 → `프로젝트 · id8` →
/// `id8` 차례로만 정합니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FoldedChildren {
    /// 이 시점의 구조에 포함된 하위 실행의 수입니다.
    pub total: usize,
    /// 그중 살아 있는(`ended`·`dead`가 아닌) 하위 실행의 수입니다.
    pub live: usize,
    /// 하위 실행의 제목입니다(급한 상태 → 시작 시각 → 세션 id 순).
    pub titles: Vec<String>,
}

/// 기기 하나와 그 안의 프로젝트들입니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostGroup {
    /// 기기 이름입니다.
    pub host: String,
    /// `at`에서의 접속 상태입니다.
    pub status: HostStatus,
    /// 그 안의 가장 급한 세션 순입니다.
    pub projects: Vec<ProjectGroup>,
    /// 이 기기에서 부모를 찾지 못했거나 부모가 구조에 없는 임시 실행의 요약입니다
    /// (M9 3단계). `headless=all`이거나 그런 세션이 없으면 `None`입니다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<FoldedChildren>,
}

/// 기기의 접속 상태입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostStatus {
    /// 하트비트가 이어지고 있습니다.
    Online,
    /// 하트비트가 끊겼거나 아직 한 번도 온 적이 없습니다.
    Offline,
}

impl HostStatus {
    /// JSON 키워드와 같은 상태 이름입니다.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Offline => "offline",
        }
    }
}

/// 프로젝트 하나와 그 안의 세션들입니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectGroup {
    /// 세션 행의 `project`입니다(`~/working/<도메인>/<프로젝트>`). 목록 화면의
    /// 프로젝트 필터와 같은 값입니다. 뽑지 못한 세션은 `None`입니다.
    pub project: Option<String>,
    /// 프로젝트를 대표하는 작업 디렉터리입니다. 그 안 세션의 `cwd` 가운데 가장
    /// 짧은 것(보통 프로젝트의 뿌리)입니다. 아는 것이 없으면 `None`입니다.
    pub cwd: Option<String>,
    /// `sort_rank` 다음 `state_since` 오래된 순입니다.
    pub sessions: Vec<SessionCard>,
}

/// 구조에 놓인 세션 하나입니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionCard {
    /// 세션 id입니다.
    pub session_id: String,
    /// 세션 id의 앞 8자입니다.
    pub id8: String,
    /// 세션 이름입니다. 없으면 `None`입니다.
    pub name: Option<String>,
    /// 화면 상태입니다.
    pub display_state: DisplayState,
    /// 지금 상태에 들어간 시각입니다.
    pub state_since: Timestamp,
    /// 마지막 도구 이름입니다. 과거 시점에서는 `working` 구간에만 있습니다.
    pub tool: Option<String>,
    /// 진행 중인 원격 조작(`{"action_id","kind","status"}`)입니다. 지금의 구조에만
    /// 있고 없으면 `null`입니다.
    pub pending_action: Option<Value>,
    /// 이 카드 아래로 접힌 하위 실행의 요약입니다(M9 3단계). `headless=all`이거나
    /// 접힌 자식이 없으면 `None`입니다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folded_children: Option<FoldedChildren>,
}

/// 과거 시점을 만드는 세션의 재료입니다: 현재 세션 행(이름·프로젝트·기기는
/// 현재 것을 씁니다. 이름 변경 이력은 두지 않습니다)과 `at` 또는 그 전의 마지막
/// 전이(`state`·`since`·`tool`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastSession {
    /// 세션 id입니다.
    pub session_id: String,
    /// 세션이 도는 기기의 id입니다.
    pub host_id: i64,
    /// 기기 이름입니다.
    pub host: String,
    /// 현재 세션 행의 `project`입니다.
    pub project: Option<String>,
    /// 현재 세션 행의 `cwd`입니다.
    pub cwd: String,
    /// 현재 세션 행의 이름입니다.
    pub name: Option<String>,
    /// 현재 세션 행의 종류입니다(M9 3단계).
    pub kind: SessionKind,
    /// 현재 세션 행의 부모 세션 id입니다(M9 3단계).
    pub parent_session_id: Option<String>,
    /// `at`에서의 상태입니다.
    pub state: SessionState,
    /// 그 상태에 들어간 시각입니다(전이의 `at`).
    pub since: Timestamp,
    /// 전이 행의 도구입니다. `working`으로 바뀐 행에만 있습니다.
    pub tool: Option<String>,
    /// `at` 또는 그 전에 마지막으로 부른 도구입니다(`PreToolUse`의 `tool_name`).
    /// 읽는 쪽이 `working`인 세션에만 채웁니다. 다른 상태는
    /// [`past_tool`]이 보지 않습니다.
    pub called: Option<String>,
}

/// 과거 시점 `at`에서 세션에 보일 도구입니다.
///
/// `working`일 때만 도구를 보입니다. 그때는 `at` 또는 그 전에 마지막으로 부른
/// 도구(`called`)가 우선이고, 부른 적이 없으면 상태로 바뀐 순간의 도구(`transition`,
/// 전이 행)입니다. 작업 중인 채로 도구가 바뀌는 일은 상태를 바꾸지 않아 전이를 남기지
/// 않으므로, 전이 행만으로는 그 뒤에 무엇을 했는지 알 수 없습니다. 지금의 구조는
/// 이 규칙을 쓰지 않고 목록의 행(`last_tool`)을 그대로 옮깁니다.
pub(crate) fn past_tool(
    state: SessionState,
    called: Option<String>,
    transition: Option<String>,
) -> Option<String> {
    if state != SessionState::Working {
        return None;
    }
    called.or(transition)
}

/// 전이 하나를 보기로 옮겨 `at`에서의 화면 상태를 정합니다.
///
/// 목록과 같은 [`DisplayState::derive`]에 넘기므로 `idle`·`unknown` 규칙이 화면마다
/// 어긋나지 않습니다. 판정은 `state`와 `state_since`만으로 합니다(`online`은 그때
/// 기기가 하트비트를 주고받고 있었는지입니다). 과거 시점의 구조([`past`])와 활동
/// 데이터([`crate::activity`])가 같은 함수를 씁니다.
pub(crate) fn shown_state(
    state: SessionState,
    since: Timestamp,
    online: bool,
    at: Timestamp,
    idle_after: Duration,
) -> DisplayState {
    let mut view = SessionView::new("");
    view.state = state;
    view.state_since = since;
    DisplayState::derive(&view, online, at, idle_after)
}

/// 과거 시점을 만드는 기기의 재료입니다. `at` 또는 그 전에 접속 상태가 바뀐 적이
/// 있는 기기입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastHost {
    /// 기기의 id입니다.
    pub host_id: i64,
    /// 기기 이름입니다.
    pub host: String,
    /// `at`에서 하트비트가 이어지고 있었는지입니다.
    pub online: bool,
}

/// 구조에 놓을 기기입니다. 접속 상태와 세션 목록을 함께 들고 있습니다.
struct Place {
    host_id: i64,
    host: String,
    online: bool,
}

/// 구조에 놓을 세션 하나입니다. 두 길이가 같은 모양으로 만들어 [`assemble`]에
/// 넘깁니다.
struct Placed {
    host_id: i64,
    host: String,
    project: Option<String>,
    cwd: String,
    session_id: String,
    name: Option<String>,
    kind: SessionKind,
    parent_session_id: Option<String>,
    display: DisplayState,
    state_since: Timestamp,
    tool: Option<String>,
    pending_action: Option<Value>,
    folded_children: Option<FoldedChildren>,
}

impl Placed {
    /// 응답에 실는 카드입니다.
    fn card(&self) -> SessionCard {
        SessionCard {
            session_id: self.session_id.clone(),
            id8: id8(&self.session_id),
            name: self.name.clone(),
            display_state: self.display,
            state_since: self.state_since,
            tool: self.tool.clone(),
            pending_action: self.pending_action.clone(),
            folded_children: self.folded_children.clone(),
        }
    }
}

/// 지금의 구조입니다(기본: 임시 실행을 부모 카드·백그라운드 카드로 접음).
///
/// `session_rows`는 `GET /api/v1/sessions`의 행(끝난 세션까지 모두 든 것),
/// `host_rows`는 `GET /api/v1/hosts`의 행입니다. 읽는 쪽([`crate::store::map`])이
/// 같은 잠금 안에서 둘을 읽습니다. 필드가 어긋난 행은 추측하여 그리지 않고
/// 건너뜁니다.
///
/// 보이는 세션의 상태·시각·도구는 행 그대로입니다. 상태를 다시 계산하지 않으므로
/// 목록과 값이 어긋날 수 없습니다. 뺄 세션은 과거 시점([`past`])과 같은 [`hidden`]이
/// 정합니다. 목록은 죽은 세션을 오래된 것까지 모두 보이므로 `all`이 아니면 구조가
/// 목록보다 적게 나옵니다(24시간 넘게 죽은 세션은 뺍니다).
pub fn live(
    session_rows: &[Value],
    host_rows: &[Value],
    now: Timestamp,
    recorded_since: Option<Timestamp>,
    all: bool,
) -> Snapshot {
    live_with(session_rows, host_rows, now, recorded_since, all, false)
}

/// 지금의 구조입니다(`headless_all`이 참이면 임시 실행을 접지 않고 모두 카드로 둡니다).
pub fn live_with(
    session_rows: &[Value],
    host_rows: &[Value],
    now: Timestamp,
    recorded_since: Option<Timestamp>,
    all: bool,
    headless_all: bool,
) -> Snapshot {
    live_with_links(
        session_rows,
        host_rows,
        now,
        recorded_since,
        all,
        headless_all,
        &[],
    )
}

/// 지금의 구조에 최근 24시간의 메시지 경로(`links`)를 붙여 만듭니다(M9 3단계 B).
pub fn live_with_links(
    session_rows: &[Value],
    host_rows: &[Value],
    now: Timestamp,
    recorded_since: Option<Timestamp>,
    all: bool,
    headless_all: bool,
    links: &[MapLink],
) -> Snapshot {
    let hosts = host_rows.iter().filter_map(place_from_row).collect();
    let parsed: Vec<Placed> = session_rows.iter().filter_map(placed_from_row).collect();
    let all_parents = parent_lookup(&parsed);
    let visible: Vec<Placed> = parsed
        .into_iter()
        // 기준 시각은 지금입니다. 과거 시점과 같은 함수로 거릅니다.
        .filter(|session| !hidden(all, session.display, session.state_since, now))
        .collect();
    let (sessions, backgrounds, anchors) = fold_placed(visible, &all_parents, headless_all);
    let (edges, external_senders) = build_edges(now, links, &anchors, &all_parents, headless_all);
    Snapshot {
        at: now,
        server_time: now,
        recorded_since,
        live: true,
        hosts: assemble(hosts, sessions, backgrounds),
        edges,
        external_senders,
    }
}

/// 과거 시점 `at`의 구조입니다(기본: 임시 실행을 부모 카드·백그라운드 카드로 접음).
///
/// 포함 규칙은 지금의 구조([`live`])와 같은 [`hidden`]입니다. `ended`는 뺍니다.
/// `dead`는 `at` 기준 [`DEAD_WINDOW`] 안에 죽은 것만 넣습니다. `all`이면 모두
/// 넣습니다. `at` 이전에 전이가 하나도 없는 세션은 이 함수에 들어오지 않습니다
/// (그 시점에 없던 것입니다). 기기도 같습니다. 다만 세션의 기기에 접속 전이가
/// 없으면(기록이 시작되기 전의 일) 끊긴 기기로라도 구조에 놓습니다. 세션만 떠
/// 있을 수는 없기 때문입니다.
///
/// 도구는 [`past_tool`]로 정합니다. `working`인 세션만 `at` 또는 그 전에 마지막으로
/// 부른 도구를 보입니다.
pub fn past(
    at: Timestamp,
    server_time: Timestamp,
    recorded_since: Option<Timestamp>,
    all: bool,
    idle_after: Duration,
    hosts: Vec<PastHost>,
    sessions: Vec<PastSession>,
) -> Snapshot {
    past_with(
        at,
        server_time,
        recorded_since,
        all,
        false,
        idle_after,
        hosts,
        sessions,
    )
}

/// 과거 시점 `at`의 구조입니다(`headless_all`이 참이면 임시 실행을 접지 않고 모두 카드로 둡니다).
#[allow(clippy::too_many_arguments)]
pub fn past_with(
    at: Timestamp,
    server_time: Timestamp,
    recorded_since: Option<Timestamp>,
    all: bool,
    headless_all: bool,
    idle_after: Duration,
    hosts: Vec<PastHost>,
    sessions: Vec<PastSession>,
) -> Snapshot {
    past_with_links(
        at,
        server_time,
        recorded_since,
        all,
        headless_all,
        idle_after,
        hosts,
        sessions,
        &[],
    )
}

/// 과거 시점 `at`의 구조에 `at` 전 24시간의 메시지 경로(`links`)를 붙여 만듭니다(M9 3단계 B).
#[allow(clippy::too_many_arguments)]
pub fn past_with_links(
    at: Timestamp,
    server_time: Timestamp,
    recorded_since: Option<Timestamp>,
    all: bool,
    headless_all: bool,
    idle_after: Duration,
    hosts: Vec<PastHost>,
    sessions: Vec<PastSession>,
    links: &[MapLink],
) -> Snapshot {
    let all_parents: HashMap<String, ParentEntry> = sessions
        .iter()
        .map(|s| {
            (
                s.session_id.clone(),
                ParentEntry {
                    host_id: s.host_id,
                    kind: s.kind,
                    parent_session_id: s.parent_session_id.clone(),
                },
            )
        })
        .collect();
    let visible: Vec<Placed> = sessions
        .into_iter()
        .filter_map(|session| {
            let PastSession {
                session_id,
                host_id,
                host,
                project,
                cwd,
                name,
                kind,
                parent_session_id,
                state,
                since,
                tool,
                called,
            } = session;
            let online = hosts
                .iter()
                .find(|host| host.host_id == host_id)
                .is_some_and(|host| host.online);
            // 전이를 보기로 옮겨 목록과 같은 함수로 정합니다. 판정은 `state`와
            // `state_since`만으로 합니다.
            let display = shown_state(state, since, online, at, idle_after);
            if hidden(all, display, since, at) {
                return None;
            }
            Some(Placed {
                display,
                tool: past_tool(state, called, tool),
                pending_action: None,
                folded_children: None,
                host_id,
                host,
                project,
                cwd,
                session_id,
                name,
                kind,
                parent_session_id,
                state_since: since,
            })
        })
        .collect();
    let (sessions, backgrounds, anchors) = fold_placed(visible, &all_parents, headless_all);
    let (edges, external_senders) = build_edges(at, links, &anchors, &all_parents, headless_all);
    let hosts = hosts
        .into_iter()
        .map(|host| Place {
            host_id: host.host_id,
            host: host.host,
            online: host.online,
        })
        .collect();
    Snapshot {
        at,
        server_time,
        recorded_since,
        live: false,
        hosts: assemble(hosts, sessions, backgrounds),
        edges,
        external_senders,
    }
}

/// 부모 사슬 탐색에 쓰는 최소 세션 정보입니다.
struct ParentEntry {
    host_id: i64,
    kind: SessionKind,
    parent_session_id: Option<String>,
}

/// 세션 id가 맵의 어느 카드(세션 카드 또는 백그라운드 카드)에 붙는지입니다.
#[derive(Debug, Clone)]
struct CardAnchor {
    endpoint: EdgeEndpoint,
    label: String,
    host_id: i64,
    is_interactive_card: bool,
}

/// 전체 후보에서 `(세션 id → 기기·종류·부모)` 표를 만듭니다.
/// 숨겨진 중간 임시 실행을 거쳐서도 보이는 대화형 조상을 찾을 수 있게 씁니다.
fn parent_lookup(sessions: &[Placed]) -> HashMap<String, ParentEntry> {
    sessions
        .iter()
        .map(|s| {
            (
                s.session_id.clone(),
                ParentEntry {
                    host_id: s.host_id,
                    kind: s.kind,
                    parent_session_id: s.parent_session_id.clone(),
                },
            )
        })
        .collect()
}

/// 구조 맵에서 세션 카드·임시 실행의 제목입니다. 구조 맵은 프롬프트 본문을 내보내지
/// 않으므로 이름 → `프로젝트 · id8` → `id8` 차례로만 정합니다.
fn child_title(session: &Placed) -> String {
    session_title(
        session.name.as_deref(),
        None,
        session.project.as_deref(),
        &id8(&session.session_id),
    )
}

/// 화면 상태가 살아 있는(`ended`·`dead`가 아닌) 상태인지입니다.
const fn is_live_display(display: DisplayState) -> bool {
    !matches!(display, DisplayState::Ended | DisplayState::Dead)
}

/// 임시 실행들을 요약([`FoldedChildren`])으로 접습니다. 급한 상태 → 시작 시각 →
/// 세션 id 순으로 정렬해 결정적입니다.
fn summarize_folded(mut list: Vec<Placed>) -> FoldedChildren {
    list.sort_by(|a, b| {
        a.display
            .sort_rank()
            .cmp(&b.display.sort_rank())
            .then(a.state_since.cmp(&b.state_since))
            .then(a.session_id.cmp(&b.session_id))
    });
    let total = list.len();
    let live = list.iter().filter(|s| is_live_display(s.display)).count();
    let titles = list.iter().map(child_title).collect();
    FoldedChildren {
        total,
        live,
        titles,
    }
}

/// 기기별 백그라운드 묶음입니다(기기 id → (기기 이름, 요약)).
type Backgrounds = BTreeMap<i64, (String, FoldedChildren)>;

/// [`fold_placed`]의 결과입니다: 카드로 남는 세션들, 기기별 백그라운드 묶음, 그리고 각
/// 세션이 맵의 어느 카드에 붙는지 표(`anchors`, 세션 id → 카드).
type Folded = (Vec<Placed>, Backgrounds, HashMap<String, CardAnchor>);

/// 구조에 보일 세션에서 임시 실행을 접고, 각 세션이 맵의 어느 카드에 붙는지 표(`anchors`)를
/// 함께 돌려줍니다(M9 3단계 A·B).
///
/// - `headless_all`이 참이면 아무것도 접지 않고 모든 보이는 세션이 자기 카드에 붙습니다.
/// - 거짓이면 대화형 세션만 카드로 남고, 임시 실행은 같은 기기에서 `parent_session_id`
///   사슬을 올라가 가장 가까운 보이는 대화형 조상의 `folded_children`으로 접히며 그 조상
///   카드에 붙습니다.
/// - 보이는 대화형 조상이 없으면 기기별 백그라운드 묶음(`(기기 이름, 요약)`)으로 모이며
///   그 기기의 백그라운드 카드에 붙습니다.
fn fold_placed(
    visible: Vec<Placed>,
    all_parents: &HashMap<String, ParentEntry>,
    headless_all: bool,
) -> Folded {
    if headless_all {
        let anchors = visible
            .iter()
            .map(|s| {
                (
                    s.session_id.clone(),
                    CardAnchor {
                        endpoint: EdgeEndpoint::Session {
                            session_id: s.session_id.clone(),
                        },
                        label: child_title(s),
                        host_id: s.host_id,
                        is_interactive_card: !s.kind.is_headless(),
                    },
                )
            })
            .collect();
        return (visible, BTreeMap::new(), anchors);
    }
    let interactive_by_id: HashMap<String, (i64, String)> = visible
        .iter()
        .filter(|s| !s.kind.is_headless())
        .map(|s| (s.session_id.clone(), (s.host_id, child_title(s))))
        .collect();

    let mut interactive: Vec<Placed> = Vec::new();
    let mut children_by_parent: HashMap<String, Vec<Placed>> = HashMap::new();
    let mut bg_by_host: BTreeMap<i64, (String, Vec<Placed>)> = BTreeMap::new();
    let mut anchors: HashMap<String, CardAnchor> = HashMap::new();

    for session in visible {
        if !session.kind.is_headless() {
            let label = child_title(&session);
            anchors.insert(
                session.session_id.clone(),
                CardAnchor {
                    endpoint: EdgeEndpoint::Session {
                        session_id: session.session_id.clone(),
                    },
                    label,
                    host_id: session.host_id,
                    is_interactive_card: true,
                },
            );
            interactive.push(session);
            continue;
        }
        // 같은 기기에서 가장 가까운 보이는 대화형 조상을 찾습니다.
        let mut ancestor: Option<(String, String)> = None;
        let mut seen: HashSet<&str> = HashSet::new();
        seen.insert(session.session_id.as_str());
        let mut cursor = session.parent_session_id.as_deref();
        while let Some(parent_id) = cursor {
            if !seen.insert(parent_id) {
                break;
            }
            if let Some((host_id, label)) = interactive_by_id.get(parent_id)
                && *host_id == session.host_id
            {
                ancestor = Some((parent_id.to_owned(), label.clone()));
                break;
            }
            cursor = all_parents
                .get(parent_id)
                .filter(|entry| entry.host_id == session.host_id)
                .and_then(|entry| entry.parent_session_id.as_deref());
        }
        if let Some((parent_id, parent_label)) = ancestor {
            anchors.insert(
                session.session_id.clone(),
                CardAnchor {
                    endpoint: EdgeEndpoint::Session {
                        session_id: parent_id.clone(),
                    },
                    label: parent_label,
                    host_id: session.host_id,
                    is_interactive_card: false,
                },
            );
            children_by_parent
                .entry(parent_id)
                .or_default()
                .push(session);
        } else {
            let host_name = session.host.clone();
            anchors.insert(
                session.session_id.clone(),
                CardAnchor {
                    endpoint: EdgeEndpoint::Background {
                        host: host_name.clone(),
                    },
                    label: format!("{host_name} 백그라운드 실행"),
                    host_id: session.host_id,
                    is_interactive_card: false,
                },
            );
            let entry = bg_by_host
                .entry(session.host_id)
                .or_insert_with(|| (host_name, Vec::new()));
            entry.1.push(session);
        }
    }

    for parent in &mut interactive {
        if let Some(kids) = children_by_parent.remove(&parent.session_id) {
            parent.folded_children = Some(summarize_folded(kids));
        }
    }

    let backgrounds = bg_by_host
        .into_iter()
        .map(|(host_id, (host_name, list))| (host_id, (host_name, summarize_folded(list))))
        .collect();
    (interactive, backgrounds, anchors)
}

/// 세션 id가 맵의 어느 카드에 붙는지 찾습니다.
///
/// 1. 보이는 세션 또는 접힌 하위 실행이면 `anchors`에서 바로 돌려줍니다.
/// 2. 기본 접기 모드(`!headless_all`)에서 숨겨진(예: 끝난) 하위 실행이 `all_parents`를
///    타고 같은 기기의 보이는 대화형 카드에 닿으면 그 부모 카드에 붙입니다.
fn resolve_card_anchor(
    session_id: &str,
    anchors: &HashMap<String, CardAnchor>,
    all_parents: &HashMap<String, ParentEntry>,
    headless_all: bool,
) -> Option<(EdgeEndpoint, String)> {
    if let Some(anchor) = anchors.get(session_id) {
        return Some((anchor.endpoint.clone(), anchor.label.clone()));
    }
    if headless_all {
        return None;
    }
    let start = all_parents.get(session_id)?;
    if !start.kind.is_headless() {
        return None;
    }
    let mut seen: HashSet<&str> = HashSet::new();
    seen.insert(session_id);
    let mut cursor = start.parent_session_id.as_deref();
    while let Some(parent_id) = cursor {
        if !seen.insert(parent_id) {
            break;
        }
        if let Some(anchor) = anchors.get(parent_id)
            && anchor.host_id == start.host_id
            && anchor.is_interactive_card
        {
            return Some((anchor.endpoint.clone(), anchor.label.clone()));
        }
        cursor = all_parents
            .get(parent_id)
            .filter(|entry| entry.host_id == start.host_id)
            .and_then(|entry| entry.parent_session_id.as_deref());
    }
    None
}

/// `at` 전 [`LINK_WINDOW`](24시간)의 링크들을 방향별 [`MapEdge`]로 집계합니다.
///
/// - 받는 쪽이 맵에 없으면(종료·필터 밖) 건너뜁니다.
/// - 보낸 쪽이 맵에 없거나 외부 노드(`None`)면 [`EdgeEndpoint::External`]로 묶습니다.
/// - 접힌 하위 실행은 부모 카드 또는 백그라운드 카드에 붙습니다.
/// - 같은 카드로 접힌 자기 자신 엣지(`from == to`)는 그리지 않습니다.
/// - `BTreeMap`·`BTreeSet`만 써서 순회 순서가 결정적입니다.
fn build_edges(
    at: Timestamp,
    links: &[MapLink],
    anchors: &HashMap<String, CardAnchor>,
    all_parents: &HashMap<String, ParentEntry>,
    headless_all: bool,
) -> (Vec<MapEdge>, Vec<String>) {
    if links.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let earliest = at.checked_sub(LINK_WINDOW);
    struct Agg {
        from_label: String,
        to_label: String,
        count: usize,
        last_ts: Timestamp,
        best_matched_by: MatchedBy,
        external_labels: BTreeSet<String>,
    }
    let mut by_pair: BTreeMap<(EdgeEndpoint, EdgeEndpoint), Agg> = BTreeMap::new();
    let mut all_external: BTreeSet<String> = BTreeSet::new();

    for link in links {
        if link.ts > at || earliest.is_some_and(|start| link.ts < start) {
            continue;
        }
        let Some((to_end, to_label)) =
            resolve_card_anchor(&link.receiver_session, anchors, all_parents, headless_all)
        else {
            continue;
        };
        let (from_end, from_label, ext_label) =
            match (link.sender_session.as_deref(), link.matched_by) {
                (Some(sender_id), matched) if matched != MatchedBy::None => {
                    if let Some((end, label)) =
                        resolve_card_anchor(sender_id, anchors, all_parents, headless_all)
                    {
                        (end, label, None)
                    } else {
                        let clean = clean_external_label(&link.sender_label);
                        (EdgeEndpoint::External, clean.clone(), Some(clean))
                    }
                }
                _ => {
                    let clean = clean_external_label(&link.sender_label);
                    (EdgeEndpoint::External, clean.clone(), Some(clean))
                }
            };
        if from_end == to_end {
            continue;
        }
        if let Some(name) = &ext_label {
            all_external.insert(name.clone());
        }
        let entry = by_pair.entry((from_end, to_end)).or_insert_with(|| Agg {
            from_label: from_label.clone(),
            to_label: to_label.clone(),
            count: 0,
            last_ts: link.ts,
            best_matched_by: link.matched_by,
            external_labels: BTreeSet::new(),
        });
        entry.count += 1;
        if link.ts > entry.last_ts {
            entry.last_ts = link.ts;
        }
        entry.best_matched_by = entry.best_matched_by.stronger(link.matched_by);
        if let Some(name) = ext_label {
            entry.external_labels.insert(name);
        }
    }

    let edges = by_pair
        .into_iter()
        .map(|((from, to), agg)| {
            let from_label = if from == EdgeEndpoint::External {
                if agg.external_labels.len() == 1 {
                    agg.external_labels
                        .into_iter()
                        .next()
                        .unwrap_or_else(|| "외부".to_owned())
                } else {
                    "외부".to_owned()
                }
            } else {
                agg.from_label
            };
            MapEdge {
                from,
                to,
                from_label,
                to_label: agg.to_label,
                count: agg.count,
                last_ts: agg.last_ts,
                best_matched_by: agg.best_matched_by,
            }
        })
        .collect();
    (edges, all_external.into_iter().collect())
}

fn clean_external_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "외부".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// 기본 구조에서 빼는 세션인지 알려 줍니다. 지금의 구조와 과거 시점이 이 함수
/// 하나로 거르므로 두 모드의 포함 규칙이 어긋날 수 없습니다.
///
/// `all`이면 모두 넣습니다. 아니면 `ended`는 빼고, `dead`는 기준 시각 `at`으로부터
/// [`DEAD_WINDOW`] 안에 죽은 것만 넣습니다. `since`는 세션의 `state_since`(죽은
/// 시각)이고, 정확히 24시간은 안입니다.
fn hidden(all: bool, display: DisplayState, since: Timestamp, at: Timestamp) -> bool {
    if all {
        return false;
    }
    match display {
        DisplayState::Ended => true,
        // `at - 24시간`을 구할 수 없으면(연도 0 근처) 비교할 기준이 없으니 넣습니다.
        DisplayState::Dead => at
            .checked_sub(DEAD_WINDOW)
            .is_some_and(|window_start| since < window_start),
        _ => false,
    }
}

/// 기기와 세션을 기기 → 프로젝트 → 세션으로 묶고 정렬합니다.
fn assemble(
    hosts: Vec<Place>,
    sessions: Vec<Placed>,
    mut backgrounds: BTreeMap<i64, (String, FoldedChildren)>,
) -> Vec<HostGroup> {
    // 기기 id로 정렬해 둔 뒤 세션을 이분 검색으로 붙입니다.
    let mut groups: Vec<(i64, String, bool, Vec<Placed>)> = hosts
        .into_iter()
        .map(|host| (host.host_id, host.host, host.online, Vec::new()))
        .collect();
    groups.sort_by_key(|group| group.0);
    for session in sessions {
        match groups.binary_search_by_key(&session.host_id, |group| group.0) {
            Ok(index) => groups[index].3.push(session),
            // 세션의 기기가 목록에 없습니다. 접속 전이가 없던 기기입니다.
            Err(index) => groups.insert(
                index,
                (session.host_id, session.host.clone(), false, vec![session]),
            ),
        }
    }
    // 백그라운드 임시 실행만 있는 기기가 목록에 없으면 끊긴 기기로라도 놓습니다.
    for (&host_id, (host_name, _)) in &backgrounds {
        if let Err(index) = groups.binary_search_by_key(&host_id, |group| group.0) {
            groups.insert(index, (host_id, host_name.clone(), false, Vec::new()));
        }
    }
    groups.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
    groups
        .into_iter()
        .map(|(host_id, host, online, sessions)| HostGroup {
            host,
            status: if online {
                HostStatus::Online
            } else {
                HostStatus::Offline
            },
            projects: projects(sessions),
            background: backgrounds.remove(&host_id).map(|(_, folded)| folded),
        })
        .collect()
}

/// 한 기기의 세션들을 프로젝트로 묶습니다. 세션은 `sort_rank` 다음 `state_since`
/// 오래된 순, 프로젝트는 그 안의 가장 급한 세션 순입니다.
fn projects(sessions: Vec<Placed>) -> Vec<ProjectGroup> {
    let mut sessions = sessions;
    sessions.sort_by(|a, b| {
        a.display
            .sort_rank()
            .cmp(&b.display.sort_rank())
            .then(a.state_since.cmp(&b.state_since))
            .then(a.session_id.cmp(&b.session_id))
    });
    let mut names: Vec<Option<String>> = Vec::new();
    for session in &sessions {
        if !names.contains(&session.project) {
            names.push(session.project.clone());
        }
    }
    // 프로젝트가 없는(`None`) 세션들은 이름순에서 맨 뒤로 가되, 급한 순위가 앞서면
    // 앞에 옵니다.
    names.sort_by_key(|project| {
        let urgent = sessions
            .iter()
            .filter(|session| session.project == *project)
            .map(|session| session.display.sort_rank())
            .min()
            .unwrap_or(u8::MAX);
        (
            urgent,
            project.is_none(),
            project.clone().unwrap_or_default(),
        )
    });
    names
        .into_iter()
        .map(|project| {
            let members: Vec<&Placed> = sessions
                .iter()
                .filter(|session| session.project == project)
                .collect();
            // 보통 프로젝트의 뿌리가 가장 짧은 경로입니다.
            let cwd = members
                .iter()
                .filter_map(|session| (!session.cwd.is_empty()).then_some(session.cwd.as_str()))
                .min_by_key(|cwd| (cwd.chars().count(), *cwd));
            ProjectGroup {
                project,
                cwd: cwd.map(str::to_owned),
                sessions: members.iter().map(|session| session.card()).collect(),
            }
        })
        .collect()
}

/// 목록의 행에서 구조에 놓을 세션을 만듭니다.
fn placed_from_row(row: &Value) -> Option<Placed> {
    Some(Placed {
        host_id: row["host_id"].as_i64()?,
        host: row["host"].as_str()?.to_owned(),
        project: row["project"].as_str().map(str::to_owned),
        cwd: row["cwd"].as_str().unwrap_or_default().to_owned(),
        session_id: row["session_id"].as_str()?.to_owned(),
        name: row["name"].as_str().map(str::to_owned),
        kind: SessionKind::from_str_opt(row["kind"].as_str()),
        parent_session_id: row["parent_session_id"].as_str().map(str::to_owned),
        display: display_state(row["display_state"].as_str()?)?,
        state_since: Timestamp::parse(row["state_since"].as_str()?).ok()?,
        tool: row["last_tool"].as_str().map(str::to_owned),
        pending_action: row
            .get("pending_action")
            .filter(|value| value.is_object())
            .cloned(),
        folded_children: None,
    })
}

/// 기기 목록의 행에서 구조에 놓을 기기를 만듭니다.
fn place_from_row(row: &Value) -> Option<Place> {
    Some(Place {
        host_id: row["host_id"].as_i64()?,
        host: row["name"].as_str()?.to_owned(),
        online: row["status"].as_str()? == "online",
    })
}

/// 화면 상태의 이름을 되읽습니다.
fn display_state(name: &str) -> Option<DisplayState> {
    match name {
        "starting" => Some(DisplayState::Starting),
        "working" => Some(DisplayState::Working),
        "needs_approval" => Some(DisplayState::NeedsApproval),
        "waiting_input" => Some(DisplayState::WaitingInput),
        "idle" => Some(DisplayState::Idle),
        "errored" => Some(DisplayState::Errored),
        "ended" => Some(DisplayState::Ended),
        "dead" => Some(DisplayState::Dead),
        "unknown" => Some(DisplayState::Unknown),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 기준 시각(초)입니다. 시각은 모두 `T0 + n초`입니다.
    const T0: i64 = 1_700_000_000;
    /// 입력 대기가 30분이면 `idle`입니다(설정의 기본값).
    const IDLE: Duration = Duration::minutes(30);

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid")
    }

    fn past_session(session: &str, host_id: i64, state: SessionState, since: i64) -> PastSession {
        PastSession {
            session_id: format!("{session}-0123-4567"),
            host_id,
            host: if host_id == 1 { "mac-b" } else { "mac-c" }.to_owned(),
            project: Some("~/working/a/b".to_owned()),
            cwd: "/Users/alice/working/a/b".to_owned(),
            name: Some(session.to_owned()),
            kind: SessionKind::Interactive,
            parent_session_id: None,
            state,
            since: at(T0 + since),
            tool: None,
            called: None,
        }
    }

    fn past_host(host_id: i64, online: bool) -> PastHost {
        PastHost {
            host_id,
            host: if host_id == 1 { "mac-b" } else { "mac-c" }.to_owned(),
            online,
        }
    }

    /// `at`(=`T0`)에서 봅니다. `mac-b`가 연결돼 있습니다. 세션은 모두 그 기기의
    /// 것이라 결과의 첫 기기가 곧 세션의 기기입니다.
    fn past(sessions: Vec<PastSession>) -> Snapshot {
        past_at(0, false, vec![past_host(1, true)], sessions)
    }

    fn past_at(
        at_secs: i64,
        all: bool,
        hosts: Vec<PastHost>,
        sessions: Vec<PastSession>,
    ) -> Snapshot {
        super::past(
            at(T0 + at_secs),
            at(T0 + 3_600),
            Some(at(T0 - 86_400)),
            all,
            IDLE,
            hosts,
            sessions,
        )
    }

    /// 기기 이름으로 기기 id를 정합니다(`mac-b` 1, `mac-c` 2, 그 밖 3).
    fn host_id(host: &str) -> i64 {
        match host {
            "mac-b" => 1,
            "mac-c" => 2,
            _ => 3,
        }
    }

    /// 목록의 행 하나입니다(`GET /api/v1/sessions`의 모양).
    fn row(session: &str, host: &str, state: &str, since: i64, project: &str, cwd: &str) -> Value {
        json!({
            "session_id": format!("{session}-0123-4567"),
            "host_id": host_id(host),
            "host": host,
            "project": project,
            "display_state": state,
            "state": "waiting_input",
            "name": session,
            "cwd": cwd,
            "last_tool": "Bash",
            "state_since": at(T0 + since).to_string(),
            "pending_action": null,
            "ended_at": null,
        })
    }

    fn host_row(host: &str, status: &str) -> Value {
        json!({"host_id": host_id(host), "name": host, "status": status})
    }

    /// 세션의 (이름, 화면 상태, `state_since`, 도구)입니다.
    type SessionFacts = (String, DisplayState, Timestamp, Option<String>);

    /// 기기의 (이름, 접속 상태, 세션들)입니다.
    type HostFacts = (String, &'static str, Vec<SessionFacts>);

    #[test]
    fn live_keeps_the_values_of_the_list_rows() {
        let rows = vec![
            row(
                "w",
                "mac-b",
                "working",
                -10,
                "~/working/a/b",
                "/Users/alice/working/a/b/src",
            ),
            row(
                "u",
                "mac-b",
                "unknown",
                -20,
                "~/working/a/b",
                "/Users/alice/working/a/b",
            ),
            row(
                "e",
                "mac-c",
                "errored",
                -30,
                "~/working/c/d",
                "/Users/alice/working/c/d",
            ),
        ];
        let hosts = vec![
            host_row("mac-c", "online"),
            host_row("mac-b", "offline"),
            host_row("linux-a", "online"),
        ];
        let snapshot = live(&rows, &hosts, at(T0), Some(at(T0 - 60)), false);
        assert!(snapshot.live);
        assert_eq!((snapshot.at, snapshot.server_time), (at(T0), at(T0)));
        assert_eq!(snapshot.recorded_since, Some(at(T0 - 60)));

        // 기기는 이름순이고, 하트비트가 없어 세션이 없는 기기도 나옵니다. 행의 상태·
        // 시각·도구는 그대로입니다(목록과 다시 계산하지 않습니다).
        let shown: Vec<HostFacts> = snapshot
            .hosts
            .iter()
            .map(|host| {
                (
                    host.host.clone(),
                    host.status.as_str(),
                    host.projects
                        .iter()
                        .flat_map(|project| &project.sessions)
                        .map(|session| {
                            (
                                session.name.clone().expect("named"),
                                session.display_state,
                                session.state_since,
                                session.tool.clone(),
                            )
                        })
                        .collect(),
                )
            })
            .collect();
        assert_eq!(shown[0], ("linux-a".to_owned(), "online", vec![]));
        assert_eq!(
            shown[1],
            (
                "mac-b".to_owned(),
                "offline",
                vec![
                    (
                        "w".to_owned(),
                        DisplayState::Working,
                        at(T0 - 10),
                        Some("Bash".to_owned())
                    ),
                    (
                        "u".to_owned(),
                        DisplayState::Unknown,
                        at(T0 - 20),
                        Some("Bash".to_owned())
                    ),
                ]
            )
        );
        assert_eq!(shown[2].0, "mac-c");
        assert_eq!(shown[2].1, "online");
        assert_eq!(
            shown[2].2,
            [(
                "e".to_owned(),
                DisplayState::Errored,
                at(T0 - 30),
                Some("Bash".to_owned())
            )]
        );
    }

    #[test]
    fn live_passes_the_pending_action_through() {
        let mut busy = row(
            "k",
            "mac-b",
            "working",
            0,
            "~/working/a/b",
            "/Users/alice/working/a/b",
        );
        busy["pending_action"] = json!({"action_id": "x", "kind": "kill", "status": "pending"});
        let snapshot = live(
            &[busy, row("idle", "mac-b", "idle", 0, "~/working/a/b", "/x")],
            &[],
            at(T0),
            None,
            false,
        );
        let sessions = &snapshot.hosts[0].projects[0].sessions;
        assert_eq!(
            sessions[0].pending_action,
            Some(json!({"action_id": "x", "kind": "kill", "status": "pending"})),
            "working comes before idle"
        );
        assert_eq!(sessions[1].pending_action, None);
        assert_eq!(sessions[1].id8, "idle-012");
    }

    #[test]
    fn live_skips_a_row_it_cannot_read() {
        let broken = json!({"session_id": "x", "display_state": "someday"});
        let snapshot = live(&[broken, json!(null)], &[], at(T0), None, false);
        assert!(snapshot.hosts.is_empty());
    }

    #[test]
    fn live_sorts_projects_by_their_most_urgent_session_and_sessions_by_state_then_age() {
        let rows = vec![
            row(
                "old-working",
                "mac-b",
                "working",
                -500,
                "~/working/z/z",
                "/Users/alice/working/z/z",
            ),
            row(
                "new-working",
                "mac-b",
                "working",
                -100,
                "~/working/z/z",
                "/Users/alice/working/z/z",
            ),
            row(
                "approval",
                "mac-b",
                "needs_approval",
                -5,
                "~/working/z/z",
                "/Users/alice/working/z/z/src/deep",
            ),
            row(
                "starting",
                "mac-b",
                "starting",
                -900,
                "~/working/a/a",
                "/Users/alice/working/a/a",
            ),
            row(
                "ended",
                "mac-b",
                "ended",
                -1,
                "~/working/a/a",
                "/Users/alice/working/a/a",
            ),
        ];
        // `all`이면 끝난 세션도 자리를 지킵니다(기본 구조에서는 뺍니다).
        let snapshot = live(&rows, &[host_row("mac-b", "online")], at(T0), None, true);
        let flat: Vec<(Option<String>, Option<String>, Vec<String>)> = snapshot.hosts[0]
            .projects
            .iter()
            .map(|project| {
                (
                    project.project.clone(),
                    project.cwd.clone(),
                    project
                        .sessions
                        .iter()
                        .map(|s| s.name.clone().expect("named"))
                        .collect(),
                )
            })
            .collect();
        assert_eq!(
            flat,
            [
                // 승인 대기가 든 프로젝트가 먼저입니다. `cwd`는 가장 짧은 것입니다.
                (
                    Some("~/working/z/z".to_owned()),
                    Some("/Users/alice/working/z/z".to_owned()),
                    vec![
                        "approval".to_owned(),
                        "old-working".to_owned(),
                        "new-working".to_owned()
                    ]
                ),
                (
                    Some("~/working/a/a".to_owned()),
                    Some("/Users/alice/working/a/a".to_owned()),
                    vec!["starting".to_owned(), "ended".to_owned()]
                ),
            ]
        );
    }

    #[test]
    fn sessions_without_a_project_go_last_and_get_no_cwd() {
        let mut bare = row("bare", "mac-b", "working", 0, "", "");
        bare["project"] = Value::Null;
        bare["cwd"] = json!("");
        let mut cwd_only = row("cwd-only", "mac-b", "idle", 0, "", "/Users/alice");
        cwd_only["project"] = Value::Null;
        let rows = vec![
            row("named", "mac-b", "idle", 0, "~/working/a/a", "/x"),
            bare,
            cwd_only,
        ];
        let snapshot = live(&rows, &[host_row("mac-b", "online")], at(T0), None, false);
        let projects = &snapshot.hosts[0].projects;
        assert_eq!(projects.len(), 2);
        // 급한 세션이 든 프로젝트가 앞입니다. 프로젝트가 없어도 그 안의 세션이 더
        // 급하면 먼저 옵니다.
        assert_eq!(projects[0].project, None);
        // 프로젝트가 없어도 `cwd`를 아는 세션이 있으면 그것을 적습니다.
        assert_eq!(projects[0].cwd.as_deref(), Some("/Users/alice"));
        let names: Vec<&str> = projects[0]
            .sessions
            .iter()
            .map(|s| s.name.as_deref().expect("named"))
            .collect();
        assert_eq!(names, ["bare", "cwd-only"]);
        assert_eq!(projects[1].project.as_deref(), Some("~/working/a/a"));
        assert_eq!(projects[1].cwd.as_deref(), Some("/x"));

        // 급한 정도가 같으면 이름 있는 프로젝트가 먼저입니다.
        let mut bare = row("bare", "mac-b", "idle", 0, "", "");
        bare["project"] = Value::Null;
        let snapshot = live(
            &[
                row("named", "mac-b", "idle", 0, "~/working/a/a", "/x"),
                bare,
            ],
            &[host_row("mac-b", "online")],
            at(T0),
            None,
            false,
        );
        let projects = &snapshot.hosts[0].projects;
        assert_eq!(projects[0].project.as_deref(), Some("~/working/a/a"));
        assert_eq!(projects[1].project, None);
    }

    /// 포함 규칙을 보는 세션들입니다: (이름, 상태, 기준 시각 `T0`보다 얼마나 앞에
    /// 그 상태에 들어갔는지(초)). 죽은 세션은 나흘 전·23시간 59분 59초 전·정확히
    /// 24시간 전·24시간 1초 전입니다.
    fn inclusion_cases() -> Vec<(&'static str, SessionState, i64)> {
        vec![
            ("working", SessionState::Working, -60),
            ("ended", SessionState::Ended, -60),
            ("dead-4d", SessionState::Dead, -4 * 86_400),
            ("dead-23h", SessionState::Dead, -86_399),
            ("dead-day", SessionState::Dead, -86_400),
            ("dead-day-1s", SessionState::Dead, -86_401),
        ]
    }

    /// 구조에 놓인 세션들의 (이름, 화면 상태, `state_since`)입니다. 차례는 구조의
    /// 차례입니다.
    fn shown(snapshot: &Snapshot) -> Vec<(&str, DisplayState, Timestamp)> {
        snapshot
            .hosts
            .iter()
            .flat_map(|host| &host.projects)
            .flat_map(|project| &project.sessions)
            .map(|session| {
                (
                    session.name.as_deref().expect("named"),
                    session.display_state,
                    session.state_since,
                )
            })
            .collect()
    }

    #[test]
    fn live_hides_a_session_dead_for_more_than_a_day_unless_all() {
        // 목록은 죽은 세션을 오래된 것까지 모두 보입니다. 지금의 구조는 그 행들을
        // 그대로 받고 과거 시점과 같은 규칙으로 거릅니다. 기준 시각은 지금(`T0`)입니다.
        let rows: Vec<Value> = inclusion_cases()
            .iter()
            .map(|(name, state, since)| {
                row(name, "mac-b", state.as_str(), *since, "~/working/a/b", "/x")
            })
            .collect();
        let hosts = [host_row("mac-b", "online")];

        let snapshot = live(&rows, &hosts, at(T0), None, false);
        assert!(snapshot.live);
        // 나흘 전과 24시간 1초 전에 죽은 세션, 끝난 세션은 없습니다. 정확히 24시간은
        // 안입니다. 죽은 세션은 작업 중보다 앞이고 오래된 것부터입니다.
        assert_eq!(
            shown(&snapshot),
            [
                ("dead-day", DisplayState::Dead, at(T0 - 86_400)),
                ("dead-23h", DisplayState::Dead, at(T0 - 86_399)),
                ("working", DisplayState::Working, at(T0 - 60)),
            ]
        );
        // 보이는 세션의 값은 행 그대로입니다. 목록과 다시 계산하지 않습니다.
        let fresh = &snapshot.hosts[0].projects[0].sessions[1];
        assert_eq!(fresh.id8, "dead-23h");
        assert_eq!(fresh.tool.as_deref(), Some("Bash"));

        // `all`이면 모두 넣습니다. 죽은 세션은 오래된 것부터, 끝난 세션은 맨 뒤입니다.
        let all = live(&rows, &hosts, at(T0), None, true);
        let names: Vec<&str> = shown(&all).iter().map(|(name, _, _)| *name).collect();
        assert_eq!(
            names,
            [
                "dead-4d",
                "dead-day-1s",
                "dead-day",
                "dead-23h",
                "working",
                "ended"
            ]
        );
    }

    #[test]
    fn the_present_and_a_past_moment_keep_the_same_sessions() {
        // 같은 세션들을 두 길에 넣고 결과가 글자까지 같은지 봅니다. 포함 규칙이 한
        // 함수이므로 지금의 구조와 과거 시점이 어긋나면 안 됩니다.
        let rows: Vec<Value> = inclusion_cases()
            .iter()
            .map(|(name, state, since)| {
                row(name, "mac-b", state.as_str(), *since, "~/working/a/b", "/x")
            })
            .collect();
        let sessions = |sessions: &[(&'static str, SessionState, i64)]| -> Vec<PastSession> {
            sessions
                .iter()
                .map(|(name, state, since)| past_session(name, 1, *state, *since))
                .collect()
        };
        let cases = inclusion_cases();
        for all in [false, true] {
            let present = live(&rows, &[host_row("mac-b", "online")], at(T0), None, all);
            let past = past_at(0, all, vec![past_host(1, true)], sessions(&cases));
            assert!(present.live);
            assert!(!past.live);
            assert_eq!(shown(&present), shown(&past), "all = {all}");
        }
        // 기본 구조의 이름들을 따로 적어 둡니다(두 길이 같다는 것만으로는 둘 다
        // 틀려도 알 수 없으므로).
        let present = live(&rows, &[host_row("mac-b", "online")], at(T0), None, false);
        let names: Vec<&str> = shown(&present).iter().map(|(name, _, _)| *name).collect();
        assert_eq!(names, ["dead-day", "dead-23h", "working"]);
    }

    #[test]
    fn a_project_without_any_cwd_has_none() {
        let rows = vec![row("s", "mac-b", "working", 0, "~/working/a/a", "")];
        let snapshot = live(&rows, &[host_row("mac-b", "online")], at(T0), None, false);
        assert_eq!(snapshot.hosts[0].projects[0].cwd, None);
    }

    #[test]
    fn past_derives_idle_and_unknown_with_the_list_rules() {
        let snapshot = past(vec![
            past_session("waiting", 1, SessionState::WaitingInput, -29 * 60),
            past_session("idle", 1, SessionState::WaitingInput, -30 * 60),
            past_session("working", 1, SessionState::Working, -60),
            past_session("approval", 1, SessionState::NeedsApproval, -60),
            past_session("errored", 1, SessionState::Errored, -60),
            past_session("starting", 1, SessionState::Starting, -60),
            past_session("ended", 1, SessionState::Ended, -60),
        ]);
        let sessions = &snapshot.hosts[0].projects[0].sessions;
        let shown: Vec<(&str, DisplayState)> = sessions
            .iter()
            .map(|s| (s.name.as_deref().expect("named"), s.display_state))
            .collect();
        assert_eq!(
            shown,
            [
                ("approval", DisplayState::NeedsApproval),
                ("errored", DisplayState::Errored),
                ("working", DisplayState::Working),
                ("waiting", DisplayState::WaitingInput),
                ("idle", DisplayState::Idle),
                ("starting", DisplayState::Starting),
            ],
            "screen order; `ended` is hidden by default"
        );
        // `state_since`는 상태에 들어간 시각이고 과거 시점에는 조작이 없습니다.
        assert_eq!(sessions[3].state_since, at(T0 - 29 * 60));
        assert!(sessions.iter().all(|s| s.pending_action.is_none()));
        assert!(!snapshot.live);
        assert_eq!(
            (snapshot.at, snapshot.server_time),
            (at(T0), at(T0 + 3_600))
        );

        // 기기가 끊겨 있으면 살아 있는 상태는 `unknown`이고 `ended`·`dead`는
        // 그대로입니다(§6.3).
        let offline = past_at(
            0,
            true,
            vec![past_host(1, false)],
            vec![
                past_session("waiting", 1, SessionState::WaitingInput, -29 * 60),
                past_session("idle", 1, SessionState::WaitingInput, -99 * 60),
                past_session("working", 1, SessionState::Working, -60),
                past_session("ended", 1, SessionState::Ended, -60),
                past_session("dead", 1, SessionState::Dead, -60),
            ],
        );
        let shown: Vec<(&str, DisplayState)> = offline.hosts[0].projects[0]
            .sessions
            .iter()
            .map(|s| (s.name.as_deref().expect("named"), s.display_state))
            .collect();
        assert_eq!(
            shown,
            [
                ("dead", DisplayState::Dead),
                // 세 `unknown`은 같은 순위라 상태에 든 지 오래된 순입니다.
                ("idle", DisplayState::Unknown),
                ("waiting", DisplayState::Unknown),
                ("working", DisplayState::Unknown),
                ("ended", DisplayState::Ended),
            ]
        );
        assert_eq!(offline.hosts[0].status, HostStatus::Offline);
    }

    #[test]
    fn past_hides_ended_and_old_dead_unless_all() {
        let sessions = vec![
            past_session("fresh", 1, SessionState::Dead, -86_400),
            past_session("stale", 1, SessionState::Dead, -86_401),
            past_session("ended", 1, SessionState::Ended, -1),
        ];
        let names = |snapshot: &Snapshot| -> Vec<String> {
            snapshot.hosts[0].projects[0]
                .sessions
                .iter()
                .map(|s| s.name.clone().expect("named"))
                .collect()
        };
        // 24시간 안에 죽은 것만 넣습니다. 정확히 24시간은 안입니다.
        assert_eq!(names(&past(sessions.clone())), ["fresh"]);
        assert_eq!(DEAD_WINDOW, Duration::hours(24));
        // `all`이면 모두 넣습니다. 죽은 둘은 오래된 것부터입니다.
        let all = past_at(0, true, vec![past_host(1, true)], sessions);
        assert_eq!(names(&all), ["stale", "fresh", "ended"]);
    }

    #[test]
    fn past_shows_a_tool_only_for_a_working_state() {
        let mut working = past_session("w", 1, SessionState::Working, -1);
        working.tool = Some("Bash".to_owned());
        let mut approval = past_session("a", 1, SessionState::NeedsApproval, -1);
        approval.tool = None;
        let snapshot = past(vec![working, approval]);
        let sessions = &snapshot.hosts[0].projects[0].sessions;
        assert_eq!(sessions[0].tool, None, "needs_approval");
        assert_eq!(sessions[1].tool.as_deref(), Some("Bash"));
    }

    #[test]
    fn past_tool_is_the_last_tool_called_while_working() {
        // 상태가 `working`일 때만 도구가 있고, 마지막으로 부른 도구가 전이 행의
        // 도구보다 앞섭니다.
        assert_eq!(
            past_tool(
                SessionState::Working,
                Some("Edit".to_owned()),
                Some("Bash".to_owned())
            ),
            Some("Edit".to_owned())
        );
        // 부른 적이 없으면 상태로 바뀐 순간의 도구입니다.
        assert_eq!(
            past_tool(SessionState::Working, None, Some("Bash".to_owned())),
            Some("Bash".to_owned())
        );
        assert_eq!(
            past_tool(SessionState::Working, Some("Edit".to_owned()), None),
            Some("Edit".to_owned())
        );
        assert_eq!(past_tool(SessionState::Working, None, None), None);
        // `working`이 아니면 뭘 알고 있든 보이지 않습니다.
        for state in [
            SessionState::Starting,
            SessionState::NeedsApproval,
            SessionState::WaitingInput,
            SessionState::Idle,
            SessionState::Errored,
            SessionState::Ended,
            SessionState::Dead,
        ] {
            assert_eq!(
                past_tool(state, Some("Edit".to_owned()), Some("Bash".to_owned())),
                None,
                "{state}"
            );
        }
    }

    #[test]
    fn past_shows_the_tool_called_up_to_the_moment() {
        let mut session = past_session("w", 1, SessionState::Working, -600);
        session.tool = Some("Bash".to_owned());
        session.called = Some("Edit".to_owned());
        let snapshot = past(vec![session]);
        assert_eq!(
            snapshot.hosts[0].projects[0].sessions[0].tool.as_deref(),
            Some("Edit")
        );
        // 지금의 구조는 목록의 행을 그대로 옮기므로 이 규칙과 상관없습니다.
        let live = live(
            &[row("w", "mac-b", "working", -10, "~/working/a/b", "/x")],
            &[host_row("mac-b", "online")],
            at(T0),
            None,
            false,
        );
        assert_eq!(
            live.hosts[0].projects[0].sessions[0].tool.as_deref(),
            Some("Bash")
        );
    }

    #[test]
    fn a_session_whose_host_has_no_transition_sits_under_an_offline_host() {
        // 기록이 시작되기 전부터 있던 세션입니다. 접속 전이가 없는 기기여도 세션은
        // 기기 아래에 있어야 하므로 끊긴 기기로 놓습니다.
        let mut ghost = past_session("g", 7, SessionState::Working, -1);
        ghost.host = "ghost".to_owned();
        let snapshot = past_at(
            0,
            false,
            vec![past_host(2, true)],
            vec![
                past_session("on-mac-c", 2, SessionState::Working, -1),
                ghost,
            ],
        );
        let hosts: Vec<(&str, HostStatus)> = snapshot
            .hosts
            .iter()
            .map(|host| (host.host.as_str(), host.status))
            .collect();
        assert_eq!(
            hosts,
            [
                ("ghost", HostStatus::Offline),
                ("mac-c", HostStatus::Online)
            ]
        );
        let shown: Vec<(&str, DisplayState)> = snapshot
            .hosts
            .iter()
            .flat_map(|host| &host.projects[0].sessions)
            .map(|s| (s.name.as_deref().expect("named"), s.display_state))
            .collect();
        assert_eq!(
            shown,
            [
                ("g", DisplayState::Unknown),
                ("on-mac-c", DisplayState::Working)
            ]
        );
    }

    #[test]
    fn past_sorts_hosts_by_name() {
        let snapshot = past_at(
            0,
            false,
            vec![past_host(2, true), past_host(1, false)],
            vec![
                past_session("b", 1, SessionState::Working, -1),
                past_session("a", 2, SessionState::Working, -1),
            ],
        );
        let hosts: Vec<(&str, HostStatus)> = snapshot
            .hosts
            .iter()
            .map(|host| (host.host.as_str(), host.status))
            .collect();
        assert_eq!(
            hosts,
            [
                ("mac-b", HostStatus::Offline),
                ("mac-c", HostStatus::Online)
            ]
        );
    }

    #[test]
    fn an_empty_snapshot_has_no_hosts() {
        let snapshot = past_at(0, false, vec![], vec![]);
        assert!(snapshot.hosts.is_empty());
        let live = live(&[], &[], at(T0), None, false);
        assert!(live.hosts.is_empty());
        assert_eq!(live.recorded_since, None);
    }

    #[test]
    fn the_json_has_the_documented_shape() {
        let mut row = row(
            "s",
            "mac-b",
            "working",
            -5,
            "~/working/tools/ccwatch",
            "/Users/alice/working/tools/ccwatch",
        );
        row["name"] = json!("빌드");
        row["session_id"] = json!("caafa479-2eb5-46ea-a355-7cb7625fe2e2");
        let snapshot = live(
            &[row],
            &[host_row("mac-b", "online")],
            at(T0),
            Some(at(T0 - 60)),
            false,
        );
        assert_eq!(
            serde_json::to_value(&snapshot).expect("serializable"),
            json!({
                "at": at(T0).to_string(),
                "server_time": at(T0).to_string(),
                "recorded_since": at(T0 - 60).to_string(),
                "live": true,
                "hosts": [{
                    "host": "mac-b",
                    "status": "online",
                    "projects": [{
                        "project": "~/working/tools/ccwatch",
                        "cwd": "/Users/alice/working/tools/ccwatch",
                        "sessions": [{
                            "session_id": "caafa479-2eb5-46ea-a355-7cb7625fe2e2",
                            "id8": "caafa479",
                            "name": "빌드",
                            "display_state": "working",
                            "state_since": at(T0 - 5).to_string(),
                            "tool": "Bash",
                            "pending_action": null,
                        }],
                    }],
                }],
            })
        );
    }

    #[test]
    fn headless_children_and_nested_runs_fold_under_parent_and_orphans_into_background() {
        // 현실적인 픽스처: 부모 1개 + headless 자식 3개(1개 live, 2개 dead) + 중첩 손자
        // 1개(live) + 부모 없는 headless 2개(1개 live, 1개 dead).
        let mut parent = row(
            "parent",
            "mac-b",
            "working",
            -600,
            "~/working/tools/ccwatch",
            "/Users/alice/working/tools/ccwatch",
        );
        parent["kind"] = json!("interactive");

        let mk_headless =
            |id: &str, state: &str, since: i64, pid: Option<&str>, name: Option<&str>| {
                let mut r = row(
                    id,
                    "mac-b",
                    state,
                    since,
                    "~/working/tools/ccwatch",
                    "/Users/alice/working/tools/ccwatch",
                );
                r["kind"] = json!("headless");
                r["parent_session_id"] =
                    pid.map_or(Value::Null, |p| json!(format!("{p}-0123-4567")));
                r["name"] = name.map_or(Value::Null, |n| json!(n));
                r["last_prompt_excerpt"] = json!("비밀 프롬프트 본문은 구조 맵에 나오면 안 됩니다");
                r
            };

        let rows = vec![
            parent,
            mk_headless("c1", "working", -100, Some("parent"), Some("하위 빌드")),
            mk_headless("c2", "dead", -200, Some("parent"), Some("단위 시험")),
            mk_headless("c3", "dead", -300, Some("parent"), None),
            // c1 아래에 중첩된 손자(live) — 가장 가까운 보이는 대화형 조상(parent)으로 접힘.
            mk_headless("g1", "working", -50, Some("c1"), Some("중첩 손자")),
            // 부모 없는 headless 2개 — mac-b의 background 카드로 묶임.
            mk_headless("bg1", "working", -120, None, Some("백그라운드 1")),
            mk_headless("bg2", "dead", -180, None, None),
        ];
        let hosts = [host_row("mac-b", "online")];

        // 기본(접기): 카드는 부모 1개뿐이고, 부모에 +2(live: c1·g1, total: 4), 기기에 background(2개 중 1개 live).
        let folded = live(&rows, &hosts, at(T0), None, false);
        assert_eq!(folded.hosts.len(), 1);
        let mac_b = &folded.hosts[0];
        assert_eq!(mac_b.projects.len(), 1);
        assert_eq!(mac_b.projects[0].sessions.len(), 1);
        let card = &mac_b.projects[0].sessions[0];
        assert_eq!(card.session_id, "parent-0123-4567");
        let fc = card
            .folded_children
            .as_ref()
            .expect("parent carries folded children");
        assert_eq!((fc.total, fc.live), (4, 2));
        assert_eq!(
            fc.titles,
            ["ccwatch · c3-0123-", "단위 시험", "하위 빌드", "중첩 손자"]
        );
        // 개인정보 경계: 프롬프트 본문은 구조 맵 제목에 절대 들어가지 않습니다.
        let json_text = serde_json::to_string(&folded).expect("serializable");
        assert!(!json_text.contains("비밀 프롬프트"));

        let bg = mac_b
            .background
            .as_ref()
            .expect("host carries background card");
        assert_eq!((bg.total, bg.live), (2, 1));
        assert_eq!(bg.titles, ["ccwatch · bg2-0123", "백그라운드 1"]);

        // `headless_all = true`: 모든 7개 세션이 자기 카드로 돌아오고 배지·백그라운드는 없습니다.
        let flat = live_with(&rows, &hosts, at(T0), None, false, true);
        assert_eq!(flat.hosts[0].projects[0].sessions.len(), 7);
        assert!(flat.hosts[0].background.is_none());
        assert!(
            flat.hosts[0].projects[0]
                .sessions
                .iter()
                .all(|s| s.folded_children.is_none())
        );

        // 과거 시점(`past`)에서도 숨겨진(ended) 중간 headless를 거쳐 살아 있는 손자가
        // 대화형 할아버지 아래로 접힙니다.
        let mut p = past_session("parent", 1, SessionState::Working, -600);
        p.kind = SessionKind::Interactive;
        let mut mid = past_session("mid", 1, SessionState::Ended, -300);
        mid.kind = SessionKind::Headless;
        mid.parent_session_id = Some(p.session_id.clone());
        let mut grand = past_session("grand", 1, SessionState::Working, -50);
        grand.kind = SessionKind::Headless;
        grand.parent_session_id = Some(mid.session_id.clone());
        let past_folded = past(vec![p, mid, grand]);
        let card = &past_folded.hosts[0].projects[0].sessions[0];
        let fc = card
            .folded_children
            .as_ref()
            .expect("grand folds under parent");
        assert_eq!((fc.total, fc.live), (1, 1));
        assert_eq!(fc.titles, ["grand"]);
        assert!(past_folded.hosts[0].background.is_none());
    }

    #[test]
    fn edges_aggregate_cross_host_folded_headless_and_external_links_within_24h() {
        // 현실적인 픽스처: 2개 기기(mac-b·mac-c), 대화형 3개 + 접힌 headless 자식 1개 +
        // 부모 없는 백그라운드 headless 1개, 모든 matched_by 종류 포함.
        let mut s_alpha = row(
            "alpha",
            "mac-b",
            "working",
            -300,
            "~/working/tools/ccwatch",
            "/Users/alice/working/tools/ccwatch",
        );
        s_alpha["kind"] = json!("interactive");
        s_alpha["name"] = json!("알파 세션");

        let mut s_beta = row(
            "beta",
            "mac-b",
            "waiting_input",
            -200,
            "~/working/tools/ccwatch",
            "/Users/alice/working/tools/ccwatch",
        );
        s_beta["kind"] = json!("interactive");
        s_beta["name"] = json!("베타 세션");

        let mut s_gamma = row(
            "gamma",
            "mac-c",
            "working",
            -100,
            "~/working/apps/project-a",
            "/Users/alice/working/apps/project-a",
        );
        s_gamma["kind"] = json!("interactive");
        s_gamma["name"] = json!("감마 미니");

        let mut child_of_alpha = row(
            "child-a",
            "mac-b",
            "working",
            -80,
            "~/working/tools/ccwatch",
            "/Users/alice/working/tools/ccwatch",
        );
        child_of_alpha["kind"] = json!("headless");
        child_of_alpha["parent_session_id"] = json!("alpha-0123-4567");
        child_of_alpha["name"] = json!("알파 하위 실행");

        let mut orphan_bg = row(
            "orphan-b",
            "mac-b",
            "working",
            -70,
            "~/working/tools/ccwatch",
            "/Users/alice/working/tools/ccwatch",
        );
        orphan_bg["kind"] = json!("headless");
        orphan_bg["parent_session_id"] = Value::Null;
        orphan_bg["name"] = json!("백그라운드 작업");

        let rows = vec![s_alpha, s_beta, s_gamma, child_of_alpha, orphan_bg];
        let hosts = [host_row("mac-b", "online"), host_row("mac-c", "online")];

        let links = vec![
            // 1. 접힌 headless 자식(child-a) → 감마(mac-c): 부모(alpha)에서 감마로 cross-host 엣지.
            MapLink {
                ts: at(T0 - 600),
                receiver_session: "gamma-0123-4567".to_owned(),
                sender_session: Some("child-a-0123-4567".to_owned()),
                sender_label: "알파 하위 실행".to_owned(),
                matched_by: MatchedBy::NameTool,
            },
            // 2. 같은 쌍(alpha → gamma) 두 번째 메시지(tool 매칭) → count=2, best는 NameTool.
            MapLink {
                ts: at(T0 - 60),
                receiver_session: "gamma-0123-4567".to_owned(),
                sender_session: Some("alpha-0123-4567".to_owned()),
                sender_label: "알파 세션".to_owned(),
                matched_by: MatchedBy::Tool,
            },
            // 3. 감마(mac-c) → 베타(mac-b), `tool`만 있음.
            MapLink {
                ts: at(T0 - 90),
                receiver_session: "beta-0123-4567".to_owned(),
                sender_session: Some("gamma-0123-4567".to_owned()),
                sender_label: "감마 미니".to_owned(),
                matched_by: MatchedBy::Tool,
            },
            // 4. 백그라운드(orphan-b) → 베타(mac-b), `name` 매칭 → Background(mac-b)에서 출발.
            MapLink {
                ts: at(T0 - 50),
                receiver_session: "beta-0123-4567".to_owned(),
                sender_session: Some("orphan-b-0123-4567".to_owned()),
                sender_label: "백그라운드 작업".to_owned(),
                matched_by: MatchedBy::Name,
            },
            // 5. 외부 노드(`none`) → 알파.
            MapLink {
                ts: at(T0 - 30),
                receiver_session: "alpha-0123-4567".to_owned(),
                sender_session: None,
                sender_label: "원격 세션".to_owned(),
                matched_by: MatchedBy::None,
            },
            // 6. 24시간보다 오래된 링크는 제외됩니다.
            MapLink {
                ts: at(T0 - 86_401),
                receiver_session: "alpha-0123-4567".to_owned(),
                sender_session: Some("beta-0123-4567".to_owned()),
                sender_label: "베타 세션".to_owned(),
                matched_by: MatchedBy::NameTool,
            },
            // 7. 접힌 자식 → 자기 부모는 같은 카드로 접혀 자기 루프이므로 제외됩니다.
            MapLink {
                ts: at(T0 - 20),
                receiver_session: "alpha-0123-4567".to_owned(),
                sender_session: Some("child-a-0123-4567".to_owned()),
                sender_label: "알파 하위 실행".to_owned(),
                matched_by: MatchedBy::NameTool,
            },
        ];

        let snap = live_with_links(&rows, &hosts, at(T0), None, false, false, &links);
        assert_eq!(snap.edges.len(), 4);
        assert_eq!(snap.external_senders, ["원격 세션"]);

        let alpha_to_gamma = snap
            .edges
            .iter()
            .find(|e| {
                e.from
                    == EdgeEndpoint::Session {
                        session_id: "alpha-0123-4567".to_owned(),
                    }
                    && e.to
                        == EdgeEndpoint::Session {
                            session_id: "gamma-0123-4567".to_owned(),
                        }
            })
            .expect("folded child attaches to parent card");
        assert_eq!(alpha_to_gamma.count, 2);
        assert_eq!(alpha_to_gamma.last_ts, at(T0 - 60));
        assert_eq!(alpha_to_gamma.best_matched_by, MatchedBy::NameTool);

        let bg_to_beta = snap
            .edges
            .iter()
            .find(|e| {
                e.from
                    == EdgeEndpoint::Background {
                        host: "mac-b".to_owned(),
                    }
            })
            .expect("orphan headless attaches to host background card");
        assert_eq!(bg_to_beta.count, 1);
        assert_eq!(bg_to_beta.best_matched_by, MatchedBy::Name);

        let ext_to_alpha = snap
            .edges
            .iter()
            .find(|e| e.from == EdgeEndpoint::External)
            .expect("unknown sender uses external box");
        assert_eq!(ext_to_alpha.from_label, "원격 세션");
        assert_eq!(ext_to_alpha.best_matched_by, MatchedBy::None);

        // `headless_all = true`면 child-a가 자기 카드를 가지므로 child-a → gamma, child-a → alpha
        // 가 각자 별도 엣지로 나옵니다.
        let flat = live_with_links(&rows, &hosts, at(T0), None, false, true, &links);
        assert!(flat.edges.iter().any(|e| {
            e.from
                == EdgeEndpoint::Session {
                    session_id: "child-a-0123-4567".to_owned(),
                }
                && e.to
                    == EdgeEndpoint::Session {
                        session_id: "gamma-0123-4567".to_owned(),
                    }
        }));
        assert!(flat.edges.iter().any(|e| {
            e.from
                == EdgeEndpoint::Session {
                    session_id: "child-a-0123-4567".to_owned(),
                }
                && e.to
                    == EdgeEndpoint::Session {
                        session_id: "alpha-0123-4567".to_owned(),
                    }
        }));
    }
}
