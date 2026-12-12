//! 활동 데이터를 읽는 저장소 메서드 (docs/tasks/m7.md §1.3).
//!
//! 여기서는 DB에서 행을 읽어 [`crate::activity`]의 순수 함수에 넘기기만 합니다.
//! 상한, 어느 세션을 실을지, 띠를 처음 칠할 상태는 모두 그쪽에 있습니다.
//!
//! - 항목은 `events`를 시각 범위로 읽습니다. 최신 것부터 상한보다 하나 더 읽어
//!   넘쳤다는 사실만 알게 합니다. `events`에 시각 색인이 없어 표를 훑지만, 보관
//!   기간이 30일이라 한 번에 훑는 양은 수십만 행 이하이고 이 읽기는 흐름 보기를
//!   열거나 다시 채울 때만 일어납니다.
//! - 세션은 `sessions`·`hosts`에서 걸러 읽습니다. 세션마다 `from` 또는 그 전의 마지막
//!   전이와 창 안의 전이를 읽는데, M6 타임라인이 쓰는 문([`super::map`])을 그대로
//!   씁니다. 기기의 접속 상태(`unknown`을 정하는 값)도 전이에서 읽습니다.
//!
//! 읽는 쪽은 한 잠금 안에서 읽으므로 항목과 세션·전이가 서로 어긋나지 않습니다.

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::hash_map::Entry;

use ccwatch_core::envelope::Timestamp;
use rusqlite::Connection;
use rusqlite::Row;
use rusqlite::params;
use rusqlite::params_from_iter;
use rusqlite::types::Value as Sql;
use serde_json::Value;

use crate::activity::Activity;
use crate::activity::ActivityInput;
use crate::activity::ActivityItem;
use crate::activity::EventRef;
use crate::activity::ITEM_EVENTS;
use crate::activity::ITEMS_MAX;
use crate::activity::SessionTrace;
use crate::activity::activity as assemble;
use crate::activity::activity_item;
use crate::activity::first_shown;
use crate::activity::listed;
use crate::error::HubError;
use crate::map::MapError;

use super::SessionKind;
use super::Store;
use super::column;
use super::map::SESSION_CHANGES;
use super::map::SESSION_ENTRY;
use super::map::change_from_row;
use super::map::collect;
use super::map::earliest;
use super::map::host_change_from_row;
use super::map::json_column;
use super::optional_timestamp;
use super::required_timestamp;

/// 세션 행입니다. 기기·프로젝트·세션으로만 걸러냅니다. 응답에 실을 세션(항목이
/// 있거나 범위 동안 살아 있던 것)은 순수 함수가 고르므로 여기서는 보지 않습니다.
const SESSIONS: &str = "SELECT s.session_id, s.host_id, h.name, s.project, s.name,
       s.last_prompt_excerpt, s.started_at, s.ended_at,
       s.entrypoint, s.lineage_kind, s.parent_session_id
    FROM sessions s
    JOIN hosts h ON h.host_id = s.host_id
    WHERE (?1 IS NULL OR h.name = ?1)
      AND (?2 IS NULL OR s.project = ?2)
      AND (?3 IS NULL OR s.session_id = ?3)
    ORDER BY s.session_id";

/// 기기가 `at` 또는 그 전에 마지막으로 접속 상태가 바뀐 전이입니다. 기록한 차례로
/// 가장 최근 행 하나만 읽습니다. 열 차례는 기기 전이 행(`host_id`, `at`, `state`)과
/// 같습니다.
const HOST_ENTRY: &str = "SELECT host_id, at, state FROM transitions
    WHERE kind = 'host' AND host_id = ?1 AND at <= ?2
    ORDER BY id DESC LIMIT 1";

impl Store {
    /// 기간의 활동 데이터입니다(`GET /api/v1/activity`).
    ///
    /// `session`·`host`·`project`는 그 값과 글자까지 같은 것만 남깁니다(없으면 모두).
    /// 창은 `(from, to]`입니다(M6 타임라인의 메시지와 같은 규칙). 기간의 검사(24시간
    /// 상한, 거꾸로 된 기간)는 [`crate::map::check_range_within`]가 하며 여기서는 하지
    /// 않습니다.
    ///
    /// 바깥 [`Result`]는 DB를 읽지 못한 것이고(허브 오류), 안쪽은 요청이 받아들여지지
    /// 않은 것입니다. 기간 **전체**가 기록 시작보다 이르면(끝이 기록 시작 앞에 있으면)
    /// [`MapError::BeforeRecordedHistory`](400)입니다. 기록 시작에 걸친 기간은 받아
    /// 기록이 있는 동안만 돌아옵니다(타임라인과 같습니다). 기록 시작은 M6와 같은
    /// 값, 남아 있는 전이 가운데 가장 이른 시각입니다.
    pub fn activity(
        &self,
        now: Timestamp,
        from: Timestamp,
        to: Timestamp,
        session: Option<&str>,
        host: Option<&str>,
        project: Option<&str>,
    ) -> Result<Result<Activity, MapError>, HubError> {
        let conn = self.lock();
        let recorded_since = earliest(&conn)?;
        if recorded_since.is_some_and(|since| to < since) {
            return Ok(Err(MapError::BeforeRecordedHistory));
        }
        let mut items = items(&conn, from, to, session, host, project)?;
        items.extend(super::links::activity_items(
            &conn, from, to, session, host, project,
        )?);
        let sessions = traces(&conn, from, to, session, host, project, &items)?;
        Ok(Ok(assemble(ActivityInput {
            from,
            to,
            server_time: now,
            idle_after: self.idle_after,
            items,
            sessions,
        })))
    }
}

/// 창 `(from, to]` 안의 항목을 읽는 문입니다([`items`]).
///
/// - 이벤트 목록 자리는 [`ITEM_EVENTS`]의 길이만큼 늘어납니다. 목록과 항목으로 바꾸는
///   함수가 어긋날 수 없게 한 곳에서 나오게 하려는 것입니다.
/// - 최신 것부터 읽는 이유는 상한 때문입니다. 상한보다 하나 더 읽어 넘친 것을 알고,
///   넘치면 가장 오래된 것을 버립니다. 자리 순서는 시각, `seq`, 기기 이름의 내림차순이라
///   뒤집으면 응답의 차례입니다.
/// - `sessions`를 조인하는 이유는 프로젝트로 걸러내기 위해서입니다(프로젝트는 세션
///   행에만 있습니다). 세션 행이 없는 이벤트는 있을 수 없어 함께 걸러집니다.
///
/// 자리는 차례로 `from`, `to`, 이벤트 목록, `session`, `host`, `project`, 상한보다
/// 하나 더입니다. 번호를 직접 매기는 이유는 SQLite가 번호 없는 `?`에 "지금까지
/// 가장 큰 번호 + 1"을 주기 때문입니다. 목록 다음의 자리까지 번호를 붙여야 서로
/// 겹치지 않습니다.
fn items_sql() -> String {
    let list: Vec<String> = (0..ITEM_EVENTS.len())
        .map(|index| format!("?{}", index + 3))
        .collect();
    let session = ITEM_EVENTS.len() + 3;
    format!(
        "SELECT e.ts, e.seq, e.session_id, e.event, e.data_json, h.name \
         FROM events e \
         JOIN hosts h ON h.host_id = e.host_id \
         JOIN sessions s ON s.session_id = e.session_id \
         WHERE e.ts > ?1 AND e.ts <= ?2 \
           AND e.event IN ({events}) \
           AND (?{session} IS NULL OR e.session_id = ?{session}) \
           AND (?{host} IS NULL OR h.name = ?{host}) \
           AND (?{project} IS NULL OR s.project = ?{project}) \
         ORDER BY e.ts DESC, e.seq DESC, h.name DESC \
         LIMIT ?{limit}",
        events = list.join(", "),
        host = session + 1,
        project = session + 2,
        limit = session + 3,
    )
}

/// 창 안의 항목입니다. 최신 것부터 [`ITEMS_MAX`]개(넘으면 하나 더)만 읽습니다.
fn items(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
    session: Option<&str>,
    host: Option<&str>,
    project: Option<&str>,
) -> Result<Vec<ActivityItem>, HubError> {
    let mut stmt = conn.prepare(&items_sql())?;
    // 자리의 차례는 문의 차례와 같습니다. 걸러내는 이름은 없으면 `NULL`입니다(문의
    // `? IS NULL`이 그 경우 걸러내지 않습니다).
    let name = |name: Option<&str>| name.map_or(Sql::Null, |name| Sql::Text(name.to_owned()));
    let limit = i64::try_from(ITEMS_MAX + 1).unwrap_or(i64::MAX);
    let mut binds = vec![Sql::Text(column(from)), Sql::Text(column(to))];
    binds.extend(
        ITEM_EVENTS
            .iter()
            .map(|event| Sql::Text((*event).to_owned())),
    );
    binds.extend([
        name(session),
        name(host),
        name(project),
        Sql::Integer(limit),
    ]);
    let rows = stmt.query_map(params_from_iter(binds), item_from_row)?;
    Ok(rows.collect::<Result<Vec<_>, rusqlite::Error>>()?)
}

/// 항목의 한 행입니다(`ts`, `seq`, `session_id`, `event`, `data_json`, 기기 이름).
///
/// 글은 [`activity_item`]이 뽑습니다(SSE와 같은 함수입니다). `data_json`을 읽지 못한
/// 행은 값만 없는 항목으로 살립니다. 시각이 읽을 수 없는 행은 오류로 알립니다.
/// `seq`가 음수인 행이나 항목이 아닌 이벤트의 행은 있을 수 없습니다(ingest가 `seq`를
/// 검사하고, 문이 [`ITEM_EVENTS`]만 읽습니다). 있으면 추측하지 않고 오류로 알립니다.
fn item_from_row(row: &Row<'_>) -> rusqlite::Result<ActivityItem> {
    let at = required_timestamp(row, 0)?;
    let stored: i64 = row.get(1)?;
    let session_id: String = row.get(2)?;
    let event: String = row.get(3)?;
    let data = json_column(row, 4);
    let host: String = row.get(5)?;
    let seq = u64::try_from(stored)
        .map_err(|_| unreadable(1, "the event seq does not fit in 64 bits"))?;
    activity_item(EventRef {
        at,
        seq,
        session_id: &session_id,
        host: &host,
        event: &event,
        data: data.as_ref().and_then(Value::as_object),
    })
    .ok_or_else(|| unreadable(3, "the event is not an activity item"))
}

/// 세션 행마다 전이를 읽어 [`SessionTrace`]로 만듭니다.
///
/// 응답에 실을 세션만 기기의 접속 상태를 읽습니다. 어느 세션을 실을지는 순수 함수의
/// 규칙([`listed`])이고, 여기서는 그 규칙에 맞는 세션의 재료를 모읍니다.
fn traces(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
    session: Option<&str>,
    host: Option<&str>,
    project: Option<&str>,
    items: &[ActivityItem],
) -> Result<Vec<SessionTrace>, HubError> {
    let rows: Vec<SessionRow> = {
        let mut stmt = conn.prepare_cached(SESSIONS)?;
        let rows = stmt.query_map(params![host, project, session], session_row)?;
        rows.collect::<Result<Vec<_>, rusqlite::Error>>()?
    };
    // 문을 한 번만 준비해 세션마다 다시 씁니다.
    let mut entries = conn.prepare_cached(SESSION_ENTRY)?;
    let mut changes = conn.prepare_cached(SESSION_CHANGES)?;
    let with_items: HashSet<&str> = items.iter().map(|item| item.session_id.as_str()).collect();
    // 기기마다 `from`에서의 접속 상태입니다.
    let mut online: HashMap<i64, bool> = HashMap::new();
    let mut traces = Vec::new();
    for row in rows {
        let SessionRow {
            session_id,
            host_id,
            host,
            project,
            name,
            last_prompt,
            started_at,
            ended_at,
            kind,
            parent_session_id,
        } = row;
        let entry = collect(
            &mut entries,
            params![session_id, column(from)],
            change_from_row,
        )?
        .pop();
        let changes = collect(
            &mut changes,
            params![session_id, column(from), column(to)],
            change_from_row,
        )?;
        if !listed(
            with_items.contains(session_id.as_str()),
            entry.as_ref(),
            &changes,
        ) {
            continue;
        }
        // 접속 상태는 세션이 범위 안에서 처음 보이는 시각의 값입니다. `from`에 이미
        // 있던 세션은 `from`이고(기기마다 한 번만 읽습니다), 범위 안에서 생긴 세션은
        // 그 세션의 첫 전이의 시각입니다.
        let at = first_shown(entry.as_ref(), &changes).map_or(from, |(_, at)| at.max(from));
        let online = if at == from {
            match online.entry(host_id) {
                Entry::Occupied(found) => *found.get(),
                Entry::Vacant(free) => {
                    let online = host_online(conn, host_id, at)?;
                    free.insert(online);
                    online
                }
            }
        } else {
            host_online(conn, host_id, at)?
        };
        traces.push(SessionTrace {
            session_id,
            host,
            project,
            name,
            last_prompt,
            kind,
            parent_session_id,
            started_at,
            ended_at,
            entry,
            changes,
            online,
        });
    }
    Ok(traces)
}

/// 세션 행의 한 행입니다([`SESSIONS`]).
struct SessionRow {
    session_id: String,
    host_id: i64,
    host: String,
    project: Option<String>,
    name: Option<String>,
    /// 마지막 프롬프트의 앞부분입니다. 이미 가림 처리된 글입니다.
    last_prompt: Option<String>,
    started_at: Timestamp,
    ended_at: Option<Timestamp>,
    kind: SessionKind,
    parent_session_id: Option<String>,
}

fn session_row(row: &Row<'_>) -> rusqlite::Result<SessionRow> {
    let entrypoint: Option<String> = row.get(8)?;
    let lineage_kind: Option<String> = row.get(9)?;
    Ok(SessionRow {
        session_id: row.get(0)?,
        host_id: row.get(1)?,
        host: row.get(2)?,
        project: row.get(3)?,
        name: row.get(4)?,
        last_prompt: row.get(5)?,
        started_at: required_timestamp(row, 6)?,
        ended_at: optional_timestamp(row, 7)?,
        kind: SessionKind::of(entrypoint.as_deref(), lineage_kind.as_deref()),
        parent_session_id: row.get(10)?,
    })
}

/// 기기가 `at` 또는 그 전에 하트비트를 주고받고 있었는지입니다.
///
/// 접속 전이가 하나도 없으면(그때까지 하트비트를 받은 적이 없으면) 끊긴 것입니다.
/// M6 타임라인이 기기가 끊긴 동안 살아 있는 상태를 `unknown`으로 덮는 것과 같은
/// 규칙입니다.
fn host_online(conn: &Connection, host_id: i64, at: Timestamp) -> Result<bool, HubError> {
    let mut stmt = conn.prepare_cached(HOST_ENTRY)?;
    Ok(collect(
        &mut stmt,
        params![host_id, column(at)],
        host_change_from_row,
    )?
    .first()
    .is_some_and(|change| change.online))
}

/// 열 하나가 읽을 수 없을 때의 오류입니다. 이유는 열의 위치와 뜻뿐이라 비밀이
/// 아닙니다. 어느 행인지는 알 수 없으니 그것만 적습니다.
fn unreadable(index: usize, reason: &str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        index,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::other(format!("{reason} (column {index})"))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 문의 자리는 바인딩 차례(`from`·`to`·이벤트 목록·`session`·`host`·`project`·상한)와
    /// 같은 수이고, 번호는 1부터 겹치지 않게 이어집니다. 자리 수가 다르면 SQLite가
    /// 거절하므로 읽기 자체가 실패합니다(`m7_tests`의 읽기 시험이 함께 봅니다).
    #[test]
    fn the_items_query_has_one_numbered_slot_per_binding() {
        let sql = items_sql();
        let session = ITEM_EVENTS.len() + 3;
        let [host, project, limit] = [session + 1, session + 2, session + 3];
        // 이벤트는 이름을 문에 섞지 않고 자리로 받습니다(SQL에 글자가 없습니다).
        let list = (3..session)
            .map(|index| format!("?{index}"))
            .collect::<Vec<_>>()
            .join(", ");
        assert!(sql.contains(&format!("AND e.event IN ({list})")), "{sql}");
        for (slot, column) in [
            (session, "e.session_id"),
            (host, "h.name"),
            (project, "s.project"),
        ] {
            assert!(
                sql.contains(&format!("AND (?{slot} IS NULL OR {column} = ?{slot})")),
                "{sql}"
            );
        }
        assert!(sql.ends_with(&format!("LIMIT ?{limit}")), "{sql}");
        assert!(
            ITEM_EVENTS.iter().all(|event| !sql.contains(event)),
            "{sql}"
        );
        // 차례대로 읽으면 묶어야 할 자리 번호가 나옵니다(이름은 두 번씩 씁니다).
        let bound: Vec<usize> = sql
            .split('?')
            .skip(1)
            .map(|rest| {
                let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
                digits.parse().expect("a slot number")
            })
            .collect();
        let expected: Vec<usize> = (1..=limit)
            .flat_map(|slot| {
                if (session..=project).contains(&slot) {
                    vec![slot, slot]
                } else {
                    vec![slot]
                }
            })
            .collect();
        assert_eq!(bound, expected, "{sql}");
        assert_eq!(ITEM_EVENTS.len(), 10);
    }
}
