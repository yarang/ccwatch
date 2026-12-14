//! 저장소: 이벤트·세션·기기의 상태를 SQLite로 유지하고 바뀐 것을 SSE로 알립니다.
//!
//! 모든 쓰기 작업은 한 트랜잭션 안에서 끝나고, **같은 잠금 안에서** SSE 메시지를
//! 발행합니다. 잠금을 풀고 발행하면 두 요청이 메시지 순서를 바꿔 보낼 수 있어,
//! 화면이 마지막에 옛 상태로 덮일 수 있기 때문입니다.
//!
//! - [`Store::ingest`]: `(host_id, seq)`로 중복을 버리고 새로 저장한 것만 감소기에
//!   접습니다. 계보(§5.3)도 여기서 잇습니다.
//! - [`Store::heartbeat`]: 기기를 `online`으로 두고, 하트비트의 프로세스 목록을
//!   세션과 대조합니다(대조 작업, M2 §1). 모르는 살아 있는 세션을 만들고, 다른
//!   프로세스에서 이어 간 세션을 살리고, 2회 연속 없으면 `dead`로 둡니다(§6.2).
//! - [`Store::mark_offline_hosts`]: 90초 하트비트가 없는 기기를 `offline`으로
//!   둡니다(§6.3).
//! - [`Store::ack`]: `dead`·`errored` 세션을 "확인함"으로 표시합니다(M2 §2).
//! - 하위 실행의 부모 찾기(M9 2단계): [`Store::ingest`]가 봉투의
//!   `parent_claude_pid`·`parent_proc_start`로 **같은 기기**의 부모 세션을 찾아
//!   `sessions.parent_session_id`에 잇고 `lineage_kind = 'spawned'`로 적습니다
//!   ([`link_spawned_children`]). 한 번 정해진 부모는 바꾸지 않습니다. 세션 JSON에는
//!   `kind`(임시 실행·대화형)과, 자식이 있는 행에만 `children`(자식 수, 그중 살아 있는
//!   수)이 있습니다. 자식이 처음 이어지거나 살아 있게·끝나게 바뀌면 부모 행도 다시
//!   알립니다.
//! - [`Store::session_detail`]·[`Store::session_events`]: 세션 상세 화면이 읽습니다
//!   (M2 §3).
//! - [`Store::sessions_json`]·[`Store::hosts_json`]: 화면이 읽는 목록입니다.
//!   `display_state`는 읽을 때 정합니다.
//! - [`Store::retain`]: 보관 기간이 지난 이벤트·세션·알림 기록·원격 조작 기록을
//!   지웁니다.
//! - [`Store::map_snapshot`]·[`Store::timeline`]: 세션 맵이 읽는 시점의 구조와 상태
//!   구간입니다(M6). 하위 모듈 [`map`]이 DB의 행을 순수 모델([`crate::map`])으로
//!   넘깁니다.
//! - [`Store::activity`]: 흐름 보기가 읽는 기간의 활동 데이터입니다(M7 §1.3). 하위
//!   모듈 [`activity`]가 DB의 행을 순수 모델([`crate::activity`])으로 넘깁니다.
//!   실시간은 [`Store::ingest`]가 항목마다 SSE `activity` 메시지를 냅니다. 둘 다
//!   이벤트를 항목으로 바꾸는 함수가 같아(`crate::activity::activity_item`) SSE로
//!   받은 항목과 다시 읽은 항목이 어긋나지 않습니다.
//!
//! 원격 조작(요청 받기·기기에 건네기·결과 적기·만료·이력)은 하위 모듈 [`actions`]에
//! 있습니다. 모든 쓰기가 같은 규칙을 따릅니다. 한 트랜잭션 안에서 끝내고, 커밋한
//! 뒤 같은 잠금 안에서 SSE 메시지를 냅니다.
//!
//! 알림 행의 추가는 하위 모듈 [`alerts`]에 있습니다. 상태가 바뀌는 트랜잭션 안에서
//! `INSERT OR IGNORE`로 들어가므로 허브가 다시 시작해도 빠지거나 반복되지 않습니다.
//!
//! 상태가 바뀐 순간은 하위 모듈 [`transitions`]이 같은 트랜잭션 안에서
//! `transitions` 표에 적습니다(M6). 위의 쓰기 작업이 상태를 바꿀 때마다 부릅니다.
//!
//! 설정에 딸린 작은 값(지금은 Mattermost 고정 상태 글의 id)은 하위 모듈 [`kv`]의
//! `kv` 표에 글로 둡니다.
//!
//! 토큰 사용량(M8)의 누계 표 `usage`는 하위 모듈 [`usage`]에 있습니다. 기기가 보낸
//! 묶음별 누계를 덮어쓰고, 기기·모델·날짜·세션으로 묶어 읽고, 400일이 지나면
//! 지웁니다([`Store::retain`]). 세션 목록·상세의 JSON에는 사용량 행이 있는 세션에만
//! `usage` 키(모델별 합계)가 붙습니다.

pub mod actions;
pub mod activity;
pub mod alerts;
pub mod detail;
pub mod ghost;
pub mod kv;
pub mod links;
pub mod map;
mod transitions;
pub mod usage;

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;

use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::envelope::format_proc_start_seconds;
use ccwatch_core::envelope::sanitize_entrypoint;
use ccwatch_core::state::DisplayState;
use ccwatch_core::state::SessionState;
use ccwatch_core::state::SessionView;
use ccwatch_core::state::apply;
use ccwatch_core::state::mark_dead;
use ccwatch_core::wire::Heartbeat;
use ccwatch_core::wire::IngestBody;
use ccwatch_core::wire::IngestResponse;
use ccwatch_core::wire::Process;
use rusqlite::Connection;
use rusqlite::OptionalExtension;
use rusqlite::Row;
use rusqlite::TransactionBehavior;
use rusqlite::params;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;
use time::Duration;
use tokio::sync::broadcast;

use crate::activity::ActivityEvent;
use crate::activity::ActivityItem;
use crate::activity::EventRef;
use crate::activity::activity_item;
use crate::config::HostEntry;
use crate::db;
use crate::error::HubError;
use crate::notify::AlertKind;
use crate::project::project_of;
use crate::sse::CHANNEL_CAPACITY;
use crate::sse::SseMessage;
use crate::store::alerts::AlertOptions;
use crate::store::alerts::NewAlert;
use crate::store::alerts::is_backlog;
use crate::store::detail::parent_of;
use crate::usage::ProviderRule;
use crate::usage::Providers;

/// 프로세스가 하트비트에서 **2회 연속** 없으면 `dead`입니다(§6.2-2).
///
/// 1회로 판정하지 않습니다. 막 끝난 세션의 SessionEnd가 다음 배치로 올 수 있기
/// 때문입니다.
pub const MISSING_BEATS_FOR_DEAD: i64 = 2;

/// 알림 기록의 보관 기간입니다(M2 §5: 90일).
pub const NOTIFICATIONS_KEEP: Duration = Duration::days(90);

/// 기기의 세분화된 연결 상태(`presence`)에서 `online`으로 보는 하트비트 경과 상한입니다(M11 1단계: 2분).
pub const PRESENCE_ONLINE_WINDOW: Duration = Duration::minutes(2);

/// 기기의 세분화된 연결 상태(`presence`)에서 `stale`로 보는 하트비트 경과 상한입니다(M11 1단계: 1시간).
/// 이 시간을 넘으면 `offline`입니다.
pub const PRESENCE_STALE_WINDOW: Duration = Duration::hours(1);

/// `GET /api/v1/hosts`의 `sessions_24h`가 세는 기간입니다(M11 1단계: 24시간).
pub const SESSIONS_24H_WINDOW: Duration = Duration::hours(24);

/// 기기의 세분화된 연결 상태입니다(`GET /api/v1/hosts`의 `presence`, M11 1단계).
///
/// 기존 `status`(`online`·`offline`)는 감시 작업자(90초)·알림·원격 조작 허용·세션
/// `unknown` 판정과 묶여 있으므로 그대로 두고, 화면과 필터가 쓸 4단계 상태를 따로 둡니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostPresence {
    /// 마지막 하트비트가 2분 안입니다.
    Online,
    /// 마지막 하트비트가 2분 초과~1시간 안입니다.
    Stale,
    /// 마지막 하트비트가 1시간을 넘었습니다.
    Offline,
    /// 등록만 되고 아직 하트비트를 받은 적이 없습니다.
    Never,
}

impl HostPresence {
    /// API·필터에서 쓰는 이름입니다.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Stale => "stale",
            Self::Offline => "offline",
            Self::Never => "never",
        }
    }

    /// 이름을 상태로 되읽습니다. 모르는 이름은 `None`입니다.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "online" => Some(Self::Online),
            "stale" => Some(Self::Stale),
            "offline" => Some(Self::Offline),
            "never" => Some(Self::Never),
            _ => None,
        }
    }

    /// 마지막 하트비트 시각과 현재 시각으로 세분화된 상태를 계산합니다.
    pub fn derive(last_heartbeat_at: Option<Timestamp>, now: Timestamp) -> Self {
        let Some(beat) = last_heartbeat_at else {
            return Self::Never;
        };
        let elapsed = now.as_offset_datetime() - beat.as_offset_datetime();
        if elapsed <= PRESENCE_ONLINE_WINDOW {
            Self::Online
        } else if elapsed <= PRESENCE_STALE_WINDOW {
            Self::Stale
        } else {
            Self::Offline
        }
    }
}

/// `GET /api/v1/hosts`의 걸러내기 조건입니다(M11 1단계).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostFilter {
    /// `group`과 글자까지 같은 기기만 남깁니다.
    pub group: Option<String>,
    /// `presence`(`online`·`stale`·`offline`·`never`)가 같은 기기만 남깁니다.
    pub presence: Option<HostPresence>,
    /// 기존 `status`(`Some(true)` = `online`, `Some(false)` = `offline`)가 같은 기기만 남깁니다.
    pub status: Option<bool>,
    /// `arch`와 글자까지 같은 기기만 남깁니다.
    pub arch: Option<String>,
    /// 참이면 `outdated == Some(true)`인 기기만 남깁니다.
    pub outdated_only: bool,
    /// `name`·`display_name`·`note` 중 하나에 대소문자 구분 없이 포함된 기기만 남깁니다.
    pub q: Option<String>,
}

/// `hub.toml`의 `[[hosts]]` 항목에서 API 응답에 싣는 메타데이터입니다(토큰 해시 제외).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct HostMeta {
    group: Option<String>,
    display_name: Option<String>,
    note: Option<String>,
}

/// 에이전트 버전이 허브 버전과 다른지(`outdated`) 판정합니다(M11 1단계).
///
/// 두 버전이 모두 알려져 있고(비어 있지 않고) 다르면 `Some(true)`, 같으면 `Some(false)`,
/// 어느 한쪽이라도 모르면 `None`입니다.
pub fn is_outdated(agent_version: Option<&str>, hub_version: &str) -> Option<bool> {
    let hub = non_empty(Some(hub_version))?;
    let agent = non_empty(agent_version)?;
    Some(agent != hub)
}

/// 세션을 처음 알게 된 경로입니다(`sessions.origin`).
///
/// 이벤트로 알게 된 세션은 `events`, 하트비트의 프로세스 목록으로 먼저 알게 된 세션은
/// `heartbeat`입니다. 화면은 `heartbeat`인 채 아직 이벤트가 없는 세션에 "발견됨"을
/// 붙여, 관찰된 것이 아니라 발견된 것임을 보여 줍니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// 이벤트로 먼저 알게 됐습니다(M1 행의 기본값).
    Events,
    /// 하트비트의 프로세스 목록으로 먼저 알게 됐습니다(M2 §1-1).
    Heartbeat,
}

impl Origin {
    /// `origin` 열에 적는 이름입니다.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Events => "events",
            Self::Heartbeat => "heartbeat",
        }
    }

    /// `origin` 열의 이름을 되읽습니다. 모르는 이름은 `events`로 봅니다.
    fn parse(text: &str) -> Self {
        match text {
            "heartbeat" => Self::Heartbeat,
            _ => Self::Events,
        }
    }
}

/// 아직 이벤트를 하나도 받지 않은 세션의 `last_event_at`입니다.
///
/// 열과 `view_json`의 `last_event_at`은 `NOT NULL`이라, 이벤트가 없다는 사실을 이
/// 시각으로 적어 둡니다. 실제 hook이 1970년에 실행됐을 리 없으므로 모호하지 않습니다.
/// 화면·API에는 `null`로 보입니다.
pub const NO_EVENTS_AT: Timestamp = Timestamp::UNIX_EPOCH;

/// `claude -p`처럼 프롬프트를 받아 돌고 끝나는 실행의 진입점입니다(M9 2단계).
///
/// Claude Code가 세션 레지스트리에 적는 이름 그대로입니다. 이 값을 가진 세션이
/// 임시 실행([`SessionKind::Headless`])입니다.
pub const HEADLESS_ENTRYPOINT: &str = "sdk-cli";

/// 다른 프로세스가 이 세션을 띄웠음을 나타내는 `lineage_kind`입니다(M9 2단계).
///
/// `clear`·`compact`(§5.3)와 `resume`(M2 §1)은 다른 뜻입니다. 이 값을 가진 세션도
/// 임시 실행([`SessionKind::Headless`])입니다. Claude Desktop 세션의 Bash 도구에서
/// `env -i` 없이 띄운 `claude -p`는 부모의 `CLAUDE_CODE_ENTRYPOINT=claude-desktop`을
/// 물려받아 하트비트 전까지 진입점이 `claude-desktop`으로 남지만, 부모 프로세스 연결
/// (`lineage_kind = 'spawned'`)은 첫 봉투부터 맞습니다.
pub const SPAWNED_LINEAGE: &str = "spawned";

/// 세션의 종류입니다(M9 2단계). 세션 JSON의 `kind`입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// 임시 실행입니다: `entrypoint == "sdk-cli"`이거나 `lineage_kind == "spawned"`.
    /// 다른 Claude Code 세션의 Bash 도구가 `claude -p`로 띄우는 경우가 많고 대화형
    /// 세션보다 수명이 짧습니다.
    Headless,
    /// 사용자가 직접 들어가 대화하는 세션입니다.
    #[default]
    Interactive,
}

impl SessionKind {
    /// 진입점과 계보 종류로 세션의 종류를 정합니다. [`HEADLESS_ENTRYPOINT`]이거나
    /// [`SPAWNED_LINEAGE`]이면 임시 실행, 그 밖은 대화형입니다. **진입점과 계보가
    /// 모두 없는 세션은 대화형입니다.** 진입점은 hook 봉투의 `CLAUDE_CODE_ENTRYPOINT`와
    /// 하트비트의 프로세스 목록에서, `spawned` 계보는 봉투의 부모 프로세스 연결에서
    /// 옵니다.
    pub fn of(entrypoint: Option<&str>, lineage_kind: Option<&str>) -> Self {
        if entrypoint == Some(HEADLESS_ENTRYPOINT) || lineage_kind == Some(SPAWNED_LINEAGE) {
            Self::Headless
        } else {
            Self::Interactive
        }
    }

    /// JSON 키워드에서 세션의 종류를 읽습니다. `"headless"`만 임시 실행이고 그 밖은
    /// 대화형입니다.
    pub fn from_str_opt(kind: Option<&str>) -> Self {
        match kind {
            Some("headless") => Self::Headless,
            _ => Self::Interactive,
        }
    }

    /// 대화형 세션인지입니다(`serde(skip_serializing_if)`에 씁니다).
    #[allow(clippy::trivially_copy_pass_by_ref)]
    pub const fn is_interactive(&self) -> bool {
        matches!(self, Self::Interactive)
    }

    /// 임시 실행인지입니다.
    pub const fn is_headless(self) -> bool {
        matches!(self, Self::Headless)
    }

    /// 세션 JSON의 `kind` 값입니다.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Headless => "headless",
            Self::Interactive => "interactive",
        }
    }
}

/// 어떤 세션을 부모로 둔 세션(자식)의 수입니다. 부모 행의 세션 JSON에만 `children`으로
/// 실립니다(M9 2단계).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Children {
    /// 자식의 수입니다(끝난 것 포함).
    pub total: u64,
    /// 그중 살아 있는(끝나지도 죽지도 않은) 자식의 수입니다.
    pub live: u64,
}

impl Children {
    /// 세션 JSON의 `children` 값입니다: `{"total": N, "live": M}`.
    fn to_json(self) -> Value {
        json!({
            "total": self.total,
            "live": self.live,
        })
    }
}

/// 부모 세션 id별 자식 수를 읽는 `SELECT`를 만듭니다. `column`은 열 세 개(부모 세션
/// id, 자식 수, 살아 있는 자식 수)이고 `$tail`은 `WHERE` 뒤입니다. 살아 있는 자식은
/// `state`가 `ended`·`dead`가 아닌 행입니다(기기 행의 `live_sessions`와 같은 뜻).
macro_rules! count_children {
    ($tail:literal) => {
        concat!(
            "SELECT parent_session_id, COUNT(*), ",
            "SUM(CASE WHEN state IN ('ended', 'dead') THEN 0 ELSE 1 END) ",
            "FROM sessions WHERE ",
            $tail
        )
    };
}

/// 자식이 있는 세션 전부의 자식 수입니다. 목록처럼 한 번에 여러 행에 `children`을
/// 달 때 쓰며 묶음 질의 하나로 끝납니다.
const CHILDREN_OF_ALL: &str =
    count_children!("parent_session_id IS NOT NULL GROUP BY parent_session_id");

/// 한 세션의 자식 수입니다(세션 행 하나를 읽을 때 씁니다).
const CHILDREN_OF_ONE: &str = count_children!("parent_session_id = ?1 GROUP BY parent_session_id");

/// 봉투가 가리키는 부모 프로세스의 세션 후보입니다(M9 2단계). 같은 기기에서 pid와
/// 시작 시각이 모두 같은 세션 가운데 마지막 이벤트가 가장 최근인 것 하나입니다.
/// `sessions_host_pid` 색인으로 찾습니다.
const SELECT_SPAWN_PARENT: &str = "SELECT session_id FROM sessions
    WHERE host_id = ?1 AND pid = ?2 AND proc_start = ?3 AND session_id <> ?4
    ORDER BY last_event_at DESC, session_id DESC LIMIT 1";

/// 세션의 열 가운데 감소기 상태(`view_json`)가 아닌 것들을 고정된 순서로 읽는
/// `SELECT`를 만듭니다. [`Session::from_row`]가 같은 순서로 읽습니다.
///
/// 나머지 열(`state`, `pid`, `last_event_at` …)은 감소기 상태를 SQL로 찾기 쉽게
/// 옮겨 적은 것이라, 읽을 때는 `view_json`만 봅니다. 두 복사본이 어긋나는 일을
/// 막기 위해 저장은 [`save_session`] 한 곳에서만 합니다.
macro_rules! select_sessions {
    ($tail:literal) => {
        concat!(
            "SELECT session_id, host_id, project, entrypoint, permission_mode, started_at, ",
            "ended_at, parent_session_id, lineage_kind, missing_beats, acked_at, origin, ",
            "last_ended_at, view_json FROM sessions ",
            $tail
        )
    };
}

/// `view_json`의 열 위치입니다(0부터).
const COL_VIEW_JSON: usize = 13;

/// `view_json` 앞의 `last_ended_at` 열 위치입니다(0부터).
const COL_LAST_ENDED_AT: usize = 12;

const INSERT_EVENT: &str = "INSERT OR IGNORE INTO events
    (host_id, seq, session_id, event, ts, received_at, data_json)
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";

const UPSERT_SESSION: &str = "INSERT INTO sessions
    (session_id, host_id, pid, proc_start, name, cwd, project, entrypoint, model,
     permission_mode, state, state_since, last_event_at, last_tool, last_prompt_excerpt,
     subagents_active, started_at, ended_at, end_reason, parent_session_id, lineage_kind,
     missing_beats, acked_at, origin, last_ended_at, view_json)
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18,
            ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26)
    ON CONFLICT(session_id) DO UPDATE SET
    host_id = excluded.host_id,
    pid = excluded.pid,
    proc_start = excluded.proc_start,
    name = excluded.name,
    cwd = excluded.cwd,
    project = excluded.project,
    entrypoint = excluded.entrypoint,
    model = excluded.model,
    permission_mode = excluded.permission_mode,
    state = excluded.state,
    state_since = excluded.state_since,
    last_event_at = excluded.last_event_at,
    last_tool = excluded.last_tool,
    last_prompt_excerpt = excluded.last_prompt_excerpt,
    subagents_active = excluded.subagents_active,
    ended_at = excluded.ended_at,
    end_reason = excluded.end_reason,
    parent_session_id = excluded.parent_session_id,
    lineage_kind = excluded.lineage_kind,
    missing_beats = excluded.missing_beats,
    acked_at = excluded.acked_at,
    origin = excluded.origin,
    last_ended_at = excluded.last_ended_at,
    view_json = excluded.view_json";

/// 세션 상세 화면이 `data`에서 보여 주는 필드입니다. 이것 말고는 어떤 `data` 키도
/// API로 내보내지 않습니다(M2 §3).
const EVENT_DATA_FIELDS: [&str; 8] = [
    "tool_name",
    "notification_type",
    "agent_type",
    "source",
    "reason",
    "error",
    "prompt_excerpt",
    "prompt_kind",
];

/// 상세 화면이 한 번에 읽는 이벤트 수입니다(명세: 기본 200, 최대 1000).
pub const EVENTS_PAGE_DEFAULT: usize = 200;
pub const EVENTS_PAGE_MAX: usize = 1000;

/// 계보 목록에 담는 세션 수의 상한입니다(M2 §3).
pub const LINEAGE_LIMIT: usize = 50;

const SELECT_SESSION: &str = select_sessions!("WHERE session_id = ?1");

const SELECT_SIBLINGS: &str =
    select_sessions!("WHERE host_id = ?1 AND pid = ?2 AND proc_start IS ?3");

const SELECT_SESSIONS_WITH_PROCESS: &str = select_sessions!(
    "WHERE host_id = ?1 AND state NOT IN ('ended', 'dead')
     AND pid IS NOT NULL AND proc_start IS NOT NULL"
);

const SELECT_LIVE_SESSIONS: &str =
    select_sessions!("WHERE host_id = ?1 AND state NOT IN ('ended', 'dead')");

/// 기기의 열을 고정된 순서로 나열합니다. [`host_from_row`]가 같은 순서로 읽습니다.
macro_rules! select_hosts {
    ($tail:literal) => {
        concat!(
            "SELECT host_id, name, display_name, os, arch, agent_version, capabilities_json, ",
            "last_heartbeat_at, status, first_seen_at FROM hosts ",
            $tail
        )
    };
}

const SELECT_HOST: &str = select_hosts!("WHERE host_id = ?1");

const SELECT_STALE_HOSTS: &str = select_hosts!(
    "WHERE status = 'online' AND (last_heartbeat_at IS NULL OR last_heartbeat_at < ?1)"
);

const UPSERT_HEARTBEAT: &str = "INSERT INTO hosts
    (host_id, name, display_name, os, arch, agent_version, capabilities_json, last_heartbeat_at,
     status, heartbeat_processes_json, first_seen_at)
    VALUES (?1, ?2, ?2, ?3, ?4, ?5, ?6, ?7, 'online', ?8, ?7)
    ON CONFLICT(host_id) DO UPDATE SET
    display_name = COALESCE(hosts.display_name, excluded.display_name),
    os = excluded.os,
    arch = excluded.arch,
    agent_version = excluded.agent_version,
    capabilities_json = excluded.capabilities_json,
    last_heartbeat_at = excluded.last_heartbeat_at,
    status = 'online',
    heartbeat_processes_json = excluded.heartbeat_processes_json,
    first_seen_at = COALESCE(hosts.first_seen_at, excluded.first_seen_at)";

/// 보관 기간 적용 결과입니다.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
    /// 지운 이벤트 수입니다.
    pub events_deleted: usize,
    /// 지운 세션 수입니다(끝났거나 죽은 지 오래된 것).
    pub sessions_deleted: usize,
    /// 이벤트가 사라져 마지막 프롬프트 앞부분을 비운 세션 수입니다.
    pub excerpts_cleared: usize,
    /// 보관 기간이 지나 지운 알림 기록 행의 수입니다.
    pub notifications_deleted: usize,
    /// 보관 기간(1년)이 지나 지운 원격 조작 기록 행의 수입니다(M3).
    pub actions_deleted: usize,
    /// 보관 기간(이벤트와 같은 30일)이 지나 지운 상태 전이 행의 수입니다(M6). 세션·
    /// 기기마다 가장 최근 행은 남습니다.
    pub transitions_deleted: usize,
    /// 보관 기간(400일)이 지나 지운 토큰 사용량 행의 수입니다(M8). 기준은 허브가 행을
    /// 받은 시각입니다.
    pub usage_deleted: usize,
    /// 보관 기간(이벤트와 같은 30일)이 지나 지운 세션 사이 메시지 링크 행의 수입니다(M9).
    pub links_deleted: usize,
}

impl Retention {
    /// 무언가 지웠는지 알려 줍니다.
    fn changed_anything(&self) -> bool {
        self.events_deleted + self.sessions_deleted + self.excerpts_cleared > 0
            || self.notifications_deleted > 0
            || self.actions_deleted > 0
            || self.transitions_deleted > 0
            || self.usage_deleted > 0
            || self.links_deleted > 0
    }
}

/// SQLite 위의 허브 상태입니다.
pub struct Store {
    /// SQLite 연결입니다. 한 번에 한 작업만 씁니다.
    conn: Mutex<Connection>,
    /// `waiting_input`이 `idle`이 되는 시간입니다.
    idle_after: Duration,
    /// 바뀐 행을 SSE로 흘려 보내는 채널입니다.
    changes: broadcast::Sender<SseMessage>,
    /// 알림이 켜져 있을 때만 있습니다. 꺼져 있으면 알림 행을 만들지 않습니다.
    alerts: Option<AlertOptions>,
    /// 다른 기기가 세션 id를 주장해 이미 경고로 남긴 쌍입니다. 하트비트마다 같은
    /// 경고가 반복되지 않게 합니다.
    foreign_claims: Mutex<HashSet<(i64, String)>>,
    /// 토큰 사용량의 제공자를 정하는 규칙표입니다(M8 2단계). 열 때는 기본 규칙만
    /// 있고 [`Store::with_usage_providers`]로 운영자의 규칙을 넣습니다.
    usage_providers: Arc<Providers>,
    /// `hub.toml`의 `[[hosts]]` 메타데이터입니다(M11 1단계). `None`이면 아직 설정 목록이
    /// 주어지지 않은 상태이고, `Some`이면 그 목록에 든 기기만 `configured: true`입니다.
    configured_hosts: Option<HashMap<String, HostMeta>>,
    /// 버전 비교(`outdated`)와 `/api/v1/hosts` 응답에 쓰는 허브 버전 문자열입니다.
    hub_version: String,
}

impl Store {
    /// 데이터베이스를 열고 스키마를 맞춥니다. 알림은 꺼져 있습니다.
    pub fn open(path: &Path, idle_after: Duration) -> Result<Self, HubError> {
        Self::open_with_alerts(path, idle_after, None)
    }

    /// 데이터베이스를 열고 스키마를 맞춥니다. `alerts`가 있으면 알림이 켜집니다.
    pub fn open_with_alerts(
        path: &Path,
        idle_after: Duration,
        alerts: Option<AlertOptions>,
    ) -> Result<Self, HubError> {
        Ok(Self {
            conn: Mutex::new(db::open(path)?),
            idle_after,
            changes: broadcast::channel(CHANNEL_CAPACITY).0,
            alerts,
            foreign_claims: Mutex::new(HashSet::new()),
            usage_providers: Arc::new(Providers::default()),
            configured_hosts: None,
            hub_version: crate::server::HUB_VERSION.to_owned(),
        })
    }

    /// 토큰 사용량의 제공자를 정하는 운영자의 규칙을 넣습니다(M8 2단계,
    /// `hub.toml`의 `[[usage.providers]]`). 기본 규칙 앞에서 차례로 맞아 봅니다.
    ///
    /// 허브는 시작할 때(`serve`) 한 번 넣습니다. 넣지 않으면 기본 규칙만입니다.
    pub fn with_usage_providers(mut self, overrides: Vec<ProviderRule>) -> Self {
        self.usage_providers = Arc::new(Providers::new(overrides));
        self
    }

    /// `hub.toml`의 기기 메타데이터(`group`·`display_name`·`note`·`configured`)만
    /// 메모리에 넣습니다(DB에는 쓰지 않습니다).
    pub fn with_configured_hosts(mut self, hosts: &[HostEntry]) -> Self {
        let map = hosts
            .iter()
            .map(|entry| {
                (
                    entry.name.clone(),
                    HostMeta {
                        group: entry.group.clone(),
                        display_name: entry.display_name.clone(),
                        note: entry.note.clone(),
                    },
                )
            })
            .collect();
        self.configured_hosts = Some(map);
        self
    }

    /// 아직 `hub.toml` 기기 목록이 설정되지 않았을 때만 메타데이터를 넣습니다
    /// (`AppState::new`가 테스트용 라우터를 만들 때 씁니다).
    pub(crate) fn with_configured_hosts_if_unset(self, hosts: &[HostEntry]) -> Self {
        if self.configured_hosts.is_none() {
            self.with_configured_hosts(hosts)
        } else {
            self
        }
    }

    /// 허브 시작 시 `hub.toml`의 모든 기기를 `hosts` 표에 올리고(이미 있는 행의 하트비트·
    /// 상태·`first_seen_at` 열은 건드리지 않음) 메타데이터도 함께 설정합니다(M11 1단계).
    ///
    /// 아직 하트비트를 보낸 적 없는 기기도 `presence: "never"`로 목록에 보이게 하기
    /// 위해서입니다. `hub.toml`에서 빠진 기기의 행은 지우지 않고 남기며, API에서는
    /// `configured: false`로 표시됩니다.
    pub fn sync_configured_hosts(self, hosts: &[HostEntry]) -> Result<Self, HubError> {
        self.upsert_configured_hosts(hosts)?;
        Ok(self.with_configured_hosts(hosts))
    }

    /// `hub.toml`에 등록된 기기들을 `hosts` 표에 한 트랜잭션으로 올립니다.
    /// 이미 있는 행은 전혀 건드리지 않습니다.
    pub fn upsert_configured_hosts(&self, hosts: &[HostEntry]) -> Result<(), HubError> {
        if hosts.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO hosts (name, display_name) VALUES (?1, ?1) ON CONFLICT(name) DO NOTHING",
            )?;
            for entry in hosts {
                stmt.execute([&entry.name])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// 버전 비교(`outdated`)와 `/api/v1/hosts` 응답에 쓸 허브 버전을 바꿉니다(테스트용).
    pub fn with_hub_version(mut self, version: impl Into<String>) -> Self {
        self.hub_version = version.into();
        self
    }

    /// 허브 버전 문자열입니다(`CCWATCH_FULL_VERSION`).
    pub fn hub_version(&self) -> &str {
        &self.hub_version
    }

    /// 사용량 읽기가 쓰는 제공자 규칙표입니다([`Store::with_usage_providers`]).
    pub fn usage_providers(&self) -> &Providers {
        &self.usage_providers
    }

    /// SSE 스트림이 읽을 수신자를 만듭니다.
    pub fn subscribe(&self) -> broadcast::Receiver<SseMessage> {
        self.changes.subscribe()
    }

    /// 데이터베이스가 바로 응답하는지 확인합니다(`/readyz`).
    pub fn ping(&self) -> Result<(), HubError> {
        let conn = self.lock();
        let one: i64 = conn.query_row("SELECT 1", [], |row| row.get(0))?;
        debug_assert_eq!(one, 1, "SELECT 1 must yield 1");
        Ok(())
    }

    /// `idle_after`의 초 단위 값입니다. 화면이 클라이언트 쪽에서 `idle`을 따로
    /// 계산할 때 씁니다.
    pub fn idle_after_secs(&self) -> i64 {
        self.idle_after.whole_seconds()
    }

    /// 메시지를 모든 SSE 수신자에게 보냅니다. 수신자가 없으면 그냥 사라집니다.
    pub fn publish(&self, message: SseMessage) {
        let _ = self.changes.send(message);
    }

    /// 연결을 잠급니다. 다른 스레드가 패닉으로 잠금을 남겼어도 연결은 쓸 수
    /// 있습니다(트랜잭션은 풀릴 때 되돌려집니다).
    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 이벤트 묶음을 저장하고 세션 상태에 접습니다(M1 명세 1번).
    ///
    /// - `(host_id, seq)`가 이미 있으면 건너뜁니다(`INSERT OR IGNORE`). 응답의
    ///   `duplicates`에 셉니다.
    /// - 새로 저장한 것만 `seq` 순서로 [`apply`]에 넣습니다. 한 트랜잭션입니다.
    /// - `SessionStart`의 `source`가 `clear`나 `compact`이면 같은 프로세스의 앞선
    ///   세션을 잇습니다(§5.3).
    ///
    /// 끝나기 전에 바뀐 세션마다 `session` SSE 메시지를 냅니다. 그 뒤에 흐름 보기의
    /// 항목이 되는 봉투마다 `activity` 메시지를 저장한 차례(`seq` 순서)로 냅니다
    /// (M7 §1.2). 모두 **커밋한 뒤**라, 실패해 되돌린 묶음은 아무것도 보내지 않습니다.
    ///
    /// 봉투에 부모 프로세스(`parent_claude_pid`)가 실려 있고 그 세션의
    /// `parent_session_id`가 비어 있으면, 같은 기기의 부모 세션을 찾아 잇습니다
    /// (M9 2단계, `link_spawned_children`). 같은 트랜잭션 안입니다. 부모를 아직
    /// 모르면 비워 두고 그 세션의 다음 봉투에서 다시 봅니다. 자식이 처음 이어지거나
    /// 살아 있게·끝나게 바뀌어 자식 수가 달라진 부모 행도 `session` 메시지를 다시
    /// 냅니다(`children`은 부모 행에만 있습니다).
    pub fn ingest(
        &self,
        host: &HostEntry,
        body: &IngestBody,
        now: Timestamp,
    ) -> Result<IngestResponse, HubError> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let host_id = ensure_host(&tx, &host.name)?;

        let mut events: Vec<&Envelope> = body.events.iter().collect();
        events.sort_by_key(|envelope| envelope.seq);

        let mut cache = SessionCache::default();
        let mut inserted = 0_u64;
        let mut duplicates = 0_u64;
        let mut queued_alerts = false;
        // 흐름 보기의 항목과 그 세션의 위치입니다. 저장한 차례대로 쌓입니다.
        let mut activity: Vec<(usize, ActivityItem)> = Vec::new();
        // 새로 저장한 봉투들입니다. 세션 행 저장이 끝난 뒤 같은 트랜잭션 안에서
        // 세션 사이 메시지 링크(M9 1단계)를 연결하는 데 씁니다.
        let mut inserted_envelopes: Vec<&Envelope> = Vec::new();
        // M9 2단계: 부모 프로세스가 실린 봉투의 (세션 위치, 부모 pid, 부모 시작 시각)입니다.
        // 세션 행을 모두 저장한 뒤 같은 트랜잭션 안에서 부모 세션을 찾아 잇습니다.
        let mut spawn_candidates: Vec<(usize, u32, Option<Timestamp>)> = Vec::new();
        // `errored`로 들어간 (세션 위치, 진입 시각)입니다. 부모 연결(`lineage_kind = 'spawned'`)
        // 뒤에 알림을 판단해야 한 묶음으로 들어온 짧은 하위 실행의 오류 알림도 바로 가려집니다.
        let mut errored_events: Vec<(usize, Timestamp)> = Vec::new();
        {
            let mut stmt = tx.prepare_cached(INSERT_EVENT)?;
            for envelope in events {
                let seq = i64::try_from(envelope.seq)
                    .map_err(|_| HubError::SeqOutOfRange(envelope.seq))?;
                let data_json = serde_json::to_string(&envelope.data)?;
                let rows = stmt.execute(params![
                    host_id,
                    seq,
                    envelope.session_id,
                    envelope.event,
                    envelope.ts.to_string(),
                    now.to_string(),
                    data_json
                ])?;
                if rows == 0 {
                    duplicates += 1;
                    continue;
                }
                inserted += 1;
                inserted_envelopes.push(envelope);
                let (position, created) =
                    cache.position(&tx, host_id, &envelope.session_id, now)?;
                if let Some(parent_pid) = envelope.parent_claude_pid {
                    spawn_candidates.push((position, parent_pid, envelope.parent_proc_start));
                }
                // 항목이 되는 봉투입니다. 메시지의 본문에는 그 세션의 현재 제목이
                // 들어가는데, 그것은 이 묶음을 다 접은 뒤에야 정해지므로 여기서는
                // 항목과 세션의 위치만 남깁니다.
                if let Some(item) = activity_item(EventRef::envelope(envelope, &host.name)) {
                    activity.push((position, item));
                }
                // 이 이벤트로 세션이 `errored`에 들어갔는지 봅니다. 알림은 상태 변화와
                // 같은 트랜잭션 안에서, 부모 연결이 끝난 뒤에 큐에 넣습니다.
                let (errored_since, before) = {
                    let session = &mut cache.sessions[position];
                    let before = session.view.state;
                    apply(&mut session.view, envelope);
                    session.follow_event(envelope, now);
                    let errored_since = (before != SessionState::Errored
                        && session.view.state == SessionState::Errored)
                        .then_some(session.view.state_since);
                    (errored_since, before)
                };
                // 상태가 바뀌었으면 그 순간을 같은 트랜잭션에 적습니다(M6 §1.2). 처음
                // 본 세션은 첫 이벤트로 생긴 것이므로 상태가 그대로여도 적습니다.
                {
                    let session = &cache.sessions[position];
                    transitions::session(
                        &tx,
                        &session.view,
                        session.host_id,
                        (!created).then_some(before),
                    )?;
                }
                if let Some(state_since) = errored_since {
                    errored_events.push((position, state_since));
                }
                if let Some(source) = lineage_source(envelope) {
                    link_lineage(
                        &tx,
                        &mut cache,
                        host_id,
                        &envelope.session_id,
                        source,
                        envelope.ts,
                        now,
                    )?;
                }
            }
        }
        for session in cache.iter() {
            save_session(&tx, session)?;
        }
        if inserted > 0 {
            tx.execute(
                "UPDATE hosts SET first_seen_at = ?2 WHERE host_id = ?1 AND first_seen_at IS NULL",
                params![host_id, now.to_string()],
            )?;
        }
        // 세션 사이 메시지 링크(M9 1단계): 모든 새 이벤트와 세션 행이 트랜잭션 안에
        // 들어간 뒤 짝짓기를 돌립니다.
        // 1) 받는 쪽 `UserPromptSubmit`은 같은 묶음의 보낸 쪽까지 포함해 즉시 연결합니다.
        // 2) 보낸 쪽 `SendMessage` `PreToolUse`는 앞서 미매칭·약한 매칭(`none`·`name`)으로
        //    들어온 뒤 60초 안 링크를 다시 짝지어 격상합니다.
        let mut emitted_links = Vec::new();
        for envelope in &inserted_envelopes {
            if envelope.event == "UserPromptSubmit"
                && let Some(emitted) = links::link_receiver(
                    &tx,
                    host_id,
                    envelope.seq,
                    &envelope.session_id,
                    envelope.ts,
                    &envelope.data,
                )?
            {
                emitted_links.push(emitted);
            }
        }
        for envelope in &inserted_envelopes {
            if envelope.event == "PreToolUse" && links::is_send_message_data(&envelope.data) {
                emitted_links.extend(links::retry_late_sender(
                    &tx,
                    &envelope.session_id,
                    envelope.ts,
                )?);
            }
        }
        // M9 2단계: 아직 부모를 모르는 세션을 봉투가 가리키는 프로세스의 세션에 잇습니다.
        // 모든 세션 행이 저장된 뒤이라 같은 묶음에서 처음 보인 부모도 찾습니다.
        let linked = link_spawned_children(&tx, &mut cache, host_id, &spawn_candidates)?;
        // 부모 연결(`lineage_kind = 'spawned'`)이 끝난 뒤에 오류 알림을 큐에 넣습니다.
        for (position, state_since) in errored_events {
            if self.queue_errored(&tx, &cache.sessions[position], state_since, now)? {
                queued_alerts = true;
            }
        }
        let rows = Rows::load(&tx, host_id, now, self.idle_after)?;
        let mut messages: Vec<SseMessage> =
            cache.iter().map(|session| rows.message(session)).collect();
        // 자식 수가 바뀐 부모 행도 다시 보냅니다. 이 묶음에서 건드리지 않은 부모만
        // 여기서 보내고(건드린 부모는 위에서 보냈습니다), 바뀐 것은 자식뿐이라
        // 저장할 것은 없습니다.
        messages.extend(parent_messages(&tx, &cache, &linked, &rows)?);
        // 흐름 보기 항목의 메시지입니다. 본문은 항목과 그 세션의 **현재** 제목·
        // 프로젝트입니다(묶음을 다 접은 뒤의 값).
        let mut activity: Vec<SseMessage> = activity
            .into_iter()
            .map(|(position, item)| {
                let session = &cache.sessions[position];
                SseMessage::activity(&ActivityEvent::new(
                    item,
                    session.view.name.as_deref(),
                    session.view.last_prompt_excerpt.as_deref(),
                    session.project.as_deref(),
                ))
            })
            .collect();
        for emitted in &emitted_links {
            if let Some(event) = links::to_activity_event(&tx, emitted)? {
                activity.push(SseMessage::activity(&event));
            }
        }
        tx.commit()?;
        for message in messages {
            self.publish(message);
        }
        for message in activity {
            self.publish(message);
        }
        if queued_alerts {
            self.wake();
        }
        Ok(IngestResponse {
            inserted,
            duplicates,
        })
    }

    /// 세션이 방금 `errored`가 됐을 때 알림을 큐에 넣습니다. 실제로 들어갔으면 참입니다.
    ///
    /// 밀린 spool이 한꺼번에 들어왔을 때 옛 오류를 지금 알리지 않습니다. 상태가 생긴
    /// 순간(`state_since`)이 한 시간보다 오래됐으면 넣지 않습니다.
    fn queue_errored(
        &self,
        tx: &Connection,
        session: &Session,
        state_since: Timestamp,
        now: Timestamp,
    ) -> Result<bool, HubError> {
        if is_backlog(state_since.as_offset_datetime(), now) {
            return Ok(false);
        }
        self.queue_alert(
            tx,
            NewAlert {
                kind: AlertKind::Errored,
                subject: &session.view.session_id,
                at: &column(state_since),
                session_id: Some(&session.view.session_id),
                host_id: Some(session.host_id),
                entrypoint: session.entrypoint.as_deref(),
                lineage_kind: session.lineage_kind.as_deref(),
            },
            now,
        )
    }

    /// 하트비트를 기록합니다(M1 명세 5번, §6.2·§6.3; 대조 작업은 M2 §1).
    ///
    /// - 기기를 `online`으로 두고 하트비트의 정보를 저장합니다. `offline`이었다면
    ///   `host` SSE 메시지를 냅니다.
    /// - **대조**: 하트비트의 프로세스가 세션 id를 보고하는데 행이 없으면
    ///   [`Origin::Heartbeat`]으로 만들고 `session` 메시지를 냅니다. 하트비트로 찾았고
    ///   아직 이벤트가 없는 세션은 레지스트리 상태를 따라가고, 이름은 비어 있을 때만
    ///   채웁니다. 같은 세션 id를 다른 프로세스가 보고하면 그 프로세스를 따라가며
    ///   죽었거나 끝난 행을 살립니다(행을 새로 만들지 않습니다). 다른 기기의 세션 id는
    ///   건드리지 않고 경고만 남깁니다.
    /// - **죽음 판정**(M1 규칙 1·2): 그 기기의 살아 있는 세션 가운데 프로세스를 아는
    ///   것이 하트비트에 없으면 `missing_beats`를 늘리고
    ///   [`MISSING_BEATS_FOR_DEAD`]이 되면 `dead`로 바꿉니다. 있으면 0으로 돌립니다.
    ///   하트비트로 만든 세션도 똑같이 셉니다.
    /// - 하트비트로 만든 세션은 첫 이벤트가 올 때까지 [`NO_EVENTS_AT`]을
    ///   `last_event_at`로 둡니다. 화면과 API에는 `null`로 보이고, 그동안은 레지스트리
    ///   상태를 따라갑니다.
    pub fn heartbeat(
        &self,
        host: &HostEntry,
        body: &Heartbeat,
        now: Timestamp,
    ) -> Result<(), HubError> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let host_id = ensure_host(&tx, &host.name)?;
        let (was_online, previous_beat): (bool, Option<String>) = {
            let mut stmt = tx.prepare_cached(
                "SELECT status = 'online', last_heartbeat_at FROM hosts WHERE host_id = ?1",
            )?;
            stmt.query_row([host_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        };
        let arch = non_empty(body.arch.as_deref());
        tx.execute(
            UPSERT_HEARTBEAT,
            params![
                host_id,
                host.name,
                body.os,
                arch,
                body.agent_version,
                serde_json::to_string(&body.capabilities)?,
                now.to_string(),
                serde_json::to_string(&body.processes)?,
            ],
        )?;
        // 기기가 다시 연결됐습니다. 상태 변화와 같은 트랜잭션에 적습니다(M6 §1.2).
        if !was_online {
            transitions::host(&tx, host_id, true, now)?;
        }
        // 이벤트가 하나도 없는 세션이 죽었을 때 "언제부터"로 쓰는 시각입니다. 프로세스가
        // 마지막으로 살아 있었음이 확인된 하트비트(바로 앞의 하트비트)입니다.
        let last_seen = previous_beat
            .as_deref()
            .and_then(|text| Timestamp::parse(text).ok())
            .unwrap_or(now);
        let mut queued_alerts = false;

        let mut cache = SessionCache::default();
        // 1) 대조(M2 §1). 하트비트가 세션 id를 보고하는 프로세스마다 돕니다.
        //
        //    - 행이 없으면 만듭니다(`origin = heartbeat`).
        //    - 다른 기기의 세션 id면 건드리지 않고 경고만 남깁니다.
        //    - 같은 세션 id를 다른 프로세스가 돌리면 그 프로세스를 따라가고, 죽었거나
        //      끝난 행을 살립니다.
        //    - 이름이 비어 있으면 레지스트리의 이름을 넣고, 진입점을 적어 둡니다.
        for process in &body.processes {
            let Some(session_id) = non_empty(process.session_id.as_deref()) else {
                continue;
            };
            // 같은 하트비트에서 두 프로세스가 같은 세션 id를 보고하면 첫 것만 봅니다.
            // 번갈아 따라가면 상태가 하트비트마다 뒤집힙니다.
            if cache.contains(session_id) {
                continue;
            }
            let mut created = false;
            let mut session = match load_session(&tx, session_id)? {
                Some(session) => session,
                None => {
                    created = true;
                    Session::discovered(session_id, host_id, process, now)
                }
            };
            if session.host_id != host_id {
                self.warn_foreign_claim(&host.name, session.host_id, session_id);
                continue;
            }
            if created {
                // 방금 만든 행입니다. 하트비트가 준 그대로 두고 알립니다. 세션이 생긴
                // 것도 전이라 같은 트랜잭션에 적습니다(M6 §1.2).
                transitions::session(&tx, &session.view, host_id, None)?;
                cache.push(session);
                continue;
            }
            let before = session.view.state;
            match session.reconcile(process, now) {
                Reconciled::Unchanged => continue,
                Reconciled::Changed => {}
                Reconciled::Adopted => tracing::info!(
                    session_id,
                    pid = process.pid,
                    "a session is continued by another process; following it"
                ),
            }
            transitions::session(&tx, &session.view, session.host_id, Some(before))?;
            cache.push(session);
        }
        // 2) 죽음 판정(§6.2-1·2). 대조에서 보고되지 않은 살아 있는 세션 가운데
        //    프로세스를 아는 것만 셉니다. 하트비트에 보고된 세션은 프로세스가 살아
        //    있으므로(위에서 `missing_beats = 0`) 여기서 건너뜁니다.
        {
            let mut stmt = tx.prepare_cached(SELECT_SESSIONS_WITH_PROCESS)?;
            let rows = stmt.query_map([host_id], session_from_row)?;
            for row in rows {
                let loaded = row?;
                if cache.contains(&loaded.view.session_id) {
                    continue;
                }
                let present = body.processes.iter().any(|process| {
                    same_process(process, loaded.view.claude_pid, loaded.view.proc_start)
                });
                if present && loaded.missing_beats == 0 {
                    continue;
                }
                // 바꾸기 전 모습으로 담아 둡니다. 살아 있던 세션이 죽는 것을 캐시가
                // 알아야 죽은 세션의 부모 행(`children.live`)을 다시 보낼 수 있습니다
                // (M9 2단계).
                let position = cache.push(loaded);
                let session = &mut cache.sessions[position];
                if present {
                    session.missing_beats = 0;
                } else {
                    session.missing_beats += 1;
                    if session.missing_beats >= MISSING_BEATS_FOR_DEAD {
                        // 죽음은 이벤트가 아니라 허브가 정한 일이라 여기서 적습니다.
                        // 시각은 `mark_dead`가 정한 `state_since`입니다.
                        let before = session.view.state;
                        kill(session, last_seen);
                        transitions::session(&tx, &session.view, session.host_id, Some(before))?;
                        // 허브가 스스로 정한 죽음은 늘 알립니다. 그 순간이 "지금"입니다.
                        if self.queue_dead(&tx, session, now)? {
                            queued_alerts = true;
                        }
                    }
                }
                session.settle_terminal(now);
            }
        }
        for session in cache.iter() {
            save_session(&tx, session)?;
        }
        // 3) 기기가 다시 연결됐습니다. 끊김을 알린 적이 있을 때만 알립니다.
        if !was_online
            && self.queue_recovery(&tx, &host.name, host_id, previous_beat.as_deref(), now)?
        {
            queued_alerts = true;
        }
        let rows = Rows::load(&tx, host_id, now, self.idle_after)?;
        let mut messages: Vec<SseMessage> =
            cache.iter().map(|session| rows.message(session)).collect();
        // 죽었거나 살아난 세션의 부모 행입니다(`children.live`가 바뀌었습니다, M9 2단계).
        messages.extend(parent_messages(&tx, &cache, &HashSet::new(), &rows)?);
        if !was_online {
            messages.push(SseMessage::host(&self.host_json_row(&tx, &rows.host, now)?));
        }
        tx.commit()?;
        for message in messages {
            self.publish(message);
        }
        if queued_alerts {
            self.wake();
        }
        Ok(())
    }

    /// 세션이 `dead`가 됐을 때 알림을 큐에 넣습니다. 실제로 들어갔으면 참입니다.
    ///
    /// 허브가 스스로 정한 죽음은 밀린 이벤트가 아니므로 오래된 상태로 보지 않습니다.
    fn queue_dead(
        &self,
        tx: &Connection,
        session: &Session,
        now: Timestamp,
    ) -> Result<bool, HubError> {
        self.queue_alert(
            tx,
            NewAlert {
                kind: AlertKind::Dead,
                subject: &session.view.session_id,
                at: &column(session.view.state_since),
                session_id: Some(&session.view.session_id),
                host_id: Some(session.host_id),
                entrypoint: session.entrypoint.as_deref(),
                lineage_kind: session.lineage_kind.as_deref(),
            },
            now,
        )
    }

    /// 기기가 다시 연결됐을 때 "기기 다시 연결됨"을 큐에 넣습니다(M2 §5). 실제로
    /// 들어갔으면 참입니다.
    ///
    /// 호출자는 기기가 `offline`이었다가 이번 하트비트로 `online`이 된 경우에만 부릅니다.
    /// `recovery`가 켜져 있고, 끊기기 전의 마지막 하트비트(`previous_beat`)의 끊김을
    /// **알린 적이 있을** 때만 넣습니다. 에피소드 키의 시각은 이번 하트비트의 허브
    /// 시각이라, 같은 재연결이 다시 평가돼도 한 번만 나갑니다.
    fn queue_recovery(
        &self,
        tx: &Connection,
        host: &str,
        host_id: i64,
        previous_beat: Option<&str>,
        now: Timestamp,
    ) -> Result<bool, HubError> {
        if !self.alerts.as_ref().is_some_and(|alerts| alerts.recovery) {
            return Ok(false);
        }
        let Some(previous) = previous_beat else {
            return Ok(false);
        };
        if !self.offline_alert_sent(tx, host, previous)? {
            return Ok(false);
        }
        self.queue_alert(
            tx,
            NewAlert {
                kind: AlertKind::Online,
                subject: host,
                at: &column(now),
                session_id: None,
                host_id: Some(host_id),
                entrypoint: None,
                lineage_kind: None,
            },
            now,
        )
    }

    /// 다른 기기의 세션 id를 이 기기의 살아 있는 프로세스가 보고할 때 경고를 남깁니다.
    ///
    /// 세션은 옮기지 않습니다. 같은 경고가 하트비트마다 반복되지 않도록 기기·세션
    /// 쌍마다 한 번만 남깁니다.
    fn warn_foreign_claim(&self, host: &str, owner_host_id: i64, session_id: &str) {
        let key = (owner_host_id, session_id.to_owned());
        let mut seen = self
            .foreign_claims
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if seen.insert(key) {
            tracing::warn!(
                session_id,
                host,
                owner_host_id,
                "a live process reports a session_id that belongs to another host; leaving it alone"
            );
        }
    }

    /// `offline_after` 동안 하트비트가 없는 `online` 기기를 `offline`으로 바꿉니다
    /// (§6.3). 바뀐 기기가 있으면 그 기기와 그 살아 있는 세션의 SSE 메시지를
    /// 냅니다. 세션은 `dead`가 되지 않습니다. 읽을 때 `unknown`으로 보일 뿐입니다.
    ///
    /// 바뀐 기기 수를 돌려줍니다.
    pub fn mark_offline_hosts(
        &self,
        now: Timestamp,
        offline_after: std::time::Duration,
    ) -> Result<usize, HubError> {
        let Ok(offline_after) = Duration::try_from(offline_after) else {
            return Ok(0);
        };
        let Some(cutoff) = now.checked_sub(offline_after) else {
            return Ok(0);
        };
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let stale: Vec<i64> = {
            let mut stmt = tx.prepare_cached(SELECT_STALE_HOSTS)?;
            let rows = stmt.query_map([cutoff.to_string()], |row| row.get(0))?;
            rows.collect::<Result<Vec<i64>, rusqlite::Error>>()?
        };
        if stale.is_empty() {
            return Ok(0);
        }
        let mut messages = Vec::new();
        let mut queued_alerts = false;
        for host_id in &stale {
            tx.execute(
                "UPDATE hosts SET status = 'offline' WHERE host_id = ?1",
                [host_id],
            )?;
            // 끊김도 상태 변화와 같은 트랜잭션에 적습니다. 시각은 허브 시각입니다.
            transitions::host(&tx, *host_id, false, now)?;
            let host = load_host(&tx, *host_id)?;
            messages.push(SseMessage::host(&self.host_json_row(&tx, &host, now)?));
            // 기기 끊김은 허브가 정한 일이므로 늘 알립니다. 에피소드 키는 마지막
            // 하트비트의 시각이라, 같은 끊김이 다시 평가돼도 한 번만 나갑니다.
            let last_beat = host.last_heartbeat_at.map(column).unwrap_or_default();
            if self.queue_alert(
                &tx,
                NewAlert {
                    kind: AlertKind::Offline,
                    subject: &host.name,
                    at: &last_beat,
                    session_id: None,
                    host_id: Some(*host_id),
                    entrypoint: None,
                    lineage_kind: None,
                },
                now,
            )? {
                queued_alerts = true;
            }
            let mut stmt = tx.prepare_cached(SELECT_LIVE_SESSIONS)?;
            let sessions = stmt.query_map([host_id], session_from_row)?;
            let rows = Rows::load(&tx, *host_id, now, self.idle_after)?;
            for session in sessions {
                messages.push(rows.message(&session?));
            }
        }
        tx.commit()?;
        for message in messages {
            self.publish(message);
        }
        if queued_alerts {
            self.wake();
        }
        Ok(stale.len())
    }

    /// 보관 기간을 적용합니다(M1 명세 7번, §5.3).
    ///
    /// - `events_keep`보다 오래된 이벤트를 지웁니다. 기준은 허브가 받은 시각입니다.
    ///   기기 시계가 틀려도 보관 기간이 틀리지 않게 하기 위해서입니다.
    /// - `sessions_keep`보다 오래 끝났거나 죽은 세션을 지웁니다.
    /// - 이벤트가 하나도 없는 세션은 마지막 프롬프트 앞부분을 비웁니다. 이벤트와
    ///   함께 지워져야 할 글입니다.
    /// - `events_keep`보다 오래된 상태 전이를 지웁니다(M6 §1.2). 세션·기기마다 가장
    ///   최근 행 하나는 남겨서 오래 머문 상태가 시점의 구조에서 빠지지 않게 합니다.
    ///
    /// 무언가 지웠으면 `reset` SSE 메시지를 냅니다.
    pub fn retain(
        &self,
        now: Timestamp,
        events_keep: Duration,
        sessions_keep: Duration,
    ) -> Result<Retention, HubError> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut report = Retention::default();
        let events_cutoff = now.checked_sub(events_keep);
        if let Some(cutoff) = events_cutoff {
            report.events_deleted = tx.execute(
                "DELETE FROM events WHERE received_at < ?1",
                [cutoff.to_string()],
            )?;
        }
        if let Some(cutoff) = now.checked_sub(sessions_keep) {
            report.sessions_deleted = tx.execute(
                "DELETE FROM sessions
                 WHERE state IN ('ended', 'dead') AND ended_at IS NOT NULL AND ended_at < ?1",
                [cutoff.to_string()],
            )?;
        }
        // 상태 전이도 이벤트와 같은 기간입니다(M6 §1.2). 세션·기기마다 가장 최근 행은
        // 남겨서 오래 머문 상태가 시점의 구조에서 빠지지 않게 합니다. 세션을 지운
        // **뒤에** 돌려 방금 지워진 세션의 전이를 같은 차례에 치웁니다.
        if let Some(cutoff) = events_cutoff {
            report.transitions_deleted = transitions::prune(&tx, cutoff)?;
            report.links_deleted = links::prune(&tx, cutoff)?;
        }
        // 알림 기록은 90일입니다(M2 §5). 기준은 행이 만들어진 허브 시각입니다.
        if let Some(cutoff) = now.checked_sub(NOTIFICATIONS_KEEP) {
            report.notifications_deleted = tx.execute(
                "DELETE FROM notifications WHERE created_at < ?1",
                [column(cutoff)],
            )?;
        }
        // 원격 조작 기록은 1년입니다(설계 §5.3, 감사 기록). 기준은 허브가 요청을 받은
        // 시각입니다. 세션이 먼저 지워져도(90일) 조작 기록은 이때까지 남습니다.
        if let Some(cutoff) = now.checked_sub(actions::ACTIONS_KEEP) {
            report.actions_deleted = tx.execute(
                "DELETE FROM actions WHERE requested_at < ?1",
                [column(cutoff)],
            )?;
        }
        // 토큰 사용량 누계는 400일입니다(M8 §1.4). 이벤트(30일)와 별개입니다. 기준은
        // 허브가 행을 받은 시각이라 채우기로 들어온 과거의 묶음도 400일은 남습니다.
        report.usage_deleted = usage::prune(&tx, now)?;
        let stale: Vec<(String, String)> = {
            let mut stmt = tx.prepare_cached(
                "SELECT session_id, view_json FROM sessions
                 WHERE last_prompt_excerpt IS NOT NULL
                   AND NOT EXISTS (SELECT 1 FROM events WHERE events.session_id = sessions.session_id)",
            )?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<Result<Vec<_>, rusqlite::Error>>()?
        };
        for (session_id, stored) in stale {
            let mut view =
                SessionView::from_json(&stored).map_err(|source| HubError::StoredView {
                    session_id: session_id.clone(),
                    source,
                })?;
            view.last_prompt_excerpt = None;
            let stored = serde_json::to_string(&view)?;
            tx.execute(
                "UPDATE sessions SET last_prompt_excerpt = NULL, view_json = ?2 WHERE session_id = ?1",
                params![session_id, stored],
            )?;
            report.excerpts_cleared += 1;
        }
        tx.commit()?;
        if report.changed_anything() {
            self.publish(SseMessage::retained());
        }
        Ok(report)
    }

    /// 화면이 읽는 기기 목록입니다. 이름 순서입니다.
    pub fn hosts_json(&self, now: Timestamp) -> Result<Vec<Value>, HubError> {
        self.hosts_json_filtered(now, &HostFilter::default())
    }

    /// 조건으로 걸러낸 기기 목록입니다(M11 1단계, `GET /api/v1/hosts`). 이름 순서입니다.
    pub fn hosts_json_filtered(
        &self,
        now: Timestamp,
        filter: &HostFilter,
    ) -> Result<Vec<Value>, HubError> {
        let conn = self.lock();
        hosts_rows(
            &conn,
            now,
            self.configured_hosts.as_ref(),
            &self.hub_version,
            filter,
        )
    }

    /// 연결 하나 안에서 기기 한 행의 JSON을 만듭니다(SSE·세션 상세가 씁니다).
    pub(crate) fn host_json_row(
        &self,
        conn: &Connection,
        host: &Host,
        now: Timestamp,
    ) -> rusqlite::Result<Value> {
        let cutoff = cutoff_24h(now);
        let counts = host_counts_one(conn, host.host_id, &cutoff)?;
        Ok(host_json_with_counts(
            host,
            counts,
            now,
            self.configured_hosts.as_ref(),
            &self.hub_version,
        ))
    }

    /// 화면이 읽는 세션 목록입니다.
    ///
    /// `all`이 거짓이면 `ended`를 뺍니다. 정렬은 `display_state` 순서(승인 대기 →
    /// 오류 → 죽음 → 작업 중 → 입력 대기 → 유휴 → 시작 → 모름 → 종료), 그 다음
    /// 최근 것부터입니다. `display_state`는 읽는 시점의 기기 상태와 `idle_after`로
    /// 정합니다.
    pub fn sessions_json(&self, now: Timestamp, all: bool) -> Result<Vec<Value>, HubError> {
        self.sessions_json_filtered(now, all, None, false)
    }

    /// 부모 세션 id로 걸러낸 세션 목록입니다(M9 3단계, `GET /api/v1/sessions?parent=`).
    ///
    /// `parent`가 `Some(id)`이면 `parent_session_id == id`인 직접 자식 행만 돌려줍니다.
    /// `None`이면 [`Self::sessions_json`]과 같습니다.
    pub fn sessions_json_filtered(
        &self,
        now: Timestamp,
        all: bool,
        parent: Option<&str>,
        show_ghosts: bool,
    ) -> Result<Vec<Value>, HubError> {
        let conn = self.lock();
        sessions_rows(
            &conn,
            now,
            all,
            parent,
            self.idle_after,
            &self.usage_providers,
            show_ghosts,
        )
    }
}

/// 연결 하나 안에서 읽은 기기 행입니다([`Store::hosts_json`]). 세션 목록과 같은
/// 잠금 안에서 읽어야 하는 곳(시점의 구조, [`map`])이 씁니다.
fn hosts_rows(
    conn: &Connection,
    now: Timestamp,
    configured: Option<&HashMap<String, HostMeta>>,
    hub_version: &str,
    filter: &HostFilter,
) -> Result<Vec<Value>, HubError> {
    let mut stmt = conn.prepare(select_hosts!("ORDER BY name"))?;
    let hosts: Vec<Host> = stmt
        .query_map([], host_from_row)?
        .map(|row| row.map_err(HubError::Database))
        .collect::<Result<_, _>>()?;
    let cutoff = cutoff_24h(now);
    let counts_by_host = host_counts_all(conn, &cutoff)?;
    let mut rows = Vec::with_capacity(hosts.len());
    for host in &hosts {
        let meta = configured.and_then(|map| map.get(&host.name));
        let presence = HostPresence::derive(host.last_heartbeat_at, now);
        let outdated = is_outdated(host.agent_version.as_deref(), hub_version);
        if !filter.matches(host, meta, presence, outdated) {
            continue;
        }
        let counts = counts_by_host
            .get(&host.host_id)
            .copied()
            .unwrap_or_default();
        rows.push(host_json_with_counts(
            host,
            counts,
            now,
            configured,
            hub_version,
        ));
    }
    Ok(rows)
}

/// 연결 하나 안에서 읽은 세션 행입니다([`Store::sessions_json`]). 내용은 그곳에
/// 있습니다. 세션 목록과 같은 잠금 안에서 읽어야 하는 곳(시점의 구조, [`map`])이
/// 쓰며, 그 덕분에 두 읽기의 값이 어긋나지 않습니다.
fn sessions_rows(
    conn: &Connection,
    now: Timestamp,
    all: bool,
    parent: Option<&str>,
    idle_after: Duration,
    providers: &Providers,
    show_ghosts: bool,
) -> Result<Vec<Value>, HubError> {
    let mut sessions: Vec<(u16, i64, String, Value)> = Vec::new();
    let mut stmt = conn.prepare_cached(select_sessions!("ORDER BY session_id"))?;
    let hosts = hosts_by_id(conn)?;
    let pending = actions::pending_actions(conn)?;
    // 토큰 사용량이 있는 세션의 모델별 합계입니다(M8). 읽기에 드는 행이 있는
    // 세션만 여기에 있고, 그런 세션의 JSON에만 `usage` 키가 붙습니다.
    let usage = usage::usage_by_session(conn, providers)?;
    // 자식이 있는 세션과 자식 수입니다(M9 2단계). 묶음 질의 하나로 읽습니다.
    let children = children_counts(conn, None)?;
    // 숨긴 유령 세션과 사유입니다(2026-12-14 설계 §1). 기본으로는 빼고,
    // `show_ghosts`면 사유(`ghost_reason`)를 붙여 돌려줍니다.
    let hidden = ghost::hidden_map(conn)?;
    let rows = stmt.query_map([], session_from_row)?;
    for row in rows {
        let session = row?;
        if let Some(wanted) = parent
            && session.parent_session_id.as_deref() != Some(wanted)
        {
            continue;
        }
        let Some(host) = hosts.get(&session.host_id) else {
            continue;
        };
        let display = DisplayState::derive(&session.view, host.online, now, idle_after);
        if !all && display == DisplayState::Ended {
            continue;
        }
        if hidden.contains_key(&session.view.session_id) && !show_ghosts {
            continue;
        }
        let acked = session.acked_at.is_some();
        let mut json = session_json(
            &session,
            host,
            now,
            idle_after,
            pending.get(&session.view.session_id),
            children_of(&children, &session),
        );
        if let Some(reason) = hidden.get(&session.view.session_id) {
            json["ghost_reason"] = Value::String(reason.as_str().to_owned());
        }
        if let Some(usage) = usage.get(&session.view.session_id) {
            json["usage"] = usage.clone();
        }
        sessions.push((
            list_rank(display, acked),
            session.view.last_event_at.unix_timestamp(),
            session.view.session_id.clone(),
            json,
        ));
    }
    sessions.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    Ok(sessions.into_iter().map(|(_, _, _, json)| json).collect())
}

/// 목록의 정렬 순위입니다(M2 §2).
///
/// 화면 상태의 순서(승인 대기 → 오류 → 죽음 → 작업 중 → 입력 대기 → 유휴 → 시작 →
/// 모름 → 종료)를 그대로 두고, **확인한** `dead`·`errored`만 입력 대기 뒤·유휴 앞으로
/// 옮깁니다. 순위에 2를 곱해 그 사이에 끼울 자리를 만듭니다.
fn list_rank(display: DisplayState, acked: bool) -> u16 {
    match display {
        DisplayState::Dead | DisplayState::Errored if acked => ACKED_RANK,
        other => u16::from(other.sort_rank()) * 2,
    }
}

/// 확인한 `dead`·`errored`의 순위입니다. 입력 대기(8)와 유휴(10) 사이입니다.
const ACKED_RANK: u16 = 9;

/// 이 봉투가 계보를 잇는 `SessionStart`인지 알려 줍니다. 맞으면 그 `source`입니다.
///
/// `clear`와 `compact`는 같은 프로세스가 **새 세션 id**로 다시 시작하는 경우입니다.
/// `startup`은 첫 시작이고, `resume`·`fork`는 M1 명세의 범위가 아닙니다.
fn lineage_source(envelope: &Envelope) -> Option<&str> {
    if envelope.event != "SessionStart" {
        return None;
    }
    match envelope.data.get("source").and_then(Value::as_str) {
        Some(source @ ("clear" | "compact")) => Some(source),
        _ => None,
    }
}

/// 하트비트의 프로세스가 세션의 `(pid, proc_start)`와 같은 프로세스인지 알려 줍니다.
///
/// 둘 다 알려져 있고 같아야 합니다. pid만 같고 시작 시각이 다르면 pid가 재사용된
/// 다른 프로세스입니다.
fn same_process(process: &Process, pid: Option<u32>, proc_start: Option<Timestamp>) -> bool {
    pid == Some(process.pid) && process.proc_start.is_some() && process.proc_start == proc_start
}

/// 기기 행이 없으면 만들고 `host_id`를 돌려줍니다.
fn ensure_host(conn: &Connection, name: &str) -> Result<i64, HubError> {
    conn.execute(
        "INSERT INTO hosts (name, display_name) VALUES (?1, ?1) ON CONFLICT(name) DO NOTHING",
        [name],
    )?;
    let host_id = conn.query_row("SELECT host_id FROM hosts WHERE name = ?1", [name], |row| {
        row.get(0)
    })?;
    Ok(host_id)
}

/// 열 하나의 RFC 3339 시각을 읽습니다. `NULL`은 `None`입니다.
fn optional_timestamp(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<Timestamp>> {
    let text: Option<String> = row.get(index)?;
    text.map(|text| parse_column(&text, index)).transpose()
}

/// 열 하나의 RFC 3339 시각을 읽습니다.
fn required_timestamp(row: &Row<'_>, index: usize) -> rusqlite::Result<Timestamp> {
    let text: String = row.get(index)?;
    parse_column(&text, index)
}

fn parse_column(text: &str, index: usize) -> rusqlite::Result<Timestamp> {
    Timestamp::parse(text).map_err(|source| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::other(source.to_string())),
        )
    })
}

/// 시각을 열에 쓰는 문자열입니다. 길이가 고정이라 글자순 정렬이 시각순서입니다.
fn column(timestamp: Timestamp) -> String {
    timestamp.to_string()
}

/// 허브가 세션 하나에 대해 아는 전부입니다.
///
/// `view`는 M0의 감소기 상태입니다. 나머지는 허브가 따로 두는 것으로, 감소기가
/// 모르는 일(어느 기기인지, 언제 허브가 처음 봤는지, 몇 번 놓쳤는지)입니다.
struct Session {
    view: SessionView,
    host_id: i64,
    project: Option<String>,
    entrypoint: Option<String>,
    permission_mode: Option<String>,
    /// 허브가 이 세션을 처음 알게 된 시각입니다. 기기 시계를 쓰지 않습니다. 예외는
    /// 하트비트로 찾은 세션으로, 프로세스의 시작 시각입니다(모르면 받은 시각).
    started_at: Timestamp,
    /// `ended` 또는 `dead`가 된 시각(허브 시각)입니다. 다시 살아나면 비웁니다.
    ended_at: Option<Timestamp>,
    /// 이 세션이 **마지막으로** 끝난(죽은) 것을 허브가 본 시각입니다. [`Self::ended_at`]
    /// 과 달리 살아나도 지우지 않습니다(M4 §5). 상세 화면의 tmux 붙기 명령은
    /// 성공한 resume이 이 시각보다 나중일 때만 보입니다. 끝난 적이 없으면 `None`입니다.
    last_ended_at: Option<Timestamp>,
    parent_session_id: Option<String>,
    lineage_kind: Option<String>,
    /// 프로세스를 아는 세션을 놓친 하트비트 수입니다.
    missing_beats: i64,
    acked_at: Option<Timestamp>,
    /// 세션을 처음 알게 된 경로입니다.
    origin: Origin,
}

impl Session {
    /// 처음 본 세션을 만듭니다(이벤트로 알게 됐습니다).
    fn new(session_id: &str, host_id: i64, now: Timestamp) -> Self {
        Self {
            view: SessionView::new(session_id),
            host_id,
            project: None,
            entrypoint: None,
            permission_mode: None,
            started_at: now,
            ended_at: None,
            last_ended_at: None,
            parent_session_id: None,
            lineage_kind: None,
            missing_beats: 0,
            acked_at: None,
            origin: Origin::Events,
        }
    }

    /// 하트비트가 처음 보고한 살아 있는 세션을 만듭니다(M2 §1-1).
    ///
    /// 아직 이벤트가 하나도 없습니다. 상태는 레지스트리의 `status`에서 옵니다(`busy` →
    /// `working`, `idle` → `waiting_input`, 그 밖에는 `starting`). `started_at`은
    /// 프로세스의 시작 시각이고, 모르면 지금입니다.
    fn discovered(session_id: &str, host_id: i64, process: &Process, now: Timestamp) -> Self {
        let cwd = non_empty(process.cwd.as_deref())
            .unwrap_or_default()
            .to_owned();
        let mut view = SessionView::new(session_id);
        view.state =
            registry_state(process.registry_status.as_deref()).unwrap_or(SessionState::Starting);
        view.state_since = now;
        view.last_event_at = NO_EVENTS_AT;
        view.claude_pid = Some(process.pid);
        view.proc_start = process.proc_start;
        view.name = non_empty(process.name.as_deref()).map(str::to_owned);
        view.cwd = cwd.clone();
        Self {
            view,
            host_id,
            project: project_of(&cwd),
            entrypoint: non_empty(process.entrypoint.as_deref()).map(str::to_owned),
            permission_mode: None,
            started_at: process.proc_start.unwrap_or(now),
            ended_at: None,
            last_ended_at: None,
            parent_session_id: None,
            lineage_kind: None,
            missing_beats: 0,
            acked_at: None,
            origin: Origin::Heartbeat,
        }
    }

    /// 이 세션을 돌리는 프로세스가 하트비트에 보고된 사실을 세션에 맞춥니다(M2 §1).
    ///
    /// 보고 자체가 "살아 있다"는 증거이므로 놓친 하트비트는 0으로 돌립니다. 그 밖의
    /// 규칙은 코드 안에 번호로 적어 두었습니다.
    fn reconcile(&mut self, process: &Process, now: Timestamp) -> Reconciled {
        let view = &mut self.view;
        let mut changed = false;

        // 이름은 비어 있을 때만 채웁니다. 이벤트에서 온 이름을 덮어쓰지 않습니다.
        if view.name.is_none()
            && let Some(name) = non_empty(process.name.as_deref())
        {
            view.name = Some(name.to_owned());
            changed = true;
        }
        // 진입점(M1).
        if let Some(entrypoint) = non_empty(process.entrypoint.as_deref())
            && self.entrypoint.as_deref() != Some(entrypoint)
        {
            self.entrypoint = Some(entrypoint.to_owned());
            changed = true;
        }
        if self.missing_beats != 0 {
            self.missing_beats = 0;
            changed = true;
        }

        // 같은 세션 id를 다른 프로세스가 돌리고 있습니다(이어 가기). 시작 시각을 모르는
        // 프로세스는 다른 프로세스라고 단정할 수 없어 따라가지 않습니다.
        let same = same_process(process, view.claude_pid, view.proc_start);
        let adopted = if same || process.proc_start.is_none() {
            false
        } else {
            view.claude_pid = Some(process.pid);
            view.proc_start = process.proc_start;
            view.subagents_active = 0;
            view.end_reason = None;
            if self.lineage_kind.is_none() {
                self.lineage_kind = Some(RESUME_LINEAGE.to_owned());
            }
            changed = true;
            true
        };

        // 하트비트로 찾았고 아직 이벤트가 없는 세션은 레지스트리 상태를 따라가고, 이어
        // 간 세션은 레지스트리 상태로 다시 시작합니다. 이벤트가 한 번이라도 오면
        // 이벤트가 상태를 지배합니다. 닫힌(`ended`) 행은 레지스트리만으로 다시 열지
        // 않습니다 — 프로세스에 옛 레지스트리 항목이 남아 있을 수 있습니다.
        let registry_owns = self.origin == Origin::Heartbeat && view.last_event_at == NO_EVENTS_AT;
        if adopted || (registry_owns && view.state != SessionState::Ended) {
            let next = registry_state(process.registry_status.as_deref())
                .unwrap_or(SessionState::Starting);
            if view.state != next {
                view.state = next;
                view.state_since = now;
                changed = true;
            }
        }

        self.settle_terminal(now);
        match (changed, adopted) {
            (false, _) => Reconciled::Unchanged,
            (true, false) => Reconciled::Changed,
            (true, true) => Reconciled::Adopted,
        }
    }

    /// 감소기가 상태를 바꾼 뒤에 허브가 따로 두는 것을 맞춥니다.
    fn follow_event(&mut self, envelope: &Envelope, now: Timestamp) {
        if let Some(mode) = envelope.data.get("permission_mode").and_then(Value::as_str) {
            self.permission_mode = Some(mode.to_owned());
        }
        if !envelope.cwd.is_empty() {
            self.project = project_of(&envelope.cwd);
        }
        // 진입점은 세션 행이 비어 있을 때만 봉투에서 채웁니다(하트비트 등 이미 정해진
        // 값은 덮어쓰지 않습니다. 값이 다르면 기존 값을 남기고 debug 로그만 남깁니다).
        if let Some(entrypoint) = envelope.entrypoint.as_deref().and_then(sanitize_entrypoint) {
            match non_empty(self.entrypoint.as_deref()) {
                None => self.entrypoint = Some(entrypoint),
                Some(existing) if existing != entrypoint => {
                    tracing::debug!(
                        session = %self.view.session_id,
                        existing,
                        envelope = %entrypoint,
                        "keeping existing session entrypoint instead of envelope value"
                    );
                }
                Some(_) => {}
            }
        }
        if envelope.event == "SessionStart" {
            // 다시 시작한 세션은 살아 있습니다. 놓친 하트비트 수는 새로 셉니다.
            self.missing_beats = 0;
        }
        self.settle_terminal(now);
    }

    /// 끝났거나 죽은 상태면 `ended_at`을 채우고, 살아 있으면 비웁니다. `dead`·
    /// `errored`를 벗어나면(새 이벤트, 이어 가기) 확인 표시도 끝냅니다(M2 §2).
    fn settle_terminal(&mut self, now: Timestamp) {
        if matches!(self.view.state, SessionState::Ended | SessionState::Dead) {
            if self.ended_at.is_none() {
                // 막 끝난 것으로 보았습니다. 이 끝은 세션이 살아난 뒤에도 남습니다.
                self.last_ended_at = Some(now);
            }
            self.ended_at.get_or_insert(now);
        } else {
            self.ended_at = None;
        }
        if !matches!(self.view.state, SessionState::Dead | SessionState::Errored) {
            self.acked_at = None;
        }
    }

    /// 세션의 종류입니다(M9 2단계). 진입점과 계보 종류(`spawned`)로 정합니다.
    fn kind(&self) -> SessionKind {
        SessionKind::of(self.entrypoint.as_deref(), self.lineage_kind.as_deref())
    }

    /// 살아 있는 세션인지입니다: 끝나지도(`ended`) 죽지도(`dead`) 않았습니다. 세션 JSON의
    /// `children.live`와 기기 행의 `live_sessions`가 세는 것과 같은 뜻입니다.
    fn is_live(&self) -> bool {
        !matches!(self.view.state, SessionState::Ended | SessionState::Dead)
    }

    /// 저장된 열에서 세션을 읽습니다.
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        let session_id: String = row.get(0)?;
        let stored: String = row.get(COL_VIEW_JSON)?;
        let view = SessionView::from_json(&stored).map_err(|source| {
            rusqlite::Error::FromSqlConversionFailure(
                COL_VIEW_JSON,
                rusqlite::types::Type::Text,
                Box::new(HubError::StoredView {
                    session_id: session_id.clone(),
                    source,
                }),
            )
        })?;
        Ok(Self {
            view,
            host_id: row.get(1)?,
            project: row.get(2)?,
            entrypoint: row.get(3)?,
            permission_mode: row.get(4)?,
            started_at: required_timestamp(row, 5)?,
            ended_at: optional_timestamp(row, 6)?,
            parent_session_id: row.get(7)?,
            lineage_kind: row.get(8)?,
            missing_beats: row.get(9)?,
            acked_at: optional_timestamp(row, 10)?,
            origin: Origin::parse(&row.get::<_, String>(11)?),
            last_ended_at: optional_timestamp(row, COL_LAST_ENDED_AT)?,
        })
    }
}

/// 하트비트 하나가 기존 세션 행에 미친 영향입니다.
enum Reconciled {
    /// 바뀐 것이 없습니다. 저장하거나 알리지 않습니다.
    Unchanged,
    /// 이름·진입점·상태 따위가 바뀌었습니다.
    Changed,
    /// 다른 프로세스가 세션을 이어 가고 있어 그 프로세스를 따라갔습니다.
    Adopted,
}

/// 다른 프로세스가 세션을 이어 갔음을 나타내는 `lineage_kind`입니다.
const RESUME_LINEAGE: &str = "resume";

/// 앞뒤 공백을 뗀 뒤에도 글이 있으면 그 글을 돌려줍니다.
fn non_empty(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

/// 레지스트리의 `status`를 세션 상태로 옮깁니다(M2 §1-1). 모르는 값은 `None`이라
/// 호출자가 `starting`으로 둡니다. 실제로 본 값은 `idle`·`busy`뿐입니다.
fn registry_state(status: Option<&str>) -> Option<SessionState> {
    match non_empty(status) {
        Some("busy") => Some(SessionState::Working),
        Some("idle") => Some(SessionState::WaitingInput),
        _ => None,
    }
}

/// 세션을 `dead`로 표시합니다(§6.2-2).
///
/// 이벤트로 아는 세션은 마지막 이벤트 시각이 "마지막으로 살아 있었던" 때입니다. 이벤트가
/// 하나도 없는 세션(하트비트로 찾은 세션)은 그 자리에 마지막 하트비트의 시각을 씁니다.
fn kill(session: &mut Session, last_seen: Timestamp) {
    mark_dead(&mut session.view);
    if session.view.last_event_at == NO_EVENTS_AT {
        session.view.state_since = last_seen;
    }
}

/// 세션 한 행을 SQLite가 돌려주는 모양에서 만듭니다.
fn session_from_row(row: &Row<'_>) -> rusqlite::Result<Session> {
    Session::from_row(row)
}

/// 세션을 저장합니다. 감소기 상태의 복사본 열과 `view_json`을 함께 씁니다.
fn save_session(conn: &Connection, session: &Session) -> Result<(), HubError> {
    let view = &session.view;
    conn.execute(
        UPSERT_SESSION,
        params![
            view.session_id,
            session.host_id,
            view.claude_pid,
            format_proc_start_seconds_option(view.proc_start),
            view.name,
            view.cwd,
            session.project,
            session.entrypoint,
            view.model,
            session.permission_mode,
            view.state.as_str(),
            column(view.state_since),
            column(view.last_event_at),
            view.last_tool,
            view.last_prompt_excerpt,
            view.subagents_active,
            column(session.started_at),
            session.ended_at.map(column),
            view.end_reason,
            session.parent_session_id,
            session.lineage_kind,
            session.missing_beats,
            session.acked_at.map(column),
            session.origin.as_str(),
            session.last_ended_at.map(column),
            serde_json::to_string(view)?,
        ],
    )?;
    Ok(())
}

/// 화면에 보이는 `last_event_at`입니다. 아직 이벤트가 없으면 `null`입니다(M2 §1-1).
fn last_event_at(view: &SessionView) -> Value {
    if view.last_event_at == NO_EVENTS_AT {
        Value::Null
    } else {
        json!(column(view.last_event_at))
    }
}

/// `proc_start`를 봉투와 같은 초 단위 문자열로 바꿉니다. 없으면 `NULL`입니다.
fn format_proc_start_seconds_option(start: Option<Timestamp>) -> Option<String> {
    start.and_then(format_proc_start_seconds)
}

// ---- 하위 실행의 부모 찾기와 자식 수 (M9 2단계) ----

/// 순환 검사로 부모 사슬을 올라가는 상한입니다. 부모는 한 번만 정해지고 사슬은
/// 프로세스 계보를 따르므로 실제로는 깊지 않습니다. 저장된 사슬에 순환이 있어도
/// 여기서 멈춥니다.
const MAX_ANCESTOR_WALK: usize = 64;

/// 봉투에 부모 프로세스가 실린 세션을 그 프로세스의 세션에 잇습니다(M9 2단계).
///
/// `candidates`는 (세션의 [`SessionCache`] 위치, 봉투의 `parent_claude_pid`,
/// `parent_proc_start`)입니다. 세션 행이 모두 저장된 **뒤** 같은 트랜잭션 안에서
/// 부릅니다. 같은 묶음에서 처음 보인 부모도 이미 행이 있어 찾을 수 있습니다.
///
/// `parent_session_id`가 비어 있을 때만 잇습니다. 한 번 정해진 부모(`clear`·`compact`·
/// 앞서 이은 `spawned`)는 바꾸지 않습니다. 부모를 못 찾으면 그대로 두고, 그 세션의
/// 다음 봉투가 오면 다시 봅니다. 이은 세션은 **바로 저장**합니다. 같은 묶음의 다음
/// 연결이 순환 검사에서 이 연결을 보아야 하기 때문입니다.
///
/// 이 작업에서 처음 이어진 세션의 id들을 돌려줍니다. 부모 행을 다시 알리는 데
/// 씁니다([`SessionCache::changed_parents`]).
fn link_spawned_children(
    conn: &Connection,
    cache: &mut SessionCache,
    host_id: i64,
    candidates: &[(usize, u32, Option<Timestamp>)],
) -> Result<HashSet<String>, HubError> {
    let mut linked = HashSet::new();
    // 같은 묶음에서 한 세션에 같은 부모 후보가 여러 봉투에 실려 있으면 한 번만 찾습니다.
    let mut tried = HashSet::new();
    for &(position, parent_pid, parent_start) in candidates {
        if cache.sessions[position].parent_session_id.is_some() {
            continue;
        }
        let session_id = cache.sessions[position].view.session_id.clone();
        if !tried.insert((session_id.clone(), parent_pid, parent_start)) {
            continue;
        }
        let Some(parent) = spawned_parent(
            conn,
            host_id,
            &cache.sessions[position],
            parent_pid,
            parent_start,
        )?
        else {
            continue;
        };
        let session = &mut cache.sessions[position];
        session.parent_session_id = Some(parent);
        session.lineage_kind = Some(SPAWNED_LINEAGE.to_owned());
        save_session(conn, session)?;
        linked.insert(session_id);
    }
    Ok(linked)
}

/// 봉투가 가리키는 부모 프로세스에서 돌던 세션 중 이 세션의 부모가 될 것입니다.
///
/// - 같은 기기에서 `pid`와 `proc_start`가 **모두** 같은 세션입니다. 시작 시각을 모르면
///   pid만으로는 재사용된 pid와 가릴 수 없어 잇지 않습니다.
/// - 자기 자신과, 자기 프로세스의 세션은 제외합니다. 부모 프로세스는 자기 프로세스의
///   위에 있는 **다른** 프로세스입니다. pid와 시작 시각이 모두 같으면 같은
///   프로세스입니다.
/// - 여럿이면(그 프로세스가 `/clear`·`/compact`로 세션 id를 바꾼 경우) 마지막 이벤트가
///   가장 최근인 세션입니다. 시각이 같으면 세션 id로 정합니다. 하트비트로만 찾은
///   세션은 이벤트가 없어(`1970-01-01`) 가장 뒤입니다.
/// - 그 세션을 부모로 두면 부모 사슬에 자기가 들어가는지(순환) 봅니다. 들어가면
///   잇지 않습니다.
fn spawned_parent(
    conn: &Connection,
    host_id: i64,
    session: &Session,
    parent_pid: u32,
    parent_start: Option<Timestamp>,
) -> Result<Option<String>, HubError> {
    let Some(start) = parent_start else {
        return Ok(None);
    };
    if session.view.claude_pid == Some(parent_pid) && session.view.proc_start == Some(start) {
        return Ok(None);
    }
    let parent: Option<String> = conn
        .query_row(
            SELECT_SPAWN_PARENT,
            params![
                host_id,
                parent_pid,
                format_proc_start_seconds_option(Some(start)),
                session.view.session_id,
            ],
            |row| row.get(0),
        )
        .optional()?;
    match parent {
        Some(parent) if reaches(conn, &parent, &session.view.session_id)? => {
            tracing::debug!(
                session = %session.view.session_id,
                parent = %parent,
                "a spawned session is not linked under its own descendant"
            );
            Ok(None)
        }
        other => Ok(other),
    }
}

/// `candidate`에서 `parent_session_id`를 따라 올라가면 `session_id`에 닿는지입니다.
///
/// 닿으면 `candidate`를 `session_id`의 부모로 둘 때 순환이 생깁니다. 사슬은
/// [`MAX_ANCESTOR_WALK`]단계까지만 올라가고, 이미 지나간 세션을 다시 만나면
/// (저장된 사슬에 순환이 있으면) 거기서 멈춥니다. 상한 안에서 닿지 않으면 `false`입니다.
fn reaches(conn: &Connection, candidate: &str, session_id: &str) -> Result<bool, HubError> {
    let mut current = candidate.to_owned();
    let mut seen = HashSet::new();
    for _ in 0..MAX_ANCESTOR_WALK {
        if current == session_id {
            return Ok(true);
        }
        if !seen.insert(current.clone()) {
            return Ok(false);
        }
        let Some(parent) = parent_of(conn, &current)? else {
            return Ok(false);
        };
        current = parent;
    }
    Ok(false)
}

/// 부모 세션 id별 자식 수입니다(M9 2단계).
///
/// `parent`가 있으면 그 세션의 것만, 없으면 자식이 있는 세션 전부입니다. 둘 다
/// 묶음 질의 하나로 읽습니다(행마다 묻지 않습니다). 자식이 없는 세션은 표에 없습니다.
fn children_counts(
    conn: &Connection,
    parent: Option<&str>,
) -> Result<HashMap<String, Children>, HubError> {
    let mut stmt = conn.prepare_cached(if parent.is_some() {
        CHILDREN_OF_ONE
    } else {
        CHILDREN_OF_ALL
    })?;
    let rows = match parent {
        Some(parent) => stmt.query_map([parent], children_row)?,
        None => stmt.query_map([], children_row)?,
    };
    Ok(rows.collect::<Result<HashMap<_, _>, rusqlite::Error>>()?)
}

/// 자식 수 질의의 한 행입니다: (부모 세션 id, 자식 수).
fn children_row(row: &Row<'_>) -> rusqlite::Result<(String, Children)> {
    /// 열 하나의 개수입니다. SQLite의 정수가 음수이거나 범위를 넘으면 0으로 봅니다.
    fn count(row: &Row<'_>, index: usize) -> rusqlite::Result<u64> {
        Ok(u64::try_from(row.get::<_, i64>(index)?).unwrap_or(0))
    }
    Ok((
        row.get(0)?,
        Children {
            total: count(row, 1)?,
            live: count(row, 2)?,
        },
    ))
}

/// 자식 수표에서 `session`의 자식 수입니다. 자식이 없으면 기본값(둘 다 0)입니다.
fn children_of(table: &HashMap<String, Children>, session: &Session) -> Children {
    table
        .get(&session.view.session_id)
        .copied()
        .unwrap_or_default()
}

/// 세션 행 하나를 읽을 때의 그 세션의 자식 수입니다(상세·확인함). 질의 하나로 그
/// 세션의 것만 읽습니다.
fn children_of_session(conn: &Connection, session: &Session) -> Result<Children, HubError> {
    Ok(children_counts(conn, Some(&session.view.session_id))?
        .remove(&session.view.session_id)
        .unwrap_or_default())
}

/// 한 트랜잭션 안에서 세션 행을 `session` SSE 메시지로 옮기는 데 필요한 것들입니다.
///
/// 행마다 다시 읽지 않고 한 번에 읽습니다. `pending`·`children`은 묶음 질의 하나로
/// 읽는 표입니다(M9 2단계의 `children`은 자식이 있는 세션만 듭니다).
struct Rows {
    /// 세션 JSON의 `host`와 `display_state`(기기가 끊겼는지)에 쓰는 기기 행입니다.
    host: Host,
    /// 읽는 시각입니다. `display_state`의 `idle`·`unknown`을 정합니다.
    now: Timestamp,
    idle_after: Duration,
    /// 진행 중인 원격 조작입니다(세션 id별).
    pending: HashMap<String, actions::PendingAction>,
    /// 자식 수표입니다(부모 세션 id별).
    children: HashMap<String, Children>,
}

impl Rows {
    /// 한 트랜잭션(또는 연결)에서 함께 읽습니다. `conn`은 호출자의 트랜잭션이라 방금
    /// 저장한 행이 보입니다.
    fn load(
        conn: &Connection,
        host_id: i64,
        now: Timestamp,
        idle_after: Duration,
    ) -> Result<Self, HubError> {
        Ok(Self {
            host: load_host(conn, host_id)?,
            now,
            idle_after,
            pending: actions::pending_actions(conn)?,
            children: children_counts(conn, None)?,
        })
    }

    /// `session`의 `session` SSE 메시지입니다. 본문은 목록의 한 행과 같은 모양입니다.
    fn message(&self, session: &Session) -> SseMessage {
        SseMessage::session(&session_json(
            session,
            &self.host,
            self.now,
            self.idle_after,
            self.pending.get(&session.view.session_id),
            children_of(&self.children, session),
        ))
    }
}

/// 자식 수가 바뀐 부모 행의 `session` 메시지들입니다(M9 2단계).
///
/// `children`은 부모 행에만 실리므로 자식이 처음 이어지거나 살아 있게·끝나게
/// 바뀌면 부모 행을 다시 보내야 화면의 자식 수가 맞습니다. 부모 중 이 작업에서
/// 이미 건드린 것([`SessionCache`]에 있는 것)은 호출자가 이미 보냈으니 건너뛰고,
/// 나머지는 데이터베이스에서 읽어 보냅니다. 부모가 바뀐 것은 없어 저장하지 않습니다.
/// 부모는 늘 자식과 같은 기기의 세션이라 `rows`의 기기 행을 그대로 씁니다.
fn parent_messages(
    conn: &Connection,
    cache: &SessionCache,
    linked: &HashSet<String>,
    rows: &Rows,
) -> Result<Vec<SseMessage>, HubError> {
    let mut messages = Vec::new();
    for parent in cache.changed_parents(linked) {
        if cache.index.contains_key(&parent) {
            continue;
        }
        let Some(session) = load_session(conn, &parent)? else {
            continue;
        };
        messages.push(rows.message(&session));
    }
    Ok(messages)
}

fn load_session(conn: &Connection, session_id: &str) -> Result<Option<Session>, HubError> {
    let mut stmt = conn.prepare_cached(SELECT_SESSION)?;
    let session = stmt.query_row([session_id], session_from_row).optional()?;
    Ok(session)
}

/// 한 작업 안에서 건드린 세션들을 모아 둡니다.
///
/// 트랜잭션 동안 읽은 세션은 여기 들어 있다가 끝에 한 번씩만 저장됩니다. 같은
/// 세션에 이벤트가 여러 개 와도 데이터베이스를 한 번만 읽고 씁니다. 순서는 처음
/// 건드린 순서라 SSE 메시지도 그 순서로 나갑니다.
#[derive(Default)]
struct SessionCache {
    sessions: Vec<Session>,
    index: HashMap<String, usize>,
    /// `sessions[i]`를 처음 담았을 때 살아 있었는지입니다(M9 2단계). 끝나거나 죽는
    /// 것은 세션 행을 다시 읽지 않고도 알 수 있어야 부모 행의 `children.live`를 다시
    /// 보낼 수 있습니다.
    live_at_load: Vec<bool>,
}

impl SessionCache {
    /// `session_id`의 위치를 돌려줍니다. 처음 보는 세션은 데이터베이스에서 읽거나
    /// 새로 만듭니다. 두 번째 값은 이번에 **새로 만들었는지**입니다. 데이터베이스에
    /// 있던 세션이나 이 작업에서 이미 다룬 세션이면 거짓입니다.
    fn position(
        &mut self,
        conn: &Connection,
        host_id: i64,
        session_id: &str,
        now: Timestamp,
    ) -> Result<(usize, bool), HubError> {
        if let Some(&position) = self.index.get(session_id) {
            return Ok((position, false));
        }
        let (position, created) = match load_session(conn, session_id)? {
            Some(session) => (self.push(session), false),
            None => (self.push(Session::new(session_id, host_id, now)), true),
        };
        Ok((position, created))
    }

    /// 세션을 넣고 위치를 돌려줍니다. 이미 있으면 그 위치를 돌려줍니다.
    fn push(&mut self, session: Session) -> usize {
        let session_id = session.view.session_id.clone();
        if let Some(&position) = self.index.get(&session_id) {
            return position;
        }
        let position = self.sessions.len();
        self.live_at_load.push(session.is_live());
        self.sessions.push(session);
        self.index.insert(session_id, position);
        position
    }

    /// 이 작업에서 이미 다룬 세션인지 알려 줍니다.
    fn contains(&self, session_id: &str) -> bool {
        self.index.contains_key(session_id)
    }

    /// 이 작업에서 `position`의 세션이 살아 있는지가 바뀌었는지입니다. 끝남·죽음으로
    /// 들어가거나 그것에서 나온 경우입니다.
    fn liveness_changed(&self, position: usize) -> bool {
        self.live_at_load[position] != self.sessions[position].is_live()
    }

    /// 자식 수가 바뀌어 다시 알려야 하는 부모 세션의 id들입니다(M9 2단계).
    ///
    /// `children`은 부모 행에만 실립니다. 자식이 이 작업에서 처음 이어졌거나(`linked`)
    /// 살아 있는지가 바뀌면 부모의 자식 수가 달라집니다. 처음 건드린 차례로, 한
    /// 부모는 한 번만 듩니다.
    fn changed_parents(&self, linked: &HashSet<String>) -> Vec<String> {
        let mut parents = Vec::new();
        let mut seen = HashSet::new();
        for (position, session) in self.sessions.iter().enumerate() {
            let id = &session.view.session_id;
            if !(self.liveness_changed(position) || linked.contains(id)) {
                continue;
            }
            if let Some(parent) = &session.parent_session_id
                && seen.insert(parent.clone())
            {
                parents.push(parent.clone());
            }
        }
        parents
    }

    /// 이 기기에서 같은 `(pid, proc_start)`를 가진 세션을 모두 데이터베이스에서
    /// 읽어 둡니다. 이미 있는 것은 두지 않습니다(메모리에 있는 쪽이 더 새 것입니다).
    fn load_siblings(
        &mut self,
        conn: &Connection,
        host_id: i64,
        pid: u32,
        proc_start: Option<Timestamp>,
    ) -> Result<(), HubError> {
        let mut stmt = conn.prepare_cached(SELECT_SIBLINGS)?;
        let rows = stmt.query_map(
            params![host_id, pid, format_proc_start_seconds_option(proc_start)],
            session_from_row,
        )?;
        for row in rows {
            let session = row?;
            let known = self.index.contains_key(&session.view.session_id);
            if !known {
                self.push(session);
            }
        }
        Ok(())
    }

    fn iter(&self) -> impl Iterator<Item = &Session> {
        self.sessions.iter()
    }
}

/// 새 세션(`new_id`)을 같은 프로세스의 앞선 세션에 잇습니다(§5.3).
///
/// 앞선 세션은 **끝나지 않고 죽지도 않은** 것이어야 하고, 여럿이면 가장 늦게
/// 시작한 것입니다. 시작 시각이 같으면(한 묶음에서 처음 보였으면) 마지막 이벤트가
/// 가장 최근인 것, 그것도 같으면 세션 id로 정합니다. 찾으면 새 세션에
/// `parent_session_id`와 `lineage_kind`를 적고, 앞선 세션을 `ended`로 닫습니다.
/// `end_reason`은 `source`(`clear` 또는 `compact`)입니다.
fn link_lineage(
    conn: &Connection,
    cache: &mut SessionCache,
    host_id: i64,
    new_id: &str,
    source: &str,
    at: Timestamp,
    now: Timestamp,
) -> Result<(), HubError> {
    let Some(new_position) = cache.index.get(new_id).copied() else {
        return Ok(());
    };
    let new_view = &cache.sessions[new_position].view;
    let (pid, proc_start) = match new_view.claude_pid {
        Some(pid) => (pid, new_view.proc_start),
        None => return Ok(()),
    };
    cache.load_siblings(conn, host_id, pid, proc_start)?;
    let same_process_session = |session: &Session| {
        session.host_id == host_id
            && session.view.claude_pid == Some(pid)
            && session.view.proc_start == proc_start
    };
    let candidate = cache
        .sessions
        .iter()
        .enumerate()
        .filter(|(position, session)| {
            *position != new_position
                && same_process_session(session)
                && !matches!(session.view.state, SessionState::Ended | SessionState::Dead)
        })
        .max_by_key(|(_, session)| {
            (
                session.started_at,
                session.view.last_event_at,
                session.view.session_id.clone(),
            )
        })
        .map(|(position, _)| position);
    let Some(old_position) = candidate else {
        return Ok(());
    };
    let old_id = cache.sessions[old_position].view.session_id.clone();
    {
        let old = &mut cache.sessions[old_position];
        let before = old.view.state;
        old.view.state = SessionState::Ended;
        old.view.end_reason = Some(source.to_owned());
        old.view.state_since = at;
        old.last_ended_at = Some(now);
        old.ended_at = Some(now);
        // 앞선 세션이 닫힌 것도 전이입니다(M6 §1.2).
        transitions::session(conn, &old.view, old.host_id, Some(before))?;
    }
    let new = &mut cache.sessions[new_position];
    new.parent_session_id = Some(old_id);
    new.lineage_kind = Some(source.to_owned());
    Ok(())
}

/// 기기 행을 SQLite가 돌려주는 모양에서 만듭니다.
pub(crate) struct Host {
    host_id: i64,
    name: String,
    display_name: Option<String>,
    os: Option<String>,
    arch: Option<String>,
    agent_version: Option<String>,
    capabilities: Value,
    last_heartbeat_at: Option<Timestamp>,
    online: bool,
    first_seen_at: Option<Timestamp>,
}

fn host_from_row(row: &Row<'_>) -> rusqlite::Result<Host> {
    let capabilities: Option<String> = row.get(6)?;
    Ok(Host {
        host_id: row.get(0)?,
        name: row.get(1)?,
        display_name: row.get(2)?,
        os: row.get(3)?,
        arch: row.get(4)?,
        agent_version: row.get(5)?,
        capabilities: capabilities
            .map(|text| serde_json::from_str(&text))
            .transpose()
            .map_err(|source| {
                rusqlite::Error::FromSqlConversionFailure(
                    6,
                    rusqlite::types::Type::Text,
                    Box::new(source),
                )
            })?
            .unwrap_or(Value::Null),
        last_heartbeat_at: optional_timestamp(row, 7)?,
        online: row.get::<_, String>(8)? == "online",
        first_seen_at: optional_timestamp(row, 9)?,
    })
}

fn load_host(conn: &Connection, host_id: i64) -> Result<Host, HubError> {
    let mut stmt = conn.prepare_cached(SELECT_HOST)?;
    Ok(stmt.query_row([host_id], host_from_row)?)
}

/// `host_id`로 기기를 찾을 수 있는 표입니다.
fn hosts_by_id(conn: &Connection) -> Result<HashMap<i64, Host>, HubError> {
    let mut stmt = conn.prepare_cached(select_hosts!(""))?;
    let rows = stmt.query_map([], host_from_row)?;
    let mut hosts = HashMap::new();
    for row in rows {
        let host = row?;
        hosts.insert(host.host_id, host);
    }
    Ok(hosts)
}

/// 기기 하나에 대해 세는 세션 수 둘입니다: 지금 살아 있는 수와 최근 24시간 수.
#[derive(Debug, Clone, Copy, Default)]
struct HostCounts {
    live: i64,
    sessions_24h: i64,
}

/// `sessions_24h`의 기준 시각 문자열(`now - 24h`)입니다.
fn cutoff_24h(now: Timestamp) -> String {
    column(
        now.checked_sub(SESSIONS_24H_WINDOW)
            .unwrap_or(Timestamp::UNIX_EPOCH),
    )
}

/// 모든 기기의 `live_sessions`와 `sessions_24h`를 질의 하나로 읽습니다.
fn host_counts_all(conn: &Connection, cutoff: &str) -> rusqlite::Result<HashMap<i64, HostCounts>> {
    let mut stmt = conn.prepare_cached(
        "SELECT host_id,
                SUM(CASE WHEN state NOT IN ('ended', 'dead') THEN 1 ELSE 0 END),
                SUM(CASE WHEN state NOT IN ('ended', 'dead')
                              OR started_at >= ?1
                              OR last_event_at >= ?1
                              OR (ended_at IS NOT NULL AND ended_at >= ?1)
                         THEN 1 ELSE 0 END)
         FROM sessions
         GROUP BY host_id",
    )?;
    let rows = stmt.query_map([cutoff], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            HostCounts {
                live: row.get::<_, i64>(1)?,
                sessions_24h: row.get::<_, i64>(2)?,
            },
        ))
    })?;
    rows.collect()
}

/// 기기 하나의 `live_sessions`와 `sessions_24h`를 읽습니다(SSE·세션 상세).
fn host_counts_one(conn: &Connection, host_id: i64, cutoff: &str) -> rusqlite::Result<HostCounts> {
    conn.query_row(
        "SELECT COALESCE(SUM(CASE WHEN state NOT IN ('ended', 'dead') THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state NOT IN ('ended', 'dead')
                                       OR started_at >= ?2
                                       OR last_event_at >= ?2
                                       OR (ended_at IS NOT NULL AND ended_at >= ?2)
                                  THEN 1 ELSE 0 END), 0)
         FROM sessions
         WHERE host_id = ?1",
        params![host_id, cutoff],
        |row| {
            Ok(HostCounts {
                live: row.get(0)?,
                sessions_24h: row.get(1)?,
            })
        },
    )
}

impl HostFilter {
    /// 기기 하나가 필터 조건에 맞는지 검사합니다.
    fn matches(
        &self,
        host: &Host,
        meta: Option<&HostMeta>,
        presence: HostPresence,
        outdated: Option<bool>,
    ) -> bool {
        if let Some(wanted) = &self.group
            && meta.and_then(|m| m.group.as_deref()) != Some(wanted.as_str())
        {
            return false;
        }
        if let Some(wanted) = self.presence
            && presence != wanted
        {
            return false;
        }
        if let Some(wanted_online) = self.status
            && host.online != wanted_online
        {
            return false;
        }
        if let Some(wanted) = &self.arch
            && host.arch.as_deref() != Some(wanted.as_str())
        {
            return false;
        }
        if self.outdated_only && outdated != Some(true) {
            return false;
        }
        if let Some(needle) = &self.q {
            let needle = needle.to_lowercase();
            let display_name = meta
                .and_then(|m| m.display_name.as_deref())
                .or(host.display_name.as_deref());
            let note = meta.and_then(|m| m.note.as_deref());
            let hit = host.name.to_lowercase().contains(&needle)
                || display_name.is_some_and(|s| s.to_lowercase().contains(&needle))
                || note.is_some_and(|s| s.to_lowercase().contains(&needle));
            if !hit {
                return false;
            }
        }
        true
    }
}

/// `GET /api/v1/hosts`의 한 행입니다.
fn host_json_with_counts(
    host: &Host,
    counts: HostCounts,
    now: Timestamp,
    configured: Option<&HashMap<String, HostMeta>>,
    hub_version: &str,
) -> Value {
    let meta = configured.and_then(|map| map.get(&host.name));
    let is_configured = meta.is_some();
    let group = meta.and_then(|m| m.group.as_deref());
    let display_name = meta
        .and_then(|m| m.display_name.as_deref())
        .or(host.display_name.as_deref());
    let note = meta.and_then(|m| m.note.as_deref());
    let presence = HostPresence::derive(host.last_heartbeat_at, now);
    let outdated = is_outdated(host.agent_version.as_deref(), hub_version);
    json!({
        "host_id": host.host_id,
        "name": host.name,
        "display_name": display_name,
        "group": group,
        "note": note,
        "configured": is_configured,
        "os": host.os,
        "arch": host.arch,
        "agent_version": host.agent_version,
        "outdated": outdated,
        "capabilities": host.capabilities,
        "first_seen_at": host.first_seen_at.map(column),
        "last_heartbeat_at": host.last_heartbeat_at.map(column),
        "status": if host.online { "online" } else { "offline" },
        "presence": presence.as_str(),
        "live_sessions": counts.live,
        "sessions_24h": counts.sessions_24h,
    })
}

/// `GET /api/v1/sessions`의 한 행입니다.
///
/// 감소기 상태(`view_json`에 저장된 것)와 허브가 따로 두는 것을 한 객체로
/// 놓습니다. `display_state`는 읽는 시점의 기기 상태와 `idle_after`로 정합니다.
/// `pending_action`은 이 세션에 진행 중인 원격 조작(`pending`·`delivered`)입니다.
/// 없으면 `null`입니다. 호출자는 [`actions::pending_actions`]로 한 번에 읽은 표에서
/// 이 세션의 것을 찾아 넘깁니다.
///
/// M9 2단계: `kind`는 진입점과 계보 종류(`spawned`)로 정한 종류(`headless`·
/// `interactive`)이고 `parent_session_id`는 띄운 세션이나(`/clear`·`/compact` 앞의
/// 세션) 없으면 `null`입니다.
/// `children`은 이 세션을 부모로 둔 자식의 수로 **자식이 있을 때만** 키가 있습니다.
/// 호출자는 [`children_counts`]로 읽은 표에서 이 세션의 것을 [`children_of`]로 찾아
/// 넘깁니다. 목록·상세·SSE 어느 쪽이든 같은 모양입니다.
fn session_json(
    session: &Session,
    host: &Host,
    now: Timestamp,
    idle_after: Duration,
    pending: Option<&actions::PendingAction>,
    children: Children,
) -> Value {
    let view = &session.view;
    let mut json = json!({
        "session_id": view.session_id,
        "host_id": session.host_id,
        "host": host.name,
        "project": session.project,
        "entrypoint": session.entrypoint,
        "kind": session.kind().as_str(),
        "parent_session_id": session.parent_session_id,
        "lineage_kind": session.lineage_kind,
        "display_state": DisplayState::derive(view, host.online, now, idle_after),
        "state": view.state,
        "name": view.name,
        "cwd": view.cwd,
        "model": view.model,
        "last_tool": view.last_tool,
        "last_prompt_excerpt": view.last_prompt_excerpt,
        "subagents_active": view.subagents_active,
        "state_since": column(view.state_since),
        "end_reason": view.end_reason,
        "claude_pid": view.claude_pid,
        "proc_start": format_proc_start_seconds_option(view.proc_start),
        "permission_mode": session.permission_mode,
        "missing_beats": session.missing_beats,
        "started_at": column(session.started_at),
        "ended_at": session.ended_at.map(column),
        "acked_at": session.acked_at.map(column),
        // M2: 확인 여부, 세션을 처음 알게 된 경로, 마지막 이벤트 시각(없으면 `null`).
        "acked": session.acked_at.is_some(),
        "origin": session.origin.as_str(),
        "last_event_at": last_event_at(view),
        // M3: 진행 중인 원격 조작(`{"action_id","kind","status"}`). 없으면 `null`입니다.
        "pending_action": pending.map(actions::PendingAction::to_json).unwrap_or(Value::Null),
    });
    if children.total > 0 {
        json["children"] = children.to_json();
    }
    json
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccwatch_core::envelope::PROVIDER;
    use serde_json::json;

    const MAC_B: &str = "mac-b";
    const MAC_C: &str = "mac-c";
    const PID: u32 = 22_380;
    /// 테스트의 기준 시각입니다(2024-12-01T16:24:02Z).
    const T0: i64 = 1_733_082_242;
    const MINUTE: i64 = 60;
    const DAY: i64 = 86_400;
    /// 하트비트가 없어도 기기를 살아 있는 것으로 보는 시간입니다(§6.3).
    const OFFLINE_AFTER: std::time::Duration = std::time::Duration::from_secs(90);

    fn host(name: &str) -> HostEntry {
        HostEntry::new(name, "x".repeat(64))
    }

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid")
    }

    /// 임시 데이터베이스를 쓰는 저장소입니다.
    struct TestHub {
        _dir: tempfile::TempDir,
        store: Store,
    }

    fn hub(idle_after_secs: i64) -> TestHub {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("ccwatch").join("hub.db");
        let store = Store::open(&path, Duration::seconds(idle_after_secs)).expect("open");
        TestHub { _dir: dir, store }
    }

    /// 기기 `mac-b`, 프로세스 `(PID, T0)`의 봉투입니다.
    fn envelope(seq: u64, session: &str, event: &str, data: Value) -> Envelope {
        with_process(seq, session, event, data, Some(PID), Some(T0))
    }

    /// 기기 `mac-b`의 봉투입니다. 프로세스는 `(pid, 시작 시각)`입니다.
    fn with_process(
        seq: u64,
        session: &str,
        event: &str,
        data: Value,
        pid: Option<u32>,
        start: Option<i64>,
    ) -> Envelope {
        Envelope {
            v: 1,
            provider: PROVIDER.to_owned(),
            host: MAC_B.to_owned(),
            seq,
            ts: at(T0 + i64::try_from(seq).expect("small")),
            claude_pid: pid,
            proc_start: start.map(at),
            parent_claude_pid: None,
            parent_proc_start: None,
            entrypoint: None,
            event: event.to_owned(),
            session_id: session.to_owned(),
            cwd: "/Users/alice/working/apps/project-a".to_owned(),
            data: data.as_object().cloned().unwrap_or_default(),
        }
    }

    fn body(envelopes: &[Envelope]) -> IngestBody {
        IngestBody {
            host: MAC_B.to_owned(),
            events: envelopes.to_vec(),
        }
    }

    fn ingest(store: &Store, host: &HostEntry, envelopes: &[Envelope]) -> IngestResponse {
        store
            .ingest(host, &body(envelopes), at(T0 + 10_000))
            .expect("ingest")
    }

    fn process(pid: u32, start: Timestamp) -> Process {
        Process {
            pid,
            proc_start: Some(start),
            exe: "claude".to_owned(),
            session_id: None,
            name: None,
            registry_status: None,
            cwd: None,
            entrypoint: None,
        }
    }

    fn heartbeat(store: &Store, host: &HostEntry, now: Timestamp, processes: Vec<Process>) {
        store
            .heartbeat(
                host,
                &Heartbeat {
                    v: 1,
                    host: host.name.clone(),
                    ts: now,
                    agent_version: "0.1.0".to_owned(),
                    os: Some("macos".to_owned()),
                    arch: Some("aarch64".to_owned()),
                    capabilities: Default::default(),
                    processes,
                },
                now,
            )
            .expect("heartbeat");
    }

    /// 살아 있는 세션 하나를 `working`으로 만듭니다.
    fn working_session(store: &Store, host: &HostEntry, session: &str, seq: u64) {
        ingest(
            store,
            host,
            &[
                envelope(seq, session, "SessionStart", json!({"source": "startup"})),
                envelope(
                    seq + 1,
                    session,
                    "UserPromptSubmit",
                    json!({"prompt_excerpt": "빌드해 줘"}),
                ),
            ],
        );
    }

    /// 기기에 하트비트를 한 번 보내 `online`으로 만듭니다. 세션이 없을 때 부르므로
    /// 죽음 판정에는 영향이 없습니다.
    ///
    /// 하트비트가 한 번도 없는 기기는 `offline`이고, 그 기기의 살아 있는 세션은
    /// `unknown`으로 보입니다(§6.3). 상태를 검사하는 테스트는 먼저 이것을 부릅니다.
    fn online(store: &Store, host: &HostEntry) {
        heartbeat(store, host, at(T0), Vec::new());
    }

    /// 목록에서 `session`의 행입니다.
    fn session_row(store: &Store, session: &str) -> Value {
        all_rows(store)
            .into_iter()
            .find(|row| row["session_id"] == session)
            .unwrap_or_else(|| panic!("{session} is not listed"))
    }

    fn all_rows(store: &Store) -> Vec<Value> {
        store
            .sessions_json(at(T0 + 10_000), true)
            .expect("sessions")
    }

    /// 목록 순서대로 (세션 id, 화면 상태)입니다.
    fn listed_at(store: &Store, now: Timestamp, all: bool) -> Vec<(String, String)> {
        store
            .sessions_json(now, all)
            .expect("sessions")
            .into_iter()
            .map(|row| {
                (
                    row["session_id"].as_str().expect("id").to_owned(),
                    row["display_state"].as_str().expect("state").to_owned(),
                )
            })
            .collect()
    }

    /// 데이터베이스에 저장된 감소기 상태(`view_json`) 그대로입니다.
    fn stored_view(store: &Store, session: &str) -> String {
        let conn = store.lock();
        conn.query_row(
            "SELECT view_json FROM sessions WHERE session_id = ?1",
            [session],
            |row| row.get(0),
        )
        .expect("a stored session")
    }

    /// 데이터베이스의 이벤트를 `(seq, 세션 id)`로 `seq` 순서로 돌려줍니다.
    fn stored_events(store: &Store) -> Vec<(i64, String)> {
        let conn = store.lock();
        let mut stmt = conn
            .prepare("SELECT seq, session_id FROM events ORDER BY host_id, seq")
            .expect("prepare");
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("query")
            .map(|row| row.expect("row"))
            .collect()
    }

    /// 채널에 쌓인 메시지를 (이벤트 이름, data)로 돌려줍니다.
    fn drained(receiver: &mut broadcast::Receiver<SseMessage>) -> Vec<(&'static str, String)> {
        let mut messages = Vec::new();
        while let Ok(message) = receiver.try_recv() {
            messages.push((message.event, message.data));
        }
        messages
    }

    #[test]
    fn ingest_stores_each_event_once_and_folds_the_session() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        online(&hub.store, &mac_b);
        let response = ingest(
            &hub.store,
            &mac_b,
            &[
                envelope(
                    1,
                    "s1",
                    "SessionStart",
                    json!({"source": "startup", "model": "m", "session_title": "마케팅 포인트"}),
                ),
                envelope(
                    2,
                    "s1",
                    "UserPromptSubmit",
                    json!({"prompt_excerpt": "검토 결과를 바탕으로"}),
                ),
                envelope(
                    3,
                    "s1",
                    "PermissionRequest",
                    json!({"tool_name": "Bash", "permission_mode": "default"}),
                ),
            ],
        );
        assert_eq!(
            response,
            IngestResponse {
                inserted: 3,
                duplicates: 0
            }
        );

        let row = session_row(&hub.store, "s1");
        assert_eq!(row["display_state"], "needs_approval");
        assert_eq!(row["state"], "needs_approval");
        assert_eq!(row["host"], "mac-b");
        assert_eq!(row["name"], "마케팅 포인트");
        assert_eq!(row["model"], "m");
        assert_eq!(row["last_tool"], "Bash");
        assert_eq!(row["last_prompt_excerpt"], "검토 결과를 바탕으로");
        assert_eq!(row["project"], "~/working/apps/project-a");
        assert_eq!(row["cwd"], "/Users/alice/working/apps/project-a");
        assert_eq!(row["claude_pid"], PID);
        assert_eq!(
            row["proc_start"],
            format_proc_start_seconds(at(T0)).expect("a start")
        );
        assert_eq!(row["permission_mode"], "default");
        assert_eq!(row["state_since"], at(T0 + 3).to_string());
        assert_eq!(row["last_event_at"], at(T0 + 3).to_string());
        assert_eq!(
            row["started_at"],
            at(T0 + 10_000).to_string(),
            "hub receive time"
        );
        assert_eq!(row["ended_at"], Value::Null);
        assert_eq!(row["missing_beats"], 0);
        assert_eq!(row["parent_session_id"], Value::Null);
        assert_eq!(
            stored_events(&hub.store),
            [(1, "s1"), (2, "s1"), (3, "s1")].map(|(seq, id)| (seq, id.to_owned()))
        );
    }

    #[test]
    fn a_duplicate_batch_is_counted_and_leaves_everything_unchanged() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        online(&hub.store, &mac_b);
        working_session(&hub.store, &mac_b, "s1", 1);
        let before_view = stored_view(&hub.store, "s1");
        let before_rows = all_rows(&hub.store);
        let mut rx = hub.store.subscribe();

        // 같은 두 개를 순서를 바꿔, 내용까지 살짝 바꿔 다시 보냅니다. `seq`가 같으면
        // 같은 이벤트이므로 하나도 저장되지 않고 상태도 그대로입니다.
        let again = [
            envelope(
                2,
                "s1",
                "UserPromptSubmit",
                json!({"prompt_excerpt": "다시 보낸 프롬프트"}),
            ),
            envelope(1, "s1", "SessionStart", json!({"source": "resume"})),
        ];
        let response = ingest(&hub.store, &mac_b, &again);
        assert_eq!(
            response,
            IngestResponse {
                inserted: 0,
                duplicates: 2
            },
            "the second response is all duplicates"
        );
        assert_eq!(
            stored_view(&hub.store, "s1"),
            before_view,
            "the old lines are not applied again"
        );
        assert_eq!(
            all_rows(&hub.store),
            before_rows,
            "the session row is unchanged"
        );
        assert_eq!(stored_events(&hub.store).len(), 2);
        assert!(
            drained(&mut rx).is_empty(),
            "a fully duplicate batch publishes nothing"
        );

        // 새 `seq`는 저장되고 그것만 알립니다.
        ingest(
            &hub.store,
            &mac_b,
            &[envelope(3, "s1", "SubagentStart", json!({}))],
        );
        // 새 `seq`는 저장되고 그것만 알립니다. 세션 메시지 뒤에 흐름 보기의 항목
        // (M7)이 저장한 차례로 옵니다.
        assert_eq!(stored_events(&hub.store).len(), 3);
        let messages = drained(&mut rx);
        assert_eq!(
            messages.iter().map(|m| m.0).collect::<Vec<_>>(),
            ["session", "activity"]
        );
        assert_eq!(session_row(&hub.store, "s1")["subagents_active"], 1);
    }

    #[test]
    fn events_are_applied_in_seq_order_however_they_arrive() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        // 도착 순서는 뒤죽박죽입니다. 적용 순서는 `seq` 순서여야 합니다.
        ingest(
            &hub.store,
            &mac_b,
            &[
                envelope(3, "s1", "SessionEnd", json!({"reason": "exit"})),
                envelope(1, "s1", "SessionStart", json!({"source": "startup"})),
                envelope(2, "s1", "Stop", json!({})),
            ],
        );
        let row = session_row(&hub.store, "s1");
        assert_eq!(
            row["display_state"], "ended",
            "1 → 2 → 3 ends with SessionEnd"
        );
        assert_eq!(row["end_reason"], "exit");
    }

    #[test]
    fn lineage_on_clear_links_the_new_session_and_ends_the_old() {
        for source in ["clear", "compact"] {
            let hub = hub(1_800);
            let mac_b = host(MAC_B);
            online(&hub.store, &mac_b);
            working_session(&hub.store, &mac_b, "old", 1);
            ingest(
                &hub.store,
                &mac_b,
                &[envelope(
                    3,
                    "new",
                    "SessionStart",
                    json!({"source": source, "session_title": "새 세션"}),
                )],
            );

            let new = session_row(&hub.store, "new");
            assert_eq!(new["parent_session_id"], "old", "{source}");
            assert_eq!(new["lineage_kind"], source);
            assert_eq!(new["display_state"], "starting");
            assert_eq!(new["name"], "새 세션");

            let old = session_row(&hub.store, "old");
            assert_eq!(
                old["display_state"], "ended",
                "{source} closes the old session"
            );
            assert_eq!(old["end_reason"], source);
            assert_eq!(
                old["state_since"],
                at(T0 + 3).to_string(),
                "closed at the moment of the restart"
            );
            assert!(old["ended_at"].is_string(), "ended_at is set for retention");
        }
    }

    #[test]
    fn lineage_links_only_a_live_session_of_the_same_process() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        online(&hub.store, &mac_b);
        working_session(&hub.store, &mac_b, "old", 1);

        // `startup`은 이을 앞선 세션의 재시작이 아닙니다. 앞선 세션은 그대로입니다.
        ingest(
            &hub.store,
            &mac_b,
            &[envelope(
                3,
                "new",
                "SessionStart",
                json!({"source": "startup"}),
            )],
        );
        assert_eq!(
            session_row(&hub.store, "new")["parent_session_id"],
            Value::Null
        );
        assert_eq!(session_row(&hub.store, "old")["display_state"], "working");

        // 같은 프로세스의 살아 있는 세션이 둘이면 가장 늦게 시작한 것에 잇습니다.
        ingest(
            &hub.store,
            &mac_b,
            &[envelope(
                4,
                "third",
                "SessionStart",
                json!({"source": "compact"}),
            )],
        );
        assert_eq!(session_row(&hub.store, "third")["parent_session_id"], "new");
        assert_eq!(session_row(&hub.store, "third")["lineage_kind"], "compact");
        assert_eq!(
            session_row(&hub.store, "new")["display_state"],
            "ended",
            "only the chosen one is closed"
        );
        assert_eq!(session_row(&hub.store, "new")["end_reason"], "compact");
        assert_eq!(
            session_row(&hub.store, "old")["display_state"],
            "working",
            "the older one is left alone"
        );

        // 이미 끝난 세션은 부모가 되지 않습니다. 다른 프로세스(pid 777)로 봅니다.
        let other = |seq: u64, session: &str, event: &str, data: Value| {
            with_process(seq, session, event, data, Some(777), Some(T0))
        };
        ingest(
            &hub.store,
            &mac_b,
            &[other(
                6,
                "p-old",
                "SessionStart",
                json!({"source": "startup"}),
            )],
        );
        ingest(
            &hub.store,
            &mac_b,
            &[other(7, "p-old", "SessionEnd", json!({"reason": "exit"}))],
        );
        ingest(
            &hub.store,
            &mac_b,
            &[other(
                8,
                "p-later",
                "SessionStart",
                json!({"source": "clear"}),
            )],
        );
        assert_eq!(
            session_row(&hub.store, "p-later")["parent_session_id"],
            Value::Null,
            "an ended session is not a parent"
        );
        assert_eq!(
            session_row(&hub.store, "p-later")["lineage_kind"],
            Value::Null
        );
        assert_eq!(
            session_row(&hub.store, "p-old")["end_reason"],
            "exit",
            "its reason is not overwritten"
        );

        // 죽은 세션도 부모가 되지 않습니다.
        ingest(
            &hub.store,
            &mac_b,
            &[other(9, "p-dead", "UserPromptSubmit", json!({}))],
        );
        heartbeat(&hub.store, &mac_b, at(T0 + MINUTE), Vec::new());
        heartbeat(&hub.store, &mac_b, at(T0 + MINUTE), Vec::new());
        assert_eq!(session_row(&hub.store, "p-dead")["display_state"], "dead");
        ingest(
            &hub.store,
            &mac_b,
            &[other(
                12,
                "p-after-dead",
                "SessionStart",
                json!({"source": "clear"}),
            )],
        );
        assert_eq!(
            session_row(&hub.store, "p-after-dead")["parent_session_id"],
            Value::Null
        );
        assert_eq!(
            session_row(&hub.store, "p-dead")["display_state"],
            "dead",
            "a dead session is not rewritten as ended"
        );

        // 다른 프로세스(pid 999)의 세션은 이 프로세스의 살아 있는 세션과 잇지
        // 않습니다. 자기 프로세스의 앞선 세션과만 잇습니다.
        ingest(
            &hub.store,
            &mac_b,
            &[
                with_process(
                    20,
                    "q-process",
                    "SessionStart",
                    json!({"source": "startup"}),
                    Some(999),
                    Some(T0),
                ),
                with_process(
                    21,
                    "q-new",
                    "SessionStart",
                    json!({"source": "clear"}),
                    Some(999),
                    Some(T0),
                ),
            ],
        );
        assert_eq!(
            session_row(&hub.store, "q-new")["parent_session_id"],
            "q-process"
        );
        assert_eq!(session_row(&hub.store, "q-process")["end_reason"], "clear");
        // (`old`는 앞의 빈 하트비트 두 번으로 이미 `dead`입니다.) 계보만 봅니다.
        assert_eq!(
            session_row(&hub.store, "old")["parent_session_id"],
            Value::Null,
            "not pulled into the other process"
        );
        assert_eq!(session_row(&hub.store, "old")["end_reason"], Value::Null);

        // 프로세스를 모르는(`claude_pid`가 null) 세션은 어디에도 잇지 않습니다.
        let blind = with_process(
            30,
            "blind",
            "SessionStart",
            json!({"source": "clear"}),
            None,
            None,
        );
        ingest(&hub.store, &mac_b, &[blind]);
        assert_eq!(
            session_row(&hub.store, "blind")["parent_session_id"],
            Value::Null
        );
        assert_eq!(
            session_row(&hub.store, "blind")["lineage_kind"],
            Value::Null
        );
    }

    #[test]
    fn a_resumed_session_comes_back_to_life() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        online(&hub.store, &mac_b);
        ingest(
            &hub.store,
            &mac_b,
            &[
                envelope(1, "s1", "SessionStart", json!({"source": "startup"})),
                envelope(2, "s1", "SessionEnd", json!({"reason": "exit"})),
            ],
        );
        assert_eq!(session_row(&hub.store, "s1")["display_state"], "ended");
        assert!(session_row(&hub.store, "s1")["ended_at"].is_string());

        // 같은 세션 id로 이어 갑니다(resume). 끝난 사실이 지워집니다.
        ingest(
            &hub.store,
            &mac_b,
            &[envelope(
                3,
                "s1",
                "SessionStart",
                json!({"source": "resume"}),
            )],
        );
        let row = session_row(&hub.store, "s1");
        assert_eq!(row["display_state"], "starting");
        assert_eq!(row["end_reason"], Value::Null);
        assert_eq!(row["ended_at"], Value::Null);
    }

    #[test]
    fn a_session_is_dead_after_exactly_two_missing_heartbeats() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        working_session(&hub.store, &mac_b, "s1", 1);
        let now = at(T0 + MINUTE);

        // 1회: 프로세스가 없습니다. 아직 죽지 않습니다.
        heartbeat(&hub.store, &mac_b, now, Vec::new());
        let row = session_row(&hub.store, "s1");
        assert_eq!(
            row["display_state"], "working",
            "one missing beat is not death"
        );
        assert_eq!(row["missing_beats"], 1);

        // 프로세스가 다시 보이면 0으로 돌아갑니다.
        heartbeat(&hub.store, &mac_b, now, vec![process(PID, at(T0))]);
        assert_eq!(session_row(&hub.store, "s1")["missing_beats"], 0);
        assert_eq!(session_row(&hub.store, "s1")["display_state"], "working");

        // 다시 1회. 여전히 죽지 않습니다.
        heartbeat(&hub.store, &mac_b, now, Vec::new());
        assert_eq!(
            session_row(&hub.store, "s1")["display_state"],
            "working",
            "the count restarted"
        );
        assert_eq!(session_row(&hub.store, "s1")["missing_beats"], 1);

        // 2회 연속: 죽었습니다.
        heartbeat(&hub.store, &mac_b, now, Vec::new());
        let row = session_row(&hub.store, "s1");
        assert_eq!(row["display_state"], "dead");
        assert_eq!(row["state"], "dead");
        assert_eq!(row["missing_beats"], 2);
        assert!(row["ended_at"].is_string());
        assert_eq!(
            row["state_since"],
            at(T0 + 2).to_string(),
            "dead since the last event, per mark_dead"
        );

        // 죽은 세션은 더 세지 않습니다.
        heartbeat(&hub.store, &mac_b, now, Vec::new());
        assert_eq!(session_row(&hub.store, "s1")["missing_beats"], 2);
    }

    #[test]
    fn only_the_same_process_counts_as_present() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        working_session(&hub.store, &mac_b, "s1", 1);
        let now = at(T0 + MINUTE);
        // pid는 같지만 시작 시각이 다릭니다(재사용된 pid). 없는 것으로 셉니다.
        heartbeat(&hub.store, &mac_b, now, vec![process(PID, at(T0 + 500))]);
        assert_eq!(
            session_row(&hub.store, "s1")["missing_beats"],
            1,
            "a reused pid is a different process"
        );
        // 시작 시각을 모르는 프로세스도 같은 프로세스라고 볼 수 없습니다.
        let mut unknown = process(PID, at(T0));
        unknown.proc_start = None;
        heartbeat(&hub.store, &mac_b, now, vec![unknown]);
        assert_eq!(session_row(&hub.store, "s1")["missing_beats"], 2);
        assert_eq!(session_row(&hub.store, "s1")["display_state"], "dead");
    }

    #[test]
    fn sessions_without_a_known_process_are_never_marked_dead() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        // hook이 프로세스를 못 찾아 `claude_pid`가 `null`인 봉투들입니다.
        let blind = [
            with_process(
                1,
                "blind",
                "SessionStart",
                json!({"source": "startup"}),
                None,
                None,
            ),
            with_process(2, "blind", "UserPromptSubmit", json!({}), None, None),
        ];
        ingest(&hub.store, &mac_b, &blind);
        let now = at(T0 + MINUTE);
        for _ in 0..5 {
            heartbeat(&hub.store, &mac_b, now, Vec::new());
        }
        assert_eq!(session_row(&hub.store, "blind")["display_state"], "working");
        assert_eq!(session_row(&hub.store, "blind")["missing_beats"], 0);
    }

    #[test]
    fn a_late_session_end_turns_dead_into_ended() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        working_session(&hub.store, &mac_b, "s1", 1);
        let now = at(T0 + MINUTE);
        heartbeat(&hub.store, &mac_b, now, Vec::new());
        heartbeat(&hub.store, &mac_b, now, Vec::new());
        assert_eq!(session_row(&hub.store, "s1")["display_state"], "dead");

        // 밀린 spool에서 SessionEnd가 늦게 도착했습니다.
        let mut late = envelope(3, "s1", "SessionEnd", json!({"reason": "exit"}));
        late.ts = at(T0 + 30);
        ingest(&hub.store, &mac_b, &[late]);
        let row = session_row(&hub.store, "s1");
        assert_eq!(
            row["display_state"], "ended",
            "a real SessionEnd corrects the death"
        );
        assert_eq!(row["state"], "ended");
        assert_eq!(row["end_reason"], "exit");
        assert_eq!(row["state_since"], at(T0 + 30).to_string());
    }

    #[test]
    fn an_offline_host_makes_live_sessions_unknown_not_dead() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        working_session(&hub.store, &mac_b, "s1", 1);
        ingest(
            &hub.store,
            &mac_b,
            &[
                envelope(3, "s2", "SessionStart", json!({"source": "startup"})),
                envelope(4, "s2", "SessionEnd", json!({"reason": "exit"})),
            ],
        );
        let beat = at(T0 + 20);
        heartbeat(&hub.store, &mac_b, beat, vec![process(PID, at(T0))]);
        assert_eq!(
            hub.store.hosts_json(beat).expect("hosts")[0]["status"],
            "online"
        );

        // 90초 동안 하트비트가 없어야 `offline`입니다. 기준은 마지막 하트비트입니다.
        assert_eq!(
            hub.store
                .mark_offline_hosts(beat, OFFLINE_AFTER)
                .expect("sweep"),
            0,
            "at the heartbeat itself"
        );
        assert_eq!(
            hub.store
                .mark_offline_hosts(at(T0 + 20 + 90), OFFLINE_AFTER)
                .expect("sweep"),
            0,
            "exactly 90 s is not yet over"
        );
        assert_eq!(
            hub.store
                .mark_offline_hosts(at(T0 + 20 + 91), OFFLINE_AFTER)
                .expect("sweep"),
            1,
            "91 s without a heartbeat is offline"
        );
        assert_eq!(
            hub.store
                .mark_offline_hosts(at(T0 + 20 + 200), OFFLINE_AFTER)
                .expect("sweep"),
            0,
            "once is enough"
        );

        let hosts = hub.store.hosts_json(at(T0 + 20 + 200)).expect("hosts");
        assert_eq!(hosts[0]["status"], "offline");
        assert_eq!(
            hosts[0]["live_sessions"], 1,
            "the ended session is not live"
        );

        // 살아 있던 세션은 `unknown`으로 보이고 `dead`가 되지 않습니다.
        let live = session_row(&hub.store, "s1");
        assert_eq!(live["display_state"], "unknown");
        assert_eq!(live["state"], "working", "the stored state is untouched");
        assert_eq!(live["missing_beats"], 0, "nothing was counted");
        assert_eq!(
            session_row(&hub.store, "s2")["display_state"],
            "ended",
            "ended stays ended"
        );

        // 하트비트가 돌아오면 다시 정상으로 보입니다.
        heartbeat(&hub.store, &mac_b, at(T0 + 200), vec![process(PID, at(T0))]);
        assert_eq!(session_row(&hub.store, "s1")["display_state"], "working");
        assert_eq!(
            hub.store.hosts_json(at(T0 + 200)).expect("hosts")[0]["status"],
            "online"
        );
    }

    #[test]
    fn idle_is_derived_when_reading() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        online(&hub.store, &mac_b);
        ingest(&hub.store, &mac_b, &[envelope(1, "s1", "Stop", json!({}))]);
        let read = |secs: i64| {
            hub.store.sessions_json(at(secs), true).expect("sessions")[0]["display_state"].clone()
        };
        assert_eq!(read(T0 + 1 + 29 * MINUTE), "waiting_input");
        assert_eq!(read(T0 + 1 + 30 * MINUTE), "idle", "30 minutes later");
        assert_eq!(read(T0 + 1 + 99 * MINUTE), "idle");
        assert!(
            stored_view(&hub.store, "s1").contains("\"waiting_input\""),
            "the stored state is untouched"
        );
    }

    #[test]
    fn the_list_follows_the_screen_order_and_hides_ended_sessions() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        let mut seq = 0;
        // 프로세스를 아는 세션은 `s-dead` 하나뿐입니다. 나머지는 하트비트로 죽지
        // 않도록 프로세스를 모르는 봉투로 만듭니다.
        let mut add = |session: &str, event: &str, data: Value, known: bool| {
            seq += 1;
            let pid = known.then_some(PID);
            let start = known.then_some(T0);
            ingest(
                &hub.store,
                &mac_b,
                &[with_process(seq, session, event, data, pid, start)],
            );
        };
        add("s-ended", "SessionEnd", json!({"reason": "exit"}), false);
        add(
            "s-starting",
            "SessionStart",
            json!({"source": "startup"}),
            false,
        );
        add("s-working", "UserPromptSubmit", json!({}), false);
        add(
            "s-approval",
            "PermissionRequest",
            json!({"tool_name": "Bash"}),
            false,
        );
        add(
            "s-errored",
            "StopFailure",
            json!({"error": "api_error"}),
            false,
        );
        add("s-waiting", "Stop", json!({}), false);
        add("s-dead", "UserPromptSubmit", json!({}), true);
        heartbeat(&hub.store, &mac_b, at(T0 + MINUTE), Vec::new());
        heartbeat(&hub.store, &mac_b, at(T0 + MINUTE), Vec::new());
        // 유휴: `Stop` 뒤 30분이 지났습니다. 일부러 옛 이벤트로 둡니다.
        let mut stale = with_process(100, "s-idle", "Stop", json!({}), None, None);
        stale.ts = at(T0 - 60 * MINUTE);
        ingest(&hub.store, &mac_b, &[stale]);

        let shown = listed_at(&hub.store, at(T0 + MINUTE), false);
        assert_eq!(
            shown
                .iter()
                .map(|(_, state)| state.as_str())
                .collect::<Vec<_>>(),
            [
                "needs_approval",
                "errored",
                "dead",
                "working",
                "waiting_input",
                "idle",
                "starting"
            ],
            "승인 대기 → 오류 → 죽음 → 작업 중 → 입력 대기 → 유휴 → 시작"
        );
        assert!(
            !shown.iter().any(|(id, _)| id == "s-ended"),
            "ended is hidden by default"
        );
        let all = listed_at(&hub.store, at(T0 + MINUTE), true);
        assert_eq!(
            all.last().map(|(id, _)| id.as_str()),
            Some("s-ended"),
            "ended sorts last"
        );
        assert_eq!(all.len(), 8);

        // 기기가 끊기면 살아 있는 세션은 `unknown`이고, 종료 직전에 정렬됩니다.
        // 마지막 하트비트는 T0 + 60입니다.
        assert_eq!(
            hub.store
                .mark_offline_hosts(at(T0 + 60 + 91), OFFLINE_AFTER)
                .expect("sweep"),
            1
        );
        let all = listed_at(&hub.store, at(T0 + MINUTE), true);
        assert_eq!(all[0].1, "dead", "a dead session does not become unknown");
        assert_eq!(all[1].1, "unknown");
        assert_eq!(all[6].1, "unknown");
        assert_eq!(all[7].1, "ended");
    }

    #[test]
    fn a_heartbeat_records_the_host_and_session_entrypoints() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        working_session(&hub.store, &mac_b, "s1", 1);
        let mut desktop = process(PID, at(T0));
        desktop.exe = "claude-desktop".to_owned();
        desktop.session_id = Some("s1".to_owned());
        desktop.entrypoint = Some("claude-desktop".to_owned());
        let beat = at(T0 + 20);
        heartbeat(&hub.store, &mac_b, beat, vec![desktop]);
        assert_eq!(
            session_row(&hub.store, "s1")["entrypoint"],
            "claude-desktop"
        );

        let hosts = hub.store.hosts_json(beat).expect("hosts");
        assert_eq!(hosts.len(), 1);
        let mac_b_row = &hosts[0];
        assert_eq!(mac_b_row["name"], "mac-b");
        assert_eq!(mac_b_row["status"], "online");
        assert_eq!(mac_b_row["presence"], "online");
        assert_eq!(mac_b_row["agent_version"], "0.1.0");
        assert_eq!(mac_b_row["os"], "macos");
        assert_eq!(mac_b_row["arch"], "aarch64");
        assert_eq!(
            mac_b_row["capabilities"],
            json!({"remote_actions": [], "tmux": false})
        );
        assert_eq!(mac_b_row["last_heartbeat_at"], beat.to_string());
        assert_eq!(mac_b_row["live_sessions"], 1);
    }

    #[test]
    fn hosts_json_preserves_full_agent_version_build_metadata() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        for version in ["0.1.0+abc1234", "0.1.0+abc1234-dirty", "0.1.0+unknown"] {
            hub.store
                .heartbeat(
                    &mac_b,
                    &Heartbeat {
                        v: ccwatch_core::wire::HEARTBEAT_VERSION,
                        host: mac_b.name.clone(),
                        ts: at(T0),
                        agent_version: version.to_owned(),
                        os: Some("macos".to_owned()),
                        arch: Some("aarch64".to_owned()),
                        capabilities: ccwatch_core::wire::Capabilities::default(),
                        processes: Vec::new(),
                    },
                    at(T0),
                )
                .expect("heartbeat");
            let hosts = hub.store.hosts_json(at(T0)).expect("hosts");
            assert_eq!(hosts[0]["agent_version"], version);
        }
    }

    #[test]
    fn hosts_are_independent() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        let mac_c = host(MAC_C);
        online(&hub.store, &mac_c);
        working_session(&hub.store, &mac_b, "on-mac-b", 1);
        // `mac-c`의 세션. 같은 `(pid, proc_start)`라도 다른 기기의 것입니다.
        let mut on_mac_c = [
            envelope(10, "on-mac-c", "SessionStart", json!({"source": "startup"})),
            envelope(11, "on-mac-c", "UserPromptSubmit", json!({})),
        ];
        for envelope in &mut on_mac_c {
            envelope.host = MAC_C.to_owned();
        }
        hub.store
            .ingest(
                &mac_c,
                &IngestBody {
                    host: MAC_C.to_owned(),
                    events: on_mac_c.to_vec(),
                },
                at(T0 + 10),
            )
            .expect("ingest");
        assert_eq!(session_row(&hub.store, "on-mac-c")["host"], "mac-c");

        // `mac-b`가 하트비트 없이 죽으면 `mac-b`의 세션만 `dead`입니다.
        heartbeat(&hub.store, &mac_b, at(T0 + 20), Vec::new());
        heartbeat(&hub.store, &mac_b, at(T0 + 20), Vec::new());
        assert_eq!(session_row(&hub.store, "on-mac-b")["display_state"], "dead");
        assert_eq!(
            session_row(&hub.store, "on-mac-c")["display_state"],
            "working"
        );
        assert_eq!(session_row(&hub.store, "on-mac-c")["missing_beats"], 0);

        let hosts = hub.store.hosts_json(at(T0 + 20)).expect("hosts");
        assert_eq!(hosts.len(), 2);
        assert_eq!(
            hosts.iter().map(|h| h["name"].clone()).collect::<Vec<_>>(),
            ["mac-b", "mac-c"],
            "sorted by name"
        );
        assert_eq!(
            hosts
                .iter()
                .map(|h| h["status"].clone())
                .collect::<Vec<_>>(),
            ["online", "online"]
        );
        assert_eq!(hosts[0]["live_sessions"], 0, "mac-b's only session is dead");
        assert_eq!(hosts[1]["live_sessions"], 1, "mac-c's session is alive");
    }

    #[test]
    fn retention_deletes_old_rows_and_clears_prompt_excerpts() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        online(&hub.store, &mac_b);
        working_session(&hub.store, &mac_b, "live", 1);
        ingest(
            &hub.store,
            &mac_b,
            &[
                envelope(3, "done", "SessionStart", json!({"source": "startup"})),
                envelope(
                    4,
                    "done",
                    "UserPromptSubmit",
                    json!({"prompt_excerpt": "옛 프롬프트"}),
                ),
                envelope(5, "done", "SessionEnd", json!({"reason": "exit"})),
            ],
        );
        let mut rx = hub.store.subscribe();
        // 허브가 이벤트를 받은 시각입니다. 보관 기간의 기준입니다.
        let received = T0 + 10_000;
        let thirty_days = Duration::days(30);
        let ninety_days = Duration::days(90);

        // 29일까지는 아무것도 지우지 않습니다.
        let report = hub
            .store
            .retain(at(received + 29 * DAY), thirty_days, ninety_days)
            .expect("retain");
        assert_eq!(report, Retention::default());
        assert!(
            drained(&mut rx).is_empty(),
            "nothing changed, nothing is published"
        );

        // 31일: 이벤트가 지워지고, 이벤트 없는 세션의 프롬프트 앞부분이 비워집니다.
        let report = hub
            .store
            .retain(at(received + 31 * DAY), thirty_days, ninety_days)
            .expect("retain");
        assert_eq!(report.events_deleted, 5);
        assert_eq!(
            report.sessions_deleted, 0,
            "ended 31 days ago: kept for 90 days"
        );
        assert_eq!(report.excerpts_cleared, 2);
        assert!(stored_events(&hub.store).is_empty());
        for session in ["live", "done"] {
            let row = session_row(&hub.store, session);
            assert_eq!(row["last_prompt_excerpt"], Value::Null, "{session}");
            assert!(
                !stored_view(&hub.store, session).contains("프롬프트"),
                "{session}"
            );
        }
        assert_eq!(
            session_row(&hub.store, "live")["display_state"],
            "working",
            "a live session is never deleted"
        );
        assert_eq!(session_row(&hub.store, "done")["display_state"], "ended");
        assert_eq!(drained(&mut rx).len(), 1, "a reset is published");

        // 90일까지는 끝난 세션을 남깁니다. 91일에 지웁니다. 살아 있는 세션은 남깁니다.
        let report = hub
            .store
            .retain(at(received + 90 * DAY), thirty_days, ninety_days)
            .expect("retain");
        assert_eq!(report.sessions_deleted, 0, "exactly 90 days is not over");
        let report = hub
            .store
            .retain(at(received + 91 * DAY), thirty_days, ninety_days)
            .expect("retain");
        assert_eq!(report.sessions_deleted, 1);
        assert_eq!(report.excerpts_cleared, 0, "not counted twice");
        let remaining: Vec<String> = all_rows(&hub.store)
            .iter()
            .map(|r| r["session_id"].as_str().expect("id").to_owned())
            .collect();
        assert_eq!(remaining, ["live"]);
    }

    #[test]
    fn every_change_is_published_on_the_sse_channel() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        let mut rx = hub.store.subscribe();

        working_session(&hub.store, &mac_b, "s1", 1);
        let messages = drained(&mut rx);
        // 세션이 하나 바뀌었고, 그 뒤에 흐름 보기의 항목(M7)이 저장한 차례로 둘 옵니다.
        // 항목의 시험은 `m7_tests`에 있습니다.
        assert_eq!(
            messages.iter().map(|m| m.0).collect::<Vec<_>>(),
            ["session", "activity", "activity"]
        );
        assert_eq!(
            serde_json::from_str::<Value>(&messages[0].1).expect("json"),
            session_row(&hub.store, "s1")
        );

        // 첫 하트비트: 기기가 `online`이 됩니다. 세션은 바뀐 것이 없습니다.
        heartbeat(&hub.store, &mac_b, at(T0 + 20), vec![process(PID, at(T0))]);
        let messages = drained(&mut rx);
        assert_eq!(messages.iter().map(|m| m.0).collect::<Vec<_>>(), ["host"]);
        assert_eq!(
            serde_json::from_str::<Value>(&messages[0].1).expect("json"),
            hub.store.hosts_json(at(T0 + 20)).expect("hosts")[0]
        );

        // 프로세스가 사라집니다: 세션 메시지만 나갑니다(기기 상태는 그대로).
        heartbeat(&hub.store, &mac_b, at(T0 + 50), Vec::new());
        let messages = drained(&mut rx);
        assert_eq!(
            messages.iter().map(|m| m.0).collect::<Vec<_>>(),
            ["session"]
        );
        heartbeat(&hub.store, &mac_b, at(T0 + 80), Vec::new());
        let messages = drained(&mut rx);
        assert_eq!(
            messages.iter().map(|m| m.0).collect::<Vec<_>>(),
            ["session"]
        );
        assert!(messages[0].1.contains("\"dead\""));
        assert_eq!(session_row(&hub.store, "s1")["display_state"], "dead");

        // 하트비트가 끊깁니다(마지막 하트비트는 T0 + 80). 죽은 세션은 `unknown`이
        // 되지 않으므로 기기 메시지만 나갑니다.
        hub.store
            .mark_offline_hosts(at(T0 + 80 + 91), OFFLINE_AFTER)
            .expect("sweep");
        let messages = drained(&mut rx);
        assert_eq!(messages.iter().map(|m| m.0).collect::<Vec<_>>(), ["host"]);
        assert!(messages[0].1.contains("\"offline\""));
        assert_eq!(session_row(&hub.store, "s1")["display_state"], "dead");
    }

    #[test]
    fn an_offline_sweep_publishes_the_hosts_live_sessions_as_unknown() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        working_session(&hub.store, &mac_b, "s1", 1);
        heartbeat(&hub.store, &mac_b, at(T0 + 20), vec![process(PID, at(T0))]);
        let mut rx = hub.store.subscribe();
        hub.store
            .mark_offline_hosts(at(T0 + 20 + 91), OFFLINE_AFTER)
            .expect("sweep");
        let messages = drained(&mut rx);
        assert_eq!(
            messages.iter().map(|m| m.0).collect::<Vec<_>>(),
            ["host", "session"]
        );
        let session = serde_json::from_str::<Value>(&messages[1].1).expect("json");
        assert_eq!(session["display_state"], "unknown");
    }

    #[test]
    fn a_failing_batch_stores_nothing() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        // 두 번째 봉투의 `seq`가 SQLite 정수 범위를 넘습니다.
        let mut overflow = envelope(1, "s1", "Stop", json!({}));
        overflow.seq = u64::MAX;
        let batch = [
            envelope(1, "s1", "SessionStart", json!({"source": "startup"})),
            overflow,
        ];
        let err = hub
            .store
            .ingest(&mac_b, &body(&batch), at(T0 + 10))
            .expect_err("rejected");
        assert!(matches!(err, HubError::SeqOutOfRange(u64::MAX)), "{err:?}");
        assert!(
            stored_events(&hub.store).is_empty(),
            "the whole batch is rolled back"
        );
        assert!(all_rows(&hub.store).is_empty());
    }

    #[test]
    fn state_survives_a_restart_and_keeps_folding() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("ccwatch").join("hub.db");
        let mac_b = host(MAC_B);
        let before = {
            let store = Store::open(&path, Duration::seconds(1_800)).expect("open");
            online(&store, &mac_b);
            working_session(&store, &mac_b, "s1", 1);
            stored_view(&store, "s1")
        };

        // 같은 파일로 다시 엽니다(허브 재시작).
        let store = Store::open(&path, Duration::seconds(1_800)).expect("reopen");
        assert_eq!(stored_view(&store, "s1"), before);
        assert_eq!(session_row(&store, "s1")["display_state"], "working");

        // 상태를 바꾸지 않는 이벤트를 접어도 `state_since`는 흔들리지 않습니다.
        ingest(
            &store,
            &mac_b,
            &[envelope(
                3,
                "s1",
                "PostToolUse",
                json!({"tool_name": "Read"}),
            )],
        );
        let row = session_row(&store, "s1");
        assert_eq!(
            row["state_since"],
            at(T0 + 2).to_string(),
            "a restored view is not a first event"
        );
        assert_eq!(row["last_tool"], "Read");
        ingest(
            &store,
            &mac_b,
            &[envelope(4, "s1", "SubagentStart", json!({}))],
        );
        assert_eq!(session_row(&store, "s1")["subagents_active"], 1);
        assert_ne!(
            stored_view(&store, "s1"),
            before,
            "new events do move it forward"
        );
    }

    #[test]
    fn an_empty_batch_is_accepted_and_publishes_nothing() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        let mut rx = hub.store.subscribe();
        let response = hub
            .store
            .ingest(&mac_b, &body(&[]), at(T0 + 10))
            .expect("ingest");
        assert_eq!(
            response,
            IngestResponse {
                inserted: 0,
                duplicates: 0
            }
        );
        assert!(drained(&mut rx).is_empty());
        assert_eq!(
            hub.store.hosts_json(at(T0 + 10)).expect("hosts").len(),
            1,
            "the host is now known (offline)"
        );
    }

    #[test]
    fn a_corrupt_stored_view_is_reported_not_guessed() {
        let hub = hub(1_800);
        let mac_b = host(MAC_B);
        working_session(&hub.store, &mac_b, "s1", 1);
        {
            let conn = hub.store.lock();
            conn.execute(
                "UPDATE sessions SET view_json = 'not json' WHERE session_id = 's1'",
                [],
            )
            .expect("corrupt");
        }
        let err = hub
            .store
            .sessions_json(at(T0), true)
            .expect_err("must fail loudly");
        let text = err.to_string();
        assert!(
            text.contains("s1") && text.contains("not readable"),
            "{text}"
        );
    }
}

/// M2 시험(대조 작업·확인함·세션 상세·알림 행)은 파일이 커져 따로 둡니다.
#[cfg(test)]
mod m2_tests;

/// M3 시험(원격 조작)도 따로 둡니다.
#[cfg(test)]
mod m3_tests;

/// M6 시험(상태 전이, 시점의 구조, 타임라인)도 따로 둡니다.
#[cfg(test)]
mod m6_tests;

/// M7 시험(활동 데이터, SSE `activity`)도 따로 둡니다.
#[cfg(test)]
mod m7_tests;

/// M9 1단계 시험(세션 사이 메시지 경로, 짝짓기·지연 보낸 쪽·보관·활동·SSE)도 따로 둡니다.
#[cfg(test)]
mod m9_tests;

/// M9 2단계 시험(하위 실행의 부모 연결, `kind`·`children`, 임시 실행 알림 가림)도 따로
/// 둡니다.
#[cfg(test)]
mod m9_2_tests;

/// M11 1단계 시험(아키텍처·그룹·버전 비교·`presence`·`sessions_24h`·`first_seen_at`·필터)도
/// 따로 둡니다.
#[cfg(test)]
mod m11_tests;

/// 유령 세션 시험(판정·숨김·읽기 걸러냄, 2026-12-14 설계 §1)도 따로 둡니다.
#[cfg(test)]
mod ghost_tests;
