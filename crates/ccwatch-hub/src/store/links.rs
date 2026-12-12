//! 세션 사이 메시지 링크 저장소 (M9 1단계, docs/tasks/m9.md §1).
//!
//! 순수 해석기·짝짓기 규칙은 [`crate::links`]에 있고, 이 모듈은 DB 조회·저장·지연
//! 보낸 쪽 격상·초기 채우기·보관 기간 삭제·활동 항목 읽기를 맡습니다.
//!
//! - **실시간 연결([`link_receiver`], [`retry_late_sender`]):** [`super::Store::ingest`]가
//!   세션 행을 저장한 직후 **같은 트랜잭션** 안에서 부릅니다.
//! - **초기 채우기([`backfill`]):** 8번 마이그레이션 직후 같은 트랜잭션 안에서 한 번
//!   실행합니다. `UNIQUE (receiver_host_id, receiver_event_seq)` 덕분에 다시 실행해도
//!   결과가 같습니다([`super::Store::backfill_links`]).
//! - **보관 기간([`prune`]):** [`super::Store::retain`]이 이벤트와 같은 기간(`events_keep`)으로
//!   오래된 링크를 지웁니다.
//! - **구조 맵 엣지([`map_links`]):** `GET /api/v1/map`·`/api/v1/map.svg`가 기준 시각 전
//!   24시간의 링크를 읽을 때 [`super::map`]이 부릅니다. 이미 잠금을 쥔 `&Connection`을
//!   받으므로 다시 잠그지 않습니다. 끝점을 카드에 붙이고 묶는 일은 [`crate::map::snapshot`]에
//!   있습니다(M9 3단계 B).
//! - **개인정보:** 메시지 본문은 어떤 쿼리나 로그에도 남기지 않습니다. 채우기 로그는 건수만
//!   적습니다.

use std::collections::HashMap;

use ccwatch_core::envelope::Timestamp;
use rusqlite::Connection;
use rusqlite::OptionalExtension;
use rusqlite::Row;
use rusqlite::TransactionBehavior;
use rusqlite::params;
use serde_json::Map;
use serde_json::Value;

use crate::activity::ActivityEvent;
use crate::activity::ActivityItem;
use crate::activity::ITEMS_MAX;
use crate::error::HubError;
use crate::links::Header;
use crate::links::LINKS_MAX;
use crate::links::LinkMatch;
use crate::links::LinkRow;
use crate::links::LinksResponse;
use crate::links::MatchedBy;
use crate::links::NAME_ACTIVITY_WINDOW;
use crate::links::NAME_TOOL_WINDOW;
use crate::links::SenderCandidate;
use crate::links::SenderKind;
use crate::links::SessionMessageMeta;
use crate::links::match_sender;
use crate::links::parse_header;
use crate::links::session_display_name;
use crate::map::MapLink;

use super::NO_EVENTS_AT;
use super::Store;
use super::column;
use super::required_timestamp;

/// 초기 채우기 결과입니다. 로그에는 이 건수만 남깁니다.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BackfillReport {
    /// `<cross-session-message` 후보로 훑은 `UserPromptSubmit` 이벤트 수입니다.
    pub scanned: usize,
    /// 새로 `session_links`에 들어간 행 수입니다.
    pub linked: usize,
    /// 머리글을 해석할 수 없거나 이미 링크가 있어 건너뛴 수입니다.
    pub skipped: usize,
}

/// 새로 만들어졌거나 격상되어 SSE `activity`로 내보낼 링크입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EmittedLink {
    pub ts: Timestamp,
    pub receiver_host_id: i64,
    pub receiver_event_seq: u64,
    pub meta: SessionMessageMeta,
}

const INSERT_LINK: &str = "INSERT OR IGNORE INTO session_links
    (ts, receiver_session, sender_session, sender_label, sender_kind, sender_ref,
     matched_by, receiver_host_id, receiver_event_seq)
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)";

const UPDATE_LINK: &str = "UPDATE session_links
    SET sender_session = ?2, sender_label = ?3, sender_kind = ?4, matched_by = ?5
    WHERE id = ?1";

const SELECT_SEND_MESSAGES: &str = "SELECT e.session_id, e.ts, e.data_json, s.name
    FROM events e
    LEFT JOIN sessions s ON s.session_id = e.session_id
    WHERE e.event = 'PreToolUse'
      AND e.ts >= ?1 AND e.ts <= ?2
      AND e.session_id != ?3
      AND e.data_json LIKE '%\"SendMessage\"%'";

const SELECT_NAMED_SESSIONS: &str =
    "SELECT s.session_id, s.name, s.last_event_at, s.origin, s.state_since
    FROM sessions s
    WHERE s.name = ?1 AND s.session_id != ?2";

const SELECT_SESSION_ACTIVITY_IN_WINDOW: &str = "SELECT MAX(e.ts)
    FROM events e
    WHERE e.session_id = ?1 AND e.ts >= ?2 AND e.ts <= ?3";

const SELECT_LATE_CANDIDATE_LINKS: &str = "SELECT id, ts, receiver_session, receiver_host_id,
           receiver_event_seq, sender_label, sender_ref, matched_by
    FROM session_links
    WHERE ts >= ?1 AND ts <= ?2
      AND matched_by IN ('none', 'name')
      AND receiver_session != ?3
    ORDER BY ts ASC, id ASC";

const SELECT_EVENT_DATA: &str = "SELECT data_json
    FROM events
    WHERE host_id = ?1 AND seq = ?2";

const SELECT_BACKFILL_CANDIDATES: &str = "SELECT e.host_id, e.seq, e.session_id, e.ts, e.data_json
    FROM events e
    WHERE e.event = 'UserPromptSubmit'
      AND e.data_json LIKE '%<cross-session-message%'
    ORDER BY e.ts ASC, e.host_id ASC, e.seq ASC";

const SELECT_LINKS_PAGE: &str = "SELECT l.id, l.ts,
       l.receiver_session, rs.name, rs.project, COALESCE(rh_s.name, rh_l.name),
       l.sender_session, ss.name, ss.project, sh.name,
       l.sender_label, l.sender_kind, l.sender_ref, l.matched_by,
       rs.session_id IS NOT NULL,
       ss.session_id IS NOT NULL
    FROM session_links l
    LEFT JOIN sessions rs ON rs.session_id = l.receiver_session
    LEFT JOIN hosts rh_s ON rh_s.host_id = rs.host_id
    LEFT JOIN hosts rh_l ON rh_l.host_id = l.receiver_host_id
    LEFT JOIN sessions ss ON ss.session_id = l.sender_session
    LEFT JOIN hosts sh ON sh.host_id = ss.host_id
    WHERE l.ts >= ?1 AND l.ts <= ?2
      AND (?3 IS NULL OR l.receiver_session = ?3 OR l.sender_session = ?3)
    ORDER BY l.ts DESC, l.id DESC
    LIMIT ?4";

const SELECT_ACTIVITY_LINKS: &str = "SELECT l.id, l.ts, l.receiver_event_seq, l.receiver_session,
       l.sender_session, l.sender_label, l.sender_kind, l.matched_by,
       h.name
    FROM session_links l
    JOIN hosts h ON h.host_id = l.receiver_host_id
    JOIN sessions s ON s.session_id = l.receiver_session
    WHERE l.ts > ?1 AND l.ts <= ?2
      AND (?3 IS NULL OR l.receiver_session = ?3)
      AND (?4 IS NULL OR h.name = ?4)
      AND (?5 IS NULL OR s.project = ?5)
    ORDER BY l.ts DESC, l.receiver_event_seq DESC, h.name DESC
    LIMIT ?6";

const SELECT_MAP_LINKS: &str = "SELECT l.ts, l.receiver_session, l.sender_session,
       l.sender_label, l.matched_by
    FROM session_links l
    WHERE l.ts >= ?1 AND l.ts <= ?2
    ORDER BY l.ts ASC, l.id ASC
    LIMIT ?3";

impl Store {
    /// 기간의 세션 사이 메시지 링크 목록을 읽습니다(`GET /api/v1/links`).
    ///
    /// 최신 것부터 최대 [`LINKS_MAX`](5,000)행입니다. `session`이 있으면 받는 쪽·보낸 쪽
    /// 어느 한쪽이라도 일치하는 행만 돌려줍니다. 기간 상한(7일)·순서 검사는 끝점이 먼저
    /// 합니다.
    pub fn links(
        &self,
        now: Timestamp,
        from: Timestamp,
        to: Timestamp,
        session: Option<&str>,
    ) -> Result<LinksResponse, HubError> {
        let conn = self.lock();
        query_links(&conn, now, from, to, session)
    }

    /// 저장된 `UserPromptSubmit` 이벤트를 훑어 `session_links`를 채웁니다.
    ///
    /// 8번 마이그레이션 직후 자동으로 한 번 실행되며, 다시 불러도 같은 결과입니다(멱등).
    pub fn backfill_links(&self) -> Result<BackfillReport, HubError> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let report = backfill(&tx)?;
        tx.commit()?;
        Ok(report)
    }
}

/// `PreToolUse` 이벤트의 `data`가 `SendMessage` 도구 호출인지 확인합니다.
pub(super) fn is_send_message_data(data: &Map<String, Value>) -> bool {
    data.get("tool_name").and_then(Value::as_str) == Some("SendMessage")
}

/// `data_json` 문자열이 `tool_name == "SendMessage"`를 담는지 확인합니다.
fn is_send_message_json(data_json: &str) -> bool {
    serde_json::from_str::<Value>(data_json)
        .ok()
        .and_then(|v| {
            v.get("tool_name")
                .and_then(Value::as_str)
                .map(|s| s == "SendMessage")
        })
        .unwrap_or(false)
}

/// 받는 쪽 `UserPromptSubmit` 이벤트 하나를 해석해 짝을 짓고 `session_links`에 적습니다.
///
/// 교차 세션 메시지 머리글이 아니거나 잘렸거나 이미 링크가 있으면 `Ok(None)`입니다.
pub(super) fn link_receiver(
    tx: &Connection,
    host_id: i64,
    seq: u64,
    receiver_session: &str,
    rx_ts: Timestamp,
    data: &Map<String, Value>,
) -> Result<Option<EmittedLink>, HubError> {
    let Some(excerpt) = data.get("prompt_excerpt").and_then(Value::as_str) else {
        return Ok(None);
    };
    let Some(header) = parse_header(excerpt) else {
        return Ok(None);
    };
    let seq_i64 = i64::try_from(seq).map_err(|_| HubError::SeqOutOfRange(seq))?;
    let matched = match_for_receiver(tx, receiver_session, rx_ts, &header)?;
    let rows = tx.execute(
        INSERT_LINK,
        params![
            column(rx_ts),
            receiver_session,
            matched.sender_session,
            matched.sender_label,
            matched.sender_kind.as_str(),
            matched.sender_ref,
            matched.matched_by.as_str(),
            host_id,
            seq_i64,
        ],
    )?;
    if rows == 0 {
        return Ok(None);
    }
    let id = tx.last_insert_rowid();
    Ok(Some(EmittedLink {
        ts: rx_ts,
        receiver_host_id: host_id,
        receiver_event_seq: seq,
        meta: SessionMessageMeta {
            link_id: id,
            receiver_session: receiver_session.to_owned(),
            sender_session: matched.sender_session,
            sender_label: matched.sender_label,
            sender_kind: matched.sender_kind,
            matched_by: matched.matched_by,
        },
    }))
}

/// 보낸 쪽 `SendMessage` `PreToolUse`가 늦게 도착했을 때 이후 60초 안에 받은 미매칭·약한
/// 매칭(`none`·`name`) 링크를 다시 짝지어 격상합니다.
///
/// 격상된 링크마다 **같은 `link_id`**로 [`EmittedLink`]를 돌려주어 SSE 클라이언트가 기존
/// 항목을 교체할 수 있게 합니다. 이미 강하게 매칭된 행은 건드리지 않아 멱등합니다.
pub(super) fn retry_late_sender(
    tx: &Connection,
    sender_session: &str,
    send_ts: Timestamp,
) -> Result<Vec<EmittedLink>, HubError> {
    let Some(upper) = send_ts.checked_add(NAME_TOOL_WINDOW) else {
        return Ok(Vec::new());
    };
    let candidates: Vec<WeakLinkRow> = {
        let mut stmt = tx.prepare_cached(SELECT_LATE_CANDIDATE_LINKS)?;
        let rows = stmt.query_map(
            params![column(send_ts), column(upper), sender_session],
            weak_link_row,
        )?;
        rows.collect::<Result<Vec<_>, rusqlite::Error>>()?
    };

    let mut upgraded = Vec::new();
    for link in candidates {
        let header = load_receiver_header(
            tx,
            link.receiver_host_id,
            link.receiver_event_seq,
            &link.sender_ref,
            &link.sender_label,
        )?;
        let next = match_for_receiver(tx, &link.receiver_session, link.ts, &header)?;
        if !next.matched_by.is_late_upgrade_from(link.matched_by) {
            continue;
        }
        tx.execute(
            UPDATE_LINK,
            params![
                link.id,
                next.sender_session,
                next.sender_label,
                next.sender_kind.as_str(),
                next.matched_by.as_str(),
            ],
        )?;
        upgraded.push(EmittedLink {
            ts: link.ts,
            receiver_host_id: link.receiver_host_id,
            receiver_event_seq: link.receiver_event_seq,
            meta: SessionMessageMeta {
                link_id: link.id,
                receiver_session: link.receiver_session,
                sender_session: next.sender_session,
                sender_label: next.sender_label,
                sender_kind: next.sender_kind,
                matched_by: next.matched_by,
            },
        });
    }
    Ok(upgraded)
}

struct WeakLinkRow {
    id: i64,
    ts: Timestamp,
    receiver_session: String,
    receiver_host_id: i64,
    receiver_event_seq: u64,
    sender_label: String,
    sender_ref: String,
    matched_by: MatchedBy,
}

fn weak_link_row(row: &Row<'_>) -> rusqlite::Result<WeakLinkRow> {
    let ts = required_timestamp(row, 1)?;
    let seq_i64: i64 = row.get(4)?;
    let seq = u64::try_from(seq_i64).map_err(|_| unreadable(4, "negative receiver_event_seq"))?;
    let matched_str: String = row.get(7)?;
    let matched_by =
        MatchedBy::parse(&matched_str).ok_or_else(|| unreadable(7, "unknown matched_by"))?;
    Ok(WeakLinkRow {
        id: row.get(0)?,
        ts,
        receiver_session: row.get(2)?,
        receiver_host_id: row.get(3)?,
        receiver_event_seq: seq,
        sender_label: row.get(5)?,
        sender_ref: row.get(6)?,
        matched_by,
    })
}

/// 원래 받은 이벤트의 `prompt_excerpt`에서 머리글을 다시 뽑습니다. 이벤트가 보관 기간으로
/// 사라졌다면 `session_links`에 저장된 `sender_ref`·`sender_label`로 복원합니다.
fn load_receiver_header(
    conn: &Connection,
    host_id: i64,
    seq: u64,
    sender_ref: &str,
    sender_label: &str,
) -> Result<Header, HubError> {
    let seq_i64 = i64::try_from(seq).map_err(|_| HubError::SeqOutOfRange(seq))?;
    let stored: Option<String> = conn
        .prepare_cached(SELECT_EVENT_DATA)?
        .query_row(params![host_id, seq_i64], |row| row.get(0))
        .optional()?;
    if let Some(data_json) = stored
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&data_json)
        && let Some(excerpt) = map.get("prompt_excerpt").and_then(Value::as_str)
        && let Some(header) = parse_header(excerpt)
    {
        return Ok(header);
    }
    Ok(Header {
        from: sender_ref.to_owned(),
        from_name: (sender_label != sender_ref).then(|| sender_label.to_owned()),
        from_mode: None,
    })
}

/// DB에서 후보 세션과 `SendMessage` `PreToolUse`를 읽어 순수 함수 [`match_sender`]에 넘깁니다.
fn match_for_receiver(
    conn: &Connection,
    receiver_session: &str,
    rx_ts: Timestamp,
    header: &Header,
) -> Result<LinkMatch, HubError> {
    let mut by_id: HashMap<String, SenderCandidate> = HashMap::new();

    // 1·3번 규칙 후보: `[rx_ts - 60s, rx_ts]`의 `SendMessage` `PreToolUse`(기기 무관, 본인 제외).
    if let Some(since_60s) = rx_ts.checked_sub(NAME_TOOL_WINDOW) {
        let mut stmt = conn.prepare_cached(SELECT_SEND_MESSAGES)?;
        let rows = stmt.query_map(
            params![column(since_60s), column(rx_ts), receiver_session],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )?;
        for row in rows {
            let (sid, ts_str, data_json, name) = row?;
            if !is_send_message_json(&data_json) {
                continue;
            }
            let Ok(ts) = Timestamp::parse(&ts_str) else {
                continue;
            };
            let entry = by_id.entry(sid.clone()).or_insert_with(|| SenderCandidate {
                session_id: sid,
                name: name.clone(),
                last_activity_at: None,
                last_send_message_at: None,
            });
            if entry.name.is_none() {
                entry.name = name;
            }
            entry.last_send_message_at =
                Some(entry.last_send_message_at.map_or(ts, |prev| prev.max(ts)));
            entry.last_activity_at = Some(entry.last_activity_at.map_or(ts, |prev| prev.max(ts)));
        }
    }

    // 2번 규칙 후보: `name == from-name`인 세션(본인 제외)의 24시간 안 활동 시각.
    if let Some(from_name) = header.from_name.as_deref()
        && let Some(since_24h) = rx_ts.checked_sub(NAME_ACTIVITY_WINDOW)
    {
        let named: Vec<(String, Option<String>, String, String, String)> = {
            let mut stmt = conn.prepare_cached(SELECT_NAMED_SESSIONS)?;
            let rows = stmt.query_map(params![from_name, receiver_session], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?;
            rows.collect::<Result<Vec<_>, rusqlite::Error>>()?
        };
        let mut activity_stmt = conn.prepare_cached(SELECT_SESSION_ACTIVITY_IN_WINDOW)?;
        let since_col = column(since_24h);
        let rx_col = column(rx_ts);
        for (sid, name, last_event_str, origin, state_since_str) in named {
            let mut active_at: Option<Timestamp> = activity_stmt
                .query_row(params![sid, since_col, rx_col], |row| {
                    row.get::<_, Option<String>>(0)
                })?
                .and_then(|s| Timestamp::parse(&s).ok());
            // 이벤트가 비었거나 정리된 경우 세션 행의 시각으로 보완합니다.
            if active_at.is_none()
                && let Ok(last_event) = Timestamp::parse(&last_event_str)
                && last_event != NO_EVENTS_AT
                && last_event >= since_24h
                && last_event <= rx_ts
            {
                active_at = Some(last_event);
            }
            if active_at.is_none()
                && origin == "heartbeat"
                && let Ok(state_since) = Timestamp::parse(&state_since_str)
                && state_since >= since_24h
                && state_since <= rx_ts
            {
                active_at = Some(state_since);
            }
            let entry = by_id.entry(sid.clone()).or_insert_with(|| SenderCandidate {
                session_id: sid,
                name: name.clone(),
                last_activity_at: None,
                last_send_message_at: None,
            });
            if entry.name.is_none() {
                entry.name = name;
            }
            if let Some(ts) = active_at {
                entry.last_activity_at =
                    Some(entry.last_activity_at.map_or(ts, |prev| prev.max(ts)));
            }
        }
    }

    let candidates: Vec<SenderCandidate> = by_id.into_values().collect();
    Ok(match_sender(receiver_session, rx_ts, header, &candidates))
}

/// 저장된 `events`에서 `<cross-session-message`를 담은 `UserPromptSubmit`을 시각순으로
/// 훑어 `session_links`를 채웁니다.
///
/// 8번 마이그레이션 직후 한 번 호출되며, 다시 호출해도 이미 있는 링크는 건너뛰어 멱등합니다.
/// 로그에는 건수만 남기고 메시지 내용·세션 이름은 적지 않습니다.
pub(crate) fn backfill(tx: &Connection) -> Result<BackfillReport, HubError> {
    let rows: Vec<(i64, i64, String, String, String)> = {
        let mut stmt = tx.prepare(SELECT_BACKFILL_CANDIDATES)?;
        let mapped = stmt.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?;
        mapped.collect::<Result<Vec<_>, rusqlite::Error>>()?
    };

    let mut report = BackfillReport::default();
    for (host_id, seq_i64, session_id, ts_str, data_json) in rows {
        report.scanned += 1;
        let Ok(seq) = u64::try_from(seq_i64) else {
            report.skipped += 1;
            continue;
        };
        let Ok(ts) = Timestamp::parse(&ts_str) else {
            report.skipped += 1;
            continue;
        };
        let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&data_json) else {
            report.skipped += 1;
            continue;
        };
        if link_receiver(tx, host_id, seq, &session_id, ts, &data)?.is_some() {
            report.linked += 1;
        } else {
            report.skipped += 1;
        }
    }
    tracing::info!(
        scanned = report.scanned,
        linked = report.linked,
        skipped = report.skipped,
        "backfilled cross-session message links"
    );
    Ok(report)
}

/// 보관 기간이 지난 링크를 지웁니다(`events`와 같은 기간). 지운 행 수를 돌려줍니다.
pub(super) fn prune(tx: &Connection, cutoff: Timestamp) -> Result<usize, HubError> {
    Ok(tx.execute("DELETE FROM session_links WHERE ts < ?1", [column(cutoff)])?)
}

/// [`EmittedLink`]를 SSE `activity` 이벤트 본문으로 바꿉니다.
///
/// `title`에는 `last_prompt_excerpt`를 넘기지 않아 메시지 본문이나 원문 태그가 제목으로
/// 새어 나오지 않게 합니다.
pub(super) fn to_activity_event(
    conn: &Connection,
    emitted: &EmittedLink,
) -> Result<Option<ActivityEvent>, HubError> {
    let row: Option<(String, Option<String>, Option<String>)> = conn
        .prepare_cached(
            "SELECT h.name, s.name, s.project
             FROM hosts h
             LEFT JOIN sessions s ON s.session_id = ?2
             WHERE h.host_id = ?1",
        )?
        .query_row(
            params![emitted.receiver_host_id, emitted.meta.receiver_session],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((host, session_name, project)) = row else {
        return Ok(None);
    };
    let item = ActivityItem::session_message(
        emitted.ts,
        emitted.receiver_event_seq,
        host,
        emitted.meta.clone(),
    );
    Ok(Some(ActivityEvent::new(
        item,
        session_name.as_deref(),
        None,
        project.as_deref(),
    )))
}

/// `GET /api/v1/links`의 DB 조회입니다.
fn query_links(
    conn: &Connection,
    now: Timestamp,
    from: Timestamp,
    to: Timestamp,
    session: Option<&str>,
) -> Result<LinksResponse, HubError> {
    let limit = i64::try_from(LINKS_MAX + 1).unwrap_or(i64::MAX);
    let mut stmt = conn.prepare_cached(SELECT_LINKS_PAGE)?;
    let rows = stmt.query_map(
        params![column(from), column(to), session, limit],
        link_row_from_sql,
    )?;
    let mut links = rows.collect::<Result<Vec<_>, rusqlite::Error>>()?;
    let truncated = links.len() > LINKS_MAX;
    if truncated {
        links.truncate(LINKS_MAX);
    }
    Ok(LinksResponse {
        from,
        to,
        server_time: now,
        links,
        truncated,
    })
}

fn link_row_from_sql(row: &Row<'_>) -> rusqlite::Result<LinkRow> {
    let id: i64 = row.get(0)?;
    let ts = required_timestamp(row, 1)?;
    let receiver_session: String = row.get(2)?;
    let rs_name: Option<String> = row.get(3)?;
    let rs_project: Option<String> = row.get(4)?;
    let receiver_host: Option<String> = row.get(5)?;
    let sender_session: Option<String> = row.get(6)?;
    let ss_name: Option<String> = row.get(7)?;
    let ss_project: Option<String> = row.get(8)?;
    let sender_host: Option<String> = row.get(9)?;
    let sender_label: String = row.get(10)?;
    let sender_kind_str: String = row.get(11)?;
    let sender_ref: String = row.get(12)?;
    let matched_by_str: String = row.get(13)?;
    let receiver_known: bool = row.get(14)?;
    let sender_known: bool = row.get(15)?;

    let sender_kind =
        SenderKind::parse(&sender_kind_str).ok_or_else(|| unreadable(11, "unknown sender_kind"))?;
    let matched_by =
        MatchedBy::parse(&matched_by_str).ok_or_else(|| unreadable(13, "unknown matched_by"))?;

    let receiver_name = receiver_known.then(|| {
        session_display_name(&receiver_session, rs_name.as_deref(), rs_project.as_deref())
    });
    let sender_name = sender_session
        .as_deref()
        .filter(|_| sender_known)
        .map(|sid| session_display_name(sid, ss_name.as_deref(), ss_project.as_deref()));

    Ok(LinkRow {
        id,
        ts,
        receiver_session,
        receiver_name,
        receiver_host,
        sender_session,
        sender_name,
        sender_host,
        sender_label,
        sender_kind,
        sender_ref,
        matched_by,
    })
}

/// `GET /api/v1/activity`에 합칠 `session_message` 항목을 읽습니다.
///
/// 창 `(from, to]` 안에서 최신 것부터 최대 [`ITEMS_MAX`] + 1개를 읽습니다.
pub(super) fn activity_items(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
    session: Option<&str>,
    host: Option<&str>,
    project: Option<&str>,
) -> Result<Vec<ActivityItem>, HubError> {
    let limit = i64::try_from(ITEMS_MAX + 1).unwrap_or(i64::MAX);
    let mut stmt = conn.prepare_cached(SELECT_ACTIVITY_LINKS)?;
    let rows = stmt.query_map(
        params![column(from), column(to), session, host, project, limit],
        activity_item_from_row,
    )?;
    Ok(rows.collect::<Result<Vec<_>, rusqlite::Error>>()?)
}

fn activity_item_from_row(row: &Row<'_>) -> rusqlite::Result<ActivityItem> {
    let link_id: i64 = row.get(0)?;
    let at = required_timestamp(row, 1)?;
    let seq_i64: i64 = row.get(2)?;
    let seq = u64::try_from(seq_i64).map_err(|_| unreadable(2, "negative receiver_event_seq"))?;
    let receiver_session: String = row.get(3)?;
    let sender_session: Option<String> = row.get(4)?;
    let sender_label: String = row.get(5)?;
    let sender_kind_str: String = row.get(6)?;
    let matched_by_str: String = row.get(7)?;
    let host: String = row.get(8)?;

    let sender_kind =
        SenderKind::parse(&sender_kind_str).ok_or_else(|| unreadable(6, "unknown sender_kind"))?;
    let matched_by =
        MatchedBy::parse(&matched_by_str).ok_or_else(|| unreadable(7, "unknown matched_by"))?;

    Ok(ActivityItem::session_message(
        at,
        seq,
        host,
        SessionMessageMeta {
            link_id,
            receiver_session,
            sender_session,
            sender_label,
            sender_kind,
            matched_by,
        },
    ))
}

/// 구조 맵(`GET /api/v1/map`·`/api/v1/map.svg`)의 엣지 계산에 쓸 링크를 읽습니다.
///
/// 기준 시각 `at` 전 24시간(`[from, to]`)에서 최대 [`LINKS_MAX`]행을 시각순으로 읽습니다.
/// 이미 잠금을 잡은 상태의 `&Connection`을 받으므로 교착이 없습니다.
pub(super) fn map_links(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
) -> Result<Vec<MapLink>, HubError> {
    let limit = i64::try_from(LINKS_MAX).unwrap_or(i64::MAX);
    let mut stmt = conn.prepare_cached(SELECT_MAP_LINKS)?;
    let rows = stmt.query_map(params![column(from), column(to), limit], map_link_from_row)?;
    Ok(rows.collect::<Result<Vec<_>, rusqlite::Error>>()?)
}

fn map_link_from_row(row: &Row<'_>) -> rusqlite::Result<MapLink> {
    let ts = required_timestamp(row, 0)?;
    let matched_str: String = row.get(4)?;
    let matched_by =
        MatchedBy::parse(&matched_str).ok_or_else(|| unreadable(4, "unknown matched_by"))?;
    Ok(MapLink {
        ts,
        receiver_session: row.get(1)?,
        sender_session: row.get(2)?,
        sender_label: row.get(3)?,
        matched_by,
    })
}

fn unreadable(index: usize, reason: &str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        index,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::other(format!("{reason} (column {index})"))),
    )
}
