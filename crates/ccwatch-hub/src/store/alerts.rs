//! 알림 행 (docs/tasks/m2.md §5): 상태 변화와 **같은 트랜잭션 안에서** 큐에 넣기,
//! 보내는 작업자(`notify::sender`)를 위한 읽기와 갱신, 화면이 읽는 알림 기록.
//!
//! # 한 번만, 그러나 확실히
//!
//! 알림은 [`episode`]의 키로 `INSERT OR IGNORE`로 들어갑니다. 키는 "어떤 상태가 언제
//! 시작됐는지"를 담고 있어, 같은 상태가 다시 평가돼도(허브 재시작 뒤의 첫 하트비트,
//! 같은 트랜잭션의 다시 적용) 두 번째부터는 무시됩니다.
//!
//! # 오래된 상태는 알리지 않음
//!
//! 허브가 오래 죽어 있었으면 그동안 쌓인 이벤트가 한꺼번에 들어옵니다. 그 상태들의
//! `state_since`는 이미 한 시간 넘게 오래된 것이어서, 지금 알리면 쓸데없는 알림이
//! 몰려옵니다. 그래서 상태가 생긴 순간(승인 대기라면 임계값을 넘은 순간)이
//! [`BACKLOG_LIMIT`]보다 오래됐으면 넣지 않습니다. 허브 스스로 정하는 `dead`·
//! `offline`·`online`은 "지금"이 그 순간이므로 늘 알립니다.

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::state::SessionView;
use rusqlite::Connection;
use rusqlite::OptionalExtension;
use rusqlite::Row;
use rusqlite::TransactionBehavior;
use rusqlite::params;
use serde_json::Value;
use serde_json::json;
use time::Duration;
use time::OffsetDateTime;
use tokio::sync::mpsc;

use crate::error::HubError;
use crate::notify::AlertKind;
use crate::notify::Wake;
use crate::notify::episode::episode;
use crate::notify::message::ActionFacts;
use crate::notify::message::Facts;
use crate::notify::message::Message;
use crate::notify::message::compose;

use super::SessionKind;
use super::Store;
use super::column;

/// 이보다 오래된 상태는 알리지 않습니다(명세: 1시간).
pub const BACKLOG_LIMIT: Duration = Duration::hours(1);

/// 알림 행의 상태입니다. 보내는 작업자만 바꿉니다.
const STATUS_PENDING: &str = "pending";
const STATUS_SENT: &str = "sent";
const STATUS_FAILED: &str = "failed";
const STATUS_SUPPRESSED: &str = "suppressed";

const INSERT_ALERT: &str = "INSERT OR IGNORE INTO notifications
    (episode, kind, session_id, host_id, created_at, status)
    VALUES (?1, ?2, ?3, ?4, ?5, 'pending')";

const SELECT_PENDING: &str = "SELECT n.rowid, n.episode, n.kind, n.attempts, n.session_id,
       h.name, s.project, s.view_json
    FROM notifications n
    LEFT JOIN hosts h ON h.host_id = n.host_id
    LEFT JOIN sessions s ON s.session_id = n.session_id
    WHERE n.status = 'pending'
    ORDER BY n.rowid
    LIMIT ?1";

/// 마지막으로 보낸 요약 뒤에 생략된, 세션·기기 알림의 수입니다.
const UNSUMMARIZED_COUNT: &str = "SELECT COUNT(*) FROM notifications
    WHERE status = 'suppressed' AND kind <> 'summary'
      AND rowid > COALESCE((SELECT rowid FROM notifications
        WHERE kind = 'summary' AND status = 'sent'
        ORDER BY rowid DESC LIMIT 1), 0)";

/// [`UNSUMMARIZED_COUNT`]와 같되 `?1`번 행 앞에서만 셉니다. 요약 행의 글을 쓸 때와
/// 알림 기록을 읽을 때 씁니다. 기준이 되는 "마지막으로 보낸 요약"은 `?1`번 행 **앞의**
/// 것입니다. 그래야 이미 보낸 요약 행을 읽을 때 자기 자신을 기준으로 삼지 않습니다.
/// 요약 행이 만들어진 뒤에 생략된 알림은 다음 요약에 듭니다.
const UNSUMMARIZED_BEFORE: &str = "SELECT COUNT(*) FROM notifications
    WHERE status = 'suppressed' AND kind <> 'summary'
      AND rowid > COALESCE((SELECT rowid FROM notifications
        WHERE kind = 'summary' AND status = 'sent' AND rowid < ?1
        ORDER BY rowid DESC LIMIT 1), 0)
      AND rowid < ?1";

/// 아직 요약에 포함되지 않은 생략 행 가운데 가장 최근 행의 `rowid`입니다.
const UNSUMMARIZED_LAST: &str = "SELECT COALESCE(MAX(rowid), 0) FROM notifications
    WHERE status = 'suppressed' AND kind <> 'summary'
      AND rowid > COALESCE((SELECT rowid FROM notifications
        WHERE kind = 'summary' AND status = 'sent'
        ORDER BY rowid DESC LIMIT 1), 0)";

/// 저장소가 알림을 큐에 넣기 위해 알아야 하는 것들입니다.
///
/// [`mpsc::Sender`]는 봉쇄 채널입니다. 저장소는 절대 보내기를 기다리지 않고
/// `try_send`만 하므로, 채널이 가득 차도 이벤트·하트비트 처리는 멈추지 않습니다.
#[derive(Debug)]
pub struct AlertOptions {
    /// "기기 다시 연결됨"도 알릴지 여부입니다.
    pub recovery: bool,
    /// 상세 화면의 주소입니다. 링크를 만들 때만 씁니다.
    pub ui_base_url: Option<String>,
    /// 승인 대기 알림의 기준 시간입니다.
    pub approval_after: Duration,
    /// 임시 실행(`kind = headless`) 세션의 죽음·오류·승인 대기도 알릴지입니다
    /// (M9 2단계, `hub.toml`의 `[notify] headless`). 기본은 꺼짐입니다.
    pub headless: bool,
    /// 보내는 작업자를 깨우는 채널입니다.
    pub wake: mpsc::Sender<Wake>,
}

/// 보내는 작업자가 행에 적는 결과입니다. `attempts`는 **끝낸 시도의 수**입니다(성공한
/// 시도도 셉니다). 아직 끝내지 못한 행에서는 실패한 시도의 수입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlertResult {
    /// 모든 sink가 받았습니다.
    Sent {
        /// 끝낸 시도의 수입니다. 처음에 성공했으면 1입니다.
        attempts: u32,
    },
    /// 받지 못한 sink가 있습니다. `attempts`번 시도했고 잠시 뒤 다시 보냅니다.
    Retry {
        /// 지금까지 실패한 시도의 수입니다.
        attempts: u32,
        /// 주소가 들어 있지 않은 실패의 설명입니다.
        last_error: String,
    },
    /// 다시 보내기까지 모두 실패했습니다.
    Failed {
        /// 시도한 횟수입니다.
        attempts: u32,
        /// 주소가 들어 있지 않은 실패의 설명입니다.
        last_error: String,
    },
    /// 속도 제한으로 보내지 않았습니다.
    Suppressed,
}

/// 큐에 넣을 알림 하나입니다([`Store::queue_alert`]의 인자를 모은 것입니다).
pub(crate) struct NewAlert<'a> {
    /// 알림 종류입니다.
    pub kind: AlertKind,
    /// 에피소드 키의 대상입니다(세션 id 또는 기기 이름).
    pub subject: &'a str,
    /// 에피소드 키의 시각입니다(저장된 열 그대로의 문자열).
    pub at: &'a str,
    /// 세션 알림이면 세션 id입니다.
    pub session_id: Option<&'a str>,
    /// 알림이 기기 하나에 관한 것이면 그 기기의 id입니다.
    pub host_id: Option<i64>,
    /// 세션 알림이면 그 세션의 진입점(`sessions.entrypoint`)입니다. 기기 알림이거나
    /// 조작 행처럼 세션의 진입점을 곁에 두지 않은 곳에서는 `None`입니다. 임시 실행
    /// 가림([`AlertKind::muted_for_headless`])이 쓰며, `None`은 진입점 기준으로는
    /// 대화형으로 셉니다.
    pub entrypoint: Option<&'a str>,
    /// 세션 알림이면 그 세션의 계보 종류(`sessions.lineage_kind`)입니다. 기기 알림이거나
    /// 세션의 계보를 곁에 두지 않은 곳에서는 `None`입니다. `entrypoint`와 함께
    /// [`SessionKind::of`]로 임시 실행 여부를 정합니다(`spawned`이면 임시 실행).
    pub lineage_kind: Option<&'a str>,
}

/// 지금 보내야 하는 알림 행과 그 글입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingMessage {
    /// 에피소드 키입니다.
    pub episode: String,
    /// 알림 종류입니다. 모르는 종류의 행은 `None`입니다.
    pub kind: Option<AlertKind>,
    /// 지금까지 실패한 시도의 수입니다.
    pub attempts: u32,
    /// 세션 알림이면 세션 id입니다. 기기 알림·요약은 세션과 묶여 있지 않아 `None`입니다.
    /// 알림에 버튼을 달 때(M5 3단계 §3.2) 대상 세션을 알기 위해 씁니다.
    pub session_id: Option<String>,
    /// 알림 글입니다.
    pub message: Message,
}

/// 상태가 생긴(또는 임계값을 넘은) 순간 `moment`가 [`BACKLOG_LIMIT`]보다 오래됐는지
/// 알려 줍니다. 허브 시계 `now`를 기준으로 셉니다.
pub(crate) fn is_backlog(moment: OffsetDateTime, now: Timestamp) -> bool {
    now.as_offset_datetime() - moment > BACKLOG_LIMIT
}

/// [`SELECT_PENDING`]의 한 행입니다.
struct RawAlert {
    rowid: i64,
    episode: String,
    kind: Option<AlertKind>,
    attempts: u32,
    host: Option<String>,
    session_id: Option<String>,
    project: Option<String>,
    view: Option<SessionView>,
}

fn raw_alert_from_row(row: &Row<'_>) -> rusqlite::Result<RawAlert> {
    let kind: Option<String> = row.get(2)?;
    let stored: Option<String> = row.get(7)?;
    Ok(RawAlert {
        rowid: row.get(0)?,
        episode: row.get(1)?,
        kind: kind.as_deref().and_then(AlertKind::parse),
        attempts: u32::try_from(row.get::<_, i64>(3)?).unwrap_or(u32::MAX),
        session_id: row.get(4)?,
        host: row.get(5)?,
        project: row.get(6)?,
        // 저장된 보기를 읽을 수 없으면 세션 이름·도구 없이 기기 이름만으로 알립니다.
        view: stored
            .as_deref()
            .and_then(|stored| SessionView::from_json(stored).ok()),
    })
}

/// 아직 요약에 포함되지 않은, 생략된 알림의 수입니다.
fn unsummarized(conn: &Connection) -> Result<i64, HubError> {
    Ok(conn.query_row(UNSUMMARIZED_COUNT, [], |row| row.get(0))?)
}

/// 요약 행이 다룰 마지막 생략 행의 `rowid`입니다. 요약이 없을 알림이 없으면 0입니다.
///
/// 요약 행의 에피소드 키는 이 값입니다(`summary:<rowid>`). 요약은 언제나 더 최근의
/// 생략 행을 다루므로 키가 겹치지 않습니다. "지금까지의 요약 수"를 쓰면 보관 기간이
/// 지나 옛 요약이 지워졌을 때 남은 수와 겹쳐 끝내 요약을 넣지 못하게 됩니다.
fn unsummarized_last(conn: &Connection) -> Result<i64, HubError> {
    Ok(conn.query_row(UNSUMMARIZED_LAST, [], |row| row.get(0))?)
}

/// 아직 보내지 않은 요약 행이 있는지입니다. 있으면 또 만들지 않습니다.
fn summary_in_flight(conn: &Connection) -> Result<bool, HubError> {
    let pending: i64 = conn.query_row(
        "SELECT COUNT(*) FROM notifications WHERE kind = 'summary' AND status = 'pending'",
        [],
        |row| row.get(0),
    )?;
    Ok(pending > 0)
}

/// 알림 행 하나를 글로 씁니다.
fn render(
    conn: &Connection,
    raw: RawAlert,
    now: Timestamp,
    link_base: Option<&str>,
) -> Result<Message, HubError> {
    let session_id = raw.session_id.as_deref();
    let link = link_base.and_then(|base| session_id.map(|id| format!("{base}/#/s/{id}")));
    let view = raw.view.as_ref();
    // 원격 조작 실패의 사실(종류·상태·설명·대상)은 조작 행에 있습니다.
    let action = if raw.kind == Some(AlertKind::ActionFailed) {
        action_facts(conn, &raw.episode, view, session_id)?
    } else {
        None
    };
    let mut facts = Facts {
        kind: raw.kind,
        host: raw.host.as_deref(),
        name: view.and_then(|view| view.name.as_deref()),
        project: raw.project.as_deref(),
        cwd: view.map(|view| view.cwd.as_str()).unwrap_or_default(),
        last_tool: view.and_then(|view| view.last_tool.as_deref()),
        state_since: view.map(|view| view.state_since),
        suppressed: 0,
        link: link.as_deref(),
        action: action
            .as_ref()
            .map(|(kind, status, detail, subject)| ActionFacts {
                kind,
                status,
                detail,
                subject,
            }),
    };
    if raw.kind == Some(AlertKind::Summary) {
        let count: i64 = conn.query_row(UNSUMMARIZED_BEFORE, [raw.rowid], |row| row.get(0))?;
        facts.suppressed = u32::try_from(count).unwrap_or(u32::MAX);
    }
    Ok(compose(&facts, now))
}

/// `action_failed` 알림의 사실입니다: (종류, 끝 상태, 결과 설명, 대상 이름).
///
/// 에피소드 키(`action_failed:<action_id>:<끝난 시각`)에서 조작 id를 꺼내 조작 행을
/// 읽습니다. 조작 행이 없으면(보관 기간이 지났거나 키가 어긋나면) `None`이고 글은
/// 제목만 보냅니다.
///
/// 대상 이름은 세션 이름이고, 없으면 세션 id의 앞 8자입니다(M3 §4).
fn action_facts(
    conn: &Connection,
    episode: &str,
    view: Option<&SessionView>,
    session_id: Option<&str>,
) -> Result<Option<(String, String, String, String)>, HubError> {
    // 에피소드 키는 `action_failed:<action_id>:<끝난 시각>`입니다. 조작 id는 UUID라 `:`가
    // 없으므로 두 번째 조각이 id입니다(끝난 시각에는 `:`가 있습니다).
    let Some(action_id) = episode.split(':').nth(1).filter(|id| !id.is_empty()) else {
        return Ok(None);
    };
    let row: Option<(String, String, Option<String>)> = conn
        .query_row(
            "SELECT kind, status, result_detail FROM actions WHERE action_id = ?1",
            [action_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((kind, status, result_detail)) = row else {
        return Ok(None);
    };
    let name = view
        .and_then(|view| view.name.as_deref())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    let subject = name
        .or_else(|| session_id.map(|id| ccwatch_core::wire::short_id(id).to_owned()))
        .unwrap_or_default();
    Ok(Some((
        kind,
        status,
        result_detail.unwrap_or_default(),
        subject,
    )))
}

/// 실패의 설명에서 주소를 지웁니다.
///
/// 저장소에는 이미 주소 없는 설명만 들어갑니다. 그래도 화면과 API로 내보내기 전에 한 번
/// 더 걸러서, 어디서든 주소가 섞여 들어와도 webhook의 비밀 경로가 새지 않게 합니다.
/// `://`가 든 단어는 통째로 `[url]`로 바꿉니다.
pub(crate) fn without_urls(text: &str) -> String {
    let cleaned: Vec<&str> = text
        .split_whitespace()
        .map(|word| if word.contains("://") { "[url]" } else { word })
        .collect();
    let mut joined = cleaned.join(" ");
    if joined.chars().count() > MAX_ERROR_CHARS {
        joined = joined.chars().take(MAX_ERROR_CHARS).collect();
    }
    joined
}

/// 화면에 보이는 `last_error`의 최대 길이입니다.
const MAX_ERROR_CHARS: usize = 200;

/// 알림 기록의 한 행을 읽기 위한 중간 모양입니다.
struct HistoryRow {
    episode: String,
    kind: String,
    session_id: Option<String>,
    host: Option<String>,
    created_at: String,
    sent_at: Option<String>,
    status: String,
    attempts: i64,
    last_error: Option<String>,
    rowid: i64,
}

impl Store {
    /// 이 트랜잭션 안에서 알림을 큐에 넣습니다. 실제로 새로 들어갔으면 참입니다.
    ///
    /// 호출자는 반드시 트랜잭션이 **커밋된 뒤** [`Store::wake`]을 불러야 합니다. 커밋
    /// 전에 깨우면 보내는 작업자가 아직 없는 행을 읽습니다. 알림이 꺼져 있으면
    /// 아무것도 하지 않습니다.
    ///
    /// # 임시 실행은 기본으로 조용합니다 (M9 2단계)
    ///
    /// 임시 실행(`entrypoint == "sdk-cli"` 또는 `lineage_kind == "spawned"`)의 죽음·오류·
    /// 승인 대기는 `[notify] headless`가 켜져 있을 때만 큐에 들어갑니다. **세션 알림은
    /// 모두 이 한 곳을 지나**고 ntfy·webhook(Mattermost용 webhook과 그 글의 버튼 포함)은
    /// 큐의 행만 보내므로, 여기서 막으면 어느 sink로도 나가지 않고 알림 기록에도 남지
    /// 않습니다. 속도 제한으로 생략된 것과는 달라 "알림 N건을 생략했습니다" 요약에도
    /// 세지 않습니다. 기기 알림(`offline`·`online`), 요약, 원격 조작 실패는 세션의
    /// 종류와 무관하게 그대로 나갑니다.
    pub(crate) fn queue_alert(
        &self,
        tx: &Connection,
        alert: NewAlert<'_>,
        now: Timestamp,
    ) -> Result<bool, HubError> {
        let Some(options) = &self.alerts else {
            return Ok(false);
        };
        let NewAlert {
            kind,
            subject,
            at,
            session_id,
            host_id,
            entrypoint,
            lineage_kind,
        } = alert;
        if !options.headless
            && kind.muted_for_headless()
            && SessionKind::of(entrypoint, lineage_kind) == SessionKind::Headless
        {
            return Ok(false);
        }
        insert_alert(
            tx,
            &episode(kind, subject, at),
            kind,
            session_id,
            host_id,
            now,
        )
    }

    /// 보내는 작업자를 깨웁니다. 채널이 가득 차면 신호를 버립니다. 작업자는 남은
    /// 신호를 비운 뒤에 데이터베이스를 읽으므로 버려도 행이 묵지 않습니다.
    pub(crate) fn wake(&self) {
        if let Some(alerts) = &self.alerts {
            let _ = alerts.wake.try_send(Wake);
        }
    }

    /// 기기 `host`가 마지막 하트비트 `last_beat` 뒤에 끊겼다는 알림이 **보내졌는지**
    /// (상태 `sent`)입니다. "기기 다시 연결됨"은 끊김을 알린 뒤에만 보냅니다.
    pub(crate) fn offline_alert_sent(
        &self,
        tx: &Connection,
        host: &str,
        last_beat: &str,
    ) -> Result<bool, HubError> {
        let key = episode(AlertKind::Offline, host, last_beat);
        let status: Option<String> = tx
            .query_row(
                "SELECT status FROM notifications WHERE episode = ?1",
                [&key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(status.as_deref() == Some(STATUS_SENT))
    }

    /// 승인 대기 알림을 검사합니다(15초 주기의 티커가 부릅니다).
    ///
    /// 연락이 되는 기기의 세션 가운데 `needs_approval`가 [`AlertOptions::approval_after`]
    /// 를 넘게 계속된 것을 찾아 큐에 넣습니다. 새로 들어간 행의 수를 돌려줍니다.
    ///
    /// 임계값을 넘은 순간이 한 시간보다 오래됐으면(허브가 그동안 죽어 있었다면) 넣지
    /// 않습니다. 알림이 꺼져 있으면 아무것도 하지 않습니다. 임시 실행의 승인 대기는
    /// `[notify] headless`를 켜야만 넣습니다(`Store::queue_alert`).
    pub fn approval_alerts(&self, now: Timestamp) -> Result<usize, HubError> {
        let Some(alerts) = &self.alerts else {
            return Ok(0);
        };
        let approval_after = alerts.approval_after;
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        struct ApprovalRow {
            session_id: String,
            state_since: String,
            host_id: i64,
            entrypoint: Option<String>,
            lineage_kind: Option<String>,
        }
        let rows: Vec<ApprovalRow> = match now.checked_sub(approval_after) {
            Some(cutoff) => {
                let mut stmt = tx.prepare_cached(
                    "SELECT s.session_id, s.state_since, s.host_id, s.entrypoint, s.lineage_kind
                     FROM sessions s JOIN hosts h ON h.host_id = s.host_id
                     WHERE s.state = 'needs_approval' AND h.status = 'online'
                       AND s.state_since <= ?1",
                )?;
                let rows = stmt.query_map([column(cutoff)], |row| {
                    Ok(ApprovalRow {
                        session_id: row.get(0)?,
                        state_since: row.get(1)?,
                        host_id: row.get(2)?,
                        entrypoint: row.get(3)?,
                        lineage_kind: row.get(4)?,
                    })
                })?;
                rows.collect::<Result<Vec<_>, rusqlite::Error>>()?
            }
            // 기원 전으로는 거슬러 올라갈 수 없습니다. 비교할 컷오프가 없으면 아무것도
            // 해당하지 않습니다.
            None => Vec::new(),
        };
        let mut queued = 0;
        for row in rows {
            let Ok(since) = Timestamp::parse(&row.state_since) else {
                continue;
            };
            let crossed = since.as_offset_datetime() + approval_after;
            if is_backlog(crossed, now) {
                continue;
            }
            if self.queue_alert(
                &tx,
                NewAlert {
                    kind: AlertKind::Approval,
                    subject: &row.session_id,
                    at: &row.state_since,
                    session_id: Some(&row.session_id),
                    host_id: Some(row.host_id),
                    entrypoint: row.entrypoint.as_deref(),
                    lineage_kind: row.lineage_kind.as_deref(),
                },
                now,
            )? {
                queued += 1;
            }
        }
        tx.commit()?;
        if queued > 0 {
            self.wake();
        }
        Ok(queued)
    }

    /// 보낼 알림 행을 글과 함께 읽습니다. 오래된 것부터 최대 `limit`건입니다.
    pub fn pending_alerts(
        &self,
        limit: usize,
        now: Timestamp,
    ) -> Result<Vec<PendingMessage>, HubError> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(SELECT_PENDING)?;
        let rows: Vec<RawAlert> = stmt
            .query_map([limit], raw_alert_from_row)?
            .collect::<Result<Vec<_>, rusqlite::Error>>()?;
        let link_base = self
            .alerts
            .as_ref()
            .and_then(|alerts| alerts.ui_base_url.as_deref());
        rows.into_iter()
            .map(|raw| {
                let episode = raw.episode.clone();
                let session_id = raw.session_id.clone();
                Ok(PendingMessage {
                    episode,
                    kind: raw.kind,
                    attempts: raw.attempts,
                    session_id,
                    message: render(&conn, raw, now, link_base)?,
                })
            })
            .collect()
    }

    /// 보내기 결과를 행에 적습니다.
    ///
    /// `sent_at`은 성공한 때만 적습니다. 다시 보내는 동안에는 시도 횟수와 마지막 실패의
    /// 설명만 바뀝니다. 성공하면 실패의 설명은 지웁니다.
    pub fn record_alert(
        &self,
        alert_episode: &str,
        result: AlertResult,
        now: Timestamp,
    ) -> Result<(), HubError> {
        let (status, attempts, last_error) = match result {
            AlertResult::Sent { attempts } => (STATUS_SENT, Some(attempts), None),
            AlertResult::Suppressed => (STATUS_SUPPRESSED, None, None),
            AlertResult::Retry {
                attempts,
                last_error,
            } => (
                STATUS_PENDING,
                Some(attempts),
                Some(without_urls(&last_error)),
            ),
            AlertResult::Failed {
                attempts,
                last_error,
            } => (
                STATUS_FAILED,
                Some(attempts),
                Some(without_urls(&last_error)),
            ),
        };
        let sent_at = (status == STATUS_SENT).then(|| column(now));
        self.lock().execute(
            "UPDATE notifications
             SET status = ?2, sent_at = ?3,
                 attempts = COALESCE(?4, attempts),
                 last_error = ?5
             WHERE episode = ?1",
            params![alert_episode, status, sent_at, attempts, last_error],
        )?;
        Ok(())
    }

    /// 생략한 알림 가운데 아직 요약에 포함되지 않은 것이 있고, 요약 행이 진행 중이
    /// 아닌지 알려 줍니다.
    pub fn needs_summary(&self) -> Result<bool, HubError> {
        let conn = self.lock();
        Ok(unsummarized(&conn)? > 0 && !summary_in_flight(&conn)?)
    }

    /// 요약 행("알림 N건을 생략했습니다")을 넣습니다. 넣을 것이 없거나 요약이 이미
    /// 진행 중이면 아무것도 하지 않습니다.
    pub fn queue_summary(&self, now: Timestamp) -> Result<(), HubError> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if unsummarized(&tx)? == 0 || summary_in_flight(&tx)? {
            return Ok(());
        }
        // 에피소드 키는 "이 요약이 다루는 마지막 생략 행"입니다.
        let last = unsummarized_last(&tx)?;
        insert_alert(
            &tx,
            &format!("summary:{last}"),
            AlertKind::Summary,
            None,
            None,
            now,
        )?;
        tx.commit()?;
        self.wake();
        Ok(())
    }

    /// 화면이 읽는 알림 기록입니다. 최근 것부터 최대 `limit`건입니다.
    ///
    /// 주소는 어디에도 없습니다. `last_error`는 저장소에 이미 주소 없는 설명만 들어
    /// 있고, 내보내기 전에 [`without_urls`]로 한 번 더 걸렀습니다.
    pub fn notifications_json(&self, limit: usize) -> Result<Vec<Value>, HubError> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT n.episode, n.kind, n.session_id, h.name, n.created_at, n.sent_at,
                    n.status, n.attempts, n.last_error, n.rowid
             FROM notifications n
             LEFT JOIN hosts h ON h.host_id = n.host_id
             ORDER BY n.rowid DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit], history_row_from_row)?;
        let mut out = Vec::new();
        for row in rows {
            let row = row?;
            // 요약 행은 생략한 건수를 글로 쓰지 않으므로 읽을 때 다시 셉니다.
            let suppressed = if row.kind == AlertKind::Summary.as_str() {
                Some(unsummarized_before(&conn, row.rowid)?)
            } else {
                None
            };
            out.push(json!({
                "episode": row.episode,
                "kind": row.kind,
                "session_id": row.session_id,
                "host": row.host,
                "created_at": row.created_at,
                "sent_at": row.sent_at,
                "status": row.status,
                "attempts": row.attempts,
                "last_error": row.last_error.as_deref().map(without_urls),
                "suppressed": suppressed,
            }));
        }
        Ok(out)
    }
}

/// 이 트랜잭션(또는 연결) 안에서 알림 행을 넣습니다. 실제로 새로 들어갔으면 참입니다.
///
/// 에피소드 키가 이미 있으면 아무 일도 일어나지 않습니다(`INSERT OR IGNORE`). 그래서
/// 같은 상태가 다시 평가돼도 알림은 한 번만 큐에 들어갑니다.
fn insert_alert(
    conn: &Connection,
    episode: &str,
    kind: AlertKind,
    session_id: Option<&str>,
    host_id: Option<i64>,
    now: Timestamp,
) -> Result<bool, HubError> {
    let inserted = conn.execute(
        INSERT_ALERT,
        params![episode, kind.as_str(), session_id, host_id, column(now),],
    )?;
    Ok(inserted > 0)
}

/// 마지막으로 보낸 요약 뒤에 생략된, 세션·기기 알림의 수입니다(`?1`번 행 앞에서만).
fn unsummarized_before(conn: &Connection, rowid: i64) -> Result<u32, HubError> {
    let count: i64 = conn.query_row(UNSUMMARIZED_BEFORE, [rowid], |row| row.get(0))?;
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

fn history_row_from_row(row: &Row<'_>) -> rusqlite::Result<HistoryRow> {
    Ok(HistoryRow {
        episode: row.get(0)?,
        kind: row.get(1)?,
        session_id: row.get(2)?,
        host: row.get(3)?,
        created_at: row.get(4)?,
        sent_at: row.get(5)?,
        status: row.get(6)?,
        attempts: row.get(7)?,
        last_error: row.get(8)?,
        rowid: row.get(9)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_is_a_backlog_only_after_an_hour() {
        let now = Timestamp::from_unix_secs(10_000).expect("valid");
        let fresh = now.as_offset_datetime() - Duration::seconds(3_599);
        assert!(!is_backlog(fresh, now));
        let edge = now.as_offset_datetime() - Duration::hours(1);
        assert!(!is_backlog(edge, now), "exactly one hour is not over");
        let old = now.as_offset_datetime() - Duration::hours(1) - Duration::milliseconds(1);
        assert!(is_backlog(old, now));
        // 아직 오지 않은 순간은 오래된 것이 아닙니다.
        assert!(!is_backlog(
            now.as_offset_datetime() + Duration::seconds(1),
            now
        ));
    }

    #[test]
    fn urls_never_survive_in_an_error_description() {
        assert_eq!(without_urls("HTTP 500"), "HTTP 500");
        assert_eq!(
            without_urls("request failed for http://127.0.0.1:1/hooks/SECRET"),
            "request failed for [url]"
        );
        assert_eq!(
            without_urls("see https://example.ts.net/ccwatch/#/s/x and more"),
            "see [url] and more"
        );
        // 긴 설명은 잘라 냅니다.
        let long = "x".repeat(MAX_ERROR_CHARS + 50);
        assert_eq!(without_urls(&long).chars().count(), MAX_ERROR_CHARS);
    }
}
