//! 상태 전이 행 (docs/tasks/m6.md §1.2): 상태가 바뀐 순간을 그 상태 변화와 **같은
//! 트랜잭션** 안에서 `transitions` 표에 적습니다.
//!
//! 쓰는 곳은 다섯 군데이고, 모두 [`Store`](super::Store)의 쓰기 작업 안입니다.
//!
//! - [`super::Store::ingest`]: 이벤트로 상태가 바뀔 때(첫 이벤트로 세션이 생길 때
//!   포함), 그리고 `clear`·`compact`로 앞선 세션을 닫을 때.
//! - [`super::Store::heartbeat`]: 하트비트로 세션을 찾았을 때, 레지스트리 상태를
//!   따라갔을 때, 프로세스가 2회 연속 없어 `dead`로 둘 때.
//! - [`super::Store::mark_offline_hosts`]: 기기가 `offline`이 될 때. 하트비트로 다시
//!   `online`이 되는 때는 `heartbeat`가 적습니다.
//!
//! `idle`은 적지 않습니다. 읽을 때 `waiting_input`과 `idle_after`로 계산합니다
//! (`DisplayState::derive`와 같은 규칙). `unknown`도 적지 않고 기기 전이로
//! 계산합니다. 같은 상태가 연달아 오면 쓰지 않습니다([`session`]·[`host`]가
//! 호출자 대신 이 규칙을 지킵니다).
//!
//! 읽는 쪽(시점의 구조와 타임라인)은 [`super::map`]에 있습니다.

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::state::SessionState;
use ccwatch_core::state::SessionView;
use rusqlite::Connection;
use rusqlite::params;

use crate::error::HubError;

use super::column;

/// 세션 전이입니다(`transitions.kind`).
const SESSION: &str = "session";

/// 기기 전이입니다(`transitions.kind`).
const HOST: &str = "host";

/// 기기가 살아 있는 동안의 상태 이름입니다(`transitions.state`, `kind = 'host'`).
const ONLINE: &str = "online";

/// 기기가 끊긴 동안의 상태 이름입니다(`transitions.state`, `kind = 'host'`).
const OFFLINE: &str = "offline";

const INSERT: &str = "INSERT INTO transitions (at, kind, session_id, host_id, state, tool)
    VALUES (?1, ?2, ?3, ?4, ?5, ?6)";

/// 세션의 상태가 바뀌었음을 적습니다.
///
/// `view`는 바뀐 **뒤**의 모습입니다. 시각은 `view.state_since`입니다(봉투의 `ts`,
/// `mark_dead`가 정한 값). `working`으로 바뀔 때만 마지막 도구 이름을 함께 둡니다.
/// 다른 상태의 행에서는 비어 있습니다.
///
/// `before`는 바뀌기 전의 상태입니다. 지금 상태와 같으면 아무것도 쓰지 않습니다.
/// 세션이 **새로 생긴** 때(첫 이벤트, 하트비트로 처음 찾은 때)는 `None`을 넘깁니다.
/// 그때는 상태가 `starting` 그대로여도 한 행을 적니다. 전이가 하나도 없는 세션은
/// 어느 시점에도 없던 것으로 읽히기 때문입니다.
pub(super) fn session(
    conn: &Connection,
    view: &SessionView,
    host_id: i64,
    before: Option<SessionState>,
) -> Result<(), HubError> {
    if before == Some(view.state) {
        return Ok(());
    }
    let tool = (view.state == SessionState::Working)
        .then_some(view.last_tool.as_deref())
        .flatten();
    conn.execute(
        INSERT,
        params![
            column(view.state_since),
            SESSION,
            view.session_id,
            host_id,
            view.state.as_str(),
            tool,
        ],
    )?;
    Ok(())
}

/// 기기의 접속 상태가 바뀌었음을 적습니다. `at`은 허브가 바뀐 것을 본 시각입니다.
///
/// 호출자는 상태가 실제로 바뀐 때만 부릅니다(`offline`이었다가 `online`이 된
/// 하트비트, 하트비트가 끊겨 `offline`이 된 기기). 이 함수는 앞선 상태를 보지
/// 않습니다.
pub(super) fn host(
    conn: &Connection,
    host_id: i64,
    online: bool,
    at: Timestamp,
) -> Result<(), HubError> {
    let state = if online { ONLINE } else { OFFLINE };
    conn.execute(
        INSERT,
        params![
            column(at),
            HOST,
            Option::<String>::None,
            host_id,
            state,
            Option::<String>::None,
        ],
    )?;
    Ok(())
}

/// 세션 행이 없는 세션의 전이를 지우는 문입니다.
const DELETE_ORPHANS: &str = "DELETE FROM transitions
    WHERE kind = 'session'
      AND session_id NOT IN (SELECT session_id FROM sessions)";

/// 보관 기간이 지난 전이를 지우되 세션·기기마다 가장 최근 행 하나는 남기는 문입니다.
///
/// 최근 행은 기록한 차례(`id`)로 정합니다. 전이 시각은 봉투의 시각이라 늦게 온
/// 이벤트로 거슬러 갈 수 있어 시각순으로 정하면 안 됩니다.
const DELETE_OLD: &str = "DELETE FROM transitions
    WHERE at < ?1
      AND id NOT IN (SELECT MAX(id) FROM transitions GROUP BY host_id, session_id)";

/// 보관 기간이 지난 전이를 지웁니다. 지운 행의 수를 돌려줍니다.
///
/// 기준은 전이 시각이고 기간은 `events`와 같습니다([`super::Store::retain`]).
///
/// 1. 세션 행이 이미 지워진 세션의 전이는 나이와 상관없이 모두 지웁니다. 읽는 쪽은
///    이름·프로젝트를 세션 행에서 가져오므로 홀로 남은 전이는 쓸 곳이 없습니다.
/// 2. `cutoff`보다 이른 전이를 지우되, 세션·기기마다 **가장 최근 행 하나**는
///    남깁니다. 그 행까지 지우면 오래 한 상태로 머문 세션(한 달 넘게 입력 대기인
///    세션 따위)이 어제 시점의 구조에서 빠집니다. 살아 있는 동안에는 그 행이 어느
///    시점에서든 상태의 시작이 됩니다.
pub(super) fn prune(conn: &Connection, cutoff: Timestamp) -> Result<usize, HubError> {
    let orphans = conn.execute(DELETE_ORPHANS, [])?;
    let old = conn.execute(DELETE_OLD, [column(cutoff)])?;
    Ok(orphans.saturating_add(old))
}
