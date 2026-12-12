//! 원격 조작 (docs/tasks/m3.md §1–§4, 설계 §8).
//!
//! - [`Store::request_action`]: 운영자의 요청을 검사하고 `actions` 행을 만듭니다.
//! - [`Store::next_action`]: 기기에 가장 오래된 `pending` 조작을 건네고 `delivered`로
//!   적습니다.
//! - [`Store::report_action`]: 기기가 보고한 결과를 적습니다.
//! - [`Store::expire_actions`]: 만료된 `pending`와 보고가 없는 `delivered`를 끝냅니다.
//! - [`Store::session_actions`]: 한 세션의 최근 조작입니다(화면의 이력).
//! - [`Store::attach_session`]: 가장 최근에 성공한 resume이 연 tmux 세션입니다.
//!
//! # nonce는 한 번만 나갑니다
//!
//! nonce는 [`Store::next_action`]이 기기에 건넬 때 **한 번**만 JSON으로 나갑니다.
//! 그 밖의 어느 응답·SSE 메시지·로그에도 없습니다. [`OperatorAction`]에는 필드가
//! 아예 없어 실수로라도 실릴 수 없습니다. 이 파일의 로그에는 `action_id`만 넣습니다.
//!
//! # 요청 시점의 값을 고정합니다
//!
//! 기기가 kill에서 검사하는 `pid`·`proc_start`는 **요청을 받은 때**의 세션 행에서
//! 베껴 적은 값입니다. 그 뒤에 세션 행이 바뀌어도(다른 프로세스가 세션을 이어
//! 갔어도) 기기는 바뀐 값을 따르지 않습니다. 운영자가 "이 프로세스"라고 누른
//! 프로세스만 끝납니다.
//!
//! # 끝 상태와 알림
//!
//! `rejected`·`failed`·`expired`로 끝한 조작은 같은 트랜잭션 안에서 `action_failed`
//! 알림 행을 넣습니다(설계 §7.3 "원격 조작이 실패했을 때"). `succeeded`는 알리지
//! 않습니다. 에피소드 키는 `action_failed:<action_id>:<끝난 시각>`이라 조작마다
//! 한 번입니다.

use std::collections::HashMap;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::filter::truncate_chars;
use ccwatch_core::state::SessionState;
use ccwatch_core::wire::ACTION_REPORT_GRACE_SECS;
use ccwatch_core::wire::ACTION_TTL_SECS;
use ccwatch_core::wire::ActionKind;
use ccwatch_core::wire::ActionOutcome;
use ccwatch_core::wire::ActionRequest;
use ccwatch_core::wire::ActionResult;
use ccwatch_core::wire::ActionStatus;
use ccwatch_core::wire::AgentAction;
use ccwatch_core::wire::MAX_ACTION_DETAIL_CHARS;
use ccwatch_core::wire::NONCE_BYTES;
use ccwatch_core::wire::OperatorAction;
use ccwatch_core::wire::SESSION_ACTIONS_LIMIT;
use ccwatch_core::wire::is_tmux_session_name;
use ccwatch_core::wire::lower_hex;
use ccwatch_core::wire::uuid_v4_from;
use rusqlite::Connection;
use rusqlite::OptionalExtension;
use rusqlite::Row;
use rusqlite::TransactionBehavior;
use rusqlite::params;
use serde_json::Value;
use serde_json::json;
use time::Duration;

use crate::config::HostEntry;
use crate::error::HubError;
use crate::notify::AlertKind;
use crate::sse::SseMessage;
use crate::store::Store;
use crate::store::alerts::NewAlert;
use crate::store::column;
use crate::store::ensure_host;
use crate::store::format_proc_start_seconds_option;
use crate::store::load_host;
use crate::store::load_session;

/// 원격 조작 이력의 보관 기간입니다(설계 §5.3: 1년, 감사 기록).
pub const ACTIONS_KEEP: Duration = Duration::days(365);

/// 보고가 없어 실패로 적을 때 남기는 설명입니다(명세 §3).
pub const NO_RESULT_DETAIL: &str = "agent did not report a result";

/// `actions` 행을 고정된 순서로 읽는 `SELECT`입니다. [`action_from_row`]가 같은
/// 순서로 읽습니다.
///
/// 순서: `action_id, session_id, host_id, kind, status, requested_at, requested_by,
/// expires_at, completed_at, result_detail, tmux_session, pid, proc_start, cwd, nonce`.
/// `delivered_at`은 만료 판정의 `WHERE` 절에서만 쓰여 목록에 없습니다.
macro_rules! select_actions {
    () => {
        "SELECT action_id, session_id, host_id, kind, status, requested_at, requested_by, \
         expires_at, completed_at, result_detail, tmux_session, pid, proc_start, cwd, nonce \
         FROM actions "
    };
}

/// 운영자 요청이 받아들여지지 않은 이유입니다. 모두 409입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionRefusal {
    /// 기기가 `online`이 아닙니다.
    HostOffline,
    /// 기기의 능력 목록(`capabilities.remote_actions`)에 이 종류가 없습니다.
    NotAllowed,
    /// resume인데 기기에 쓸 수 있는 tmux이 없습니다(`capabilities.tmux`가 거짓).
    NoTmux,
    /// 이 종류를 할 수 없는 세션 상태입니다. 지금 저장된 상태의 이름입니다.
    BadState(String),
    /// 이 세션에는 아직 끝나지 않은 조작이 있습니다.
    Busy,
}

impl ActionRefusal {
    /// 기계가 읽는 코드입니다. 응답 본문의 `error`에 듭니다.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::HostOffline => "host_offline",
            Self::NotAllowed => "not_allowed",
            Self::NoTmux => "no_tmux",
            Self::BadState(_) => "bad_state",
            Self::Busy => "busy",
        }
    }
}

/// [`Store::request_action`]의 결과입니다.
#[derive(Debug, PartialEq, Eq)]
pub enum RequestOutcome {
    /// 그런 세션이 없습니다(404).
    NotFound,
    /// 받아들일 수 없습니다(409). 이유는 [`ActionRefusal`]입니다.
    Refused(ActionRefusal),
    /// 행을 만들었습니다(201).
    Created(OperatorAction),
}

/// [`Store::report_action`]의 결과입니다.
#[derive(Debug, PartialEq, Eq)]
pub enum ReportOutcome {
    /// 그런 조작이 없거나 다른 기기의 것입니다. 똑같이 404로 숨깁니다.
    NotFound,
    /// 아직 전달되지 않았거나 이미 다른 끝 상태입니다(409).
    NotDelivered(OperatorAction),
    /// `tmux_session`은 성공한 resume에만, `ccw-` 모양으로만 쓸 수 있습니다(400).
    TmuxNotApplicable,
    /// 적었습니다(200).
    Recorded(OperatorAction),
    /// 이미 같은 끝 상태입니다. 다시 적지 않았지만 받은 것으로 봅니다(200).
    Already(OperatorAction),
}

/// 진행 중(`pending`·`delivered`)인 조작입니다. 세션 행에 `pending_action`으로
/// 실려 화면이 "조작 중"을 보입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingAction {
    /// 조작의 id입니다.
    pub action_id: String,
    /// 종류입니다.
    pub kind: ActionKind,
    /// `pending` 또는 `delivered`입니다.
    pub status: ActionStatus,
}

impl PendingAction {
    /// 세션 행에 실리는 JSON입니다: `{"action_id","kind","status"}`.
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "action_id": self.action_id,
            "kind": self.kind,
            "status": self.status,
        })
    }
}

/// `actions` 행 하나입니다.
///
/// `nonce`가 들어 있어 `Debug`는 만들지 않습니다. 로그에 덜렁 적히는 일을 막기
/// 위해서입니다.
struct ActionRow {
    action_id: String,
    session_id: String,
    host_id: i64,
    kind: ActionKind,
    status: ActionStatus,
    requested_at: Timestamp,
    requested_by: String,
    expires_at: Timestamp,
    completed_at: Option<Timestamp>,
    result_detail: Option<String>,
    tmux_session: Option<String>,
    pid: Option<u32>,
    proc_start: Option<Timestamp>,
    cwd: Option<String>,
    nonce: String,
}

/// `kind`·`status`처럼 열 하나가 어긋났을 때의 오류입니다. 어떤 조작인지는 알 수
/// 있게 id만 적습니다.
fn unreadable(action_id: &str, index: usize, reason: &'static str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        index,
        rusqlite::types::Type::Text,
        Box::new(HubError::StoredAction {
            action_id: action_id.to_owned(),
            reason,
        }),
    )
}

/// `actions` 행을 SQLite가 돌려주는 모양에서 만듭니다. [`select_actions!`]의 순서입니다.
fn action_from_row(row: &Row<'_>) -> rusqlite::Result<ActionRow> {
    let action_id: String = row.get(0)?;
    let kind: String = row.get(3)?;
    let kind = ActionKind::parse(&kind).ok_or_else(|| unreadable(&action_id, 3, "unknown kind"))?;
    let status: String = row.get(4)?;
    let status =
        ActionStatus::parse(&status).ok_or_else(|| unreadable(&action_id, 4, "unknown status"))?;
    let pid: Option<i64> = row.get(11)?;
    Ok(ActionRow {
        action_id,
        session_id: row.get(1)?,
        host_id: row.get(2)?,
        kind,
        status,
        requested_at: crate::store::required_timestamp(row, 5)?,
        requested_by: row.get(6)?,
        expires_at: crate::store::required_timestamp(row, 7)?,
        completed_at: crate::store::optional_timestamp(row, 8)?,
        result_detail: row.get(9)?,
        tmux_session: row.get(10)?,
        pid: pid.and_then(|pid| u32::try_from(pid).ok()),
        proc_start: row
            .get::<_, Option<String>>(12)?
            .as_deref()
            .and_then(|text| Timestamp::parse(text).ok()),
        cwd: row.get(13)?,
        nonce: row.get(14)?,
    })
}

/// 운영자·화면용 JSON입니다. nonce는 없습니다.
fn operator(row: &ActionRow, host: &str) -> OperatorAction {
    OperatorAction {
        action_id: row.action_id.clone(),
        session_id: row.session_id.clone(),
        host: host.to_owned(),
        kind: row.kind,
        status: row.status,
        requested_at: row.requested_at,
        requested_by: row.requested_by.clone(),
        expires_at: row.expires_at,
        completed_at: row.completed_at,
        result_detail: row.result_detail.clone(),
        tmux_session: row.tmux_session.clone(),
    }
}

/// 기기용 JSON입니다. nonce는 여기에만 들어갑니다.
fn for_agent(row: &ActionRow) -> AgentAction {
    AgentAction {
        action_id: row.action_id.clone(),
        kind: row.kind,
        session_id: row.session_id.clone(),
        pid: row.pid,
        proc_start: row.proc_start,
        cwd: row.cwd.clone().unwrap_or_default(),
        nonce: row.nonce.clone(),
        issued_at: row.requested_at,
        expires_at: row.expires_at,
    }
}

fn load_action(conn: &Connection, action_id: &str) -> Result<Option<ActionRow>, HubError> {
    let mut stmt = conn.prepare_cached(concat!(select_actions!(), "WHERE action_id = ?1"))?;
    Ok(stmt.query_row([action_id], action_from_row).optional()?)
}

/// 운영 체제의 난수로 16바이트를 받습니다. 조작의 id와 nonce를 만듭니다.
///
/// 다른 수로 대신 만들지 않습니다. 맞힐 수 있는 id나 nonce는 재생 공격의 문을 엽니다.
fn random_bytes() -> Result<[u8; NONCE_BYTES], HubError> {
    use rand::TryRng;

    let mut bytes = [0_u8; NONCE_BYTES];
    rand::rngs::SysRng
        .try_fill_bytes(&mut bytes)
        .map_err(|err| HubError::Entropy(format!("{err:?}")))?;
    Ok(bytes)
}

/// 새 조작의 id(UUID v4)와 nonce(128비트, 16진수 32자)입니다.
fn new_id_and_nonce() -> Result<(String, String), HubError> {
    let id = uuid_v4_from(random_bytes()?);
    let nonce = lower_hex(&random_bytes()?);
    Ok((id, nonce))
}

/// 진행 중인 조작을 세션 id로 찾을 수 있는 표로 돌려줍니다.
///
/// 세션 하나에는 진행 중인 조작이 최대 하나입니다(요청이 `busy`로 막습니다). 목록을
/// 그릴 때 세션 행마다 묻지 않고 한 번에 읽습니다. 진행 중인 행은 늘 few 개입니다.
pub(crate) fn pending_actions(
    conn: &Connection,
) -> Result<HashMap<String, PendingAction>, HubError> {
    let mut stmt = conn.prepare_cached(
        "SELECT action_id, session_id, kind, status FROM actions
         WHERE status IN ('pending', 'delivered')
         ORDER BY requested_at, rowid",
    )?;
    let rows = stmt.query_map([], |row| {
        let action_id: String = row.get(0)?;
        Ok((
            row.get::<_, String>(1)?,
            action_id,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    let mut pending = HashMap::new();
    for row in rows {
        let (session_id, action_id, kind, status) = row?;
        let (Some(kind), Some(status)) = (ActionKind::parse(&kind), ActionStatus::parse(&status))
        else {
            // 모르는 종류·상태는 표의 검사가 막습니다. 어긋난 행은 "진행 중 아님"으로
            // 두되 조용히 넘기지 않고 오류로 알립니다.
            return Err(HubError::StoredAction {
                action_id,
                reason: "unknown kind or status",
            });
        };
        pending.insert(
            session_id,
            PendingAction {
                action_id,
                kind,
                status,
            },
        );
    }
    Ok(pending)
}

impl Store {
    /// 운영자의 원격 조작 요청을 받아 `actions` 행을 만듭니다(M3 §2).
    ///
    /// 검사는 명세의 순서입니다. 기기가 `online`인가 → 기기가 이 종류를 할 수 있는가
    /// (resume이면 tmux도) → 세션 상태가 맞는가 → 진행 중인 조작이 없는가. 하나라도
    /// 어긋나면 [`RequestOutcome::Refused`]이고 아무것도 적지 않습니다.
    ///
    /// `requested_by`는 보낸 곳(`ui@<피어 주소>`)입니다. `pid`·`proc_start`·`cwd`는
    /// 지금 세션 행에 있는 값을 그대로 베껴 적습니다.
    pub fn request_action(
        &self,
        session_id: &str,
        request: &ActionRequest,
        requested_by: &str,
        now: Timestamp,
    ) -> Result<RequestOutcome, HubError> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(session) = load_session(&tx, session_id)? else {
            return Ok(RequestOutcome::NotFound);
        };
        let host = load_host(&tx, session.host_id)?;
        if !host.online {
            return Ok(RequestOutcome::Refused(ActionRefusal::HostOffline));
        }
        let allows = |kind: &str| {
            host.capabilities["remote_actions"]
                .as_array()
                .is_some_and(|list| list.iter().any(|value| value.as_str() == Some(kind)))
        };
        if !allows(request.kind.as_str()) {
            return Ok(RequestOutcome::Refused(ActionRefusal::NotAllowed));
        }
        if request.kind == ActionKind::Resume
            && !host.capabilities["tmux"].as_bool().unwrap_or(false)
        {
            return Ok(RequestOutcome::Refused(ActionRefusal::NoTmux));
        }
        let state = session.view.state;
        let state_name = || ActionRefusal::BadState(state.as_str().to_owned());
        match request.kind {
            // 살아 있는 동안(입력 대기가 오래된 `idle`은 저장 상태로는 `waiting_input`)
            // 과 오류로 끝난 턴까지만 끝낼 수 있습니다. 프로세스의 `(pid, 시작 시각)`을
            // 알아야 기기가 검증합니다.
            ActionKind::Kill => {
                let live = matches!(
                    state,
                    SessionState::Starting
                        | SessionState::Working
                        | SessionState::NeedsApproval
                        | SessionState::WaitingInput
                        | SessionState::Errored
                );
                if !live || session.view.claude_pid.is_none() || session.view.proc_start.is_none() {
                    return Ok(RequestOutcome::Refused(state_name()));
                }
            }
            // 죽었거나 정상 종료한 세션만 다시 엽니다. 작업 디렉터리를 알아야 합니다.
            ActionKind::Resume => {
                if !matches!(state, SessionState::Dead | SessionState::Ended)
                    || session.view.cwd.trim().is_empty()
                {
                    return Ok(RequestOutcome::Refused(state_name()));
                }
            }
        }
        let busy: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM actions WHERE session_id = ?1
                           AND status IN ('pending', 'delivered'))",
            [session_id],
            |row| row.get::<_, bool>(0),
        )?;
        if busy {
            return Ok(RequestOutcome::Refused(ActionRefusal::Busy));
        }

        let Some(expires_at) = now.checked_add(Duration::seconds(ACTION_TTL_SECS)) else {
            return Err(HubError::ActionTimeOutOfRange);
        };
        let (action_id, nonce) = new_id_and_nonce()?;
        tx.execute(
            "INSERT INTO actions (action_id, session_id, host_id, kind, requested_at,
                                  requested_by, expires_at, nonce, status, pid, proc_start, cwd)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', ?9, ?10, ?11)",
            params![
                action_id,
                session.view.session_id,
                session.host_id,
                request.kind.as_str(),
                column(now),
                requested_by,
                column(expires_at),
                nonce,
                session.view.claude_pid,
                format_proc_start_seconds_option(session.view.proc_start),
                crate::store::non_empty(Some(&session.view.cwd)),
            ],
        )?;
        let row = load_action(&tx, &action_id)?.ok_or_else(|| HubError::StoredAction {
            action_id: action_id.clone(),
            reason: "the row vanished right after it was inserted",
        })?;
        let json = operator(&row, &host.name);
        tx.commit()?;
        self.publish(SseMessage::action(&json));
        // nonce는 적지 않습니다. 조작 id로 추적합니다.
        tracing::info!(
            action_id = %json.action_id,
            kind = %json.kind,
            host = %json.host,
            session_id = %json.session_id,
            requested_by = %json.requested_by,
            "remote action requested"
        );
        Ok(RequestOutcome::Created(json))
    }

    /// 이 기기가 받을 가장 오래된 조작을 건네고 `delivered`로 적습니다(M3 §3).
    ///
    /// 만료되지 않은 `pending` 중 `requested_at`이 가장 이른 것입니다. 찾고 적는 일이
    /// 한 트랜잭션 안에 있어 두 기기 작업이 같은 조작을 가져갈 수 없습니다. 없으면
    /// `None`입니다. 다른 기기의 조작은 보지 않습니다.
    pub fn next_action(
        &self,
        host: &HostEntry,
        now: Timestamp,
    ) -> Result<Option<AgentAction>, HubError> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let host_id = ensure_host(&tx, &host.name)?;
        let row: Option<ActionRow> = {
            let mut stmt = tx.prepare_cached(concat!(
                select_actions!(),
                "WHERE host_id = ?1 AND status = 'pending' AND expires_at > ?2
                 ORDER BY requested_at, rowid LIMIT 1"
            ))?;
            stmt.query_row(params![host_id, column(now)], action_from_row)
                .optional()?
        };
        let Some(row) = row else {
            return Ok(None);
        };
        let changed = tx.execute(
            "UPDATE actions SET status = 'delivered', delivered_at = ?2
             WHERE action_id = ?1 AND status = 'pending'",
            params![row.action_id, column(now)],
        )?;
        if changed != 1 {
            return Err(HubError::StoredAction {
                action_id: row.action_id.clone(),
                reason: "the row changed while it was being handed over",
            });
        }
        let action = for_agent(&row);
        let host_row = load_host(&tx, host_id)?;
        let json = operator(
            &ActionRow {
                status: ActionStatus::Delivered,
                ..row
            },
            &host_row.name,
        );
        tx.commit()?;
        // 화면에는 "전달됨"을 알립니다. 기기용 JSON(와 함께 있는 nonce)은 흘리지
        // 않습니다.
        self.publish(SseMessage::action(&json));
        Ok(Some(action))
    }

    /// 기기가 보고한 결과를 적습니다(M3 §3).
    ///
    /// - 다른 기기의 조작이나 없는 조작은 [`ReportOutcome::NotFound`]입니다.
    /// - `tmux_session`은 **성공한 resume**에만, `^ccw-[0-9a-f]{8}$` 모양으로만 받습니다.
    /// - 상태가 `delivered`가 아니면 거절하는데, 이미 같은 끝 상태면 받은 것으로 봅니다
    ///   (보고가 다시 온 것).
    /// - 설명은 500자에서 자릅니다. 거절·실패는 알림 행을 같은 트랜잭션에서 넣습니다.
    pub fn report_action(
        &self,
        host: &HostEntry,
        action_id: &str,
        result: &ActionResult,
        now: Timestamp,
    ) -> Result<ReportOutcome, HubError> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let host_id = ensure_host(&tx, &host.name)?;
        let Some(row) = load_action(&tx, action_id)? else {
            return Ok(ReportOutcome::NotFound);
        };
        // 다른 기기의 조작입니다. 있는지 없는지 알려 주지 않습니다.
        if row.host_id != host_id {
            return Ok(ReportOutcome::NotFound);
        }
        if let Some(tmux_session) = result.tmux_session.as_deref()
            && !(result.status == ActionOutcome::Succeeded
                && row.kind == ActionKind::Resume
                && is_tmux_session_name(tmux_session))
        {
            return Ok(ReportOutcome::TmuxNotApplicable);
        }
        if row.status != ActionStatus::Delivered {
            let json = operator(&row, &host.name);
            return Ok(if row.status == ActionStatus::from(result.status) {
                ReportOutcome::Already(json)
            } else {
                ReportOutcome::NotDelivered(json)
            });
        }
        let status = ActionStatus::from(result.status);
        let detail = result
            .detail
            .as_deref()
            .map(str::trim)
            .filter(|detail| !detail.is_empty())
            .map(|detail| truncate_chars(detail, MAX_ACTION_DETAIL_CHARS).to_owned());
        tx.execute(
            "UPDATE actions SET status = ?2, result_detail = ?3, completed_at = ?4,
                                  tmux_session = ?5
             WHERE action_id = ?1 AND status = 'delivered'",
            params![
                row.action_id,
                status.as_str(),
                detail,
                column(now),
                result.tmux_session,
            ],
        )?;
        let row = ActionRow {
            status,
            result_detail: detail,
            completed_at: Some(now),
            tmux_session: result.tmux_session.clone(),
            ..row
        };
        let host_row = load_host(&tx, host_id)?;
        let queued = self.queue_action_failed(&tx, &row, now)?;
        let json = operator(&row, &host_row.name);
        tx.commit()?;
        self.publish(SseMessage::action(&json));
        if queued {
            self.wake();
        }
        Ok(ReportOutcome::Recorded(json))
    }

    /// 만료된 `pending`와 보고가 없는 `delivered`를 끝냅니다(M3 §3의 쓸어내기).
    ///
    /// - `pending`인데 `expires_at`이 지난 것 → `expired`.
    /// - `delivered`인데 `delivered_at`에서 [`ACTION_REPORT_GRACE_SECS`] 지난 것 →
    ///   `failed`, 설명은 "agent did not report a result".
    ///
    /// 끝낸 행의 수를 돌려줍니다. 행마다 SSE `action` 메시지를 내고 알림 행을 넣습니다.
    pub fn expire_actions(&self, now: Timestamp) -> Result<usize, HubError> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let rows: Vec<ActionRow> =
            match now.checked_sub(Duration::seconds(ACTION_REPORT_GRACE_SECS)) {
                Some(stale_after) => {
                    let mut stmt = tx.prepare_cached(concat!(
                        select_actions!(),
                        "WHERE (status = 'pending' AND expires_at <= ?1)
                       OR (status = 'delivered' AND delivered_at IS NOT NULL
                           AND delivered_at <= ?2)
                     ORDER BY requested_at, rowid"
                    ))?;
                    stmt.query_map(params![column(now), column(stale_after)], action_from_row)?
                        .collect::<Result<Vec<_>, rusqlite::Error>>()?
                }
                // 기원 전으로는 거슬러 올라갈 수 없습니다. 비교할 시각이 없으면 아무것도
                // 해당하지 않습니다.
                None => Vec::new(),
            };
        let mut messages = Vec::with_capacity(rows.len());
        let mut queued = false;
        for row in rows {
            let (status, detail): (ActionStatus, Option<&str>) =
                if row.status == ActionStatus::Pending {
                    (ActionStatus::Expired, None)
                } else {
                    (ActionStatus::Failed, Some(NO_RESULT_DETAIL))
                };
            let changed = tx.execute(
                "UPDATE actions SET status = ?2, result_detail = ?3, completed_at = ?4
                 WHERE action_id = ?1 AND status = ?5",
                params![
                    row.action_id,
                    status.as_str(),
                    detail,
                    column(now),
                    row.status.as_str()
                ],
            )?;
            if changed != 1 {
                return Err(HubError::StoredAction {
                    action_id: row.action_id.clone(),
                    reason: "the row changed while it was being expired",
                });
            }
            let host = load_host(&tx, row.host_id)?;
            let row = ActionRow {
                status,
                result_detail: detail.map(str::to_owned),
                completed_at: Some(now),
                ..row
            };
            if self.queue_action_failed(&tx, &row, now)? {
                queued = true;
            }
            messages.push(SseMessage::action(&operator(&row, &host.name)));
        }
        let count = messages.len();
        tx.commit()?;
        for message in messages {
            self.publish(message);
        }
        if queued {
            self.wake();
        }
        Ok(count)
    }

    /// 조작이 거절·실패·만료로 끝났을 때 알림을 큐에 넣습니다. 실제로 들어갔으면 참입니다.
    ///
    /// 허브가 지금 정한 일이므로 "오래된 상태"로 보지 않고 늘 알립니다. 같은 조작이
    /// 다시 평가돼도 에피소드 키(`action_failed:<id>:<끝난 시각>`)가 같아 두 번
    /// 나가지 않습니다.
    fn queue_action_failed(
        &self,
        tx: &Connection,
        row: &ActionRow,
        now: Timestamp,
    ) -> Result<bool, HubError> {
        if matches!(
            row.status,
            ActionStatus::Succeeded | ActionStatus::Pending | ActionStatus::Delivered
        ) {
            return Ok(false);
        }
        let at = column(row.completed_at.unwrap_or(now));
        self.queue_alert(
            tx,
            NewAlert {
                kind: AlertKind::ActionFailed,
                subject: &row.action_id,
                at: &at,
                session_id: Some(&row.session_id),
                host_id: Some(row.host_id),
                // 원격 조작 실패는 임시 실행에서도 알립니다. 진입점·계보는 보지 않습니다.
                entrypoint: None,
                lineage_kind: None,
            },
            now,
        )
    }

    /// 한 세션의 최근 원격 조작입니다(화면의 "원격 조작 이력"). 새 것부터
    /// [`SESSION_ACTIONS_LIMIT`]건입니다. 없는 세션이어도 빈 목록입니다.
    pub fn session_actions(&self, session_id: &str) -> Result<Vec<OperatorAction>, HubError> {
        let conn = self.lock();
        // 기기 이름은 조작 행에 없고 `hosts`에 있습니다. 한 번의 조인으로 읽습니다.
        // 열 순서는 [`select_actions!`]와 같고 맨 뒤에 기기 이름이 하나 더 붙습니다.
        let mut stmt = conn.prepare_cached(
            "SELECT a.action_id, a.session_id, a.host_id, a.kind, a.status, a.requested_at,
                    a.requested_by, a.expires_at, a.completed_at, a.result_detail,
                    a.tmux_session, a.pid, a.proc_start, a.cwd, a.nonce, h.name
             FROM actions a LEFT JOIN hosts h ON h.host_id = a.host_id
             WHERE a.session_id = ?1
             ORDER BY a.requested_at DESC, a.rowid DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(
            params![session_id, SESSION_ACTIONS_LIMIT as i64],
            |row: &Row<'_>| {
                let host: Option<String> = row.get(15)?;
                Ok((action_from_row(row)?, host))
            },
        )?;
        let mut out = Vec::new();
        for row in rows {
            let (row, host) = row?;
            // 기기 행이 지워진 조작은(보관 기간) 기기 이름을 알 수 없습니다.
            out.push(operator(&row, host.as_deref().unwrap_or("?")));
        }
        Ok(out)
    }

    /// 가장 최근에 **성공한** resume이 연 tmux 세션 이름입니다(M3 §4). 없으면 `None`입니다.
    ///
    /// 이름은 기기가 보고할 때 `ccw-<8자 16진수>` 모양으로 검사됩니다. 어긋난 이름이
    /// 저장돼 있다면(손으로 데이터베이스를 고친 경우) 보여 주지 않습니다.
    ///
    /// M4 §5: 그 resume이 `last_end`(세션이 마지막으로 끝난 허브 시각)보다 **나중**이어야
    /// 합니다. resume 뒤에 세션이 다시 끝났다면 그 tmux 세션은 더 없습니다. 세션이
    /// 살아 있어도 그렇습니다. 다른 프로세스(사용자가 터미널에서 직접 `claude
    /// --resume` 한 것)가 도는 것이어서 붙을 곳이 없기 때문입니다. `last_end`가
    /// 없으면(끝난 적이 없으면) 묻지 않습니다. 세션이 지금 살아 있는지는 호출자가
    /// 따로 봅니다([`super::Store::session_detail`]).
    pub fn attach_session(
        &self,
        session_id: &str,
        last_end: Option<Timestamp>,
    ) -> Result<Option<String>, HubError> {
        let conn = self.lock();
        // 시각 열은 길이가 고정이라 글자순 비교가 시각순입니다.
        let name: Option<String> = conn
            .query_row(
                "SELECT tmux_session FROM actions
             WHERE session_id = ?1 AND kind = 'resume' AND status = 'succeeded'
               AND tmux_session IS NOT NULL
               AND (?2 IS NULL OR completed_at > ?2)
             ORDER BY completed_at DESC, rowid DESC LIMIT 1",
                params![session_id, last_end.map(column)],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(name.filter(|name| is_tmux_session_name(name)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_constants_follow_the_spec() {
        assert_eq!(ACTIONS_KEEP, Duration::days(365));
        assert_eq!(NO_RESULT_DETAIL, "agent did not report a result");
        assert_eq!(ACTION_TTL_SECS, 60);
        assert_eq!(ACTION_REPORT_GRACE_SECS, 120);
        assert_eq!(MAX_ACTION_DETAIL_CHARS, 500);
        assert_eq!(SESSION_ACTIONS_LIMIT, 20);
        assert_eq!(NONCE_BYTES, 16);
    }

    #[test]
    fn a_pending_action_is_a_small_object() {
        let pending = PendingAction {
            action_id: "0f0f0f0f-1111-4222-8333-444444444444".to_owned(),
            kind: ActionKind::Kill,
            status: ActionStatus::Pending,
        };
        assert_eq!(
            pending.to_json(),
            json!({
                "action_id": "0f0f0f0f-1111-4222-8333-444444444444",
                "kind": "kill",
                "status": "pending",
            })
        );
    }

    #[test]
    fn refusal_codes_are_machine_readable() {
        let cases = [
            (ActionRefusal::HostOffline, "host_offline"),
            (ActionRefusal::NotAllowed, "not_allowed"),
            (ActionRefusal::NoTmux, "no_tmux"),
            (ActionRefusal::BadState("dead".to_owned()), "bad_state"),
            (ActionRefusal::Busy, "busy"),
        ];
        for (refusal, code) in cases {
            assert_eq!(refusal.code(), code, "{refusal:?}");
        }
    }

    #[test]
    fn ids_are_uuid_v4_and_nonces_are_128_random_hex() {
        use ccwatch_core::wire::is_uuid_form;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..64 {
            let (id, nonce) = new_id_and_nonce().expect("the OS random source works");
            assert!(is_uuid_form(&id), "{id}");
            assert_eq!(id.len(), 36);
            // RFC 4122 버전 4, 변종 10xx입니다.
            assert_eq!(&id[14..15], "4", "{id}");
            assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"), "{id}");
            assert_eq!(nonce.len(), 32, "{nonce}");
            assert!(
                nonce
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
                "{nonce}"
            );
            assert!(
                seen.insert(format!("{id}:{nonce}")),
                "ids and nonces must not repeat"
            );
        }
    }
}
