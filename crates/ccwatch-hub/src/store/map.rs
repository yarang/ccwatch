//! 시점의 구조와 타임라인을 읽는 저장소 메서드 (docs/tasks/m6.md §1.3–§1.4).
//!
//! 여기서는 DB에서 행을 읽어 [`crate::map`]의 순수 함수에 넘기기만 합니다. 상태를
//! 정하는 규칙은 모두 그쪽에 있습니다.
//!
//! - [`Store::map_snapshot`]: `at`이 없거나 지금이면 목록의 행에서(지금의 구조),
//!   과거이면 각 세션·기기의 `at` 또는 그 전의 마지막 전이에서 만듭니다. 작업 중인
//!   세션의 도구는 `at`까지 마지막으로 부른 도구입니다.
//! - [`Store::timeline`]: `to` 또는 그 전에 전이가 있는 세션들의 전이·도구 호출과
//!   그 기기들의 접속·끊김을 읽습니다. 줄의 제목이 될 마지막 프롬프트와 대화의
//!   흐름(메시지)도 함께 읽습니다("M6 후속"). 어느 이벤트가 어느 글의 메시지인지는
//!   흐름 보기의 항목(`activity`)과 한 곳에서 정합니다.
//!
//! 활동 데이터(M7, [`super::activity`])도 여기의 문과 행 읽기(`SESSION_ENTRY`·
//! `SESSION_CHANGES`·`earliest`)를 그대로 씁니다.
//!
//! 전이는 기록한 차례(`id`)로 읽습니다. 시각순으로 읽으면 늦게 온 이벤트로 거슬러
//! 간 전이가 실제 상태의 흐름을 뒤섞습니다([`crate::map`] 참고).
//!
//! 색인은 세 읽기 경로에 맞춰 있습니다. 한 세션의 전이는 `transitions_session`,
//! 한 기기의 접속·끊김은 `transitions_host`로 찾습니다. 도구 호출과 메시지는 세션의
//! 이벤트 색인(`events_session_seq`)으로 그 세션의 이벤트를 훑어 찾습니다. 기간이
//! 7일을 넘지 않고 줄이 기껏해야 수십 개라 훑을 양은 작습니다.

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::state::SessionState;
use rusqlite::Connection;
use rusqlite::Row;
use rusqlite::params;
use serde_json::Value;

use crate::activity::item_body;
use crate::activity::text_field;
use crate::error::HubError;
use crate::map::LINK_WINDOW;
use crate::map::MapError;
use crate::map::Message;
use crate::map::Snapshot;
use crate::map::Timeline;
use crate::map::snapshot::PastHost;
use crate::map::snapshot::PastSession;
use crate::map::snapshot::live_with_links;
use crate::map::snapshot::past_with_links;
use crate::map::timeline::HostChange;
use crate::map::timeline::SessionChange;
use crate::map::timeline::SessionHistory;
use crate::map::timeline::TimelineInput;
use crate::map::timeline::ToolUse;
use crate::map::timeline::timeline;

use super::HostFilter;
use super::SessionKind;
use super::Store;
use super::column;
use super::hosts_rows;
use super::required_timestamp;
use super::sessions_rows;

/// 남아 있는 전이 가운데 가장 이른 시각(기록 시작)입니다. 시각 열은 길이가 고정이라
/// 글자순 최솟값이 시각순 최솟값입니다.
const EARLIEST: &str = "SELECT MIN(at) FROM transitions";

/// `at` 또는 그 전의 마지막 전이를 가진 세션입니다. 이름·프로젝트·기기·종류·부모는
/// 현재 세션 행에서 옵니다(이름 변경 이력은 두지 않습니다).
const PAST_SESSIONS: &str = "SELECT s.session_id, s.host_id, h.name, s.project, s.cwd, s.name,
       t.state, t.at, t.tool, s.entrypoint, s.lineage_kind, s.parent_session_id
    FROM sessions s
    JOIN hosts h ON h.host_id = s.host_id
    JOIN transitions t ON t.id = (
        SELECT u.id FROM transitions u
        WHERE u.session_id = s.session_id AND u.at <= ?1
        ORDER BY u.id DESC LIMIT 1)
    ORDER BY s.session_id";

/// `at` 또는 그 전에 접속 상태가 바뀐 적이 있는 기기입니다.
const PAST_HOSTS: &str = "SELECT h.host_id, h.name, t.state
    FROM hosts h
    JOIN transitions t ON t.id = (
        SELECT u.id FROM transitions u
        WHERE u.kind = 'host' AND u.host_id = h.host_id AND u.at <= ?1
        ORDER BY u.id DESC LIMIT 1)
    ORDER BY h.name, h.host_id";

/// 타임라인의 후보 세션입니다. `to` 또는 그 전에 전이가 하나라도 있는 세션
/// 가운데 기기·프로젝트가 걸러낸 것입니다. 창 안에 `ended`가 아닌 구간이 있는지는
/// 순수 함수가 정하므로 여기서는 걸러내지 않습니다. 마지막 프롬프트는 줄의 제목이
/// 될 수 있는 글입니다(`sessions.name`이 없을 때). `?4`가 거짓이면 숨긴 유령 세션을
/// 뺍니다(2026-12-14 설계 §1).
const CANDIDATES: &str = "SELECT s.session_id, s.host_id, h.name, s.project, s.name,
       s.last_prompt_excerpt, s.entrypoint, s.lineage_kind, s.parent_session_id
    FROM sessions s
    JOIN hosts h ON h.host_id = s.host_id
    WHERE EXISTS (SELECT 1 FROM transitions t
                  WHERE t.session_id = s.session_id AND t.at <= ?1)
      AND (?2 IS NULL OR h.name = ?2)
      AND (?3 IS NULL OR s.project = ?3)
      AND (?4 OR s.session_id NOT IN (SELECT session_id FROM session_hides))
    ORDER BY s.session_id";

/// 창 시작 때의 상태를 정하는 전이입니다. `from` 또는 그 전의 마지막 행(기록한
/// 차례로)이며, 창 안에 다른 전이가 없는 세션의 구간이 여기서 시작합니다.
pub(super) const SESSION_ENTRY: &str = "SELECT at, state FROM transitions
    WHERE session_id = ?1 AND at <= ?2
    ORDER BY id DESC LIMIT 1";

/// 창 안의 한 세션의 전이들입니다(`from` 초과, `to` 이하). 기록한 차례로.
pub(super) const SESSION_CHANGES: &str = "SELECT at, state FROM transitions
    WHERE session_id = ?1 AND at > ?2 AND at <= ?3
    ORDER BY id";

/// 창 안의 한 세션의 도구 호출입니다(`PreToolUse`). 시각은 전이와 같은 봉투의
/// `ts`로 맞춥니다.
const TOOL_CALLS: &str = "SELECT ts, data_json FROM events
    WHERE session_id = ?1 AND event = 'PreToolUse' AND ts > ?2 AND ts <= ?3
    ORDER BY ts, seq";

/// 창 안의 한 세션의 메시지입니다(`UserPromptSubmit`·`Stop`·`Notification`). 창과
/// 차례는 도구 호출과 같습니다(`from` 초과, `to` 이하, `ts` 다음 `seq`).
/// 다른 세션에서 받은 메시지는 `session_links`와 짝지어 본문 대신 보낸 세션 제목을 씁니다.
const MESSAGES: &str = "SELECT e.ts, e.event, e.data_json,
           l.id, l.sender_session, l.sender_label, l.matched_by,
           ss.name, ss.project
    FROM events e
    LEFT JOIN session_links l
      ON l.receiver_host_id = e.host_id AND l.receiver_event_seq = e.seq
    LEFT JOIN sessions ss
      ON ss.session_id = l.sender_session
    WHERE e.session_id = ?1
      AND e.event IN ('UserPromptSubmit', 'Stop', 'Notification')
      AND e.ts > ?2 AND e.ts <= ?3
    ORDER BY e.ts, e.seq";

/// 시점 `at` 또는 그 전에 한 세션이 마지막으로 부른 도구의 후보들입니다. 새 것부터
/// 차례로 읽고 `tool_name`이 있는 첫 행이 그 도구입니다.
const LAST_TOOL_CALLS: &str = "SELECT ts, data_json FROM events
    WHERE session_id = ?1 AND event = 'PreToolUse' AND ts <= ?2
    ORDER BY ts DESC, seq DESC";

/// 한 기기의 접속·끊김입니다(`to`까지). 기록한 차례로.
const HOST_CHANGES: &str = "SELECT host_id, at, state FROM transitions
    WHERE kind = 'host' AND host_id = ?1 AND at <= ?2
    ORDER BY id";

/// `kind = 'host'` 행의 상태 이름입니다.
const ONLINE: &str = "online";

impl Store {
    /// 시점의 구조입니다(`GET /api/v1/map`). `GET /api/v1/sessions`·`/hosts`와 같은
    /// 잠금 안에서 읽습니다.
    ///
    /// `at`이 없거나 지금이면(앞으로의 시각도 그렇습니다) 지금의 구조이고, 목록의
    /// 행과 같은 값을 씁니다. 과거이면 세션·기기마다 `at` 또는 그 전의 마지막
    /// 전이로 만듭니다. `idle`·`unknown`은 [`crate::map`]에서
    /// `DisplayState::derive`로 정합니다.
    ///
    /// 어느 세션을 넣을지도 두 모드가 같습니다([`crate::map`]의 한 함수가 정합니다).
    /// `all`이 아니면 `ended`는 빼고 `dead`는 기준 시각으로부터
    /// [`crate::map::DEAD_WINDOW`] 안에 죽은 것만 넣습니다. 목록(`/api/v1/sessions`)은
    /// 이 규칙을 따르지 않고 죽은 세션을 오래된 것까지 모두 보입니다.
    ///
    /// 바깥 [`Result`]는 DB를 읽지 못한 것이고(허브 오류), 안쪽은 요청이
    /// 받아들여지지 않은 것입니다. `at`이 기록 시작보다 이르면
    /// [`MapError::BeforeRecordedHistory`](400)입니다.
    pub fn map_snapshot(
        &self,
        now: Timestamp,
        at: Option<Timestamp>,
        all: bool,
    ) -> Result<Result<Snapshot, MapError>, HubError> {
        self.map_snapshot_with(now, at, all, false)
    }

    /// 시점의 구조입니다(`headless_all`이 참이면 임시 실행을 접지 않고 모두 카드로 둡니다).
    pub fn map_snapshot_with(
        &self,
        now: Timestamp,
        at: Option<Timestamp>,
        all: bool,
        headless_all: bool,
    ) -> Result<Result<Snapshot, MapError>, HubError> {
        self.map_snapshot_with_links(now, at, all, headless_all, true)
    }

    /// 시점의 구조입니다(`include_links`가 참이면 기준 시각 전 24시간의 메시지 경로를 붙입니다).
    pub fn map_snapshot_with_links(
        &self,
        now: Timestamp,
        at: Option<Timestamp>,
        all: bool,
        headless_all: bool,
        include_links: bool,
    ) -> Result<Result<Snapshot, MapError>, HubError> {
        let conn = self.lock();
        let recorded_since = earliest(&conn)?;
        // `at`이 없거나 지금이면 지금의 구조입니다.
        let Some(at) = at.filter(|at| *at < now) else {
            // 목록은 죽은 세션을 오래된 것까지 모두 보입니다. 구조에 무엇을 넣을지는
            // 지금·과거 두 모드가 같은 함수로 정하는 일이므로(`map::snapshot`),
            // 끝난 세션까지 모든 행을 읽어 모델에 맡깁니다.
            let sessions = sessions_rows(
                &conn,
                now,
                true,
                None,
                self.idle_after,
                &self.usage_providers,
                false,
            )?;
            let hosts = hosts_rows(
                &conn,
                now,
                self.configured_hosts.as_ref(),
                &self.hub_version,
                &HostFilter::default(),
            )?;
            let links = read_map_links(&conn, now, include_links)?;
            return Ok(Ok(live_with_links(
                &sessions,
                &hosts,
                now,
                recorded_since,
                all,
                headless_all,
                &links,
            )));
        };
        if recorded_since.is_some_and(|since| at < since) {
            return Ok(Err(MapError::BeforeRecordedHistory));
        }
        let sessions: Vec<PastSession> = {
            let mut stmt = conn.prepare_cached(PAST_SESSIONS)?;
            let rows = stmt.query_map([column(at)], past_session_from_row)?;
            rows.collect::<Result<Vec<_>, rusqlite::Error>>()?
        };
        let mut sessions = sessions;
        // 작업 중인 세션의 도구는 그 상태로 **바뀐 순간**의 것이 아니라 `at`까지
        // 마지막으로 부른 도구입니다. 작업 중인 채로 도구가 바뀌는 일은 상태를
        // 바꾸지 않아 전이 행에 없으므로 이벤트에서 읽습니다. 어떤 상태에 도구를
        // 보일지는 모델(`map::snapshot::past_tool`)이 정하고, 여기서는 `working`인
        // 세션만 읽습니다(그 밖의 상태는 모델이 보지 않습니다).
        for session in sessions
            .iter_mut()
            .filter(|session| session.state == SessionState::Working)
        {
            session.called = last_tool_call(&conn, &session.session_id, at)?;
        }
        let hosts: Vec<PastHost> = {
            let mut stmt = conn.prepare_cached(PAST_HOSTS)?;
            let rows = stmt.query_map([column(at)], past_host_from_row)?;
            rows.collect::<Result<Vec<_>, rusqlite::Error>>()?
        };
        let links = read_map_links(&conn, at, include_links)?;
        Ok(Ok(past_with_links(
            at,
            now,
            recorded_since,
            all,
            headless_all,
            self.idle_after,
            hosts,
            sessions,
            &links,
        )))
    }

    /// 기간의 상태 구간입니다(`GET /api/v1/timeline`).
    ///
    /// `host`·`project`는 그 이름과 글자까지 같은 줄만 남깁니다(없으면 모두).
    /// `all`이 아니면 창이 시작하기 전에 이미 죽어 있던 세션의 줄은 뺍니다(모델의
    /// 포함 규칙, [`crate::map::timeline`] 참고). 기간의 검사(7일 상한, `from`이 `to`보다
    /// 늦지 않음)는 [`crate::map::check_range`]가 하며 여기서는 하지 않습니다. 거꾸로
    /// 주어지면 빈 타임라인입니다.
    ///
    /// 줄마다 제목의 재료(이름·마지막 프롬프트)와 창 안의 메시지도 읽습니다. 어느
    /// 것이 제목이 되는지, 메시지를 몇 개까지 실을지는 모델이 정합니다.
    pub fn timeline(
        &self,
        now: Timestamp,
        from: Timestamp,
        to: Timestamp,
        host: Option<&str>,
        project: Option<&str>,
        all: bool,
    ) -> Result<Timeline, HubError> {
        self.timeline_with(now, from, to, host, project, all, false, false)
    }

    /// 기간의 상태 구간입니다(`headless_all`이 참이면 임시 실행을 접지 않고 세션마다 한 줄로 둡니다).
    /// `show_ghosts`가 참이면 숨긴 유령 세션도 줄로 돌려줍니다(2026-12-14 설계 §1).
    #[allow(clippy::too_many_arguments)]
    pub fn timeline_with(
        &self,
        now: Timestamp,
        from: Timestamp,
        to: Timestamp,
        host: Option<&str>,
        project: Option<&str>,
        all: bool,
        headless_all: bool,
        show_ghosts: bool,
    ) -> Result<Timeline, HubError> {
        let conn = self.lock();
        let recorded_since = earliest(&conn)?;
        let candidates: Vec<Candidate> = {
            let mut stmt = conn.prepare_cached(CANDIDATES)?;
            let rows = stmt.query_map(
                params![column(to), host, project, show_ghosts],
                candidate_from_row,
            )?;
            rows.collect::<Result<Vec<_>, rusqlite::Error>>()?
        };
        // 보여 주는 유령 줄에 표시를 다는 데 쓰는 숨김 사유입니다.
        let hidden = super::ghost::hidden_map(&conn)?;
        // 문을 한 번만 준비해 후보마다 다시 씁니다.
        let mut entries = conn.prepare_cached(SESSION_ENTRY)?;
        let mut changes = conn.prepare_cached(SESSION_CHANGES)?;
        let mut calls = conn.prepare_cached(TOOL_CALLS)?;
        let mut messages = conn.prepare_cached(MESSAGES)?;
        let mut sessions: Vec<SessionHistory> = Vec::with_capacity(candidates.len());
        let mut host_ids: Vec<i64> = Vec::new();
        for Candidate {
            session_id,
            host_id,
            host,
            project,
            name,
            last_prompt,
            kind,
            parent_session_id,
        } in candidates
        {
            let ghost = show_ghosts && hidden.contains_key(&session_id);
            if !host_ids.contains(&host_id) {
                host_ids.push(host_id);
            }
            let mut transitions: Vec<SessionChange> = collect(
                &mut entries,
                params![session_id, column(from)],
                change_from_row,
            )?;
            transitions.extend(collect(
                &mut changes,
                params![session_id, column(from), column(to)],
                change_from_row,
            )?);
            let tools: Vec<ToolUse> = collect_opt(
                &mut calls,
                params![session_id, column(from), column(to)],
                tool_use_from_row,
            )?;
            let notes: Vec<Message> = collect_opt(
                &mut messages,
                params![session_id, column(from), column(to)],
                message_from_row,
            )?;
            sessions.push(SessionHistory {
                ghost,
                session_id,
                host_id,
                host,
                project,
                name,
                last_prompt,
                kind,
                parent_session_id,
                transitions,
                tools,
                messages: notes,
            });
        }
        let mut hosts = Vec::new();
        {
            let mut stmt = conn.prepare_cached(HOST_CHANGES)?;
            for host_id in host_ids {
                hosts.extend(collect(
                    &mut stmt,
                    params![host_id, column(to)],
                    host_change_from_row,
                )?);
            }
        }
        Ok(timeline(TimelineInput {
            from,
            to,
            now,
            recorded_since,
            all,
            headless_all,
            idle_after: self.idle_after,
            host: host.map(str::to_owned),
            project: project.map(str::to_owned),
            sessions,
            hosts,
        }))
    }
}

/// 구조 맵의 엣지 계산에 쓸 링크를 읽습니다(`include_links`가 거짓이면 빈 목록).
fn read_map_links(
    conn: &Connection,
    at: Timestamp,
    include_links: bool,
) -> Result<Vec<crate::map::MapLink>, HubError> {
    if !include_links {
        return Ok(Vec::new());
    }
    let Some(from) = at.checked_sub(LINK_WINDOW) else {
        return Ok(Vec::new());
    };
    super::links::map_links(conn, from, at)
}

/// 타임라인의 후보 세션 한 개입니다. 현재 세션 행에서 온 것입니다.
struct Candidate {
    session_id: String,
    host_id: i64,
    host: String,
    project: Option<String>,
    name: Option<String>,
    /// 마지막 프롬프트의 앞부분(`last_prompt_excerpt`)입니다. 이미 가림 처리된 글입니다.
    last_prompt: Option<String>,
    kind: SessionKind,
    parent_session_id: Option<String>,
}

/// [`CANDIDATES`]의 한 행입니다.
fn candidate_from_row(row: &Row<'_>) -> rusqlite::Result<Candidate> {
    let entrypoint: Option<String> = row.get(6)?;
    let lineage_kind: Option<String> = row.get(7)?;
    Ok(Candidate {
        session_id: row.get(0)?,
        host_id: row.get(1)?,
        host: row.get(2)?,
        project: row.get(3)?,
        name: row.get(4)?,
        last_prompt: row.get(5)?,
        kind: SessionKind::of(entrypoint.as_deref(), lineage_kind.as_deref()),
        parent_session_id: row.get(8)?,
    })
}

/// 남아 있는 전이 가운데 가장 이른 시각입니다(기록 시작). 없으면 `None`입니다.
pub(super) fn earliest(conn: &Connection) -> Result<Option<Timestamp>, HubError> {
    let text: Option<String> = conn.query_row(EARLIEST, [], |row| row.get(0))?;
    text.map(|text| Timestamp::parse(&text))
        .transpose()
        .map_err(|source| HubError::StoredTransition {
            column: "at",
            reason: source.to_string(),
        })
}

/// 준비한 문을 실행해 행을 모읍니다.
pub(super) fn collect<T, P: rusqlite::Params>(
    stmt: &mut rusqlite::Statement<'_>,
    params: P,
    from_row: fn(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, HubError> {
    let rows = stmt.query_map(params, from_row)?;
    Ok(rows.collect::<Result<Vec<_>, rusqlite::Error>>()?)
}

/// [`collect`]와 같되 `None`을 돌려준 행은 빼고 모읍니다.
fn collect_opt<T, P: rusqlite::Params>(
    stmt: &mut rusqlite::Statement<'_>,
    params: P,
    from_row: fn(&Row<'_>) -> rusqlite::Result<Option<T>>,
) -> Result<Vec<T>, HubError> {
    let rows = stmt.query_map(params, from_row)?;
    let mut out = Vec::new();
    for row in rows {
        if let Some(value) = row? {
            out.push(value);
        }
    }
    Ok(out)
}

/// [`PAST_SESSIONS`]의 한 행입니다.
fn past_session_from_row(row: &Row<'_>) -> rusqlite::Result<PastSession> {
    let state: String = row.get(6)?;
    let entrypoint: Option<String> = row.get(9)?;
    let lineage_kind: Option<String> = row.get(10)?;
    Ok(PastSession {
        session_id: row.get(0)?,
        host_id: row.get(1)?,
        host: row.get(2)?,
        project: row.get(3)?,
        // 아주 오래된 행은 `cwd`가 비어 있을 수 있습니다.
        cwd: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
        name: row.get(5)?,
        kind: SessionKind::of(entrypoint.as_deref(), lineage_kind.as_deref()),
        parent_session_id: row.get(11)?,
        state: session_state(&state).ok_or_else(|| unreadable(6, &state))?,
        since: required_timestamp(row, 7)?,
        tool: row.get(8)?,
        called: None,
    })
}

/// `at` 또는 그 전에 세션이 마지막으로 부른 도구입니다(`PreToolUse`의 `tool_name`).
///
/// 시각은 전이와 같은 봉투의 `ts`이고 같은 시각이면 늦게 온 행(`seq`)이 뒤입니다.
/// `tool_name`이 없는 행은 도구 호출이 아니라 보지 않고([`tool_use_from_row`]) 그
/// 앞의 행을 봅니다. 없으면 `None`입니다(모델이 전이 행의 도구로 돌아갑니다).
fn last_tool_call(
    conn: &Connection,
    session_id: &str,
    at: Timestamp,
) -> Result<Option<String>, HubError> {
    let mut stmt = conn.prepare_cached(LAST_TOOL_CALLS)?;
    let rows = stmt.query_map(params![session_id, column(at)], tool_use_from_row)?;
    for row in rows {
        if let Some(call) = row? {
            return Ok(Some(call.tool));
        }
    }
    Ok(None)
}

/// [`PAST_HOSTS`]의 한 행입니다.
fn past_host_from_row(row: &Row<'_>) -> rusqlite::Result<PastHost> {
    let state: String = row.get(2)?;
    Ok(PastHost {
        host_id: row.get(0)?,
        host: row.get(1)?,
        online: state == ONLINE,
    })
}

/// 세션 전이의 한 행입니다(`at`, `state`).
pub(super) fn change_from_row(row: &Row<'_>) -> rusqlite::Result<SessionChange> {
    let state: String = row.get(1)?;
    Ok(SessionChange {
        at: required_timestamp(row, 0)?,
        state: session_state(&state).ok_or_else(|| unreadable(1, &state))?,
    })
}

/// 기기 전이의 한 행입니다(`host_id`, `at`, `state`).
pub(super) fn host_change_from_row(row: &Row<'_>) -> rusqlite::Result<HostChange> {
    let state: String = row.get(2)?;
    Ok(HostChange {
        host_id: row.get(0)?,
        at: required_timestamp(row, 1)?,
        online: state == ONLINE,
    })
}

/// 도구 호출의 한 행입니다(`ts`, `data_json`). `tool_name`이 글자가 아니거나 빈
/// 행은 도구 호출이 아니라 보지 않습니다.
fn tool_use_from_row(row: &Row<'_>) -> rusqlite::Result<Option<ToolUse>> {
    let parsed = json_column(row, 1);
    let tool = text_field(parsed.as_ref().and_then(Value::as_object), "tool_name");
    // 시각이 읽을 수 없는 행은 오류로 알립니다. 도구 이름이 없는 행만 건너뜁니다.
    let at = required_timestamp(row, 0)?;
    Ok(tool.map(|tool| ToolUse { at, tool }))
}

/// 메시지의 한 행입니다(`ts`, `event`, `data_json`).
///
/// 종류와 글은 흐름 보기의 항목과 같은 함수([`item_body`])가 정합니다. 대화의 흐름
/// 세 종류(`UserPromptSubmit`·`Stop`·`Notification`)만 줄의 메시지입니다.
///
/// 글은 이미 가림 처리되어 저장된 것입니다. 사용자 메시지는 `prompt_excerpt`
/// (수집이 꺼져 있거나 하네스가 넣은 메시지면 없음), 알림은 `title`·`message`이고
/// 응답 완료에는 없습니다. 글이 글자가 아니거나 비어 있으면 없는 것입니다.
/// `data_json`을 읽지 못한 행은 글만 없는 메시지가 됩니다(시각과 종류만으로도
/// 표시할 수 있습니다). 시각이 읽을 수 없는 행은 오류로 알립니다.
fn message_from_row(row: &Row<'_>) -> rusqlite::Result<Option<Message>> {
    let at = required_timestamp(row, 0)?;
    let link_id: Option<i64> = row.get(3)?;
    if link_id.is_some() {
        let sender_session: Option<String> = row.get(4)?;
        let sender_label: Option<String> = row.get(5)?;
        let matched_by: Option<String> = row.get(6)?;
        let ss_name: Option<String> = row.get(7)?;
        let ss_project: Option<String> = row.get(8)?;
        let text = if matched_by.as_deref() == Some("none") {
            None
        } else if let Some(sid) = sender_session.as_deref() {
            Some(crate::links::session_display_name(
                sid,
                ss_name.as_deref(),
                ss_project.as_deref(),
            ))
        } else {
            sender_label.filter(|label| !label.trim().is_empty())
        };
        return Ok(Some(Message {
            at,
            kind: crate::map::timeline::MessageKind::SessionMessage,
            text,
        }));
    }
    let event: String = row.get(1)?;
    let parsed = json_column(row, 2);
    Ok(
        item_body(&event, parsed.as_ref().and_then(Value::as_object))
            .and_then(|body| Message::from_body(at, body)),
    )
}

/// 행의 `data_json` 열입니다. 글이 JSON이 아니면 `None`입니다.
///
/// 이벤트의 `data`는 본문 필드를 고른 작은 값입니다. 못 읽은 행은 글이 없는 것으로
/// 두되 이벤트 자체(시각·종류)는 살립니다. 시각이 읽을 수 없는 행만 오류입니다.
pub(super) fn json_column(row: &Row<'_>, index: usize) -> Option<Value> {
    let data: String = row.get(index).ok()?;
    serde_json::from_str(&data).ok()
}

/// 저장된 상태 이름을 되읽습니다. `idle`은 적히지 않는 상태라 받지 않습니다.
fn session_state(name: &str) -> Option<SessionState> {
    match name {
        "starting" => Some(SessionState::Starting),
        "working" => Some(SessionState::Working),
        "needs_approval" => Some(SessionState::NeedsApproval),
        "waiting_input" => Some(SessionState::WaitingInput),
        "errored" => Some(SessionState::Errored),
        "ended" => Some(SessionState::Ended),
        "dead" => Some(SessionState::Dead),
        _ => None,
    }
}

/// 열 하나가 어긋났을 때의 오류입니다. 어긋난 값은 상태 이름이라 비밀이 아닙니다.
/// 어느 행인지는 알 수 없으니 값만 적습니다.
fn unreadable(index: usize, value: &str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        index,
        rusqlite::types::Type::Text,
        Box::new(HubError::StoredTransition {
            column: "state",
            reason: format!("unknown state {value:?}"),
        }),
    )
}
