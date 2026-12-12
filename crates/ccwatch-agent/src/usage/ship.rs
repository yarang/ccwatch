//! 모은 묶음을 허브로 보냅니다 (docs/tasks/m8.md §1.2).
//!
//! 에이전트 루프의 **다른 tokio 작업**으로 돕니다. 기록 파일 읽기는 블로킹 풀에서
//! 하므로 spool 배송을 막지 않습니다.
//!
//! ```text
//! 시작할 때   ─▶ paths/의 모든 세션을 살펴 모든 묶음을 보냄 (허브와 맞추기)
//! 트리거      ─▶ Stop·SubagentStop·SessionEnd·PreCompact 봉투를 보낸 직후 그 세션
//! 60초마다    ─▶ paths/의 세션 중 기록 파일이 바뀐 것
//! 1시간마다   ─▶ 끝난 세션의 paths/·cursor/ 파일을 지움 (기존 정리와 같은 자리)
//! 살핀 결과   ─▶ 기다리는 행 ──▶ POST /api/v1/usage (한 번에 최대 2,000행)
//! ```
//!
//! # 다시 보내기
//!
//! 살핀 결과는 먼저 **기다리는 행**(`pending`)에 쌓입니다. 같은 묶음이 또 바뀌면
//! 뒤의 것으로 덮어써서 행은 묶음마다 하나입니다. 허브가 2xx로 답한 행만 뺍니다.
//! 닿지 않았거나 5xx면 백오프(1초 → 60초, 지터) 뒤에 다시 보냅니다. 별도의 spool은
//! 없습니다. 행은 누계라 다시 보내도 안전하고, 에이전트가 다시 시작하면 맨 처음에
//! 모든 묶음을 다시 보냅니다.
//!
//! 4xx(토큰 거절, 기기 이름 불일치, 이 끝점이 없는 옛 허브의 404)는 다시 보내도 같은
//! 답입니다. 기다리는 행을 버리고 10분간 보내기를 쉰 뒤 다시 시도합니다. 그동안
//! 바뀐 묶음은 계속 쌓이므로 허브를 올린 뒤에는 에이전트를 다시 띄우지 않아도
//! 이어서 나갑니다.
//!
//! # 로그
//!
//! 로그에는 행 수·세션 수 같은 숫자와 실패의 종류만 적습니다([`describe`]). 기록 파일의
//! 경로는 적지 않습니다. 파일 오류의 원래 메시지에는 경로가 들어 있지만 로그에는 그
//! 형태를 쓰지 않습니다. 경로는 기기의 `usage/` 아래 파일에만 있습니다.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::UsageRow;
use ccwatch_core::wire::UsageSource;
use ccwatch_core::wire::is_uuid_form;
use ccwatch_core::wire::usage_batch_len;
use ccwatch_core::wire::usage_body;
use tokio::sync::mpsc;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

use super::Trigger;
use super::collect::Collector;
use super::collect::Scan;
use crate::backoff::Backoff;
use crate::client::HubClient;
use crate::error::AgentError;

/// 수집기 작업의 설정입니다.
#[derive(Debug, Clone)]
pub struct Options {
    /// state 디렉터리입니다. 그 아래 `usage/`를 씁니다.
    pub state_dir: PathBuf,
    /// `paths/`의 세션을 살피는 주기입니다(명세: 60초).
    pub scan_interval: Duration,
    /// 끝난 세션의 파일을 지우는 주기입니다(에이전트의 spool 정리 주기와 같습니다).
    pub prune_interval: Duration,
    /// 다시 보내기 대기의 시작과 상한입니다(spool 배송과 같은 값).
    pub backoff_base: Duration,
    /// 다시 보내기 대기의 상한입니다.
    pub backoff_max: Duration,
}

/// 4xx로 거절된 뒤 보내기를 쉬는 시간입니다.
const FINAL_COOLDOWN: Duration = Duration::from_secs(600);

/// 주기가 0이 아니도록 바로잡습니다.
fn at_least_min(value: Duration) -> Duration {
    value.max(Duration::from_millis(1))
}

/// 수집기 작업을 종료 신호가 올 때까지 돌립니다.
///
/// `triggers`는 배송 루프가 트리거 봉투를 보낸 직후에 넣는 신호입니다. 배송 루프가
/// 사라져 채널이 닫히면 멈춥니다. `shutdown`이 `true`가 되면 멈춥니다. 돌다가 생긴
/// 오류는 로그로 남기고 계속합니다. 사용량은 부수적인 데이터라 에이전트를 멈추지
/// 않습니다.
pub async fn run(
    client: HubClient,
    host: String,
    options: Options,
    mut shutdown: watch::Receiver<bool>,
    mut triggers: mpsc::Receiver<Trigger>,
) {
    let collector = Collector::new(&options.state_dir);
    let mut shipper = Shipper {
        client,
        host,
        pending: BTreeMap::new(),
        backoff: Backoff::new(options.backoff_base, options.backoff_max),
        retry_at: None,
        last_notice: None,
    };
    let mut scan_tick = tokio::time::interval(at_least_min(options.scan_interval));
    scan_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut prune_tick = tokio::time::interval(at_least_min(options.prune_interval));
    prune_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);

    // 맨 처음에 모든 세션의 **모든** 묶음을 보냅니다. 허브와 맞추는 일입니다. 보내다
    // 멈춘 행이 여기서 채워집니다.
    scan_all(&collector, &mut shipper, true).await;
    shipper.flush().await;
    scan_tick.reset();
    prune_tick.reset();

    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            trigger = triggers.recv() => {
                let Some(trigger) = trigger else { break };
                scan_trigger(&collector, &mut shipper, trigger, &mut triggers).await;
            }
            _ = prune_tick.tick() => prune(&collector).await,
            _ = scan_tick.tick() => scan_all(&collector, &mut shipper, false).await,
        }
        shipper.flush().await;
    }
}

/// `paths/`의 모든 세션을 살핍니다. `everything`이 참이면 바뀐 묶음이 아니라 모든
/// 묶음을 보냅니다.
async fn scan_all(collector: &Collector, shipper: &mut Shipper, everything: bool) {
    let sessions = match collector.sessions() {
        Ok(sessions) => sessions,
        Err(err) => {
            return shipper.notice(format!(
                "cannot list the usage sessions: {}",
                describe(&err)
            ));
        }
    };
    let total = sessions.len();
    let mut rows = 0_usize;
    let mut failed = 0_usize;
    for session_id in sessions {
        match scan_one(collector, session_id, Timestamp::now(), None, everything).await {
            Ok(scan) => rows += shipper.take(scan),
            Err(_) => failed += 1,
        }
    }
    if rows > 0 || failed > 0 {
        tracing::debug!(sessions = total, rows, failed, "token usage collected");
    }
}

/// 트리거에 그 세션을 살핍니다.
///
/// 채널에 쌓여 있던 같은 세션의 신호는 한 번에 모아 기록 파일을 한 번만 읽습니다.
/// 다른 세션의 신호도 지금 함께 셉니다(되돌려 둘 수 없고, 어차피 읽어야 합니다).
async fn scan_trigger(
    collector: &Collector,
    shipper: &mut Shipper,
    first: Trigger,
    triggers: &mut mpsc::Receiver<Trigger>,
) {
    let mut ended_at = first.ended_at;
    let mut others = Vec::new();
    while let Ok(next) = triggers.try_recv() {
        if next.session_id == first.session_id {
            ended_at = ended_at.max(next.ended_at);
        } else {
            others.push(next);
        }
    }
    let first = Trigger { ended_at, ..first };
    for trigger in std::iter::once(first).chain(others) {
        match scan_one(collector, trigger.session_id, Timestamp::now(), trigger.ended_at, false)
            .await
        {
            Ok(scan) => {
                shipper.take(scan);
            }
            Err(err) => shipper.notice(format!(
                "cannot read a transcript for its token usage ({}); it is read again on the next scan",
                describe(&err)
            )),
        }
    }
}

/// 세션 하나를 블로킹 풀에서 살핍니다.
async fn scan_one(
    collector: &Collector,
    session_id: String,
    now: Timestamp,
    ended_at: Option<Timestamp>,
    everything: bool,
) -> Result<Scan, AgentError> {
    // 모르는 세션 id는 hook이 적지 않습니다. 파일 이름으로 쓰이기 전에 여기서 한 번
    // 더 거릅니다.
    if !is_uuid_form(&session_id) {
        return Ok(Scan::default());
    }
    let collector = collector.clone();
    tokio::task::spawn_blocking(move || collector.scan(&session_id, now, ended_at, everything))
        .await
        .map_err(|_| AgentError::TaskPanicked)?
}

/// 끝난 세션의 `paths/`·`cursor/` 파일을 지웁니다(기존 정리와 같은 자리).
async fn prune(collector: &Collector) {
    let collector = collector.clone();
    let pruned = tokio::task::spawn_blocking(move || collector.prune(Timestamp::now())).await;
    match pruned {
        Ok(Ok(sessions)) if sessions.is_empty() => {}
        Ok(Ok(sessions)) => {
            tracing::info!(
                sessions = sessions.len(),
                "deleted the usage state of ended sessions"
            );
        }
        Ok(Err(err)) => {
            tracing::warn!(
                error = %describe(&err),
                "cannot prune the usage state; will retry"
            );
        }
        Err(_) => tracing::warn!("the usage prune task exited abruptly"),
    }
}

/// 기다리는 행의 열쇠입니다. 묶음마다 행이 하나입니다.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Pending {
    session_id: String,
    source: UsageSource,
    model: String,
    bucket: String,
}

impl Pending {
    /// 행의 열쇠입니다.
    fn of(row: &UsageRow) -> Self {
        Self {
            session_id: row.session_id.clone(),
            source: UsageSource::parse(&row.source).unwrap_or(UsageSource::Main),
            model: row.model.clone(),
            bucket: row.bucket.clone(),
        }
    }
}

/// 허브로 행을 보내는 쪽입니다. 기다리는 행을 들고 있습니다.
struct Shipper {
    client: HubClient,
    host: String,
    /// 허브가 아직 받지 않은 행입니다. 묶음마다 하나입니다(뒤의 값이 앞의 값을
    /// 덮어씁니다).
    pending: BTreeMap<Pending, UsageRow>,
    backoff: Backoff,
    /// 보내기를 쉬고 있는 동안의 끝입니다. 없으면 바로 보냅니다.
    retry_at: Option<Instant>,
    /// 마지막으로 경고로 남긴 안내문입니다. 같은 안내가 연달아 반복되면 다시 쓰지
    /// 않습니다.
    last_notice: Option<String>,
}

impl Shipper {
    /// 살핀 결과의 행을 기다리는 행에 넣습니다. 넣은 행의 수입니다.
    ///
    /// 행은 [`UsageRow::new`]로 만들어 검사를 통과한 것만 들어갑니다. 허브가
    /// 거절하는 행을 기기가 만들지 않게 하기 위해서입니다.
    fn take(&mut self, scan: Scan) -> usize {
        let mut taken = 0;
        for row in scan.rows {
            let bucket = &row.bucket;
            let Ok(built) = UsageRow::new(
                scan.session_id.as_str(),
                &bucket.model,
                bucket.source,
                &bucket.bucket,
                row.counters,
            ) else {
                // 일어날 수 없습니다(모델과 묶음 시각은 읽을 때 이미 정리했습니다).
                self.notice("a usage bucket does not pass the checks; it is not sent".to_owned());
                continue;
            };
            self.pending.insert(Pending::of(&built), built);
            taken += 1;
        }
        if scan.recounted {
            tracing::debug!("a transcript shrank or changed; the session usage was counted again");
        }
        taken
    }

    /// 기다리는 행을 보냅니다. 허브가 받은 행만 빼고, 실패하면 남긴 채로 돌아옵니다.
    async fn flush(&mut self) {
        if self.pending.is_empty() || self.retry_at.is_some_and(|at| Instant::now() < at) {
            return;
        }
        self.retry_at = None;
        while !self.pending.is_empty() {
            let batch = self.next_batch();
            let rows = batch.len();
            let body = match usage_body(&self.host, &batch) {
                Ok(body) => body,
                Err(err) => {
                    // 행 수·크기는 `next_batch`가 이미 지켰습니다. 일어나면 기다리는 행을
                    // 비워 같은 실패를 되풀이하지 않습니다.
                    self.pending.clear();
                    self.notice(format!(
                        "cannot build a token usage request; the rows are dropped: {err}"
                    ));
                    return;
                }
            };
            match self.client.usage(body).await {
                Ok(_) => {
                    for row in &batch {
                        self.pending.remove(&Pending::of(row));
                    }
                    tracing::debug!(
                        rows,
                        remaining = self.pending.len(),
                        "token usage acknowledged"
                    );
                }
                Err(failure) => {
                    let advice = failure.advice();
                    if failure.is_final() {
                        self.pending.clear();
                        self.retry_at = Some(Instant::now() + FINAL_COOLDOWN);
                        self.notice(format!(
                            "the hub refused the token usage and the waiting rows are dropped; sending pauses for 10 minutes: {failure} ({advice})"
                        ));
                    } else {
                        self.retry_at = Some(Instant::now() + self.backoff.next_delay());
                        self.notice(format!(
                            "cannot send token usage to the hub; it is sent again later: {failure} ({advice})"
                        ));
                    }
                    return;
                }
            }
        }
        // 다 풀렸습니다. 앞선 실패 안내는 잊습니다.
        self.backoff.reset();
        self.last_notice = None;
    }

    /// 기다리는 행 앞에서 한 요청에 들어가는 만큼을 꺼냅니다. 보내기에 성공하면
    /// 빼고, 실패하면 그대로 둡니다.
    fn next_batch(&self) -> Vec<UsageRow> {
        let rows: Vec<UsageRow> = self.pending.values().cloned().collect();
        let len = usage_batch_len(&rows);
        rows.into_iter().take(len).collect()
    }

    /// 같은 안내가 연달아 반복되지 않게 경고를 남깁니다.
    fn notice(&mut self, message: String) {
        if self.last_notice.as_deref() == Some(message.as_str()) {
            return;
        }
        tracing::warn!("{message}");
        self.last_notice = Some(message);
    }
}

/// 로그에 적을 오류 설명입니다. 파일 오류와 JSON 오류에서 **경로는 뺍니다**.
///
/// 기록 파일의 경로에는 작업 디렉터리가 들어 있습니다. 허브로 가는 일은 없지만 기기의
/// 에이전트 로그(`agent.log`)에도 적지 않습니다. 무엇을 하다가 어떤 오류였는지만
/// 남깁니다. 경로가 궁금하면 기기에서 `usage/paths/`를 보면 됩니다.
fn describe(err: &AgentError) -> String {
    match err {
        AgentError::Fs { action, source, .. } => format!("cannot {action}: {source}"),
        AgentError::Json { source, .. } => format!("cannot parse JSON: {source}"),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_descriptions_for_the_log_carry_no_path() {
        let secret = "/Users/alice/secret-project/src/secret_file.rs";
        let fs = AgentError::fs(
            "read transcript",
            secret,
            std::io::Error::other("permission denied"),
        );
        let text = describe(&fs);
        assert_eq!(text, "cannot read transcript: permission denied");
        assert!(!text.contains("secret"), "{text}");
        // 원래 오류 메시지에는 경로가 있습니다. 로그에는 그 형태를 쓰지 않습니다.
        assert!(fs.to_string().contains(secret));

        let json = AgentError::json(secret, serde_json::from_str::<()>("{").expect_err("bad"));
        let text = describe(&json);
        assert!(text.starts_with("cannot parse JSON: "), "{text}");
        assert!(!text.contains("secret"), "{text}");

        // 경로가 없는 오류는 그대로입니다.
        let plain = AgentError::TaskPanicked;
        assert_eq!(describe(&plain), plain.to_string());
    }

    #[test]
    fn pending_keys_come_from_rows_and_keep_the_whole_bucket() {
        let row = UsageRow::new(
            "0f0f0f0f-1111-4222-8333-444444444444",
            "claude-opus-5-5",
            UsageSource::Subagent,
            "2026-12-11T03:00:00Z",
            ccwatch_core::wire::UsageCounters::default(),
        )
        .expect("a valid row");
        let pending = Pending::of(&row);
        assert_eq!(pending.session_id, row.session_id);
        assert_eq!(pending.source, UsageSource::Subagent);
        assert_eq!(pending.model, row.model);
        assert_eq!(pending.bucket, row.bucket);
        // 열쇠의 차례는 세션 → 출처 → 모델 → 시각입니다. 본문의 행 차례가 됩니다.
        let other = UsageRow {
            source: "main".to_owned(),
            ..row.clone()
        };
        assert!(Pending::of(&other) < pending);
    }
}
