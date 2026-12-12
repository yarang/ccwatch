//! Mattermost 고정 상태 글을 유지하는 작업자 (docs/tasks/m5-2.md §3).
//!
//! 채널에 "현재 세션" 글 하나를 올려 고정해 두고, 세션·기기 상태가 바뀔 때마다 그
//! 글을 고칩니다. 글을 고치는 것이라 푸시는 오지 않습니다. 채널 맨 위의 고정 글만
//! 보면 늘 최신 목록이 보입니다.
//!
//! ```text
//! store 상태 변화 ─ 더러움 표시 ─ debounce(30초) 뒤 ─┐
//!   (broadcast)     (그 사이 온 메시지는 합침)       ├─▶ 갱신
//! 주기 타이머(refresh 5분) ─────────────────────────┘
//!                                                    ▼
//!              sessions_json → 글 만들기 → 본문이 같고 최근에 보냈으면 그만
//!                                      │ 아니오
//!                                      ▼
//!        저장된 글에 PATCH ─ 404·403·400 ─▶ 새 글 POST → pin → kv에 저장
//! ```
//!
//! # 놓치지 않고, 부르지도 않고
//!
//! - 저장소의 [`Store::subscribe`] 채널을 봅니다. 메시지의 **내용은 보지 않습니다.**
//!   "더러움"만 표시하고 글은 늘 저장소에서 새로 읽어 만듭니다. 뒤처져(`Lagged`)
//!   메시지를 놓쳐도 같습니다.
//! - 시작하자마자 한 번 갱신합니다. 첫 갱신이 하는 동안 일어난 변화도 놓치지
//!   않도록 구독을 먼저 겁니다.
//! - 실패하면 30초, 1분, 2분, … 최대 10분 뒤에 다시 시도합니다([`retry_delay`]).
//!   성공하면 간격이 되돌아옵니다.
//! - 네트워크는 이 작업자만 쓰므로 이벤트·하트비트를 받는 쪽은 네트워크를
//!   기다리지 않습니다.
//! - 종료 신호를 받으면 끝납니다. 다만 하던 갱신은 마칩니다. 글을 만드는 요청을
//!   중간에 끊으면 서버에는 글이 생겼는데 id를 몰라 다음에 글이 하나 더 생깁니다.
//!   요청마다 상한([`super::status_api::API_TIMEOUT`])이 있어 기다림도 그 안에
//!   끝납니다.
//! - 글 머리의 "갱신" 시각은 `allowed_user_ids`의 첫 사용자의 시간대로 적습니다
//!   ([`StatusTimezone`]). 그 사용자의 시간대를 읽지 못하면 대체 시간대로 적습니다.
//!   시간대를 읽지 못했다고 갱신을 멈추지 않습니다. 글의 나머지(세션 표)는 시간대와
//!   상관없이 유용합니다.

use std::sync::Arc;
use std::time::Duration;

use ccwatch_core::envelope::Timestamp;
use serde_json::Value;
use tokio::sync::broadcast;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio::time::MissedTickBehavior;

use crate::error::HubError;
use crate::mattermost::MattermostStatus;
use crate::mattermost::format as md;
use crate::mattermost::status_api::Failure;
use crate::mattermost::status_api::MattermostApi;
use crate::mattermost::status_api::Patch;
use crate::mattermost::status_api::StatusApi;
use crate::mattermost::status_api::client;
use crate::mattermost::status_api::is_post_id;
use crate::mattermost::timezone::StatusTimezone;
use crate::server::at_least_one_ms;
use crate::sse::SseMessage;
use crate::state::AppState;
use crate::store::Store;

/// 고정 글의 id가 든 `kv` 키입니다(docs/tasks/m5-2.md §2).
pub(crate) const KV_POST_ID: &str = "mattermost.status.post_id";

/// 그 글이 든 채널의 id가 든 `kv` 키입니다. 채널이 바뀌면 저장된 글을 버리는 데
/// 씁니다.
pub(crate) const KV_CHANNEL_ID: &str = "mattermost.status.channel_id";

/// 실패한 뒤 다시 시도하기까지 기다리는 첫 간격입니다(§3-5: 30초).
pub const RETRY_DELAY: Duration = Duration::from_secs(30);

/// 다시 시도 간격의 상한입니다(§3-5: 10분).
pub const RETRY_MAX: Duration = Duration::from_secs(10 * 60);

/// 고정 상태 글 작업자의 운영 시간 가운데 `hub.toml`에 없는 것들입니다.
///
/// `debounce`·`refresh`는 `[mattermost.status]` 표의 값이라 여기 없습니다. 운영은
/// [`Default`]이고 시험은 짧게 줄여 씁니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusOptions {
    /// 실패한 뒤 다시 시도하기까지 기다리는 첫 간격입니다([`RETRY_DELAY`]).
    pub retry: Duration,
    /// 다시 시도 간격의 상한입니다([`RETRY_MAX`]).
    pub retry_max: Duration,
}

impl Default for StatusOptions {
    /// 설계서의 값들입니다.
    fn default() -> Self {
        Self {
            retry: RETRY_DELAY,
            retry_max: RETRY_MAX,
        }
    }
}

/// 실패가 거듭될수록 늘어나는 다시 시도 간격입니다. `failures`는 연속으로 실패한
/// 횟수(1 이상)입니다: 30초, 1분, 2분, 4분, 8분, 그 뒤로는 10분입니다.
///
/// Mattermost가 오래 죽어 있어도 10분에 한 번씩만 묻습니다. 거듭 횟수가 아무리
/// 커도 넘치지 않습니다.
pub(crate) fn retry_delay(base: Duration, max: Duration, failures: u32) -> Duration {
    let mut delay = base;
    for _ in 1..failures {
        delay = delay.saturating_mul(2);
        if delay >= max {
            return max;
        }
    }
    delay.min(max)
}

/// 고정 상태 글 작업자를 띄웁니다. 허브 종료 신호를 받으면 멈춥니다.
///
/// `status`는 봇 토큰 파일까지 읽은 설정입니다. 시작하자마자 한 번 갱신합니다.
/// `timezone`은 글 머리의 "갱신" 시각을 적을 시간대의 출처입니다(M5 4단계 §4).
pub(crate) fn spawn(
    state: AppState,
    status: MattermostStatus,
    timezone: StatusTimezone,
    options: StatusOptions,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        // 구독을 먼저 겁니다. 첫 갱신이 하는 동안 일어난 변화도 놓치지 않습니다.
        let changes = state.store().subscribe();
        let mut shutdown = state.shutdown();
        let http = match client() {
            Ok(http) => http,
            Err(failure) => {
                tracing::error!(
                    error = %failure.describe(),
                    "cannot build the HTTP client for the Mattermost status post"
                );
                return;
            }
        };
        let api = MattermostApi::new(
            http,
            status.api_url().clone(),
            status.bot_token().to_owned(),
        );
        let mut worker = Worker::new(state.store_handle(), api, &status, timezone, options);
        worker.run(changes, &mut shutdown).await;
        tracing::info!("the Mattermost status worker stopped");
    })
}

/// 마지막으로 **성공해 보낸** 글입니다.
struct Sent {
    /// 갱신 시각 줄을 뺀 본문입니다. 다음 갱신의 본문과 비교합니다.
    body: String,
    /// 보낸 시각입니다.
    at: Instant,
}

/// 돌고 있는 고정 상태 글 작업자입니다. `A`는 Mattermost API입니다. 운영은
/// [`MattermostApi`]이고 시험은 가짜 구현입니다.
struct Worker<A> {
    /// 세션 목록과 `kv`를 읽는 저장소입니다. SQLite 호출은 블로킹 풀에서 합니다.
    store: Arc<Store>,
    api: A,
    /// 고정 글을 올릴 채널의 id입니다. 저장된 글이 다른 채널에 있으면 새로 만듭니다.
    channel_id: String,
    /// 상태가 바뀐 뒤 기다리는 시간입니다(§3-3).
    debounce: Duration,
    /// 변화가 없어도 글을 다시 쓰는 주기입니다(§3-3).
    refresh: Duration,
    /// 글 머리의 갱신 시각을 적는 시간대입니다. 첫 사용자의 시간대이고, 알 수 없으면
    /// 대체 시간대입니다(M5 4단계 §4).
    timezone: StatusTimezone,
    options: StatusOptions,
    /// 저장소 변화를 처음 본 시각입니다. `Some`이면 더러운 상태입니다. 그 사이에 온
    /// 변화는 이 시각을 옮기지 않습니다(합칩니다).
    dirty_since: Option<Instant>,
    /// 주기 틱이 왔는데 아직 반영하지 않았습니다.
    periodic: bool,
    /// 연속으로 실패한 횟수입니다. 성공하면 0으로 돌아갑니다.
    failures: u32,
    /// 실패한 뒤 다음 시도를 미룬 시각입니다. 실패가 없으면 `None`입니다.
    retry_at: Option<Instant>,
    /// 마지막으로 성공해 보낸 글입니다. 허브를 다시 시작하면 `None`이라 바로 한 번
    /// 보냅니다(글의 갱신 시각을 새로 쓰기 위해서입니다).
    last_sent: Option<Sent>,
    /// 끝낸 갱신의 수입니다. 시험이 작업자가 쉬는 때를 기다리는 데만 씁니다. 갱신은
    /// 블로킹 풀에서 저장소를 읽어 **실제 시간**이 흐르므로, 멈춘 시계만으로는 갱신이
    /// 끝났는지 알 수 없습니다.
    #[cfg(test)]
    finished: Arc<AttemptLog>,
}

/// 시험용: 작업자가 갱신을 마칠 때마다 세고 기다리는 시험을 깨웁니다.
#[cfg(test)]
#[derive(Default)]
struct AttemptLog {
    count: std::sync::atomic::AtomicU64,
    done: tokio::sync::Notify,
}

impl<A: StatusApi> Worker<A> {
    /// 저장소·API·설정으로 작업자를 만듭니다. 아직 돌지 않습니다.
    fn new(
        store: Arc<Store>,
        api: A,
        status: &MattermostStatus,
        timezone: StatusTimezone,
        options: StatusOptions,
    ) -> Self {
        Self {
            store,
            api,
            channel_id: status.channel_id().to_owned(),
            debounce: status.debounce(),
            refresh: status.refresh(),
            timezone,
            options,
            dirty_since: None,
            periodic: false,
            failures: 0,
            retry_at: None,
            last_sent: None,
            #[cfg(test)]
            finished: Arc::new(AttemptLog::default()),
        }
    }

    /// 종료 신호가 올 때까지 돕니다.
    ///
    /// 1. 시작하자마자 한 번 갱신합니다.
    /// 2. 저장소의 메시지(`session`·`host`·`action`·`reset`)를 받으면 더러움으로
    ///    표시합니다. `Lagged`도 더러움입니다.
    /// 3. 더러우면 `debounce`만큼 기다린 뒤 갱신합니다. 더럽지 않아도 `refresh`
    ///    주기마다 갱신합니다.
    async fn run(
        &mut self,
        mut changes: broadcast::Receiver<SseMessage>,
        shutdown: &mut watch::Receiver<bool>,
    ) {
        self.attempt().await;
        let mut tick = tokio::time::interval(at_least_one_ms(self.refresh));
        // 한 번 밀린 뒤 몰아서 돌지 않습니다.
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // `interval`의 첫 틱은 바로 옵니다. 주기는 시작 직후의 갱신부터 셉니다.
        tick.reset();
        loop {
            // 쌓인 메시지를 먼저 비웁니다. 그다음에 기다림을 정하면, 비운 메시지가
            // 일으킨 갱신이 이번 차례에 반드시 예정됩니다.
            if self.drain(&mut changes) {
                break;
            }
            tokio::select! {
                biased;
                _ = shutdown.changed() => break,
                received = changes.recv() => match received {
                    Ok(_) => self.mark_dirty(),
                    // 놓친 메시지가 있습니다. 무엇이 바뀌었는지는 글을 새로 만들면
                    // 드러나므로 더러움 하나로 충분합니다.
                    Err(broadcast::error::RecvError::Lagged(_)) => self.mark_dirty(),
                    // 저장소(송신자)가 사라졌습니다. 더 오는 변화가 없습니다.
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                _ = tick.tick() => self.periodic = true,
                _ = wait_until(self.deadline()) => self.attempt().await,
            }
        }
    }

    /// 채널에 쌓인 메시지를 모두 비우고 더러움을 표시합니다. 저장소가 사라졌으면
    /// 참입니다.
    fn drain(&mut self, changes: &mut broadcast::Receiver<SseMessage>) -> bool {
        loop {
            match changes.try_recv() {
                Ok(_) => self.mark_dirty(),
                Err(broadcast::error::TryRecvError::Lagged(_)) => self.mark_dirty(),
                Err(broadcast::error::TryRecvError::Empty) => return false,
                Err(broadcast::error::TryRecvError::Closed) => return true,
            }
        }
    }

    /// 저장소가 바뀌었음을 적어 둡니다. 이미 더러우면 처음 본 시각을 유지합니다.
    /// 그래야 변화가 이어져도 기다림이 끝없이 늘어나지 않습니다.
    fn mark_dirty(&mut self) {
        self.dirty_since.get_or_insert_with(Instant::now);
    }

    /// 다음 갱신을 시작해야 할 시각입니다. 바꿀 것도, 주기가 된 것도 없으면 `None`
    /// 입니다(새 메시지나 틱, 종료 신호를 기다립니다).
    ///
    /// 실패한 뒤에는 아무리 일이 생겨도 [`Self::retry_at`] 전에는 시작하지 않습니다.
    fn deadline(&self) -> Option<Instant> {
        let due = if let Some(since) = self.dirty_since {
            since + self.debounce
        } else if self.periodic {
            Instant::now()
        } else {
            return None;
        };
        // 실패 뒤의 대기가 남아 있으면 그때까지, 아니면 바로.
        Some(due.max(self.retry_at.unwrap_or(due)))
    }

    /// 갱신 한 번을 시도하고 결과를 상태에 적습니다. 성공하면 다시 시도 간격이
    /// 되돌아오고, 실패하면 간격이 늘어납니다.
    async fn attempt(&mut self) {
        // 이번 갱신이 반영하는 것은 지금까지의 변화입니다. 갱신하는 동안 온 변화는
        // 새로 더러워져 다음 차례에 반영됩니다.
        self.dirty_since = None;
        self.periodic = false;
        match self.sync().await {
            Ok(()) => {
                self.failures = 0;
                self.retry_at = None;
            }
            Err(failure) => {
                self.failures = self.failures.saturating_add(1);
                let delay = retry_delay(self.options.retry, self.options.retry_max, self.failures);
                self.retry_at = Some(Instant::now() + delay);
                // 실패한 갱신은 그대로 다시 합니다. 반영할 것이 이미 있었다는 뜻이므로
                // 주기 자리에 다시 둡니다. 새 변화가 오면 그것과 합쳐집니다.
                self.periodic = true;
                if failure.is_unauthorized() {
                    tracing::warn!(
                        retry_in = ?delay,
                        "Mattermost does not accept the bot token (HTTP 401); fix bot_token_file and restart the hub"
                    );
                } else {
                    tracing::warn!(
                        error = %failure.describe(),
                        retry_in = ?delay,
                        "cannot update the Mattermost status post; retrying"
                    );
                }
            }
        }
        #[cfg(test)]
        {
            self.finished
                .count
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.finished.done.notify_waiters();
        }
    }

    /// 갱신 한 번입니다 (§3-4, §5): 저장소를 읽어 글을 만들고, 보내야 하면 보냅니다.
    async fn sync(&mut self) -> Result<(), Failure> {
        // 시간대를 먼저 정합니다. 프로필을 읽는 데 시간이 걸릴 수 있어서, 그 뒤에
        // 시각을 재야 글 머리의 "갱신"과 표의 지속이 서로 맞습니다. 읽지 못해도 대체
        // 시간대로 글은 나갑니다.
        let zone = self.timezone.get().await;
        let (now, rows, stored) = self.snapshot().await?;
        let post = md::status_post(&rows, now, &zone);
        // 본문이 지난번과 같고 최근(`refresh` 안)에 보냈으면 다시 보내지 않습니다.
        let unchanged = self
            .last_sent
            .as_ref()
            .is_some_and(|last| last.body == post.body && last.at.elapsed() < self.refresh);
        if unchanged && stored.is_some() {
            return Ok(());
        }
        let message = post.post.as_str();
        match stored {
            Some(post_id) => match self.api.patch(&post_id, message).await {
                Ok(Patch::Updated) => tracing::debug!("patched the Mattermost status post"),
                Ok(Patch::Gone) => self.recreate(message).await?,
                Err(failure) => return Err(failure),
            },
            None => self.recreate(message).await?,
        }
        self.last_sent = Some(Sent {
            body: post.body,
            at: Instant::now(),
        });
        Ok(())
    }

    /// 지금의 세션 목록과 저장소에 남은 고정 글을 한 번에 읽습니다.
    ///
    /// 시각은 목록의 지속 시간과 글 머리의 갱신 시각이 서로 맞도록 한 곳에서 정합니다.
    /// 셋째 값은 저장된 글의 id입니다. 글 id와 채널 id가 둘 다 남아 있고, 채널이
    /// 설정과 같고, id가 글 id 모양일 때만 `Some`입니다. 채널이 바뀌었거나 값을 못
    /// 쓰면 저장된 글을 버리고 새로 만듭니다.
    async fn snapshot(&self) -> Result<(Timestamp, Vec<Value>, Option<String>), Failure> {
        let store = Arc::clone(&self.store);
        let channel_id = self.channel_id.clone();
        tokio::task::spawn_blocking(move || {
            let now = Timestamp::now();
            let rows = store.sessions_json(now, false)?;
            let stored = match (store.kv_get(KV_POST_ID)?, store.kv_get(KV_CHANNEL_ID)?) {
                (Some(post_id), Some(stored_channel))
                    if stored_channel == channel_id && is_post_id(&post_id) =>
                {
                    Some(post_id)
                }
                _ => None,
            };
            Ok::<_, HubError>((now, rows, stored))
        })
        .await
        .map_err(|_| Failure::Store(HubError::TaskPanicked))
        .and_then(|result| result.map_err(Failure::Store))
    }

    /// 새 글을 올리고 고정합니다 (§5). `post_id`를 받자마자 `kv`에 적습니다. 핀이
    /// 실패해도 글은 이미 있으니 id를 남기고 경고만 합니다.
    ///
    /// 저장이 핀보다 앞입니다. 반대로 하면 핀과 저장 사이에 허브가 죽을 때 고정된 글만
    /// 남고 id를 몰라 다음 시작 때 글이 하나 더 생깁니다.
    async fn recreate(&mut self, message: &str) -> Result<(), Failure> {
        let post_id = self.api.create(&self.channel_id, message).await?;
        let store = Arc::clone(&self.store);
        let (saved, channel_id) = (post_id.clone(), self.channel_id.clone());
        tokio::task::spawn_blocking(move || -> Result<(), HubError> {
            store.kv_set(KV_POST_ID, &saved)?;
            store.kv_set(KV_CHANNEL_ID, &channel_id)
        })
        .await
        .map_err(|_| Failure::Store(HubError::TaskPanicked))
        .and_then(|result| result.map_err(Failure::Store))?;
        if let Err(failure) = self.api.pin(&post_id).await {
            tracing::warn!(
                error = %failure.describe(),
                "cannot pin the Mattermost status post; its id is saved and it is still updated"
            );
        } else {
            tracing::debug!("created the Mattermost status post");
        }
        Ok(())
    }
}

/// `deadline`이 있으면 그때까지 기다립니다. 없으면 영원히 기다립니다. 끝내는 것은
/// 다른 가지(메시지·틱·종료 신호)의 몫입니다.
async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::PoisonError;
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::Ordering;

    use ccwatch_core::envelope::ENVELOPE_VERSION;
    use ccwatch_core::envelope::Envelope;
    use ccwatch_core::envelope::PROVIDER;
    use ccwatch_core::wire::IngestBody;
    use futures_util::future::BoxFuture;
    use jiff::tz::TimeZone;
    use reqwest::StatusCode;
    use serde_json::Value as Json;
    use serde_json::json;
    use tokio::sync::Notify;

    use crate::config::HostEntry;
    use crate::mattermost::timezone::StatusTimezone;
    use crate::mattermost::timezone::TimezoneLookup;
    use crate::notify::sink::SendFailure;
    use crate::sse::CHANNEL_CAPACITY;

    /// 멈춘 시계에서 쓰는 시간들입니다. 운영 값 그대로입니다(초).
    const DEBOUNCE_SECS: u64 = 30;
    const REFRESH_SECS: u64 = 5 * 60;
    /// 호출이 끝나기를 기다리는 상한입니다(멈춘 시계). 운영 주기보다 길어 시험이
    /// 멈추면 시간이 흘러 실패하게 됩니다.
    const PATIENCE: Duration = Duration::from_secs(60 * 60);
    /// 고정 글을 올리는 채널입니다(26자).
    const CHANNEL_A: &str = "chan01example0000000000001";
    /// 설정을 바꿀 때의 다른 채널입니다.
    const CHANNEL_B: &str = "chan02example0000000000002";
    /// 고정 글의 시각을 정하는 사용자입니다(`allowed_user_ids`의 첫 사용자).
    const FIRST_USER: &str = "user01example0000000000001";

    fn debounce() -> Duration {
        Duration::from_secs(DEBOUNCE_SECS)
    }

    /// 시스템 tzdb가 있으면 참입니다. 없는 환경에서는 tzdb가 필요한 시험을 건너뜁니다.
    fn has_tzdb() -> bool {
        std::path::Path::new("/usr/share/zoneinfo/Asia/Seoul").is_file()
    }

    // ---- 가짜 Mattermost API ----

    /// 가짜 API가 받은 호출입니다.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Call {
        Patch { post_id: String, message: String },
        Create { channel_id: String, message: String },
        Pin { post_id: String },
    }

    impl Call {
        /// 글을 보내는 호출의 본문입니다. 고정(pin)에는 없습니다.
        fn message(&self) -> Option<&str> {
            match self {
                Self::Patch { message, .. } | Self::Create { message, .. } => Some(message),
                Self::Pin { .. } => None,
            }
        }

        /// 호출이 가리키는 글의 id입니다. 새 글을 만드는 호출에는 없습니다.
        fn post_id(&self) -> Option<&str> {
            match self {
                Self::Patch { post_id, .. } | Self::Pin { post_id, .. } => Some(post_id),
                Self::Create { .. } => None,
            }
        }

        fn is_patch_of(&self, post_id: &str) -> bool {
            matches!(self, Self::Patch { .. }) && self.post_id() == Some(post_id)
        }
    }

    /// 가짜 API가 호출에 내는 답입니다.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Reply {
        /// 성공입니다.
        Ok,
        /// 글이 없습니다(404). 글을 고치는 호출에만 뜻이 있습니다.
        Gone,
        /// 이 상태 코드로 답합니다.
        Status(u16),
    }

    /// 가짜 API가 사용자 프로필 조회에 내는 답입니다(M5 4단계).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum UserReply {
        /// 프로필에 이 IANA 이름이 있습니다.
        Zone(&'static str),
        /// 403으로 거절합니다.
        Refused,
    }

    /// 받은 호출을 기록하고 결정표대로 답하는 가짜 Mattermost API입니다.
    struct FakeApi {
        /// 호출마다 앞에서 하나씩 꺼내 답합니다. 비면 성공입니다.
        script: Mutex<VecDeque<Reply>>,
        /// 받은 호출과 그 시각(멈춘 시계)입니다.
        calls: Mutex<Vec<(Instant, Call)>>,
        /// 호출이 들어올 때마다 깨웁니다.
        called: Notify,
        /// 다음 새 글의 번호입니다.
        created: AtomicU64,
        /// 참이면 들어온 호출을 [`FakeApi::release`]까지 붙잡아 둡니다. 느린 서버를
        /// 만들어 작업자가 바쁜 동안 변화가 쏟아지는 상황을 만듭니다.
        held: AtomicBool,
        released: Notify,
        /// 사용자 프로필 조회에 내는 답입니다. 시험의 기본값은 거절입니다.
        user_reply: Mutex<UserReply>,
        /// 프로필 조회를 물어본 사용자 id입니다(물어본 순서대로). 글과 관련된
        /// 호출이 아니라서 [`FakeApi::calls`]에는 넣지 않습니다.
        users: Mutex<Vec<String>>,
    }

    impl FakeApi {
        fn new() -> Self {
            Self {
                script: Mutex::new(VecDeque::new()),
                calls: Mutex::new(Vec::new()),
                called: Notify::new(),
                created: AtomicU64::new(0),
                held: AtomicBool::new(false),
                released: Notify::new(),
                user_reply: Mutex::new(UserReply::Refused),
                users: Mutex::new(Vec::new()),
            }
        }

        /// 사용자 프로필 조회가 이 답으로 응답받게 합니다.
        fn answer_user(&self, reply: UserReply) {
            *self
                .user_reply
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = reply;
        }

        /// 프로필 조회를 물어본 사용자 id입니다(물어본 순서대로).
        fn users(&self) -> Vec<String> {
            self.users
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }

        /// 앞으로 오는 호출이 이 답들로 차례로 응답받게 합니다.
        fn queue(&self, replies: &[Reply]) {
            self.script
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend(replies);
        }

        /// 다음 호출을 [`Self::release`]까지 붙잡아 둡니다.
        fn hold_next(&self) {
            self.held.store(true, Ordering::SeqCst);
        }

        fn release(&self) {
            self.held.store(false, Ordering::SeqCst);
            self.released.notify_waiters();
        }

        fn calls(&self) -> Vec<(Instant, Call)> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }

        /// `n`번째(0부터) 호출을 기다려 그 시각과 내용을 돌려줍니다.
        async fn call(&self, n: usize) -> (Instant, Call) {
            tokio::time::timeout(PATIENCE, async {
                loop {
                    let notified = self.called.notified();
                    if let Some(call) = self.calls().get(n).cloned() {
                        return call;
                    }
                    notified.await;
                }
            })
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "call #{n} never arrived; the worker made {:?}",
                    self.calls()
                )
            })
        }

        /// 호출을 기록하고, 붙잡혀 있으면 풀릴 때까지 기다린 뒤 결정표대로 답합니다.
        async fn answer(&self, call: Call) -> Reply {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((Instant::now(), call));
            self.called.notify_waiters();
            while self.held.load(Ordering::SeqCst) {
                self.released.notified().await;
            }
            self.script
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front()
                .unwrap_or(Reply::Ok)
        }
    }

    /// 상태 코드 하나로 실패합니다.
    fn failed(code: u16) -> Failure {
        Failure::Http(SendFailure::Status(
            StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        ))
    }

    impl StatusApi for Arc<FakeApi> {
        fn patch<'a>(
            &'a self,
            post_id: &'a str,
            message: &'a str,
        ) -> BoxFuture<'a, Result<Patch, Failure>> {
            Box::pin(async move {
                let reply = self
                    .answer(Call::Patch {
                        post_id: post_id.to_owned(),
                        message: message.to_owned(),
                    })
                    .await;
                match reply {
                    Reply::Ok => Ok(Patch::Updated),
                    Reply::Gone => Ok(Patch::Gone),
                    Reply::Status(404 | 403 | 400) => Ok(Patch::Gone),
                    Reply::Status(code) => Err(failed(code)),
                }
            })
        }

        fn create<'a>(
            &'a self,
            channel_id: &'a str,
            message: &'a str,
        ) -> BoxFuture<'a, Result<String, Failure>> {
            Box::pin(async move {
                let reply = self
                    .answer(Call::Create {
                        channel_id: channel_id.to_owned(),
                        message: message.to_owned(),
                    })
                    .await;
                match reply {
                    Reply::Ok | Reply::Status(201) => {
                        let n = self.created.fetch_add(1, Ordering::SeqCst) + 1;
                        Ok(format!("post{n}"))
                    }
                    Reply::Gone => Err(failed(404)),
                    Reply::Status(code) => Err(failed(code)),
                }
            })
        }

        fn pin<'a>(&'a self, post_id: &'a str) -> BoxFuture<'a, Result<(), Failure>> {
            Box::pin(async move {
                let reply = self
                    .answer(Call::Pin {
                        post_id: post_id.to_owned(),
                    })
                    .await;
                match reply {
                    Reply::Ok => Ok(()),
                    Reply::Gone => Err(failed(404)),
                    Reply::Status(code) => Err(failed(code)),
                }
            })
        }

        fn open_dialog<'a>(&'a self, _request: &'a Value) -> BoxFuture<'a, Result<(), Failure>> {
            // 고정 상태 글 작업자는 대화상자를 열지 않습니다. 이 가짜는 그 호출을 받지
            // 않습니다(끝점 시험은 `tests/mattermost_actions.rs`가 봅니다).
            Box::pin(async { Err(failed(500)) })
        }

        fn user_timezone<'a>(
            &'a self,
            user_id: &'a str,
        ) -> BoxFuture<'a, Result<Option<String>, Failure>> {
            self.users
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(user_id.to_owned());
            let reply = *self
                .user_reply
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            Box::pin(async move {
                match reply {
                    UserReply::Zone(name) => Ok(Some(name.to_owned())),
                    UserReply::Refused => Err(failed(403)),
                }
            })
        }
    }

    // ---- 도구: 저장소·작업자·시계 ----

    /// 작업자를 돌리는 데 드는 것들입니다. 저장소와 가짜 API는 한 시험 안에서
    /// 하나씩이고, 작업자는 여러 번 띄울 수 있습니다(다시 시작).
    struct Harness {
        _dir: tempfile::TempDir,
        store: Arc<Store>,
        fake: Arc<FakeApi>,
        host: HostEntry,
        /// 다음 봉투의 `seq`입니다.
        seq: u64,
    }

    /// 돌고 있는 작업자입니다. 버리면 멈춥니다.
    struct Running {
        task: JoinHandle<()>,
        shutdown: watch::Sender<bool>,
        /// 작업자가 마친 갱신의 기록입니다.
        log: Arc<AttemptLog>,
    }

    impl Harness {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("temp dir");
            let path = dir.path().join("ccwatch").join("hub.db");
            let store = Arc::new(Store::open(&path, time::Duration::seconds(1_800)).expect("open"));
            Self {
                _dir: dir,
                store,
                fake: Arc::new(FakeApi::new()),
                host: HostEntry {
                    name: "mac-b".to_owned(),
                    token_sha256: "x".repeat(64),
                },
                seq: 0,
            }
        }

        /// 설정의 채널이 `channel`인 작업자를 띄웁니다. 작업자는 가짜 API로 첫 사용자
        /// ([`FIRST_USER`])의 시간대를 읽습니다. 답은 [`FakeApi::answer_user`]로 정합니다
        /// (처음에는 거절이므로 대체 시간대 `UTC`가 쓰입니다).
        fn start(&self, channel: &str) -> Running {
            let changes = self.store.subscribe();
            let (shutdown, mut shutdown_rx) = watch::channel(false);
            let status =
                MattermostStatus::for_tests(channel, debounce(), Duration::from_secs(REFRESH_SECS));
            // 작업자를 여러 번 띄울 수 있어서(다시 시작) 그때마다 조회도 새로 만듭니다.
            // 허브를 다시 시작하면 캐시도 비는 것과 같습니다. 가짜 API의 구현은
            // `Arc<FakeApi>`에 있어서 trait 객체로는 바로 옮길 수 없습니다. 한 번 더
            // `Arc`로 싸서 넘깁니다.
            let api: Arc<dyn StatusApi> = Arc::new(self.fake.clone());
            let timezone = StatusTimezone::new(
                Arc::new(TimezoneLookup::new(Some(api), TimeZone::UTC)),
                Some(FIRST_USER.to_owned()),
            );
            let mut worker = Worker::new(
                Arc::clone(&self.store),
                Arc::clone(&self.fake),
                &status,
                timezone,
                StatusOptions::default(),
            );
            let log = Arc::clone(&worker.finished);
            let task = tokio::spawn(async move {
                worker.run(changes, &mut shutdown_rx).await;
            });
            Running {
                task,
                shutdown,
                log,
            }
        }

        /// 살아 있는 세션 하나를 저장소에 넣습니다. 이벤트 시각이 3일 반 전이라 상태가
        /// 된 때는 시험 도중에 글의 "지속"이 바뀌지 않습니다. 본문은 세션 id로만
        /// 달라집니다.
        fn add_session(&mut self, session: &str) {
            let old = Timestamp::now()
                .checked_sub(time::Duration::days(3) + time::Duration::minutes(30))
                .unwrap_or(Timestamp::now());
            let prompt = format!("{session} 프롬프트 | @channel");
            let events = {
                let mut envelope = |event: &str, data: Json| {
                    self.seq += 1;
                    Envelope {
                        v: ENVELOPE_VERSION,
                        provider: PROVIDER.to_owned(),
                        host: "mac-b".to_owned(),
                        seq: self.seq,
                        ts: old,
                        claude_pid: Some(22_380),
                        proc_start: None,
                        parent_claude_pid: None,
                        parent_proc_start: None,
                        entrypoint: None,
                        event: event.to_owned(),
                        session_id: session.to_owned(),
                        cwd: "/opt/repos/ccwatch".to_owned(),
                        data: data.as_object().cloned().unwrap_or_default(),
                    }
                };
                vec![
                    envelope("SessionStart", json!({"source": "startup"})),
                    envelope("UserPromptSubmit", json!({"prompt_excerpt": prompt})),
                ]
            };
            self.store
                .ingest(
                    &self.host,
                    &IngestBody {
                        host: "mac-b".to_owned(),
                        events,
                    },
                    Timestamp::now(),
                )
                .expect("ingest");
        }

        /// 저장소에서 메시지 하나를 냅니다. 세션은 그대로라 글의 본문은 바뀌지
        /// 않습니다. 작업자에게는 변화로 보입니다.
        fn touch(&self) {
            self.store.publish(SseMessage::retained());
        }

        /// 저장소에 남은 고정 글 `(글 id, 채널 id)`입니다.
        fn stored(&self) -> Option<(String, String)> {
            Some((
                self.store.kv_get(KV_POST_ID).expect("read")?,
                self.store.kv_get(KV_CHANNEL_ID).expect("read")?,
            ))
        }
    }

    impl Running {
        /// 종료 신호를 보내고 작업자가 끝나기를 기다립니다. 작업자가 마친 갱신의
        /// 수를 돌려줍니다. 끝난 뒤에는 갱신이 더 없으므로 그것이 최종 횟수입니다.
        async fn stop(self) -> u64 {
            let _ = self.shutdown.send(true);
            tokio::time::timeout(PATIENCE, self.task)
                .await
                .expect("the worker must stop on the shutdown signal")
                .expect("the worker must not panic");
            self.log.count.load(Ordering::SeqCst)
        }

        /// 마친 갱신의 수입니다.
        fn attempts(&self) -> u64 {
            self.log.count.load(Ordering::SeqCst)
        }

        /// 작업자가 `n`번째 갱신을 **마칠** 때까지 기다립니다.
        ///
        /// 갱신은 블로킹 풀에서 저장소를 읽습니다. 시계를 흘린 뒤 이것을 기다리지
        /// 않고 다시 흘리면, 갱신이 엉뚱한 시각에 본문을 비교하게 됩니다. 기다리는
        /// 동안 시계는 작업자의 다음 타이머까지만 자동으로 흐릅니다.
        async fn settled(&self, n: u64) {
            tokio::time::timeout(PATIENCE, async {
                loop {
                    let notified = self.log.done.notified();
                    if self.attempts() >= n {
                        return;
                    }
                    notified.await;
                }
            })
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "the worker never finished attempt #{n}; it finished {}",
                    self.attempts()
                )
            });
        }
    }

    /// 준비된 작업들이 돌도록 실행 흐름을 몇 번 양보합니다. 멈춘 시계는 흐르지
    /// 않습니다. 시간을 흘리는 것은 [`advance`]뿐입니다.
    async fn settle() {
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
    }

    /// 멈춘 시계를 `secs`초 앞으로 돌립니다. 그 사이에 울린 타이머의 일이 끝났는지는
    /// [`Running::settled`]로 따로 기다립니다.
    async fn advance(secs: u64) {
        tokio::time::advance(Duration::from_secs(secs)).await;
        settle().await;
    }

    /// 첫 호출 두 개(새 글 만들기·고정)가 끝나기를 기다립니다.
    async fn created(h: &Harness) {
        let (_, call) = h.fake.call(0).await;
        assert!(matches!(call, Call::Create { .. }), "{call:?}");
        let (_, call) = h.fake.call(1).await;
        assert_eq!(call.post_id(), Some("post1"), "{call:?}");
    }

    // ---- 시험 ----

    #[test]
    fn the_retry_delay_doubles_up_to_ten_minutes() {
        let expected = [30, 60, 120, 240, 480, 600, 600, 600];
        for (failures, secs) in expected.into_iter().enumerate() {
            let failures = u32::try_from(failures + 1).expect("small");
            assert_eq!(
                retry_delay(RETRY_DELAY, RETRY_MAX, failures),
                Duration::from_secs(secs),
                "after {failures} failures"
            );
        }
        assert_eq!(retry_delay(RETRY_DELAY, RETRY_MAX, 0), RETRY_DELAY);
        assert_eq!(
            retry_delay(RETRY_DELAY, RETRY_MAX, u32::MAX),
            RETRY_MAX,
            "a huge count neither overflows nor exceeds the cap"
        );
        assert_eq!(
            StatusOptions::default(),
            StatusOptions {
                retry: RETRY_DELAY,
                retry_max: RETRY_MAX
            }
        );
        assert_eq!(RETRY_DELAY, Duration::from_secs(30));
        assert_eq!(RETRY_MAX, Duration::from_secs(10 * 60));

        // 시험이 줄여 쓰는 짧은 값도 같은 모양입니다.
        let short = StatusOptions {
            retry: Duration::from_millis(80),
            retry_max: Duration::from_millis(200),
        };
        let gaps = [80, 160, 200, 200];
        for (failures, millis) in gaps.into_iter().enumerate() {
            let failures = u32::try_from(failures + 1).expect("small");
            assert_eq!(
                retry_delay(short.retry, short.retry_max, failures),
                Duration::from_millis(millis)
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn on_start_the_worker_creates_pins_and_remembers_a_post() {
        let h = Harness::new();
        let running = h.start(CHANNEL_A);

        // 저장소가 비어 있으면 글에 표가 없습니다.
        let (at, call) = h.fake.call(0).await;
        let Call::Create {
            channel_id,
            message,
        } = call
        else {
            panic!("the first call must create the post: {:?}", h.fake.calls());
        };
        assert_eq!(channel_id, CHANNEL_A);
        assert!(
            message.starts_with("#### 📋 현재 세션 — 갱신 "),
            "{message}"
        );
        // 가짜 API는 첫 사용자의 시간대를 알려 주지 않으므로(거절) 대체 시간대 `UTC`로
        // 적습니다. 글은 그래도 바로 나갑니다.
        assert!(
            message.ends_with(
                " UTC\n**진행 중 0개**\n진행 중인 세션이 없습니다.\n\
                 _`/ccw ls`·`/ccw show <id>`로 자세히 볼 수 있습니다._"
            ),
            "{message}"
        );
        assert_eq!(
            h.fake.users(),
            [FIRST_USER],
            "the first allowed user is asked"
        );
        assert_eq!(at, Instant::now(), "nothing is waited for on start");
        let (_, call) = h.fake.call(1).await;
        assert_eq!(
            call,
            Call::Pin {
                post_id: "post1".to_owned(),
            }
        );
        assert_eq!(h.stored(), Some(("post1".to_owned(), CHANNEL_A.to_owned())));
        running.settled(1).await;

        // 아무 일도 없으면 주기 전까지 아무것도 더 보내지 않습니다.
        advance(REFRESH_SECS - 1).await;
        assert_eq!(h.fake.calls().len(), 2);
        assert_eq!(running.attempts(), 1, "no refresh happened");
        running.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn changes_inside_the_debounce_window_are_merged_into_one_patch() {
        let mut h = Harness::new();
        let running = h.start(CHANNEL_A);
        created(&h).await;
        running.settled(1).await;

        // 상태가 세 번 바뀝니다. 그 사이에 작업자가 돌 틈이 있어도 창은 하나입니다.
        h.add_session("s-one");
        settle().await;
        h.add_session("s-two");
        h.touch();
        settle().await;
        h.add_session("s-three");
        settle().await;
        assert_eq!(h.fake.calls().len(), 2, "nothing is sent right away");

        advance(DEBOUNCE_SECS - 1).await;
        assert_eq!(h.fake.calls().len(), 2, "the debounce has not elapsed");

        advance(1).await;
        let (_, call) = h.fake.call(2).await;
        assert!(call.is_patch_of("post1"), "{call:?}");
        let message = call.message().expect("a patch carries the post");
        assert!(message.contains("**진행 중 3개**"), "{message}");
        for session in ["s-one", "s-two", "s-three"] {
            assert!(message.contains(&format!("`{session}`")), "{message}");
        }
        // 세션에서 온 글은 이스케이프돼 있습니다(표 글자·멘션).
        assert!(message.contains("프롬프트 \\| \\@channel"), "{message}");
        assert!(!message.contains(" | @channel"), "{message}");
        running.settled(2).await;

        // 한 번만 보냈습니다. 변화가 없으면 더 보내지 않습니다.
        advance(DEBOUNCE_SECS * 2).await;
        assert_eq!(h.fake.calls().len(), 3);
        assert_eq!(running.attempts(), 2, "the merged refresh is the only one");
        running.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn an_unchanged_body_is_not_sent_until_the_refresh_period_passes() {
        let mut h = Harness::new();
        let running = h.start(CHANNEL_A);
        created(&h).await;

        // 저장소에 변화가 생겨도 본문이 같으면 보내지 않습니다.
        h.touch();
        settle().await;
        advance(DEBOUNCE_SECS).await;
        running.settled(2).await;
        assert_eq!(h.fake.calls().len(), 2, "the same body is not sent again");

        // 250초에 세션이 하나 생기면 280초에 고칩니다.
        advance(250 - DEBOUNCE_SECS).await;
        h.add_session("s-one");
        settle().await;
        advance(DEBOUNCE_SECS).await;
        let (_, call) = h.fake.call(2).await;
        assert!(call.is_patch_of("post1"), "{call:?}");
        running.settled(3).await;

        // 주기(300초)의 틱에서는 본문이 같고 마지막 전송이 21초 전이라 건너뜁니다.
        // 타이머는 밀리초 단위로 올림되어 울리므로 틱보다 넉넉히 1초를 더 둡니다.
        advance(REFRESH_SECS - 280 + 1).await;
        running.settled(4).await;
        assert_eq!(
            h.fake.calls().len(),
            3,
            "a tick right after a send changes nothing"
        );

        // 다음 틱에는 마지막 전송이 주기보다 오래됐으므로 본문이 같아도 다시 씁니다.
        // 글의 갱신 시각을 새로 적기 위해서입니다. 밀린 틱은 그때부터 300초 뒤에
        // 울리므로(301 + 300초) 600초까지는 아무 일도 없습니다.
        advance(REFRESH_SECS - 2).await;
        assert_eq!(h.fake.calls().len(), 3, "nothing before the next tick");
        assert_eq!(running.attempts(), 4, "no refresh before the next tick");
        advance(1).await;
        let (at, call) = h.fake.call(3).await;
        assert!(call.is_patch_of("post1"), "{call:?}");
        let message = call.message().expect("a patch carries the post");
        assert_eq!(message.lines().nth(1), Some("**진행 중 1개** · ❔ 모름 1"));
        assert_eq!(at, Instant::now(), "the tick was due");
        running.settled(5).await;
        running.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_deleted_post_is_replaced_by_a_new_pinned_post() {
        let mut h = Harness::new();
        let running = h.start(CHANNEL_A);
        created(&h).await;
        running.settled(1).await;

        // 다음 호출(글 고치기)이 404로 답합니다. 글이 지워진 것입니다.
        h.fake.queue(&[Reply::Gone]);
        h.add_session("s-one");
        settle().await;
        advance(DEBOUNCE_SECS).await;
        let (_, call) = h.fake.call(2).await;
        assert!(call.is_patch_of("post1"), "{call:?}");
        // 바로 새 글을 만들고 고정합니다. 다시 시도 간격을 기다리지 않습니다.
        let (_, call) = h.fake.call(3).await;
        let Call::Create {
            channel_id,
            message,
        } = call
        else {
            panic!("a deleted post is recreated: {:?}", h.fake.calls());
        };
        assert_eq!(channel_id, CHANNEL_A);
        assert!(message.contains("`s-one`"), "{message}");
        let (_, call) = h.fake.call(4).await;
        assert_eq!(call.post_id(), Some("post2"), "{call:?}");
        assert_eq!(h.stored(), Some(("post2".to_owned(), CHANNEL_A.to_owned())));

        // 새 글을 이어서 고칩니다.
        h.add_session("s-two");
        settle().await;
        advance(DEBOUNCE_SECS).await;
        let (_, call) = h.fake.call(5).await;
        assert!(call.is_patch_of("post2"), "{call:?}");
        running.settled(3).await;
        running.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_restart_patches_the_saved_post_and_a_new_channel_gets_a_new_post() {
        let h = Harness::new();
        let first = h.start(CHANNEL_A);
        created(&h).await;
        first.settled(1).await;
        first.stop().await;

        // 같은 채널로 다시 시작하면 저장된 글을 고칩니다. 새로 만들지 않습니다.
        let second = h.start(CHANNEL_A);
        let (_, call) = h.fake.call(2).await;
        assert!(call.is_patch_of("post1"), "{call:?}");
        second.settled(1).await;
        assert_eq!(h.fake.calls().len(), 3);
        second.stop().await;

        // 설정의 채널이 바뀌면 저장된 글을 버리고 새 채널에 새로 만듭니다.
        let third = h.start(CHANNEL_B);
        let (_, call) = h.fake.call(3).await;
        assert!(
            matches!(&call, Call::Create { channel_id, .. } if channel_id == CHANNEL_B),
            "{call:?}"
        );
        let (_, call) = h.fake.call(4).await;
        assert_eq!(call.post_id(), Some("post2"), "{call:?}");
        third.settled(1).await;
        assert_eq!(h.stored(), Some(("post2".to_owned(), CHANNEL_B.to_owned())));
        third.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn failures_back_off_and_reset_after_a_success() {
        let mut h = Harness::new();
        let running = h.start(CHANNEL_A);
        // Mattermost가 죽어 있습니다. 일곱 번 실패합니다.
        h.fake.queue(&[Reply::Status(500); 7]);
        let (started, _) = h.fake.call(0).await;

        // 다시 시도 간격이 배로 늘다가 10분에서 멈춥니다: 30초, 1분, 2분, 4분, 8분,
        // 10분. 그 사이에 오는 주기 틱은 간격을 당기지 않습니다.
        for (attempt, since_start) in [30, 90, 210, 450, 930, 1530].into_iter().enumerate() {
            let (at, _) = h.fake.call(attempt + 1).await;
            assert_eq!(
                (at - started).as_secs(),
                since_start,
                "attempt #{}",
                attempt + 2
            );
        }

        // 여덟 번째에 성공합니다. 글을 만들고 고정합니다.
        let (at, call) = h.fake.call(7).await;
        assert!(matches!(call, Call::Create { .. }), "{call:?}");
        assert_eq!(
            (at - started).as_secs(),
            2_130,
            "the sixth gap is capped at 10 minutes"
        );
        let (_, call) = h.fake.call(8).await;
        assert_eq!(call.post_id(), Some("post1"), "{call:?}");
        assert_eq!(h.stored(), Some(("post1".to_owned(), CHANNEL_A.to_owned())));
        running.settled(8).await;

        // 성공한 뒤의 실패는 다시 30초부터 시작합니다.
        h.fake.queue(&[Reply::Status(500)]);
        h.add_session("s-one");
        settle().await;
        advance(DEBOUNCE_SECS).await;
        let (failed_at, call) = h.fake.call(9).await;
        assert!(call.is_patch_of("post1"), "{call:?}");
        let (at, call) = h.fake.call(10).await;
        assert!(call.is_patch_of("post1"), "{call:?}");
        assert_eq!((at - failed_at).as_secs(), 30, "the backoff starts over");
        assert!(call.message().is_some_and(|m| m.contains("`s-one`")));
        running.settled(10).await;
        running.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_rejected_token_is_a_failure_that_is_retried() {
        let h = Harness::new();
        let running = h.start(CHANNEL_A);
        // 봇 토큰이 맞지 않으면 401입니다. 실패로 봅니다.
        h.fake.queue(&[Reply::Status(401), Reply::Status(401)]);
        h.fake.call(0).await;
        running.settled(1).await;
        h.fake.call(1).await;
        running.settled(2).await;
        // 토큰이 고쳐지면(여기서는 결정표가 끝나면) 다음 시도에 성공합니다.
        let (_, call) = h.fake.call(2).await;
        assert!(matches!(call, Call::Create { .. }), "{call:?}");
        created_tail(&h).await;
        running.settled(3).await;
        assert_eq!(h.stored(), Some(("post1".to_owned(), CHANNEL_A.to_owned())));
        running.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_pin_still_keeps_the_new_post() {
        let mut h = Harness::new();
        let running = h.start(CHANNEL_A);
        h.fake.queue(&[Reply::Ok, Reply::Status(500)]);
        h.fake.call(0).await;
        let (_, call) = h.fake.call(1).await;
        assert_eq!(call.post_id(), Some("post1"), "{call:?}");
        running.settled(1).await;

        // 핀이 실패해도 글의 id는 저장됐고 갱신은 성공으로 봅니다. 다시 시도하지
        // 않습니다.
        assert_eq!(h.stored(), Some(("post1".to_owned(), CHANNEL_A.to_owned())));
        advance(120).await;
        assert_eq!(h.fake.calls().len(), 2, "a failed pin is not retried");
        assert_eq!(running.attempts(), 1);

        // 다음 갱신은 그 글을 고칩니다.
        h.add_session("s-one");
        settle().await;
        advance(DEBOUNCE_SECS).await;
        let (_, call) = h.fake.call(2).await;
        assert!(call.is_patch_of("post1"), "{call:?}");
        running.settled(2).await;
        running.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_flood_of_changes_while_the_worker_is_busy_becomes_one_patch() {
        let mut h = Harness::new();
        let running = h.start(CHANNEL_A);
        created(&h).await;
        running.settled(1).await;

        // 작업자가 글을 고치는 동안(호출이 붙잡혀 있는 동안) 변화가 쏟아집니다.
        h.fake.hold_next();
        h.add_session("s-one");
        settle().await;
        advance(DEBOUNCE_SECS).await;
        let (_, call) = h.fake.call(2).await;
        assert!(call.is_patch_of("post1"), "{call:?}");
        // 채널(1024)보다 많은 메시지를 냅니다. 작업자는 받는 중이 아니라 뒤처집니다.
        for _ in 0..CHANNEL_CAPACITY + 10 {
            h.touch();
        }
        h.add_session("s-two");
        settle().await;
        assert_eq!(
            h.fake.calls().len(),
            3,
            "the worker is still inside the call"
        );
        h.fake.release();
        running.settled(2).await;

        // 놓친 메시지(`Lagged`)도 변화로 봅니다. 창 하나로 합쳐 한 번만 고칩니다.
        advance(DEBOUNCE_SECS).await;
        let (_, call) = h.fake.call(3).await;
        assert!(call.is_patch_of("post1"), "{call:?}");
        let message = call.message().expect("a patch carries the post");
        assert!(
            message.contains("`s-one`") && message.contains("`s-two`"),
            "{message}"
        );
        running.settled(3).await;
        advance(DEBOUNCE_SECS * 2).await;
        assert_eq!(h.fake.calls().len(), 4);
        assert_eq!(running.attempts(), 3, "the flood is one refresh");
        running.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn the_worker_stops_on_the_shutdown_signal() {
        // 기다림(debounce) 중에 끝납니다.
        let h = Harness::new();
        let running = h.start(CHANNEL_A);
        created(&h).await;
        running.settled(1).await;
        h.touch();
        settle().await;
        running.stop().await;
        advance(REFRESH_SECS * 2).await;
        assert_eq!(h.fake.calls().len(), 2, "nothing is sent after the stop");

        // 다시 시도를 기다리는 중에도 끝냅니다.
        let h = Harness::new();
        let running = h.start(CHANNEL_A);
        h.fake.queue(&[Reply::Status(500)]);
        h.fake.call(0).await;
        running.settled(1).await;
        let attempts = running.stop().await;
        advance(REFRESH_SECS * 2).await;
        assert_eq!(h.fake.calls().len(), 1);
        assert_eq!(attempts, 1, "the retry never happens after the stop");
    }

    /// 세 번째 호출(고정)이 끝나기를 기다립니다.
    async fn created_tail(h: &Harness) {
        let (_, call) = h.fake.call(3).await;
        assert_eq!(call.post_id(), Some("post1"), "{call:?}");
    }

    // ---- 갱신 시각의 시간대 (docs/tasks/m5-4.md §4, §5-5) ----

    /// `YYYY-MM-DD HH:MM`을 분 단위 정수로 바꿉니다(시간대 없는 벽시계 그대로). 읽을
    /// 수 없으면 `None`입니다.
    fn minutes(stamp: &str) -> Option<i64> {
        use time::macros::format_description;
        const STAMP: &[time::format_description::FormatItem] =
            format_description!("[year]-[month]-[day] [hour]:[minute]");
        let wall_clock = time::PrimitiveDateTime::parse(stamp, STAMP).ok()?;
        Some(wall_clock.assume_utc().unix_timestamp() / 60)
    }

    #[tokio::test(start_paused = true)]
    async fn the_time_line_follows_the_first_allowed_users_time_zone() {
        if !has_tzdb() {
            eprintln!("skipping: this system has no /usr/share/zoneinfo");
            return;
        }
        let mut h = Harness::new();
        // 첫 사용자의 프로필에는 `Asia/Seoul`이 있습니다.
        h.fake.answer_user(UserReply::Zone("Asia/Seoul"));
        let running = h.start(CHANNEL_A);

        let (_, call) = h.fake.call(0).await;
        let Call::Create { message, .. } = call else {
            panic!("the first call must create the post: {:?}", h.fake.calls());
        };
        let first = message.lines().next().unwrap_or_default();
        let (stamp, zone) = first
            .strip_prefix("#### 📋 현재 세션 — 갱신 ")
            .and_then(|rest| rest.rsplit_once(' '))
            .unwrap_or_else(|| panic!("unexpected first line: {first:?} in {message}"));
        assert_eq!(zone, "KST", "{first:?}");
        // 서울은 연중 +09:00이므로 지금의 서울 벽시계(분)와 같습니다. 허브가 쓴 때와
        // 시험이 본 때 사이에 분이 바뀔 수 있습니다.
        let now = Timestamp::now()
            .as_offset_datetime()
            .to_offset(time::UtcOffset::from_hms(9, 0, 0).expect("an offset"))
            .replace_offset(time::UtcOffset::UTC);
        let now_minutes = now.unix_timestamp() / 60;
        let written = minutes(stamp).unwrap_or_else(|| panic!("unreadable stamp: {stamp:?}"));
        assert!(
            (written - now_minutes).abs() <= 1,
            "the time line must be now in Asia/Seoul: {stamp:?} is {written} minutes, now is about {now_minutes}"
        );
        // 첫 사용자만, 그리고 10분이 지르기 전에는 한 번만 묻습니다.
        assert_eq!(h.fake.users(), [FIRST_USER]);
        created(&h).await;
        running.settled(1).await;

        // 그동안 변화가 있어도 글 머리의 시간대는 그대로이고 다시 묻지 않습니다.
        h.add_session("s-one");
        settle().await;
        advance(DEBOUNCE_SECS).await;
        let (_, call) = h.fake.call(2).await;
        assert!(call.is_patch_of("post1"), "{call:?}");
        let message = call.message().expect("a patch carries the post");
        assert!(
            message.starts_with("#### 📋 현재 세션 — 갱신 ")
                && message
                    .lines()
                    .next()
                    .is_some_and(|line| line.ends_with(" KST")),
            "{message}"
        );
        assert_eq!(h.fake.users(), [FIRST_USER], "the found zone is cached");
        running.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_time_zone_that_cannot_be_read_falls_back_and_does_not_block_the_post() {
        let mut h = Harness::new();
        // 가짜 API의 기본 답은 거절입니다.
        let running = h.start(CHANNEL_A);
        created(&h).await;
        running.settled(1).await;
        let message = h.fake.calls()[0]
            .1
            .message()
            .expect("the created post")
            .to_owned();
        assert!(
            message.starts_with("#### 📋 현재 세션 — 갱신 ")
                && message.contains(" UTC\n**진행 중 0개**"),
            "the post is still written, in the fallback time zone: {message}"
        );
        assert_eq!(h.fake.users(), [FIRST_USER]);

        // 실패는 1분 캐시됩니다. 그 안의 갱신에서는 다시 묻지 않고 글을 고칩니다.
        h.add_session("s-one");
        settle().await;
        advance(DEBOUNCE_SECS).await;
        let (_, call) = h.fake.call(2).await;
        assert!(call.is_patch_of("post1"), "{call:?}");
        assert!(
            call.message()
                .is_some_and(|message| message.contains("`s-one`") && message.contains(" UTC\n")),
            "{call:?}"
        );
        assert_eq!(h.fake.users(), [FIRST_USER], "the failure is still fresh");
        running.settled(2).await;

        // 1분 뒤의 갱신에서는 다시 묻습니다. 여전히 못 읽으면 여전히 대체 시간대입니다.
        // 첫 조회(시작할 때)로부터 1분이 확실히 지나고 나서 세션을 더합니다.
        advance(10).await;
        h.add_session("s-two");
        settle().await;
        advance(DEBOUNCE_SECS + 31).await;
        let (_, call) = h.fake.call(3).await;
        assert!(call.is_patch_of("post1"), "{call:?}");
        assert!(
            call.message()
                .is_some_and(|message| message.contains("`s-two`") && message.contains(" UTC\n")),
            "{call:?}"
        );
        assert_eq!(h.fake.users(), [FIRST_USER, FIRST_USER]);
        running.settled(3).await;
        running.stop().await;
    }
}
