//! 세션 상세 화면과 "확인함"이 쓰는 저장소 메서드 (docs/tasks/m2.md §2, §3).
//!
//! - [`Store::ack`]: `dead`·`errored` 세션에 `acked_at`을 적습니다.
//! - [`Store::session_detail`]: 목록의 세션 JSON에 계보·기기·이어 가기 명령을 더합니다.
//! - [`Store::session_events`]: 한 세션의 이벤트를 최신 것부터 쪽마다 읽습니다. `data`는
//!   허용 목록([`EVENT_DATA_FIELDS`])의 필드만 내보냅니다.
//! - [`Store::projects`]: 프로젝트 필터의 선택지입니다.

use std::collections::HashSet;
use std::collections::VecDeque;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::state::SessionState;
use ccwatch_core::state::SessionView;
use rusqlite::Connection;
use rusqlite::OptionalExtension;
use rusqlite::TransactionBehavior;
use rusqlite::params;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::error::HubError;
use crate::sse::SseMessage;
use crate::store::EVENT_DATA_FIELDS;
use crate::store::LINEAGE_LIMIT;
use crate::store::Store;
use crate::store::host_json;
use crate::store::load_host;
use crate::store::load_session;
use crate::store::save_session;
use crate::store::session_json;

/// "확인함" 요청의 결과입니다.
#[derive(Debug, Clone)]
pub enum AckOutcome {
    /// 표시했습니다. 세션 JSON입니다(목록의 한 행과 같은 모양).
    Acked(Value),
    /// `dead`·`errored`가 아닌 세션입니다. 지금 저장된 상태의 이름입니다.
    NotDeadOrErrored(String),
    /// 그런 세션이 없습니다.
    NotFound,
}

/// 상세 화면이 읽는 이벤트 한 쪽입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventsPage {
    /// 최신 것부터 최대 `limit`건입니다.
    pub events: Vec<Value>,
    /// 더 오래된 이벤트가 있을 때, 다음 쪽을 요청할 `before_seq`입니다.
    pub next_before_seq: Option<i64>,
}

/// 계보를 너비 우선으로 훑는 동안 방문하는 세션 수의 상한입니다.
///
/// [`LINEAGE_LIMIT`]보다 넉넉히 두어 순서를 정할 수 있으면서, 수천 개의 자손이
/// 붙어 있어도 전부 읽지는 않습니다.
const LINEAGE_SCAN_LIMIT: usize = LINEAGE_LIMIT * 4;

impl Store {
    /// 세션을 "확인함"으로 표시합니다(M2 §2).
    ///
    /// `dead`·`errored`인 세션에만 `acked_at`을 적습니다. 이미 표시했으면 그대로
    /// 두고(시각을 바꾸지 않습니다) 바뀐 것을 알리지 않습니다. 표시하면 `session` SSE
    /// 메시지를 냅니다.
    pub fn ack(&self, session_id: &str, now: Timestamp) -> Result<AckOutcome, HubError> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(mut session) = load_session(&tx, session_id)? else {
            return Ok(AckOutcome::NotFound);
        };
        if !matches!(
            session.view.state,
            SessionState::Dead | SessionState::Errored
        ) {
            return Ok(AckOutcome::NotDeadOrErrored(
                session.view.state.as_str().to_owned(),
            ));
        }
        let already = session.acked_at.is_some();
        if !already {
            session.acked_at = Some(now);
            save_session(&tx, &session)?;
        }
        let host = load_host(&tx, session.host_id)?;
        let pending = super::actions::pending_actions(&tx)?;
        let mut json = session_json(
            &session,
            &host,
            now,
            self.idle_after,
            pending.get(&session.view.session_id),
            super::children_of_session(&tx, &session)?,
        );
        // 목록의 행과 같은 모양으로 맞춥니다. 토큰 사용량(M8)도 행이 있을 때만
        // 붙습니다.
        if let Some(usage) = super::usage::usage_of_session(&tx, &self.usage_providers, session_id)?
        {
            json["usage"] = usage;
        }
        tx.commit()?;
        if !already {
            self.publish(SseMessage::session(&json));
        }
        Ok(AckOutcome::Acked(json))
    }

    /// 세션 상세 화면이 읽는 JSON입니다(M2 §3). 없는 세션이면 `None`입니다.
    ///
    /// 목록의 한 행과 같은 모양에 세 가지를 더합니다.
    ///
    /// - `lineage`: `parent_session_id`로 이어진 세션들의 목록입니다. 조상(뿌리부터)，
    ///   그 세션 자신, 자손(오래된 것부터) 순서입니다. 순환이 있으면 반복되는 id에서
    ///   멈추고 [`LINEAGE_LIMIT`]건까지만 담습니다.
    /// - `host_info`: 기기 행입니다. 목록의 `host`(기기 이름 문자열)와 겹치지 않으려고
    ///   다른 이름을 썼습니다.
    /// - `actions`(M3): 이 세션의 최근 원격 조작 20건입니다. 새 것이 앞에 옵니다.
    /// - `attach_command`(M3): 가장 최근에 성공한 resume이 연 tmux 세션이 있을 때만
    ///   있는 키입니다(`ssh <host> -t tmux -L ccwatch attach -t <세션>`).
    /// - `resume_command`: `ssh <host> 'claude --resume <session_id>'`. 표시용입니다.
    ///
    /// 목록의 행과 같은 모양이라 M9 2단계의 `kind`·`parent_session_id`와, 자식이 있을
    /// 때만 `children`(자식 수, 그중 살아 있는 수)도 있습니다. `lineage`가 자식·조상을
    /// 목록으로 보여 주고, `children`은 그 수만 셉니다.
    pub fn session_detail(
        &self,
        session_id: &str,
        now: Timestamp,
    ) -> Result<Option<Value>, HubError> {
        let (mut json, live, last_end) = {
            let conn = self.lock();
            let Some(session) = load_session(&conn, session_id)? else {
                return Ok(None);
            };
            // 지금 살아 있지 않은 세션에는 붙을 tmux 세션이 없습니다(M4 §5).
            let live = !matches!(session.view.state, SessionState::Ended | SessionState::Dead);
            let last_end = session.last_ended_at;
            let host = load_host(&conn, session.host_id)?;
            let pending = super::actions::pending_actions(&conn)?;
            let mut json = session_json(
                &session,
                &host,
                now,
                self.idle_after,
                pending.get(&session.view.session_id),
                super::children_of_session(&conn, &session)?,
            );
            json["lineage"] = Value::Array(lineage(&conn, session_id)?);
            json["host_info"] = host_json(&conn, &host)?;
            json["resume_command"] = Value::String(resume_command(&host.name, session_id));
            // 토큰 사용량(M8): 모델별 합계입니다. 사용량 행이 있을 때만 키가 있습니다.
            if let Some(usage) =
                super::usage::usage_of_session(&conn, &self.usage_providers, session_id)?
            {
                json["usage"] = usage;
            }
            (json, live, last_end)
        };
        // 조작 이력과 붙기 명령은 자기 메서드가 제각기 잠금을 잡아 읽습니다. 위의
        // 잠금을 풀어 둔 뒤에 불러야 다시 잠그는 일이 없습니다.
        json["actions"] = json!(self.session_actions(session_id)?);
        // 살아 있고, 성공한 resume이 마지막 끝보다 나중일 때만 붙기 명령을 줍니다.
        if live && let Some(tmux_session) = self.attach_session(session_id, last_end)? {
            json["attach_command"] = Value::String(attach_command(
                json["host"].as_str().unwrap_or_default(),
                &tmux_session,
            ));
        }
        Ok(Some(json))
    }

    /// 한 세션의 이벤트를 최신 것부터 읽습니다(M2 §3). 없는 세션이면 `None`입니다.
    ///
    /// `before_seq`가 있으면 그 `seq`보다 오래된 것만 읽습니다(쪽 나누기). `data`는
    /// [`EVENT_DATA_FIELDS`]의 문자열 필드만 내보내고, 없는 필드는 `null`입니다.
    /// `data`의 다른 키는 어떤 것도 나가지 않습니다.
    pub fn session_events(
        &self,
        session_id: &str,
        before_seq: Option<i64>,
        limit: usize,
    ) -> Result<Option<EventsPage>, HubError> {
        let conn = self.lock();
        if load_session(&conn, session_id)?.is_none() {
            return Ok(None);
        }
        // 하나 더 읽어 더 오래된 이벤트가 있는지 알아냅니다.
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let fetch = limit.saturating_add(1);
        let mut stmt = conn.prepare_cached(
            "SELECT seq, ts, received_at, event, data_json FROM events
             WHERE session_id = ?1 AND (?2 IS NULL OR seq < ?2)
             ORDER BY seq DESC
             LIMIT ?3",
        )?;
        let rows: Vec<(i64, String, String, String, String)> = stmt
            .query_map(params![session_id, before_seq, fetch], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?
            .collect::<Result<Vec<_>, rusqlite::Error>>()?;
        let more = rows.len() > usize::try_from(limit).unwrap_or(usize::MAX);
        let kept: Vec<_> = rows
            .into_iter()
            .take(usize::try_from(limit).unwrap_or(0))
            .collect();
        let next_before_seq = if more {
            kept.last().map(|row| row.0)
        } else {
            None
        };
        Ok(Some(EventsPage {
            events: kept
                .into_iter()
                .map(|(seq, ts, received_at, event, data)| {
                    event_json(seq, &ts, &received_at, &event, &data)
                })
                .collect(),
            next_before_seq,
        }))
    }

    /// 프로젝트 필터의 선택지입니다: 세션에 들어 있는 `project` 값의 목록입니다.
    pub fn projects(&self) -> Result<Vec<String>, HubError> {
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT project FROM sessions WHERE project IS NOT NULL ORDER BY project",
        )?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<Result<Vec<_>, rusqlite::Error>>()?)
    }
}

/// `ssh <host> 'claude --resume <session_id>'`입니다. 표시용이며 실행하지 않습니다.
///
/// 기기 이름이나 세션 id에 셸에서 특별한 뜻인 글자가 있면 작은따옴표로 감쌉니다.
pub fn resume_command(host: &str, session_id: &str) -> String {
    format!(
        "ssh {} 'claude --resume {}'",
        shell_word(host),
        shell_word(session_id)
    )
}

/// `ssh <host> -t tmux -L ccwatch attach -t <tmux 세션>`입니다(M3 §4). 표시용입니다.
///
/// 성공한 resume이 연 tmux 세션에 붙는 명령입니다. 소켓은 전용 소켓 `ccwatch`로
/// 고정입니다. 기기 이름에 셸에서 특별한 뜻인 글자가 있으면 작은따옴표로 감쌉니다.
/// tmux 세션 이름은 `ccw-<8자 16진수>`라 덧씌울 필요가 없지만 같은 도우미를 씁니다.
pub fn attach_command(host: &str, tmux_session: &str) -> String {
    format!(
        "ssh {} -t tmux -L {} attach -t {}",
        shell_word(host),
        ccwatch_core::wire::TMUX_SOCKET,
        shell_word(tmux_session)
    )
}

/// 셸에서 한 단어로 안전하게 쓰기 위한 꼴입니다.
///
/// 영숫자와 `. _ - % + , : = @`만으로 이루어진 글은 그대로 둡니다. 그 밖의 글자가
/// 하나라도 있으면 작은따옴표로 감싸고, 그 안의 작은따옴표는 `'\''`로 씁니다.
fn shell_word(word: &str) -> String {
    let safe = !word.is_empty()
        && word
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-%+,:=@".contains(&byte));
    if safe {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// 상세 화면용 이벤트 한 건입니다. `data`에서 허용 목록의 문자열 필드만 가져옵니다.
fn event_json(seq: i64, ts: &str, received_at: &str, event: &str, data_json: &str) -> Value {
    let data: Value = serde_json::from_str(data_json).unwrap_or(Value::Null);
    let mut out = Map::new();
    out.insert("seq".to_owned(), json!(seq));
    out.insert("ts".to_owned(), json!(ts));
    out.insert("received_at".to_owned(), json!(received_at));
    out.insert("event".to_owned(), json!(event));
    for field in EVENT_DATA_FIELDS {
        // 글이어야 하는 필드가 다른 자료형으로 저장돼 있으면 내보내지 않습니다.
        let value = data
            .get(field)
            .filter(|value| value.is_string())
            .cloned()
            .unwrap_or(Value::Null);
        out.insert((*field).to_owned(), value);
    }
    Value::Object(out)
}

/// 계보: 조상(뿌리부터), 세션 자신, 자손(오래된 것부터)입니다.
fn lineage(conn: &Connection, session_id: &str) -> Result<Vec<Value>, HubError> {
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(session_id.to_owned());

    // 조상: 부모를 거슬러 올라갑니다(가까운 것부터 담깁니다). 이미 본 id가 다시
    // 나오면(순환) 멈춥니다.
    let mut ancestors: Vec<Value> = Vec::new();
    let mut current = session_id.to_owned();
    while ancestors.len() < LINEAGE_LIMIT {
        let Some(parent) = parent_of(conn, &current)? else {
            break;
        };
        if !seen.insert(parent.clone()) {
            break;
        }
        let Some(item) = lineage_item(conn, &parent)? else {
            break;
        };
        current = parent;
        ancestors.push(item);
    }
    // `ancestors`에는 가까운 조상부터 담겨 있습니다. 상한을 넘으면 먼 조상을
    // 버립니다. 세션 자신의 자리를 하나 남겨 둡니다.
    ancestors.truncate(LINEAGE_LIMIT - 1);
    ancestors.reverse();
    let mut items = ancestors;
    if let Some(item) = lineage_item(conn, session_id)?
        && items.len() < LINEAGE_LIMIT
    {
        items.push(item);
    }

    // 자손: 너비 우선으로 모은 뒤 오래된 것부터 정렬합니다. `started_at`은 길이가 고정된
    // RFC 3339 문자열이라 글자순 정렬이 시각순서입니다.
    let mut descendants: Vec<(String, Value)> = Vec::new();
    let mut queue = VecDeque::from([session_id.to_owned()]);
    'walk: while let Some(id) = queue.pop_front() {
        for child in children_of(conn, &id)? {
            if !seen.insert(child.clone()) {
                continue;
            }
            if let Some(item) = lineage_item(conn, &child)? {
                queue.push_back(child.clone());
                descendants.push((child, item));
                if descendants.len() >= LINEAGE_SCAN_LIMIT {
                    break 'walk;
                }
            }
        }
    }
    descendants.sort_by(|a, b| {
        a.1["started_at"]
            .as_str()
            .cmp(&b.1["started_at"].as_str())
            .then_with(|| a.0.cmp(&b.0))
    });
    for (_, item) in descendants {
        if items.len() >= LINEAGE_LIMIT {
            break;
        }
        items.push(item);
    }
    Ok(items)
}

/// `session_id`의 부모 세션 id입니다. 없으면 `None`입니다.
///
/// 상세 화면의 계보와 하위 실행의 순환 검사(M9 2단계, `store.rs`)가 같은 읽기를 씁니다.
pub(super) fn parent_of(conn: &Connection, session_id: &str) -> Result<Option<String>, HubError> {
    let parent: Option<Option<String>> = conn
        .query_row(
            "SELECT parent_session_id FROM sessions WHERE session_id = ?1",
            [session_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(parent.flatten())
}

/// `session_id`를 부모로 둔 세션 id들입니다. 오래된 것부터입니다.
fn children_of(conn: &Connection, session_id: &str) -> Result<Vec<String>, HubError> {
    let mut stmt = conn.prepare_cached(
        "SELECT session_id FROM sessions WHERE parent_session_id = ?1
         ORDER BY started_at, session_id",
    )?;
    let rows = stmt.query_map([session_id], |row| row.get(0))?;
    Ok(rows.collect::<Result<Vec<_>, rusqlite::Error>>()?)
}

/// 계보 목록의 한 항목입니다. 없는 세션이면 `None`입니다.
fn lineage_item(conn: &Connection, session_id: &str) -> Result<Option<Value>, HubError> {
    let row: Option<(String, String, Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT view_json, started_at, ended_at, lineage_kind FROM sessions
             WHERE session_id = ?1",
            [session_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    let Some((stored, started_at, ended_at, lineage_kind)) = row else {
        return Ok(None);
    };
    let view = SessionView::from_json(&stored).map_err(|source| HubError::StoredView {
        session_id: session_id.to_owned(),
        source,
    })?;
    Ok(Some(json!({
        "session_id": session_id,
        "name": view.name,
        "state": view.state,
        "lineage_kind": lineage_kind,
        "started_at": started_at,
        "ended_at": ended_at,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::EVENTS_PAGE_MAX;

    #[test]
    fn the_resume_command_is_the_design_shape_for_ordinary_names() {
        assert_eq!(
            resume_command("mac-b", "caafa479-2eb5-46ea-a355-7cb7625fe2e2"),
            "ssh mac-b 'claude --resume caafa479-2eb5-46ea-a355-7cb7625fe2e2'"
        );
        assert_eq!(
            resume_command("mac-c", "s-1"),
            "ssh mac-c 'claude --resume s-1'"
        );
    }

    #[test]
    fn the_attach_command_uses_the_dedicated_tmux_socket() {
        assert_eq!(
            attach_command("mac-b", "ccw-0a1b2c3d"),
            "ssh mac-b -t tmux -L ccwatch attach -t ccw-0a1b2c3d"
        );
        // 기기 이름에 셸에서 특별한 뜻인 글자가 있면 감쌉니다.
        assert_eq!(
            attach_command("my mac", "ccw-0a1b2c3d"),
            "ssh 'my mac' -t tmux -L ccwatch attach -t ccw-0a1b2c3d"
        );
        assert_eq!(
            attach_command("it's", "ccw-00000000"),
            "ssh 'it'\\''s' -t tmux -L ccwatch attach -t ccw-00000000"
        );
    }

    #[test]
    fn shell_metacharacters_are_quoted() {
        assert_eq!(shell_word("plain.host-1"), "plain.host-1");
        assert_eq!(shell_word(""), "''");
        assert_eq!(shell_word("ws l"), "'ws l'");
        assert_eq!(shell_word("a;b"), "'a;b'");
        assert_eq!(shell_word("it's"), "'it'\\''s'");
        assert_eq!(shell_word("$(rm -rf /)"), "'$(rm -rf /)'");
        assert_eq!(shell_word("한글"), "'한글'");
    }

    #[test]
    fn event_json_keeps_only_the_whitelisted_fields() {
        // 허용 목록 밖의 키(`permission_mode`, `prompt_id`, `message`, `tool_input`)와
        // 글이 아닌 값(`error: 42`)은 나가지 않습니다.
        let data = r#"{"tool_name":"Bash","permission_mode":"default","prompt_id":"p1","message":"SECRET","tool_input":{"command":"SECRET"},"error":42,"source":"startup"}"#;
        let json = event_json(
            7,
            "2026-12-05T00:00:00.000Z",
            "2026-12-05T00:00:01.000Z",
            "PreToolUse",
            data,
        );
        assert_eq!(
            json,
            json!({
                "seq": 7,
                "ts": "2026-12-05T00:00:00.000Z",
                "received_at": "2026-12-05T00:00:01.000Z",
                "event": "PreToolUse",
                "tool_name": "Bash",
                "notification_type": null,
                "agent_type": null,
                "source": "startup",
                "reason": null,
                "error": null,
                "prompt_excerpt": null,
                "prompt_kind": null,
            })
        );
        let text = json.to_string();
        for secret in [
            "SECRET",
            "permission_mode",
            "prompt_id",
            "message",
            "tool_input",
        ] {
            assert!(!text.contains(secret), "{secret} leaked: {text}");
        }
        // 깨진 `data`도 이벤트는 내보냅니다.
        let json = event_json(1, "t", "r", "Stop", "not json");
        assert_eq!(json["event"], "Stop");
        assert_eq!(json["tool_name"], Value::Null);
        assert_eq!(
            json.as_object().map(Map::len),
            Some(EVENT_DATA_FIELDS.len() + 4)
        );
        const {
            assert!(EVENTS_PAGE_MAX >= crate::store::EVENTS_PAGE_DEFAULT);
        }
    }
}
