//! 원격 조작 루프 (docs/tasks/m3.md §7).
//!
//! 배송·하트비트와 **다른 작업**에서 돕니다. long-poll은 최대 25초를 기다리고 kill은
//! 최대 13초 걸리므로, 같은 루프에 두면 spool 배송이 밀립니다.
//!
//! ```text
//! ┌─ GET /actions/next?wait=25 ── 200 ─▶ 실행(한 번에 하나) ─▶ POST /actions/{id}/result ─┐
//! │ ├────────────────────────── 204 ───────────────────────────────────────────────────┤
//! │ └── 오류 ─▶ 백오프(1초 → 60초, 지터) ───────────────────────────────────────────────┤
//! └─ 종료 신호 ◀───────────────────────────────────────────────────────────────────────┘
//! ```
//!
//! - `remote_actions`가 비어 있으면 이 루프를 아예 띄우지 않습니다(허브에 묻지도
//!   않습니다).
//! - 한 번에 하나씩 실행합니다.
//! - 결과 보고는 실패하면 백오프로 다시 보내되 2분이 지나면 포기하고 경고를 남깁니다.
//!   허브는 120초 안에 보고가 없으면 조작을 실패로 적어 둡니다.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use ccwatch_core::wire::ACTION_POLL_WAIT_SECS;
use ccwatch_core::wire::AgentAction;
use tokio::sync::watch;
use tokio::time::Instant;

use super::ActionExecutor;
use crate::backoff::Backoff;
use crate::client::HttpFailure;
use crate::client::HubClient;

/// 결과 보고를 다시 시도하는 최대 시간입니다(명세: 2분).
pub const REPORT_DEADLINE: Duration = Duration::from_secs(120);

/// 허브에게 원격 조작을 묻고 결과를 보고하는 루프입니다.
pub struct Poller {
    client: HubClient,
    executor: Arc<ActionExecutor>,
    /// 네트워크 오류 뒤의 대기입니다. 배송과 같은 규칙(1초 → 60초, 지터)입니다.
    backoff: Backoff,
    /// 결과 보고를 다시 보내는 대기의 시작과 상한입니다.
    report_backoff: (Duration, Duration),
    /// long-poll이 한 번에 기다리는 시간(초)입니다.
    wait_secs: u64,
    /// 결과 보고를 다시 시도하는 최대 시간입니다.
    report_deadline: Duration,
    /// 마지막으로 경고로 남긴 안내문입니다. 같은 안내가 반복되면 다시 쓰지 않습니다.
    last_notice: Option<String>,
}

impl Poller {
    /// 운영 값으로 루프를 만듭니다. 대기는 25초, 보고 재시도는 2분까지입니다.
    pub fn new(client: HubClient, executor: Arc<ActionExecutor>, backoff: Backoff) -> Self {
        Self {
            client,
            executor,
            backoff,
            report_backoff: (crate::backoff::DEFAULT_BASE, crate::backoff::DEFAULT_MAX),
            wait_secs: ACTION_POLL_WAIT_SECS,
            report_deadline: REPORT_DEADLINE,
            last_notice: None,
        }
    }

    /// 보고를 다시 보내는 대기의 시작과 상한입니다(시험용).
    pub fn with_report_backoff(mut self, base: Duration, max: Duration) -> Self {
        self.report_backoff = (base, max);
        self
    }

    /// 결과 보고를 다시 시도하는 최대 시간입니다(시험용).
    pub fn with_report_deadline(mut self, deadline: Duration) -> Self {
        self.report_deadline = deadline;
        self
    }

    /// 종료 신호가 올 때까지 돕니다.
    ///
    /// 종료 신호는 묻는 동안과 기다리는 동안에만 바라봅니다. **한 번 받은 조작은 끝까지
    /// 실행하고** 보고합니다. SIGTERM을 보낸 뒤에 SIGKILL을 생략하면 프로세스가
    /// 살아 남기 때문입니다.
    pub async fn run(mut self, mut shutdown: watch::Receiver<bool>) {
        tracing::info!(
            wait_secs = self.wait_secs,
            "polling the hub for remote actions"
        );
        loop {
            let next = tokio::select! {
                biased;
                _ = shutdown.changed() => break,
                outcome = self.client.next_action(self.wait_secs) => outcome,
            };
            match next {
                Ok(Some(action)) => {
                    self.clear_notice();
                    self.backoff.reset();
                    self.handle(action, &mut shutdown).await;
                }
                // 204: 기다리는 동안 들어온 조작이 없습니다.
                Ok(None) => self.backoff.reset(),
                Err(failure) => {
                    self.notice(format!(
                        "cannot poll the hub for remote actions: {failure} ({})",
                        failure.advice()
                    ));
                    let delay = self.backoff.next_delay();
                    tokio::select! {
                        biased;
                        _ = shutdown.changed() => break,
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
            }
        }
        tracing::info!("stopped polling the hub for remote actions");
    }

    /// 조작 하나를 실행하고 결과를 보고합니다.
    async fn handle(&self, action: AgentAction, shutdown: &mut watch::Receiver<bool>) {
        if !action.has_safe_action_id() {
            // id가 UUID 모양이 아니면 결과를 보고할 주소를 만들 수 없습니다. 허브가
            // 120초 뒤 실패로 적습니다.
            tracing::warn!("the hub sent a remote action whose id is not a UUID; ignoring it");
            return;
        }
        let result = self.executor.execute(&action).await;
        let client = &self.client;
        let action_id = action.action_id.clone();
        let report = || client.report_action(&action_id, &result);
        let retry = Retry {
            deadline: self.report_deadline,
            backoff: Backoff::new(self.report_backoff.0, self.report_backoff.1),
        };
        report_with_retry(report, retry, shutdown).await;
    }

    /// 같은 안내가 연달아 반복되지 않게 경고를 남깁니다.
    fn notice(&mut self, message: String) {
        if self.last_notice.as_deref() == Some(message.as_str()) {
            return;
        }
        tracing::warn!("{message}");
        self.last_notice = Some(message);
    }

    /// 안내를 지웁니다. 다시 잘 풀리기 시작했을 때 부릅니다.
    fn clear_notice(&mut self) {
        self.last_notice = None;
    }
}

/// 결과 보고를 다시 보내는 규칙입니다.
pub struct Retry {
    /// 처음 보내기에서 이 시간이 지나면 포기합니다.
    pub deadline: Duration,
    /// 실패할 때마다 기다리는 시간입니다.
    pub backoff: Backoff,
}

/// 보고가 끝난 모습입니다.
#[derive(Debug, PartialEq, Eq)]
enum Reported {
    /// 허브가 받았습니다.
    Taken,
    /// 허브가 받지 않겠다고 했습니다(4xx). 다시 보내도 받지 않습니다.
    Refused,
    /// `deadline`이 지나도 받지 못했습니다.
    GivenUp,
    /// 종료 신호가 와서 멈췄습니다.
    Stopped,
}

/// `attempt`를 허브가 받을 때까지 다시 보냅니다.
///
/// - 받으면(`Ok`) 끝입니다.
/// - 4xx는 다시 보내도 똑같으니 바로 끝입니다(예: 조작이 이미 실패로 적혀 있음).
/// - 그 밖의 실패(네트워크, 5xx)는 [`Retry::backoff`]만큼 기다렸다가 다시 보냅니다.
///   다음 대기까지 합쳐 [`Retry::deadline`]을 넘기면 포기하고 경고를 남깁니다.
/// - 기다리는 동안 종료 신호가 오면 멈춥니다.
async fn report_with_retry<F>(
    mut attempt: impl FnMut() -> F,
    mut retry: Retry,
    shutdown: &mut watch::Receiver<bool>,
) -> Reported
where
    F: Future<Output = Result<(), HttpFailure>>,
{
    let started = Instant::now();
    loop {
        let failure = match attempt().await {
            Ok(()) => return Reported::Taken,
            Err(failure) => failure,
        };
        if failure.is_final() {
            tracing::warn!(
                status = failure
                    .status()
                    .map(|status| status.as_u16())
                    .map_or(-1, i64::from),
                "the hub refused the result of a remote action; it will not be sent again"
            );
            return Reported::Refused;
        }
        let delay = retry.backoff.next_delay();
        if started.elapsed().saturating_add(delay) > retry.deadline {
            tracing::warn!(
                error = %failure,
                "giving up reporting the result of a remote action; the hub will record it as failed"
            );
            return Reported::GivenUp;
        }
        tokio::select! {
            biased;
            _ = shutdown.changed() => {
                tracing::warn!(
                    error = %failure,
                    "stopping before the hub took the result of a remote action; the hub will record it as failed"
                );
                return Reported::Stopped;
            }
            _ = tokio::time::sleep(delay) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::StatusCode;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    /// 앞의 `failures`번은 `status`로 실패하고 그 뒤에는 받는 보고입니다. 시도한
    /// 횟수를 셉니다.
    fn script(
        failures: usize,
        status: StatusCode,
    ) -> (
        impl FnMut() -> std::future::Ready<Result<(), HttpFailure>>,
        Arc<AtomicUsize>,
    ) {
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&attempts);
        let attempt = move || {
            let seen = counter.fetch_add(1, Ordering::SeqCst) + 1;
            std::future::ready(
                (seen > failures)
                    .then_some(())
                    .ok_or(HttpFailure::Status(status)),
            )
        };
        (attempt, attempts)
    }

    /// 지터 없는 대기입니다. 상한은 60초라 시험 안에서는 두 배씩만 커집니다.
    fn retry(base: Duration, deadline: Duration) -> Retry {
        Retry {
            deadline,
            backoff: Backoff::deterministic(base, Duration::from_secs(60)),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_result_is_resent_until_the_hub_takes_it() {
        let (_stop, mut shutdown) = watch::channel(false);
        let (attempt, attempts) = script(2, StatusCode::BAD_GATEWAY);
        let reported = report_with_retry(
            attempt,
            retry(Duration::from_secs(1), Duration::from_secs(120)),
            &mut shutdown,
        )
        .await;
        assert_eq!(reported, Reported::Taken);
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn reporting_gives_up_after_the_deadline() {
        let (_stop, mut shutdown) = watch::channel(false);
        let (attempt, attempts) = script(usize::MAX, StatusCode::SERVICE_UNAVAILABLE);
        let started = Instant::now();
        let reported = report_with_retry(
            attempt,
            retry(Duration::from_secs(10), Duration::from_secs(35)),
            &mut shutdown,
        )
        .await;
        assert_eq!(reported, Reported::GivenUp);
        // 대기는 두 배씩 커집니다. 0초에 보내고 10초 기다리고, 10초에 보내고 20초
        // 기다리고, 30초에 보냅니다. 그 뒤의 대기(40초)는 마감 35초를 넘겨 포기합니다.
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
        assert_eq!(started.elapsed(), Duration::from_secs(30));
    }

    #[tokio::test(start_paused = true)]
    async fn a_refusal_from_the_hub_is_not_retried() {
        let (_stop, mut shutdown) = watch::channel(false);
        // 조작이 이미 실패로 적혀 있거나(409) 없습니다(404). 다시 보내도 같습니다.
        for status in [
            StatusCode::CONFLICT,
            StatusCode::NOT_FOUND,
            StatusCode::BAD_REQUEST,
            StatusCode::UNAUTHORIZED,
        ] {
            let (attempt, attempts) = script(usize::MAX, status);
            let reported = report_with_retry(
                attempt,
                retry(Duration::from_secs(1), Duration::from_secs(120)),
                &mut shutdown,
            )
            .await;
            assert_eq!(reported, Reported::Refused, "{status}");
            assert_eq!(attempts.load(Ordering::SeqCst), 1, "{status} is tried once");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_shutdown_signal_stops_the_retries() {
        let (stop, mut shutdown) = watch::channel(false);
        let (attempt, attempts) = script(usize::MAX, StatusCode::SERVICE_UNAVAILABLE);
        let counter = Arc::clone(&attempts);
        let waiting = tokio::spawn(async move {
            report_with_retry(
                attempt,
                retry(Duration::from_secs(1), Duration::from_secs(120)),
                &mut shutdown,
            )
            .await
        });
        // 첫 보고가 실패해 1초 기다리는 동안 종료 신호가 옵니다.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(counter.load(Ordering::SeqCst), 1);
        stop.send(true).expect("send");
        assert_eq!(waiting.await.expect("the task joins"), Reported::Stopped);
        assert_eq!(
            counter.load(Ordering::SeqCst),
            1,
            "the second attempt never happens"
        );
        // 2분이 지나도 소리 없이 넘어가는 일은 없습니다. 종료 뒤에는 아무것도 하지
        // 않습니다.
        tokio::time::sleep(Duration::from_secs(200)).await;
        assert_eq!(counter.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_closed_shutdown_channel_also_stops_the_retries() {
        // 송신자가 사라지면(에이전트가 비정상으로 끝나면) `changed`는 오류를 돌려주고
        // 루프는 멈춥니다. 조용히 2분을 더 도는 일은 없습니다.
        let (stop, mut shutdown) = watch::channel(false);
        drop(stop);
        let (attempt, attempts) = script(usize::MAX, StatusCode::SERVICE_UNAVAILABLE);
        let reported = report_with_retry(
            attempt,
            retry(Duration::from_secs(1), Duration::from_secs(120)),
            &mut shutdown,
        )
        .await;
        assert_eq!(reported, Reported::Stopped);
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_operational_values_follow_the_spec() {
        assert_eq!(REPORT_DEADLINE, Duration::from_secs(120));
        assert_eq!(ACTION_POLL_WAIT_SECS, 25);
        assert_eq!(crate::backoff::DEFAULT_BASE, Duration::from_secs(1));
        assert_eq!(crate::backoff::DEFAULT_MAX, Duration::from_secs(60));
    }
}
