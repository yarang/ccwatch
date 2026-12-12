//! 활동 데이터 (docs/tasks/m7.md §1.1): 이벤트를 흐름 보기의 항목으로 바꾸는 순수 함수와
//! `GET /api/v1/activity` 응답의 조립.
//!
//! `map`과 같은 나눔입니다. 이 모듈의 함수는 **순수 함수**라 DB를 모르고, DB에서 행을
//! 읽는 일은 [`crate::store::activity`]가 합니다. SSE로 보내는 항목과
//! `/api/v1/activity`로 다시 읽은 항목이 같아야 흐름 보기가 놓친 뒤에도 그림이
//! 어긋나지 않으므로, 둘 다 [`activity_item`] 하나로 만듭니다.
//!
//! - [`activity_item`]: 이벤트 이름·`data`와 공통 필드(시각·`seq`·세션·기기)로 항목
//!   하나를 만듭니다. 항목이 아닌 이벤트는 `None`입니다. 종류와 붙는 값은
//!   [`item_body`]가 정하는데, M6 타임라인의 메시지(`UserPromptSubmit`·`Stop`·
//!   `Notification`)도 같은 함수에서 옵니다.
//! - [`activity`]: 읽은 항목과 세션의 전이로 응답을 만듭니다. 상한(최신 것만 남김),
//!   어느 세션을 실을지, 띠를 처음 칠할 상태가 여기서 정해집니다.
//! - [`ActivityEvent`]: SSE `activity` 이벤트의 본문입니다(항목 + 제목 + 프로젝트).
//!
//! 글은 에이전트가 이미 가림 처리한 것만 저장되어 있으므로 여기서 다시 가리지
//! 않습니다. 비밀값이 섞인 글이 응답으로 나가는 일은 애초에 `data`의 허용 목록
//! (`ccwatch_core::filter`)와 가림 처리가 막습니다.

use std::collections::HashSet;

use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::filter::truncate_chars;
use ccwatch_core::state::DisplayState;
use ccwatch_core::state::SessionState;
use serde::Serialize;
use serde::Serializer;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use time::Duration;

use crate::links::SessionMessageMeta;
use crate::map::id8;
use crate::map::session_title;
use crate::map::snapshot::shown_state;
use crate::map::timeline::SessionChange;
use crate::store::SessionKind;

/// 한 번에 볼 수 있는 기간의 상한입니다. 넘으면 400 `range_too_long`입니다.
pub const MAX_RANGE: Duration = Duration::hours(24);

/// `to`만 줬거나 아무것도 주지 않았을 때의 기간입니다(지금부터 10분).
pub const DEFAULT_RANGE: Duration = Duration::minutes(10);

/// 한 번에 실을 수 있는 항목의 수입니다. 넘으면 최신 쪽만 남기고 `truncated`에
/// 알립니다.
pub const ITEMS_MAX: usize = 20_000;

/// 항목의 `text`를 자르는 길이입니다. 유니코드 스칼라 값 개수입니다.
pub const TEXT_CHARS: usize = 200;

/// 항목이 되는 이벤트입니다. [`item_body`]가 항목으로 바꾸는 이름과 같아야 합니다.
/// 저장소는 이 목록으로 `events`를 걸러 읽습니다.
pub const ITEM_EVENTS: [&str; 10] = [
    "SessionStart",
    "SessionEnd",
    "UserPromptSubmit",
    "Stop",
    "StopFailure",
    "Notification",
    "PermissionRequest",
    "PreToolUse",
    "SubagentStart",
    "SubagentStop",
];

/// 항목의 종류입니다. JSON 키워드는 소문자 스네이크 표기입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    /// 세션이 시작됐습니다(`SessionStart`).
    SessionStart,
    /// 세션이 끝났습니다(`SessionEnd`).
    SessionEnd,
    /// 사용자가 메시지를 보냈습니다(`UserPromptSubmit`).
    User,
    /// 응답이 끝났습니다(`Stop`).
    Assistant,
    /// 턴이 오류로 끝났습니다(`StopFailure`).
    Error,
    /// Claude가 사용자에게 알리거나 묻습니다(`Notification`).
    Notice,
    /// 사람의 결정을 기다립니다(`PermissionRequest`).
    Approval,
    /// 도구를 부릅니다(`PreToolUse`).
    Tool,
    /// 서브에이전트가 갈라졌습니다(`SubagentStart`).
    SubagentStart,
    /// 서브에이전트가 끝났습니다(`SubagentStop`).
    SubagentStop,
    /// 다른 세션에서 받은 메시지입니다(`session_links`, M9 1단계).
    SessionMessage,
}

impl ItemKind {
    /// 종류에 붙는 값의 JSON 키입니다. 값이 없는 종류(`Assistant`·`SessionMessage`)는 `None`입니다.
    pub const fn value_key(self) -> Option<&'static str> {
        Some(match self {
            Self::SessionStart => "source",
            Self::SessionEnd => "reason",
            Self::User | Self::Notice | Self::Error => "text",
            Self::Approval | Self::Tool => "tool",
            Self::SubagentStart | Self::SubagentStop => "agent_type",
            Self::Assistant | Self::SessionMessage => return None,
        })
    }

    /// 같은 `(at, seq, host)`에서 결정적 순서를 정하는 동률 순위입니다.
    ///
    /// 교차 세션 메시지는 받는 쪽 `UserPromptSubmit`(`user`)과 같은 `(at, seq, host)`를
    /// 가지므로, `user` 항목 뒤에 `session_message`가 오게 고정합니다.
    const fn tie_rank(self) -> u8 {
        match self {
            Self::SessionMessage => 1,
            _ => 0,
        }
    }
}

/// 이벤트에서 뽑은 항목의 내용입니다: 종류와 그 종류에 붙는 값 하나입니다.
///
/// 값은 앞뒤 공백을 뗀 글이고, 이벤트에 들어 있지 않거나(수집이 꺼져 있거나) 글자가
/// 아니거나 비어 있으면 `None`입니다. 자르지는 않습니다. 흐름 보기의 항목
/// ([`ActivityItem`])만 200자에서 자르고, 타임라인의 메시지는 저장된 글을 그대로
/// 씁니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemBody {
    /// 종류입니다.
    pub kind: ItemKind,
    /// 종류에 붙는 값입니다.
    pub value: Option<String>,
}

/// 항목으로 바꿀 이벤트 하나입니다. 저장된 `events` 행이나 ingest 중인 봉투에서
/// 공통 필드를 옮긴 것입니다.
#[derive(Debug, Clone, Copy)]
pub struct EventRef<'a> {
    /// 봉투의 `ts`입니다.
    pub at: Timestamp,
    /// 봉투의 `seq`입니다(기기 안의 일련 번호).
    pub seq: u64,
    /// 세션 id입니다.
    pub session_id: &'a str,
    /// 기기 이름입니다.
    pub host: &'a str,
    /// 이벤트 이름입니다.
    pub event: &'a str,
    /// 봉투의 `data`입니다. 읽을 수 없는 행이면 `None`입니다.
    pub data: Option<&'a Map<String, Value>>,
}

impl<'a> EventRef<'a> {
    /// 저장하려는 봉투에서 만듭니다. `host`는 봉투를 보낸 기기의 등록된 이름입니다.
    pub fn envelope(envelope: &'a Envelope, host: &'a str) -> Self {
        Self {
            at: envelope.ts,
            seq: envelope.seq,
            session_id: &envelope.session_id,
            host,
            event: &envelope.event,
            data: Some(&envelope.data),
        }
    }
}

/// 흐름 보기의 항목 하나입니다. SSE `activity` 이벤트의 본문과 `/api/v1/activity`의
/// `items[]` 한 줄입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityItem {
    /// 봉투의 `ts`입니다.
    pub at: Timestamp,
    /// 봉투의 `seq`입니다.
    pub seq: u64,
    /// 세션 id입니다.
    pub session_id: String,
    /// 기기 이름입니다.
    pub host: String,
    /// 종류입니다.
    pub kind: ItemKind,
    /// 종류에 붙는 값입니다(JSON 키는 [`ItemKind::value_key`]). 없을 수 있습니다.
    pub value: Option<String>,
    /// `SessionMessage` 종류에 붙는 세션 사이 메시지 메타데이터입니다(M9 1단계).
    pub session_message: Option<SessionMessageMeta>,
}

impl ActivityItem {
    /// 세션 사이 메시지 링크(`session_message`)를 활동 항목으로 만듭니다(M9 1단계).
    ///
    /// 항목은 항상 **받는 세션**(`meta.receiver_session`)에 놓입니다. 메시지 본문은
    /// 싣지 않습니다.
    pub fn session_message(
        at: Timestamp,
        seq: u64,
        host: String,
        meta: SessionMessageMeta,
    ) -> Self {
        Self {
            at,
            seq,
            session_id: meta.receiver_session.clone(),
            host,
            kind: ItemKind::SessionMessage,
            value: None,
            session_message: Some(meta),
        }
    }

    /// 응답과 SSE에 보내는 JSON 객체입니다.
    ///
    /// 공통 필드(`at`·`seq`·`session_id`·`host`·`kind`) 다음에 종류에 붙는 값을 그
    /// 종류의 이름으로 넣습니다. 값이 없으면(수집이 꺼져 있거나 이벤트에 들어 있지
    /// 않으면) 그 키 자체가 없습니다. 빈 글이나 `null`로 두지 않는 것은 M6 타임라인의
    /// 메시지와 같습니다.
    ///
    /// 필드를 직접 쌓는 이유는 SSE 때문입니다. [`Serialize`]는 실패할 수 있는 길이라
    /// 봉투 하나마다 실패 지점을 만들게 되지만, 이 객체는 만들 수밖에 없어 SSE 본문을
    /// 실패 없이 적을 수 있습니다.
    pub fn to_json(&self) -> Value {
        Value::Object(self.fields())
    }

    /// JSON의 필드들입니다(차례대로). [`ActivityEvent`]가 이어서 `title`·`project`를
    /// 더합니다.
    fn fields(&self) -> Map<String, Value> {
        let mut fields = Map::new();
        fields.insert("at".to_owned(), json!(self.at));
        fields.insert("seq".to_owned(), json!(self.seq));
        fields.insert("session_id".to_owned(), json!(self.session_id));
        fields.insert("host".to_owned(), json!(self.host));
        fields.insert("kind".to_owned(), json!(self.kind));
        if let (Some(key), Some(value)) = (self.kind.value_key(), &self.value) {
            fields.insert(key.to_owned(), json!(value));
        }
        if let Some(meta) = &self.session_message {
            fields.insert("link_id".to_owned(), json!(meta.link_id));
            fields.insert("receiver_session".to_owned(), json!(meta.receiver_session));
            fields.insert("sender_session".to_owned(), json!(meta.sender_session));
            fields.insert("sender_label".to_owned(), json!(meta.sender_label));
            fields.insert("sender_kind".to_owned(), json!(meta.sender_kind));
            fields.insert("matched_by".to_owned(), json!(meta.matched_by));
        }
        fields
    }
}

impl Serialize for ActivityItem {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_json().serialize(serializer)
    }
}

/// SSE `activity` 이벤트의 본문입니다: 항목에 그 세션의 **현재** 제목과 프로젝트를 더한
/// 것입니다.
///
/// 제목과 프로젝트를 함께 보내는 이유는 흐름 보기 때문입니다. 막 생긴 세션의 첫 항목은
/// 그 세션의 `session` 이벤트와 같은 요청에서 오므로, 항목만 보내면 줄을 그릴 이름이
/// 없습니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityEvent {
    /// 항목입니다.
    pub item: ActivityItem,
    /// 그 세션의 현재 제목입니다. 타임라인과 같은 규칙([`session_title`])입니다.
    pub title: String,
    /// 현재 세션 행의 `project`입니다.
    pub project: Option<String>,
}

impl ActivityEvent {
    /// 항목과 세션의 현재 행(이름·마지막 프롬프트 앞부분·프로젝트)으로 만듭니다.
    pub fn new(
        item: ActivityItem,
        name: Option<&str>,
        last_prompt: Option<&str>,
        project: Option<&str>,
    ) -> Self {
        let title = session_title(name, last_prompt, project, &id8(&item.session_id));
        Self {
            title,
            project: project.map(str::to_owned),
            item,
        }
    }

    /// SSE로 보내는 JSON 객체입니다: 항목의 필드 다음에 `title`·`project`가 옵니다.
    pub fn to_json(&self) -> Value {
        let mut fields = self.item.fields();
        fields.insert("title".to_owned(), json!(self.title));
        fields.insert("project".to_owned(), json!(self.project));
        Value::Object(fields)
    }
}

/// 이벤트 이름과 `data`로 항목의 내용을 정합니다. 표 밖의 이벤트(`PostToolUse`·
/// `CwdChanged`·`PreCompact` …)는 항목이 아니라 `None`입니다.
///
/// 이벤트를 항목으로 바꾸는 곳은 여기 하나입니다. SSE로 보내는 항목,
/// `/api/v1/activity`의 항목, M6 타임라인의 메시지가 모두 여기를 거치므로 같은
/// 이벤트를 화면마다 다르게 읽는 일이 없습니다.
pub fn item_body(event: &str, data: Option<&Map<String, Value>>) -> Option<ItemBody> {
    use ItemKind as Kind;
    let with = |kind, key: &str| ItemBody {
        kind,
        value: text_field(data, key),
    };
    Some(match event {
        "SessionStart" => with(Kind::SessionStart, "source"),
        "SessionEnd" => with(Kind::SessionEnd, "reason"),
        "UserPromptSubmit" => with(Kind::User, "prompt_excerpt"),
        "Stop" => ItemBody {
            kind: Kind::Assistant,
            value: None,
        },
        "StopFailure" => with(Kind::Error, "error"),
        "Notification" => ItemBody {
            kind: Kind::Notice,
            value: notice_text(data),
        },
        "PermissionRequest" => with(Kind::Approval, "tool_name"),
        "PreToolUse" => with(Kind::Tool, "tool_name"),
        "SubagentStart" => with(Kind::SubagentStart, "agent_type"),
        "SubagentStop" => with(Kind::SubagentStop, "agent_type"),
        _ => return None,
    })
}

/// 이벤트 하나를 흐름 보기의 항목으로 바꿉니다. 항목이 아닌 이벤트는 `None`입니다.
///
/// 글(`text`)은 [`TEXT_CHARS`]자에서 자르고 "…"을 붙입니다([`cut_text`]). 프롬프트
/// 앞부분은 에이전트가 이미 200자에서 잘라 두었으므로 보통 알림과 오류만 잘립니다.
/// 나머지 값(도구 이름·에이전트 종류·`source`·`reason`)은 식별자라 자르지 않습니다.
pub fn activity_item(event: EventRef<'_>) -> Option<ActivityItem> {
    let ItemBody { kind, value } = item_body(event.event, event.data)?;
    let text = kind.value_key() == Some("text");
    Some(ActivityItem {
        at: event.at,
        seq: event.seq,
        session_id: event.session_id.to_owned(),
        host: event.host.to_owned(),
        kind,
        value: if text {
            value.map(|value| cut_text(&value))
        } else {
            value
        },
        session_message: None,
    })
}

/// 글을 [`TEXT_CHARS`]자에서 자르고 "…"을 붙입니다. 그 이내면 그대로입니다.
///
/// 자르는 단위는 유니코드 스칼라 값이라 에이전트가 프롬프트 앞부분을 자르는 단위와
/// 같습니다.
pub fn cut_text(text: &str) -> String {
    let head = truncate_chars(text, TEXT_CHARS);
    if head.len() == text.len() {
        text.to_owned()
    } else {
        format!("{head}…")
    }
}

/// `data`의 글자 필드입니다(앞뒤 공백을 뗀 것). `data`가 없거나 필드가 없거나 글자가
/// 아니거나 비어 있으면 `None`입니다.
pub(crate) fn text_field(data: Option<&Map<String, Value>>, key: &str) -> Option<String> {
    data?
        .get(key)?
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// 알림의 글입니다: `title`과 `message`를 합친 것입니다.
///
/// 둘은 흔히 같은 문장이라 같으면 하나만 둡니다. 다르면 `title — message`이고
/// 하나만 있으면 그것입니다. 둘 다 없으면 `None`입니다(알림이라는 사실만 표시합니다).
fn notice_text(data: Option<&Map<String, Value>>) -> Option<String> {
    match (text_field(data, "title"), text_field(data, "message")) {
        (Some(title), Some(message)) if title == message => Some(title),
        (Some(title), Some(message)) => Some(format!("{title} — {message}")),
        (title, message) => title.or(message),
    }
}

/// `GET /api/v1/activity`의 응답 본문입니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Activity {
    /// 기간의 시작입니다. 항목은 이 시각을 **포함하지 않습니다**.
    pub from: Timestamp,
    /// 기간의 끝입니다. 항목은 이 시각을 포함합니다.
    pub to: Timestamp,
    /// 응답을 만든 허브 시각입니다.
    pub server_time: Timestamp,
    /// 기기 → 시작 시각 → 세션 id 순입니다. 흐름 보기의 줄 순서(§2.1)와 같습니다.
    pub sessions: Vec<ActivitySession>,
    /// 시각, 그 다음 `seq` 순입니다. 최대 [`ITEMS_MAX`]개입니다.
    pub items: Vec<ActivityItem>,
    /// 항목이 [`ITEMS_MAX`]개를 넘어 앞의(오래된) 것을 덜어냈으면 참입니다.
    pub truncated: bool,
}

/// 응답에 실리는 세션 하나입니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ActivitySession {
    /// 세션 id입니다.
    pub session_id: String,
    /// 세션 id의 앞 8자입니다.
    pub id8: String,
    /// 기기 이름입니다.
    pub host: String,
    /// 현재 세션 행의 `project`입니다.
    pub project: Option<String>,
    /// 현재 제목입니다. 이름, 없으면 마지막 프롬프트의 첫 줄, 그것도 없으면
    /// `프로젝트 · id8`입니다([`session_title`]).
    pub title: String,
    /// 띠를 처음 칠할 화면 상태입니다. 목록과 같은 함수로 정하므로 `idle`·`unknown`도
    /// 있습니다. 세션이 범위 안에서 처음 보이는 순간의 값입니다(`state_since` 참고).
    /// 전이가 하나도 없는 세션 행이면 `None`입니다(있을 수 없는 일입니다).
    pub state: Option<DisplayState>,
    /// `state`에 들어간 시각입니다. `from`에 이미 있던 세션은 `from` 또는 그 전의
    /// 시각이고, 범위 안에서 생긴 세션은 그 세션의 첫 전이의 시각이라 `from`보다
    /// 늦습니다. 띠는 이 시각부터 칠면 됩니다.
    pub state_since: Option<Timestamp>,
    /// 허브가 세션을 처음 알게 된 시각입니다(하트비트로 찾은 세션은 프로세스의 시작
    /// 시각). 목록의 `started_at`과 같은 값입니다.
    pub started_at: Timestamp,
    /// 세션이 끝났거나 죽은 허브 시각입니다. 살아 있으면 `None`입니다(목록의
    /// `ended_at`과 같은 값).
    pub ended_at: Option<Timestamp>,
    /// 세션의 종류입니다(M9 3단계). 대화형이면 응답 JSON에서 생략합니다.
    #[serde(skip_serializing_if = "SessionKind::is_interactive")]
    pub kind: SessionKind,
    /// 이 세션을 띄운(또는 `/clear`·`/compact` 앞의) 부모 세션 id입니다(M9 3단계).
    /// 없으면 응답 JSON에서 생략합니다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
}

/// 저장소가 읽은 세션 하나입니다: 현재 세션 행과 범위에 관한 전이들.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTrace {
    /// 세션 id입니다.
    pub session_id: String,
    /// 기기 이름입니다.
    pub host: String,
    /// 현재 세션 행의 `project`입니다.
    pub project: Option<String>,
    /// 현재 세션 행의 이름입니다.
    pub name: Option<String>,
    /// 현재 세션 행의 마지막 프롬프트 앞부분입니다. 이미 가림 처리된 글입니다.
    pub last_prompt: Option<String>,
    /// 세션의 종류입니다(M9 3단계).
    pub kind: SessionKind,
    /// 부모 세션 id입니다(M9 3단계). 없으면 `None`입니다.
    pub parent_session_id: Option<String>,
    /// 목록의 `started_at`입니다.
    pub started_at: Timestamp,
    /// 목록의 `ended_at`입니다. 살아 있으면 `None`입니다.
    pub ended_at: Option<Timestamp>,
    /// `from` 또는 그 전의 마지막 전이입니다(기록한 차례로). 없으면 세션은 `from`에
    /// 없었습니다.
    pub entry: Option<SessionChange>,
    /// 창 `(from, to]` 안의 전이들입니다(기록한 차례로).
    pub changes: Vec<SessionChange>,
    /// 세션이 범위 안에서 처음 보이는 시각에 기기가 하트비트를 주고받고 있었는지
    /// 입니다(`unknown`을 정하는 데 씁니다).
    pub online: bool,
}

/// [`activity`]의 재료입니다. 저장소가 같은 잠금 안에서 읽은 행입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityInput {
    /// 기간의 시작입니다.
    pub from: Timestamp,
    /// 기간의 끝입니다.
    pub to: Timestamp,
    /// 응답을 만든 허브 시각입니다.
    pub server_time: Timestamp,
    /// `waiting_input`이 `idle`이 되는 시간입니다.
    pub idle_after: Duration,
    /// 창 `(from, to]` 안의 항목입니다. **최신 것부터** 최대 [`ITEMS_MAX`]개(넘으면
    /// 하나 더)만 읽어 옵니다. 응답에서는 시각·`seq` 순으로 놓고 상한을 적습니다.
    pub items: Vec<ActivityItem>,
    /// 세션들입니다. 응답에 실을 것만 골라 내는 일은 [`activity`]가 합니다.
    pub sessions: Vec<SessionTrace>,
}

/// 기간의 활동 데이터를 만듭니다(`GET /api/v1/activity`의 응답).
///
/// - 항목은 [`keep_newest`]가 시각·`seq` 순으로 놓고 상한을 적용합니다.
/// - 세션은 **범위 안에 항목이 있거나 범위 동안 살아 있던** 것입니다([`listed`]).
///   제목·프로젝트·시작 시각은 현재 세션 행의 값이고, `state`·`state_since`는 세션이
///   범위 안에서 처음 보이는 순간의 값입니다([`first_shown`]).
pub fn activity(input: ActivityInput) -> Activity {
    let (items, truncated) = keep_newest(input.items);
    let with_items: HashSet<&str> = items.iter().map(|item| item.session_id.as_str()).collect();
    let mut sessions: Vec<ActivitySession> = input
        .sessions
        .iter()
        .filter(|trace| {
            listed(
                with_items.contains(trace.session_id.as_str()),
                trace.entry.as_ref(),
                &trace.changes,
            )
        })
        .map(|trace| {
            let id8 = id8(&trace.session_id);
            // 살아 있던 세션은 `from`에서의 상태이고, 범위 안에서 생긴 세션은 막 생긴
            // 때의 상태입니다. 둘 다 그 순간을 기준으로 목록과 같은 함수로 정합니다.
            let shown = first_shown(trace.entry.as_ref(), &trace.changes);
            let (state, state_since) = match shown {
                Some((state, at)) => (
                    Some(shown_state(
                        state,
                        at,
                        trace.online,
                        at.max(input.from),
                        input.idle_after,
                    )),
                    Some(at),
                ),
                None => (None, None),
            };
            ActivitySession {
                title: session_title(
                    trace.name.as_deref(),
                    trace.last_prompt.as_deref(),
                    trace.project.as_deref(),
                    &id8,
                ),
                state,
                state_since,
                session_id: trace.session_id.clone(),
                id8,
                host: trace.host.clone(),
                project: trace.project.clone(),
                started_at: trace.started_at,
                ended_at: trace.ended_at,
                kind: trace.kind,
                parent_session_id: trace.parent_session_id.clone(),
            }
        })
        .collect();
    sessions.sort_by(|a, b| {
        a.host
            .cmp(&b.host)
            .then(a.started_at.cmp(&b.started_at))
            .then(a.session_id.cmp(&b.session_id))
    });
    Activity {
        from: input.from,
        to: input.to,
        server_time: input.server_time,
        sessions,
        items,
        truncated,
    }
}

/// 읽어 온 항목을 응답의 차례로 놓고 상한을 적용합니다.
///
/// `newest_first`는 최신 것부터 최대 [`ITEMS_MAX`] + 1개입니다(저장소가 그렇게
/// 읽습니다). 하나 더 있으면 가장 오래된 것을 덜어내고 그 사실을 돌려줍니다. 남은
/// 것의 차례는 시각, 그 다음 `seq`, 그 다음 기기 이름입니다.
pub fn keep_newest(newest_first: Vec<ActivityItem>) -> (Vec<ActivityItem>, bool) {
    let mut items = newest_first;
    items.sort_by(|a, b| {
        a.at.cmp(&b.at)
            .then(a.seq.cmp(&b.seq))
            .then_with(|| a.host.cmp(&b.host))
            .then_with(|| a.kind.tie_rank().cmp(&b.kind.tie_rank()))
    });
    let truncated = items.len() > ITEMS_MAX;
    if truncated {
        items.drain(..items.len() - ITEMS_MAX);
    }
    (items, truncated)
}

/// 세션을 응답에 실을지입니다.
///
/// 범위 안에 항목이 있거나(`with_items`), 범위 동안 살아 있었으면 실습니다. 그래서
/// 범위가 시작하기 전에 끝난 세션은 빠지고, 범위 안에서 끝났거나 그 뒤에 끝난
/// 세션은 남습니다.
pub fn listed(with_items: bool, entry: Option<&SessionChange>, changes: &[SessionChange]) -> bool {
    with_items || lived(entry, changes)
}

/// 범위 동안 살아 있었는지입니다.
///
/// `from`에 살아 있었거나(그때의 상태가 살아 있는 상태입니다) 창 안에서 살아 있는
/// 상태로 바뀌면 참입니다. 죽은 뒤에 범위 안에서 다시 살아난 세션도 여기에 듭니다.
fn lived(entry: Option<&SessionChange>, changes: &[SessionChange]) -> bool {
    entry.is_some_and(|change| is_alive(change.state))
        || changes.iter().any(|change| is_alive(change.state))
}

/// `ended`·`dead`가 아니면 살아 있는 상태입니다.
fn is_alive(state: SessionState) -> bool {
    !matches!(state, SessionState::Ended | SessionState::Dead)
}

/// 세션이 범위 안에서 처음 보이는 순간의 상태와 시각입니다.
///
/// `from` 또는 그 전에 전이가 있으면([`SessionTrace::entry`]) 그것입니다. 없으면
/// 세션은 범위 안에서 생긴 것이므로 창 안의 첫 전이입니다. 둘 다 없으면 `None`입니다.
pub fn first_shown(
    entry: Option<&SessionChange>,
    changes: &[SessionChange],
) -> Option<(SessionState, Timestamp)> {
    entry
        .map(|change| (change.state, change.at))
        .or_else(|| changes.first().map(|change| (change.state, change.at)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccwatch_core::envelope::PROVIDER;

    /// 기준 시각(초)입니다. 시각은 모두 `T0 + n초`입니다.
    const T0: i64 = 1_700_000_000;
    /// 입력 대기가 30분이면 `idle`입니다(설정의 기본값).
    const IDLE: Duration = Duration::minutes(30);
    const MINUTE: i64 = 60;
    const HOUR: i64 = 3_600;

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid")
    }

    fn data(pairs: &[(&str, &str)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), json!(value)))
            .collect()
    }

    /// 이벤트 하나의 항목입니다. 공통 필드는 정해진 값입니다.
    fn item(event: &str, data: Option<&Map<String, Value>>) -> Option<ActivityItem> {
        activity_item(EventRef {
            at: at(T0),
            seq: 7,
            session_id: "caafa479-2eb5-46ea-a355-7cb7625fe2e2",
            host: "mac-a",
            event,
            data,
        })
    }

    fn item_json(event: &str, data: Option<&Map<String, Value>>) -> Value {
        item(event, data).expect("an item").to_json()
    }

    #[test]
    fn the_constants_follow_the_spec() {
        assert_eq!(MAX_RANGE, Duration::hours(24));
        assert_eq!(DEFAULT_RANGE, Duration::minutes(10));
        assert_eq!(ITEMS_MAX, 20_000);
        assert_eq!(TEXT_CHARS, 200);
    }

    #[test]
    fn every_item_event_carries_its_kind_and_its_value() {
        let source = data(&[("source", "resume")]);
        assert_eq!(
            item_json("SessionStart", Some(&source)),
            json!({
                "at": at(T0).to_string(),
                "seq": 7,
                "session_id": "caafa479-2eb5-46ea-a355-7cb7625fe2e2",
                "host": "mac-a",
                "kind": "session_start",
                "source": "resume",
            })
        );
        // 종류마다 붙는 값과 그 키입니다.
        let cases = [
            (
                "SessionEnd",
                "reason",
                vec![("reason", "exit")],
                "session_end",
            ),
            (
                "UserPromptSubmit",
                "text",
                vec![("prompt_excerpt", "진행 상황 알려줘")],
                "user",
            ),
            ("Stop", "", vec![], "assistant"),
            ("StopFailure", "text", vec![("error", "api_error")], "error"),
            (
                "Notification",
                "text",
                vec![("title", "권한이 필요합니다")],
                "notice",
            ),
            (
                "PermissionRequest",
                "tool",
                vec![("tool_name", "Bash")],
                "approval",
            ),
            ("PreToolUse", "tool", vec![("tool_name", "Read")], "tool"),
            (
                "SubagentStart",
                "agent_type",
                vec![("agent_type", "general-purpose")],
                "subagent_start",
            ),
            (
                "SubagentStop",
                "agent_type",
                vec![("agent_type", "Explore")],
                "subagent_stop",
            ),
        ];
        for (event, key, pairs, kind) in cases {
            let json = item_json(event, Some(&data(&pairs)));
            assert_eq!(json["kind"], kind, "{event}");
            if key.is_empty() {
                assert!(
                    json.get("text").is_none()
                        && json.get("tool").is_none()
                        && json.get("agent_type").is_none()
                        && json.get("source").is_none()
                        && json.get("reason").is_none(),
                    "{event}: an answered turn carries nothing: {json}"
                );
            } else {
                assert_eq!(json[key], pairs[0].1, "{event}");
                // 자신의 키만 있습니다.
                let extra = ["text", "tool", "agent_type", "source", "reason"]
                    .into_iter()
                    .filter(|name| *name != key && json.get(*name).is_some())
                    .collect::<Vec<_>>();
                assert!(extra.is_empty(), "{event}: {extra:?} in {json}");
            }
        }
        // 글은 앞뒤 공백만 뗀 저장된 글입니다(줄 안의 모양은 그대로, M6 타임라인과 같습니다).
        let prompt = data(&[("prompt_excerpt", "  프롬프트\n  둘째 줄  ")]);
        assert_eq!(
            item_json("UserPromptSubmit", Some(&prompt))["text"],
            "프롬프트\n  둘째 줄"
        );
    }

    #[test]
    fn other_events_are_not_items() {
        for event in [
            "PostToolUse",
            "PostToolUseFailure",
            "PermissionDenied",
            "PreCompact",
            "PostCompact",
            "CwdChanged",
            "SessionStart ",
            "stop",
            "",
        ] {
            assert!(item(event, None).is_none(), "{event:?}");
        }
        // 항목이 되는 이벤트는 `data`가 없어도(못 읽은 행, 수집 꺼짐) 항목입니다.
        for event in ITEM_EVENTS {
            let json = item_json(event, None);
            assert!(json["kind"].is_string(), "{event}");
            assert!(
                ["text", "tool", "agent_type", "source", "reason"]
                    .into_iter()
                    .all(|key| json.get(key).is_none()),
                "{event}: {json}"
            );
        }
        // 표와 바꾸는 함수가 같은 이름을 셉니다.
        for event in ITEM_EVENTS {
            assert!(item_body(event, None).is_some(), "{event} is an item");
        }
    }

    #[test]
    fn values_that_are_missing_or_blank_are_absent() {
        // (이벤트, `data`의 키, 응답의 키)입니다.
        let kinds = [
            ("SessionStart", "source", "source"),
            ("SessionEnd", "reason", "reason"),
            ("UserPromptSubmit", "prompt_excerpt", "text"),
            ("StopFailure", "error", "text"),
            ("PermissionRequest", "tool_name", "tool"),
            ("PreToolUse", "tool_name", "tool"),
            ("SubagentStart", "agent_type", "agent_type"),
            ("SubagentStop", "agent_type", "agent_type"),
        ];
        for (event, key, shown) in kinds {
            for blank in [
                json!(""),
                json!("  \t\n "),
                json!(null),
                json!(42),
                json!(["x"]),
            ] {
                let json = item_json(event, Some(&Map::from_iter([(key.to_owned(), blank)])));
                assert!(json.get(shown).is_none(), "{event}: {json}");
            }
            // 앞뒤 공백은 뗍니다.
            let json = item_json(event, Some(&data(&[(key, "  값  ")])));
            assert_eq!(json[shown], "값", "{event}");
            // 자기 필드가 아니면 값이 되지 않습니다.
            let others: Vec<(&str, &str)> = [
                ("message", "글"),
                ("prompt_excerpt", "글"),
                ("title", "글"),
                ("error", "글"),
                ("source", "startup"),
                ("reason", "exit"),
                ("tool_name", "Bash"),
                ("agent_type", "Explore"),
            ]
            .into_iter()
            .filter(|(name, _)| *name != key)
            .collect();
            let json = item_json(event, Some(&data(&others)));
            assert!(json.get(shown).is_none(), "{event}: {json}");
        }
        // 하네스가 주입한 메시지는 글이 아니라 종류만 있습니다. 사용자 항목에는 글이 없습니다.
        let system = data(&[("prompt_kind", "system")]);
        let json = item_json("UserPromptSubmit", Some(&system));
        assert_eq!(json["kind"], "user");
        assert!(json.get("text").is_none());
    }

    #[test]
    fn the_notice_text_joins_the_title_and_the_message() {
        let notice =
            |pairs: &[(&str, &str)]| item_json("Notification", Some(&data(pairs)))["text"].clone();
        assert_eq!(
            notice(&[
                ("title", "권한이 필요합니다"),
                ("message", "Bash 를 쓰려고 합니다")
            ]),
            "권한이 필요합니다 — Bash 를 쓰려고 합니다"
        );
        // 둘이 같으면 하나만 둡니다(앞뒤 공백을 뗀 뒤에 비교합니다).
        assert_eq!(
            notice(&[("title", " 같은 글 "), ("message", "같은 글")]),
            "같은 글"
        );
        assert_eq!(notice(&[("title", "제목만")]), "제목만");
        assert_eq!(notice(&[("message", "내용만")]), "내용만");
        // 둘 다 없으면 글이 없는 알림입니다.
        assert_eq!(
            notice(&[("notification_type", "permission_prompt")]),
            Value::Null
        );
    }

    #[test]
    fn the_text_is_cut_at_two_hundred_chars_with_an_ellipsis() {
        let long = "가".repeat(201);
        assert_eq!(cut_text(&"가".repeat(199)), "가".repeat(199));
        assert_eq!(cut_text(&"가".repeat(200)), "가".repeat(200));
        assert_eq!(cut_text(&long), format!("{}…", "가".repeat(200)));
        assert_eq!(cut_text("짧다"), "짧다");
        assert_eq!(cut_text(""), "");
        // 자르는 단위는 글자(스칼라 값)이고 "…"는 길이에 더해집니다.
        let family = "👨‍👩‍👧‍👦".repeat(100);
        let cut = cut_text(&family);
        assert_eq!(cut.chars().count(), 201);
        assert!(cut.ends_with('…'));
        // 항목에서는 글을 가진 세 종류만 잘립니다. 식별자는 자르지 않습니다.
        let error = data(&[("error", long.as_str())]);
        let json = item_json("StopFailure", Some(&error));
        assert_eq!(json["text"], format!("{}…", "가".repeat(200)));
        let tool = data(&[("tool_name", long.as_str())]);
        assert_eq!(item_json("PreToolUse", Some(&tool))["tool"], long);
        let reason = data(&[("reason", long.as_str())]);
        assert_eq!(item_json("SessionEnd", Some(&reason))["reason"], long);
        // 알림은 제목과 내용을 합친 뒤에 자릅니다(190자 + ` — ` 3자 + 7자).
        let notice = data(&[
            ("title", "제".repeat(190).as_str()),
            ("message", "내".repeat(30).as_str()),
        ]);
        assert_eq!(
            item_json("Notification", Some(&notice))["text"],
            format!("{} — {}…", "제".repeat(190), "내".repeat(7))
        );
    }

    #[test]
    fn the_sse_event_is_the_item_with_the_title_and_the_project() {
        let sent = item(
            "UserPromptSubmit",
            Some(&data(&[("prompt_excerpt", "진행 상황 알려줘")])),
        )
        .expect("an item");
        let event = ActivityEvent::new(sent, None, None, Some("~/working/ccwatch"));
        assert_eq!(
            event.to_json(),
            json!({
                "at": at(T0).to_string(),
                "seq": 7,
                "session_id": "caafa479-2eb5-46ea-a355-7cb7625fe2e2",
                "host": "mac-a",
                "kind": "user",
                "text": "진행 상황 알려줘",
                "title": "ccwatch · caafa479",
                "project": "~/working/ccwatch",
            })
        );
        // 차례는 항목의 필드 다음에 `title`·`project`입니다.
        let json = event.to_json();
        let keys: Vec<&str> = json
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "at",
                "seq",
                "session_id",
                "host",
                "kind",
                "text",
                "title",
                "project"
            ]
        );
        // 제목은 타임라인과 같은 차례(이름 → 프롬프트 첫 줄 → 프로젝트 · id8)입니다.
        let bare = item("Stop", None).expect("an item");
        let prompted =
            ActivityEvent::new(bare, None, Some("\n프롬프트 첫 줄\n둘째 줄"), None).to_json();
        assert_eq!(prompted["title"], "프롬프트 첫 줄");
        let bare = item("Stop", None).expect("an item");
        let json = ActivityEvent::new(bare, Some("이름"), None, None).to_json();
        assert_eq!(json["title"], "이름");
        assert_eq!(json["project"], Value::Null);
    }

    #[test]
    fn an_envelope_becomes_the_same_item_as_a_stored_row() {
        let mut envelope = Envelope {
            v: 1,
            provider: PROVIDER.to_owned(),
            host: "mac-a".to_owned(),
            seq: 812,
            ts: at(T0 + 5),
            claude_pid: None,
            proc_start: None,
            parent_claude_pid: None,
            parent_proc_start: None,
            entrypoint: None,
            event: "PreToolUse".to_owned(),
            session_id: "s-1".to_owned(),
            cwd: String::new(),
            data: data(&[("tool_name", "Bash"), ("permission_mode", "default")]),
        };
        let from_envelope = activity_item(EventRef::envelope(&envelope, "mac-a"));
        let stored = activity_item(EventRef {
            at: envelope.ts,
            seq: envelope.seq,
            session_id: &envelope.session_id,
            host: &envelope.host,
            event: &envelope.event,
            data: Some(&envelope.data),
        });
        assert_eq!(from_envelope, stored);
        assert_eq!(
            stored.map(|item| item.to_json()),
            Some(json!({
                "at": at(T0 + 5).to_string(),
                "seq": 812,
                "session_id": "s-1",
                "host": "mac-a",
                "kind": "tool",
                "tool": "Bash",
            }))
        );
        // 항목이 아닌 봉투는 보내지 않습니다.
        envelope.event = "PostToolUse".to_owned();
        assert!(activity_item(EventRef::envelope(&envelope, "mac-a")).is_none());
    }

    /// 읽어 온 항목 하나입니다(최신 것부터 줄을 세우는 시험용). 시각은 `T0 + secs`입니다.
    fn read(secs: i64, seq: u64, session: &str) -> ActivityItem {
        activity_item(EventRef {
            at: at(T0 + secs),
            seq,
            session_id: session,
            host: "mac-b",
            event: "PreToolUse",
            data: None,
        })
        .expect("an item")
    }

    #[test]
    fn the_items_are_in_time_then_seq_order_and_only_the_newest_are_kept() {
        // 최신 것부터 온 항목은 시각, 그 다음 `seq` 순으로 돌아갑니다.
        let newest_first = vec![
            read(30, 9, "b"),
            read(20, 5, "a"),
            read(20, 2, "a"),
            read(10, 1, "a"),
        ];
        let (items, truncated) = keep_newest(newest_first);
        assert!(!truncated);
        let order: Vec<(i64, u64)> = items
            .iter()
            .map(|item| (item.at.unix_timestamp() - T0, item.seq))
            .collect();
        assert_eq!(order, [(10, 1), (20, 2), (20, 5), (30, 9)]);
        let (items, truncated) = keep_newest(Vec::new());
        assert!(items.is_empty() && !truncated);

        // 상한을 넘으면 최신 쪽만 남고 그 사실이 적힙니다. 정확히 상한은 잘리지 않습니다.
        let mut exactly: Vec<ActivityItem> = (0..ITEMS_MAX)
            .map(|index| {
                read(
                    i64::try_from(index).expect("small"),
                    u64::try_from(index).expect("small"),
                    "s",
                )
            })
            .collect();
        exactly.reverse();
        let (items, truncated) = keep_newest(exactly.clone());
        assert_eq!(items.len(), ITEMS_MAX);
        assert!(!truncated, "exactly the limit is not cut");
        assert_eq!(items.first().map(|item| item.seq), Some(0));
        // 하나 더 있으면 가장 오래된 것이 빠지고 그 사실이 적힙니다. 남은 것은
        // 차례 그대로입니다.
        let newest = i64::try_from(ITEMS_MAX).expect("small");
        let mut over = exactly;
        over.insert(
            0,
            read(newest, u64::try_from(ITEMS_MAX).expect("small"), "s"),
        );
        let (items, truncated) = keep_newest(over);
        assert!(truncated);
        assert_eq!(items.len(), ITEMS_MAX);
        assert_eq!(
            items.first().map(|item| item.seq),
            Some(1),
            "the oldest one is dropped"
        );
        assert_eq!(
            items.last().map(|item| item.seq),
            Some(u64::try_from(ITEMS_MAX).expect("small"))
        );
        assert_eq!(ITEMS_MAX, 20_000);
    }

    fn change(secs: i64, state: SessionState) -> SessionChange {
        SessionChange {
            at: at(T0 + secs),
            state,
        }
    }

    /// 0초에 `mac-b`에서 시작한 세션입니다. 이름은 세션 id 그대로입니다.
    fn trace(
        session: &str,
        entry: Option<SessionChange>,
        changes: Vec<SessionChange>,
    ) -> SessionTrace {
        SessionTrace {
            session_id: format!("{session}-0123-4567"),
            host: "mac-b".to_owned(),
            project: Some("~/working/a/b".to_owned()),
            name: Some(session.to_owned()),
            last_prompt: None,
            kind: SessionKind::Interactive,
            parent_session_id: None,
            started_at: at(T0),
            ended_at: None,
            entry,
            changes,
            online: true,
        }
    }

    /// 세션 없이 항목만 있는 입력입니다. 창은 `T0 + from`부터 `T0 + to`까지입니다.
    fn input(from: i64, to: i64, items: Vec<ActivityItem>) -> ActivityInput {
        ActivityInput {
            from: at(T0 + from),
            to: at(T0 + to),
            server_time: at(T0 + to),
            idle_after: IDLE,
            items,
            sessions: Vec::new(),
        }
    }

    /// 응답을 (from, to, server_time, 세션 id들, 항목의 (시각, seq)들, truncated)로
    /// 옮깁니다. 시각은 `T0`부터의 초입니다.
    type Shown = (i64, i64, i64, Vec<String>, Vec<(i64, u64)>, bool);

    fn shown(value: &Activity) -> Shown {
        (
            value.from.unix_timestamp() - T0,
            value.to.unix_timestamp() - T0,
            value.server_time.unix_timestamp() - T0,
            value
                .sessions
                .iter()
                .map(|session| session.name_of())
                .collect(),
            value
                .items
                .iter()
                .map(|item| (item.at.unix_timestamp() - T0, item.seq))
                .collect(),
            value.truncated,
        )
    }

    impl ActivitySession {
        /// 시험에서 세션을 가리키는 이름입니다(세션 id에서 뒤의 `-0123-4567`을 뺀 것).
        fn name_of(&self) -> String {
            self.session_id
                .strip_suffix("-0123-4567")
                .unwrap_or_default()
                .to_owned()
        }
    }

    #[test]
    fn the_response_echoes_the_range_and_lists_the_items_in_order() {
        let sessions = vec![
            trace(
                "alive",
                Some(change(-HOUR, SessionState::Working)),
                Vec::new(),
            ),
            trace(
                "gone",
                Some(change(-2 * HOUR, SessionState::Ended)),
                Vec::new(),
            ),
        ];
        let value = activity(ActivityInput {
            items: vec![read(30, 9, "alive"), read(10, 1, "alive")],
            sessions,
            ..input(0, 100, Vec::new())
        });
        assert_eq!(
            shown(&value),
            (
                0,
                100,
                100,
                vec!["alive".to_owned()],
                vec![(10, 1), (30, 9)],
                false
            )
        );
        // 응답의 JSON 모양은 명세 그대로입니다.
        let json = serde_json::to_value(&value).expect("serializable");
        assert_eq!(
            json,
            json!({
                "from": at(T0).to_string(),
                "to": at(T0 + 100).to_string(),
                "server_time": at(T0 + 100).to_string(),
                "sessions": [{
                    "session_id": "alive-0123-4567",
                    "id8": "alive-01",
                    "host": "mac-b",
                    "project": "~/working/a/b",
                    "title": "alive",
                    "state": "working",
                    "state_since": at(T0 - HOUR).to_string(),
                    "started_at": at(T0).to_string(),
                    "ended_at": null,
                }],
                "items": [
                    {"at": at(T0 + 10).to_string(), "seq": 1, "session_id": "alive",
                     "host": "mac-b", "kind": "tool"},
                    {"at": at(T0 + 30).to_string(), "seq": 9, "session_id": "alive",
                     "host": "mac-b", "kind": "tool"},
                ],
                "truncated": false,
            })
        );
    }

    #[test]
    fn sessions_are_those_with_items_or_alive_during_the_range() {
        use SessionState as S;
        let ended_inside = trace(
            "ended-inside",
            Some(change(-HOUR, S::Working)),
            vec![change(50, S::Ended)],
        );
        let mut ended_before = trace(
            "ended-before",
            Some(change(-3 * HOUR, S::Ended)),
            Vec::new(),
        );
        ended_before.ended_at = Some(at(T0 - 3 * HOUR));
        let revived = trace(
            "revived",
            Some(change(-3 * HOUR, S::Dead)),
            vec![change(20, S::Starting), change(30, S::Working)],
        );
        let born = trace("born", None, vec![change(40, S::Starting)]);
        let still_dead = trace("still-dead", Some(change(-HOUR, S::Dead)), Vec::new());
        let mut quiet = trace("quiet", Some(change(-HOUR, S::WaitingInput)), Vec::new());
        // 항목이 없어도 범위 동안 살아 있던 세션은 실립니다(하트비트로만 아는 세션).
        quiet.name = None;
        quiet.last_prompt = Some("\n마지막 프롬프트\n둘째 줄".to_owned());
        let sessions = vec![ended_inside, ended_before, revived, born, still_dead, quiet];
        // 범위 안에서 끝났거나 살아 있던 세션만 남습니다. 순서는 기기 → 시작 시각 →
        // 세션 id입니다(모두 같은 기기이고 같은 시각에 시작했으니 세션 id 순).
        let value = activity(ActivityInput {
            sessions,
            ..input(0, 100, Vec::new())
        });
        assert_eq!(
            shown(&value).3,
            ["born", "ended-inside", "quiet", "revived"]
        );
        // 제목은 이름 → 마지막 프롬프트 첫 줄 차례입니다.
        let titles: Vec<(String, String)> = value
            .sessions
            .iter()
            .map(|session| (session.name_of(), session.title.clone()))
            .collect();
        assert_eq!(
            titles,
            [
                ("born".to_owned(), "born".to_owned()),
                ("ended-inside".to_owned(), "ended-inside".to_owned()),
                ("quiet".to_owned(), "마지막 프롬프트".to_owned()),
                ("revived".to_owned(), "revived".to_owned()),
            ]
        );
        assert!(listed(true, Some(&change(-HOUR, S::Ended)), &[]));
        assert!(!listed(false, Some(&change(-HOUR, S::Ended)), &[]));

        // 항목이 있는 세션은 살아 있지 않아도 실립니다. 끝난 세션은 `from`의 상태(끝남)
        // 그대로이고, 전이가 하나도 없는 세션 행은 상태도 없습니다(있을 수 없는 일입니다).
        let gone = trace("gone", None, Vec::new());
        let ended = trace("ended-before", Some(change(-HOUR, S::Ended)), Vec::new());
        let value = activity(ActivityInput {
            items: vec![
                read(10, 1, "gone-0123-4567"),
                read(20, 2, "ended-before-0123-4567"),
            ],
            sessions: vec![gone, ended],
            ..input(0, 100, Vec::new())
        });
        assert_eq!(shown(&value).3, ["ended-before", "gone"]);
        let json = serde_json::to_value(&value).expect("serializable");
        assert_eq!(json["sessions"][0]["state"], "ended");
        assert_eq!(
            json["sessions"][0]["state_since"],
            at(T0 - HOUR).to_string()
        );
        assert_eq!(json["sessions"][1]["state"], Value::Null);
        assert_eq!(json["sessions"][1]["state_since"], Value::Null);
    }

    /// 상태 시험의 한 경우입니다: (세션, `from` 전의 마지막 전이, 창 안의 전이, 기기
    /// 접속, 기대하는 상태, 기대하는 `state_since`).
    type Case = (
        &'static str,
        Option<SessionChange>,
        Vec<SessionChange>,
        bool,
        &'static str,
        i64,
    );

    #[test]
    fn the_state_is_where_the_session_first_shows_in_the_range() {
        use SessionState as S;
        let cases: [Case; 7] = [
            // `from` 때 작업 중이었고 지금은 입력 대기입니다. 띠는 `from`의 값으로 칠합니다.
            (
                "working-then-waiting",
                Some(change(-HOUR, S::Working)),
                vec![change(70, S::WaitingInput)],
                true,
                "working",
                -HOUR,
            ),
            // 입력 대기가 30분을 넘긴 뒤 `from`이 됐으면 `idle`입니다(목록과 같은 규칙).
            (
                "idle",
                Some(change(-HOUR, S::WaitingInput)),
                Vec::new(),
                true,
                "idle",
                -HOUR,
            ),
            (
                "still-waiting",
                Some(change(-MINUTE, S::WaitingInput)),
                Vec::new(),
                true,
                "waiting_input",
                -MINUTE,
            ),
            // `from`에 기기가 끊겨 있으면 살아 있는 상태는 `unknown`입니다.
            (
                "offline",
                Some(change(-HOUR, S::Working)),
                Vec::new(),
                false,
                "unknown",
                -HOUR,
            ),
            // 끝난 세션은 목록과 같이 끊겨도 그대로입니다.
            (
                "dead-offline",
                Some(change(-HOUR, S::Dead)),
                vec![change(10, S::Starting)],
                false,
                "dead",
                -HOUR,
            ),
            // 범위 안에서 생긴 세션은 첫 전이의 상태·시각입니다.
            (
                "born",
                None,
                vec![change(40, S::Starting), change(45, S::Working)],
                true,
                "starting",
                40,
            ),
            // 죽은 뒤에 범위 안에서 살아났으면 띠는 죽은 상태에서 시작합니다.
            (
                "revived",
                Some(change(-HOUR, S::Dead)),
                vec![change(20, S::Starting)],
                true,
                "dead",
                -HOUR,
            ),
        ];
        let sessions = cases
            .iter()
            .map(|(session, entry, changes, online, _, _)| SessionTrace {
                online: *online,
                ..trace(session, entry.clone(), changes.clone())
            })
            .collect();
        let value = activity(ActivityInput {
            sessions,
            ..input(0, 100, Vec::new())
        });
        for (session, _, _, _, state, since) in cases {
            let row = value
                .sessions
                .iter()
                .find(|row| row.name_of() == session)
                .unwrap_or_else(|| panic!("no row for {session}"));
            assert_eq!(
                row.state.map(|state| state.to_string()),
                Some(state.to_owned()),
                "{session}"
            );
            assert_eq!(
                row.state_since.map(|at| at.unix_timestamp() - T0),
                Some(since),
                "{session}"
            );
        }
    }

    #[test]
    fn sessions_are_sorted_by_host_then_start_time() {
        let mut late = trace(
            "late",
            Some(change(-HOUR, SessionState::Working)),
            Vec::new(),
        );
        late.started_at = at(T0 + 50);
        let mut other = trace(
            "other",
            Some(change(-HOUR, SessionState::Working)),
            Vec::new(),
        );
        other.host = "mac-c".to_owned();
        let early = trace(
            "early",
            Some(change(-HOUR, SessionState::Working)),
            Vec::new(),
        );
        let mut z = trace("z", Some(change(-HOUR, SessionState::Working)), Vec::new());
        z.started_at = at(T0 + 50);
        let value = activity(ActivityInput {
            sessions: vec![late, other, z, early],
            ..input(0, 100, Vec::new())
        });
        assert_eq!(shown(&value).3, ["early", "late", "z", "other"]);
    }

    #[test]
    fn session_message_item_serializes_link_fields_and_follows_user_item() {
        use crate::links::MatchedBy;
        use crate::links::SenderKind;

        let msg = ActivityItem::session_message(
            at(T0 + 10),
            5,
            "mac-b".to_owned(),
            SessionMessageMeta {
                link_id: 42,
                receiver_session: "rx-session".to_owned(),
                sender_session: Some("tx-session".to_owned()),
                sender_label: "보낸 세션".to_owned(),
                sender_kind: SenderKind::Session,
                matched_by: MatchedBy::NameTool,
            },
        );
        assert_eq!(
            msg.to_json(),
            json!({
                "at": at(T0 + 10).to_string(),
                "seq": 5,
                "session_id": "rx-session",
                "host": "mac-b",
                "kind": "session_message",
                "link_id": 42,
                "receiver_session": "rx-session",
                "sender_session": "tx-session",
                "sender_label": "보낸 세션",
                "sender_kind": "session",
                "matched_by": "name+tool",
            })
        );
        // 같은 `(at, seq, host)`일 때 `user` 항목 뒤에 `session_message`가 옵니다.
        let user = activity_item(EventRef {
            at: at(T0 + 10),
            seq: 5,
            session_id: "rx-session",
            host: "mac-b",
            event: "UserPromptSubmit",
            data: Some(&data(&[("prompt_excerpt", "hello")])),
        })
        .expect("user");
        let (ordered, truncated) = keep_newest(vec![msg, user]);
        assert!(!truncated);
        assert_eq!(
            ordered
                .iter()
                .map(|item| item.kind)
                .collect::<Vec<ItemKind>>(),
            [ItemKind::User, ItemKind::SessionMessage]
        );
    }
}
