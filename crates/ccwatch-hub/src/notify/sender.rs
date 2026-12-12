//! 알림을 보내는 작업자 (docs/tasks/m2.md §5).
//!
//! 저장소는 상태가 바뀌는 **같은 트랜잭션 안에서** 알림 행을 `pending`으로 넣고
//! [`Wake`] 신호를 보냅니다. 네트워크는 이 작업자만 쓰므로 이벤트·하트비트를 받는
//! 쪽은 절대 네트워크를 기다리지 않습니다.
//!
//! ```text
//! ingest/heartbeat ─(같은 트랜잭션)─▶ notifications(pending) ─Wake─▶ 보내는 작업자
//!                                                                    ├ 남은 sink로 보냄
//!                                                                    ├ 실패 → 5초, 30초, 2분 뒤 다시
//!                                                                    ├ 속도 제한 → suppressed
//!                                                                    └ 창이 비면 → "알림 N건을 생략했습니다"
//! ```
//!
//! # 놓치지 않고, 반복하지도 않고
//!
//! - 행은 데이터베이스에 있으므로 허브가 다시 시작해도 `pending` 행은 다시 읽혀
//!   보내집니다. 이미 `sent`인 에피소드는 다시 넣어도(`INSERT OR IGNORE`)
//!   무시됩니다.
//! - sink 일부만 실패한 행은 **받지 못한 sink로만** 다시 보냅니다. 어느 sink가 남았는지는
//!   이 작업자의 메모리에 있어서, 허브가 다시 시작되면 모든 sink로 다시 갑니다(살아
//!   있던 sink에는 한 번 더 갈 수 있습니다).
//! - 속도 제한은 **성공한** 보내기만 셉니다. 실패한 시도는 아무에게도 닿지 않았습니다.
//! - 창가 꽉 차면 아직 한 번도 보내지 않은 행만 `suppressed`입니다. 일부 sink에 이미 보낸
//!   행과 요약 행은 생략할 수 없어 창이 비기를 기다립니다.
//! - 요약("알림 N건을 생략했습니다")도 `notifications`표의 행입니다. 보내기 전에 허브가
//!   죽어도 다음 실행이 같은 수로 보냅니다.
//! - `mattermost_actions`를 켠 webhook sink에는 죽음·오류·승인 대기 알림에 Mattermost
//!   버튼을 담습니다(M5 3단계 docs/tasks/m5-3.md §3.2). 버튼에 적는 서명된 값은 보내는
//!   때에 만들어 `expires`가 그때부터 셉니다. 다시 보내는 알림은 그때 다시 서명합니다.
//!
//! # 신호를 잃지 않는 법
//!
//! 채널이 가득 차면 신호는 버려집니다. 그래서 작업자는 차례마다 **먼저** 남은 신호를
//! 모두 비운 뒤 데이터베이스를 읽습니다. 차례 도중에 온 신호는 큐에 남아 다음 대기에서
//! 바로 도착하고, 그다음 차례가 그 행을 읽습니다.

use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use ccwatch_core::envelope::Timestamp;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::error::HubError;
use crate::mattermost::MattermostActions;
use crate::mattermost::action::alert_button;
use crate::mattermost::action::button;
use crate::notify::AlertKind;
use crate::notify::Wake;
use crate::notify::config::Notify;
use crate::notify::sink::Outgoing;
use crate::notify::sink::SEND_TIMEOUT;
use crate::notify::sink::SendFailure;
use crate::notify::sink::Sink;
use crate::state::AppState;
use crate::store::Store;
use crate::store::alerts::AlertResult;
use crate::store::alerts::PendingMessage;

/// 신호 채널의 용량입니다(명세: 256).
///
/// 가득 차면 신호는 버려집니다. 작업자는 차례마다 남은 신호를 모두 비운 뒤
/// 데이터베이스를 읽으므로, 버려진 신호 때문에 행이 묵지 않습니다.
pub const WAKE_CAPACITY: usize = 256;

/// 속도 제한의 창입니다(명세: 10분).
pub const RATE_WINDOW: Duration = Duration::from_secs(10 * 60);

/// 다시 보내기 전에 기다리는 시간입니다(명세: 5초, 30초, 2분). 그 다음 실패는
/// `failed`입니다.
pub const RETRY_BACKOFF: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(120),
];

/// 한 차례에 읽는 알림 행의 수입니다. 많이 밀려도 한 번에 다 읽지 않습니다.
pub const PASS_LIMIT: usize = 64;

/// 데이터베이스를 읽다 실패했을 때 다시 시도하기까지 기다리는 시간입니다.
const RETRY_DB_AFTER: Duration = Duration::from_secs(5);

/// 신호가 없어도 가끔 데이터베이스를 다시 보는 주기입니다. 놓친 신호가 있어도
/// 이 시간 안에는 바로잡힙니다.
const IDLE_TICK: Duration = Duration::from_secs(60);

/// 시험을 위해 줄일 수 있는 시간들입니다. 운영은 [`RATE_WINDOW`]·[`RETRY_BACKOFF`]입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SendOptions {
    /// 속도 제한의 창입니다.
    pub rate_window: Duration,
    /// 다시 보내기 전의 대기 목록입니다.
    pub backoff: [Duration; 3],
}

impl Default for SendOptions {
    /// 설계서의 값들입니다.
    fn default() -> Self {
        Self {
            rate_window: RATE_WINDOW,
            backoff: RETRY_BACKOFF,
        }
    }
}

/// 보내는 작업자를 띄웁니다. 허브 종료 신호를 받으면 멈춥니다.
///
/// 저장소의 채널 수신자 `wake`와 준비된 설정 `notify`를 넘깁니다. 시작하자마자 한
/// 차례를 돌아 앞선 실행이 남긴 `pending` 행을 줍습니다.
/// `buttons`는 Mattermost 버튼 설정(`[mattermost.actions]`, M5 3단계)입니다. 없으면
/// 어떤 알림에도 버튼을 달지 않습니다.
pub fn spawn(
    state: AppState,
    notify: Notify,
    options: SendOptions,
    wake: mpsc::Receiver<Wake>,
    buttons: Option<Arc<MattermostActions>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let http = match reqwest::Client::builder().timeout(SEND_TIMEOUT).build() {
            Ok(http) => http,
            Err(err) => {
                tracing::error!(
                    error = %SendFailure::from(err).describe(),
                    "cannot build the HTTP client for notifications"
                );
                return;
            }
        };
        let mut courier = Courier {
            store: state.store_handle(),
            http,
            sinks: notify.sinks,
            max_sends: notify.max_per_10m,
            options,
            buttons,
            sends: VecDeque::new(),
            unsent: HashMap::new(),
            retry_at: HashMap::new(),
        };
        let mut shutdown = state.shutdown();
        courier.run(wake, &mut shutdown).await;
        tracing::info!("the notification sender stopped");
    })
}

/// 돌고 있는 보내는 작업자의 상태입니다.
struct Courier {
    store: Arc<Store>,
    http: reqwest::Client,
    sinks: Vec<Sink>,
    max_sends: u32,
    options: SendOptions,
    /// 창 안에서 성공한 보내기의 시각들입니다. 오래된 것이 앞에 있습니다.
    sends: VecDeque<Instant>,
    /// 에피소드 → 아직 받지 못한 sink들의 위치.
    unsent: HashMap<String, BTreeSet<usize>>,
    /// 에피소드 → 다음에 다시 보내는 시각.
    retry_at: HashMap<String, Instant>,
    /// Mattermost 버튼 설정(M5 3단계)입니다. 없으면 어떤 알림에도 버튼을 달지 않습니다.
    buttons: Option<Arc<MattermostActions>>,
}

impl Courier {
    /// 종료 신호가 올 때까지 돕니다.
    async fn run(&mut self, mut wake: mpsc::Receiver<Wake>, shutdown: &mut watch::Receiver<bool>) {
        loop {
            // 신호를 먼저 비웁니다. 그다음에 데이터베이스를 읽으면, 비운 신호가 가리키던
            // 행은 반드시 이번 차례에 보입니다.
            while wake.try_recv().is_ok() {}
            let next = tokio::select! {
                biased;
                _ = shutdown.changed() => break,
                outcome = self.pass() => match outcome {
                    Ok(next) => next,
                    Err(err) => {
                        tracing::warn!(error = %err, "cannot send notifications; retrying");
                        Some(Instant::now() + RETRY_DB_AFTER)
                    }
                },
            };
            let deadline = next.unwrap_or_else(|| Instant::now() + IDLE_TICK);
            tokio::select! {
                biased;
                _ = shutdown.changed() => break,
                received = wake.recv() => {
                    // 송신자(저장소)가 사라지면 더 오는 알림이 없습니다.
                    if received.is_none() {
                        break;
                    }
                }
                _ = tokio::time::sleep_until(deadline) => {}
            }
        }
    }

    /// 알림 행을 한 차례 처리하고, 다음에 깨어나야 할 시각을 돌려줍니다. 없으면
    /// `None`입니다(새 신호를 기다립니다).
    async fn pass(&mut self) -> Result<Option<Instant>, HubError> {
        let mut next: Option<Instant> = None;
        let now = Timestamp::now();
        for alert in self.load(now).await? {
            if self
                .retry_at
                .get(&alert.episode)
                .is_some_and(|at| *at > Instant::now())
            {
                remember(&mut next, self.retry_at[&alert.episode]);
                continue;
            }
            if !self.room() {
                // 창이 꽉 찼습니다. 두 종류의 행은 생략할 수 없어 창이 비기를 기다립니다.
                // - 일부 sink에 이미 보낸 행: 나머지 sink가 빠지면 "모든 sink로"가 깨집니다.
                // - 요약 행: 생략하지 않은 요약은 다시 만들어지지 않아 빠집니다.
                if alert.kind == Some(AlertKind::Summary)
                    || self.unsent.contains_key(&alert.episode)
                {
                    if let Some(frees) = self.frees_at() {
                        remember(&mut next, frees);
                    }
                    continue;
                }
                // 나머지는 더 기다리지 않고 생략으로 남깁니다. 창이 비면 요약 한 건으로
                // 알립니다.
                self.record(&alert.episode, AlertResult::Suppressed).await?;
                continue;
            }
            self.deliver(alert, &mut next).await?;
        }

        // 생략한 알림이 아직 요약에 포함되지 않았으면 요약 행을 넣습니다. 요약 행은
        // 다음 차례에 보내집니다. 창이 꽉 차 있으면 비기를 기다립니다.
        if self.needs_summary().await? {
            if self.room() {
                self.queue_summary().await?;
                return Ok(Some(Instant::now()));
            }
            if let Some(frees) = self.frees_at() {
                remember(&mut next, frees);
            }
        }
        Ok(next)
    }

    /// 알림 하나를 남은 sink로 보내고 결과를 기록합니다. 보내는 도중 창이 꽉 차면
    /// 남은 sink는 다음 기회에 보냅니다.
    async fn deliver(
        &mut self,
        alert: PendingMessage,
        next: &mut Option<Instant>,
    ) -> Result<(), HubError> {
        let episode = alert.episode.clone();
        // Mattermost webhook에 다는 버튼입니다. 보내는 때에 서명하므로 다시 보내는
        // 알림은 그때부터 `expires` 동안 유효합니다.
        let buttons = self.buttons(&alert);
        let message = Outgoing {
            title: &alert.message.title,
            text: &alert.message.text,
            priority: alert.message.priority,
            tags: alert.message.tags,
            click: alert.message.link.as_deref(),
            actions: (!buttons.is_empty()).then_some(buttons.as_slice()),
        };
        let mut remaining: Vec<usize> = self
            .unsent
            .remove(&episode)
            .unwrap_or_else(|| (0..self.sinks.len()).collect())
            .into_iter()
            .collect();
        let mut failures = Vec::new();
        while !remaining.is_empty() {
            if !self.room() {
                // 창이 꽉 찼습니다. 남은 sink는 다음 기회에 보냅니다.
                break;
            }
            let index = remaining.remove(0);
            match self.sinks[index].send(&self.http, &message).await {
                Ok(()) => {
                    self.sends.push_back(Instant::now());
                }
                Err(failure) => failures.push((index, failure)),
            }
        }

        if remaining.is_empty() && failures.is_empty() {
            self.forget(&episode);
            // 시도 횟수는 실패한 수에 이번 성공을 더한 것입니다.
            self.record(
                &episode,
                AlertResult::Sent {
                    attempts: alert.attempts.saturating_add(1),
                },
            )
            .await?;
            tracing::debug!(episode, "notification sent");
            return Ok(());
        }
        if !remaining.is_empty() && failures.is_empty() {
            // 창이 꽉 찬 것뿐입니다. 실패가 아니니 시도 횟수는 늘어나지 않습니다.
            self.unsent.insert(episode, remaining.into_iter().collect());
            if let Some(frees) = self.frees_at() {
                remember(next, frees);
            }
            return Ok(());
        }
        // 보내기가 끝나지 못한 sink는 다음 시도에서 다시 보냅니다.
        if !remaining.is_empty() {
            self.unsent
                .insert(episode.clone(), remaining.into_iter().collect());
        }
        self.unsent
            .entry(episode.clone())
            .or_default()
            .extend(failures.iter().map(|(index, _)| *index));

        let attempts = alert.attempts.saturating_add(1);
        let last_error = failures
            .iter()
            .map(|(index, failure)| {
                format!(
                    "sink {} ({}): {}",
                    index + 1,
                    self.sinks[*index].kind(),
                    failure.describe()
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        let retries = self.options.backoff.len();
        if usize::try_from(attempts).unwrap_or(usize::MAX) > retries {
            self.forget(&episode);
            tracing::warn!(episode, attempts, error = %last_error, "giving up on a notification");
            self.record(
                &episode,
                AlertResult::Failed {
                    attempts,
                    last_error,
                },
            )
            .await?;
        } else {
            let delay = self.options.backoff[usize::try_from(attempts).unwrap_or(retries) - 1];
            let at = Instant::now() + delay;
            self.retry_at.insert(episode.clone(), at);
            remember(next, at);
            self.record(
                &episode,
                AlertResult::Retry {
                    attempts,
                    last_error,
                },
            )
            .await?;
        }
        Ok(())
    }

    /// 생략한 알림 가운데 아직 요약에 포함되지 않은 것이 있고, 요약 행이 진행 중이
    /// 아닌지 알려 줍니다.
    async fn needs_summary(&self) -> Result<bool, HubError> {
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || store.needs_summary())
            .await
            .map_err(|_| HubError::TaskPanicked)?
    }

    /// 요약 행을 넣습니다. 진행 중인 요약이 있으면 저장소가 또 넣지 않습니다. 그래야
    /// 같은 알림이 두 번 셈해지지 않습니다.
    async fn queue_summary(&self) -> Result<(), HubError> {
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || store.queue_summary(Timestamp::now()))
            .await
            .map_err(|_| HubError::TaskPanicked)?
    }

    /// 지금 보낼 알림 행을 글과 함께 읽습니다.
    async fn load(&self, now: Timestamp) -> Result<Vec<PendingMessage>, HubError> {
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || store.pending_alerts(PASS_LIMIT, now))
            .await
            .map_err(|_| HubError::TaskPanicked)?
    }

    /// 보내기 결과를 행에 적습니다.
    async fn record(&self, episode: &str, result: AlertResult) -> Result<(), HubError> {
        let store = Arc::clone(&self.store);
        let episode = episode.to_owned();
        tokio::task::spawn_blocking(move || store.record_alert(&episode, result, Timestamp::now()))
            .await
            .map_err(|_| HubError::TaskPanicked)?
    }

    /// 속도 제한 창에 자리가 있는지 알려 줍니다.
    fn room(&mut self) -> bool {
        self.prune();
        u32::try_from(self.sends.len()).is_ok_and(|sent| sent < self.max_sends)
    }

    /// 이 알림에 달 Mattermost 버튼입니다 (M5 3단계 §3.2).
    ///
    /// `[mattermost.actions]`가 있고, 알림이 버튼을 받는 종류(죽음·오류·승인 대기)이고,
    /// 세션과 묶여 있을 때만 하나 있습니다. 서명은 지금 시각부터 유효합니다.
    fn buttons(&self, alert: &PendingMessage) -> Vec<Value> {
        let Some(actions) = &self.buttons else {
            return Vec::new();
        };
        let session_id = alert.session_id.as_deref().unwrap_or_default();
        let Some(target) = alert.kind.and_then(|kind| alert_button(kind, session_id)) else {
            return Vec::new();
        };
        let now = Timestamp::now().unix_timestamp();
        vec![button(
            &actions.action_url(),
            &actions.context(&target, now),
            target.kind,
        )]
    }

    /// 창이 비기 시작하는 시각입니다. 창이 비어 있으면 `None`입니다.
    fn frees_at(&mut self) -> Option<Instant> {
        self.prune();
        self.sends
            .front()
            .map(|oldest| *oldest + self.options.rate_window)
    }

    /// 창에서 빠져 나간 보내기는 잊습니다.
    fn prune(&mut self) {
        let cutoff = Instant::now() - self.options.rate_window;
        while self.sends.front().is_some_and(|at| *at <= cutoff) {
            let _gone = self.sends.pop_front();
        }
    }

    /// 끝난 에피소드의 메모리를 지웁니다.
    fn forget(&mut self, episode: &str) {
        self.unsent.remove(episode);
        self.retry_at.remove(episode);
    }
}

/// `next`에 `at`을 기록합니다. 더 이른 시각이 이미 있으면 그대로 둡니다.
fn remember(next: &mut Option<Instant>, at: Instant) {
    *next = Some(next.map_or(at, |old| old.min(at)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_follow_the_spec() {
        let options = SendOptions::default();
        assert_eq!(options.rate_window, Duration::from_secs(600));
        assert_eq!(
            options.backoff,
            [
                Duration::from_secs(5),
                Duration::from_secs(30),
                Duration::from_secs(120)
            ]
        );
        assert_eq!(PASS_LIMIT, 64);
    }

    #[test]
    fn remember_keeps_the_earliest_time() {
        let early = Instant::now();
        let late = early + Duration::from_secs(10);
        let mut next = None;
        remember(&mut next, late);
        remember(&mut next, early);
        assert_eq!(next, Some(early));
        remember(&mut next, late);
        assert_eq!(next, Some(early));
    }
}
