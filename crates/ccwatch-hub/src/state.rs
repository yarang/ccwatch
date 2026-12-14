//! 공유 상태입니다.
//!
//! [`AppState`]는 가볍게 복제됩니다. 무거운 것(SQLite 연결, 기기 목록)은 `Arc`로
//! 감싸고, 라우터·작업자·SSE 스트림이 같은 것을 봅니다.
//!
//! 원격 조작(M3)을 위한 두 가지가 메모리에만 있습니다. 데이터베이스에 두지 않는
//! 이유는 둘 다 "지금 이 순간"의 일이라 허브가 다시 시작되면 새로 시작해도 되기
//! 때문입니다.
//!
//! - [`ActionRateLimit`]: 운영자 요청의 속도 제한(1분에 10건, 허브 전체).
//! - 기기별 [`Notify`]: 그 기기를 기다리는 long-poll을 깨우는 통로. 요청이 들어오면
//!   깨워 기기가 25초를 다 기다리지 않게 합니다.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

use tokio::sync::Notify;
use tokio::sync::watch;

use ccwatch_core::wire::ACTION_RATE_LIMIT;
use ccwatch_core::wire::ACTION_RATE_WINDOW_SECS;

use crate::config::DistConfig;
use crate::config::HostEntry;
use crate::error::AppError;
use crate::error::HubError;
use crate::mattermost::Mattermost;
use crate::store::Store;

/// 요청마다 복제되어 핸들러에 전달되는 상태입니다.
#[derive(Clone)]
pub struct AppState {
    /// SQLite 위의 허브 상태입니다.
    store: Arc<Store>,
    /// 토큰으로 찾을 수 있는 등록된 기기들입니다.
    hosts: Arc<[HostEntry]>,
    /// 허브 종료 신호입니다. `true`가 되면 SSE 스트림과 작업자가 끝납니다.
    shutdown: watch::Receiver<bool>,
    /// 원격 조작 요청의 속도 제한입니다(허브 전체).
    action_rate: Arc<ActionRateLimit>,
    /// 기기 이름 → 그 기기의 long-poll을 깨우는 통로입니다.
    ///
    /// 등록된 기기마다 하나라 크기는 기기 수를 넘지 않습니다(long-poll은 기기 토큰을
    /// 통과한 요청만 만듭니다).
    action_waiters: Arc<Mutex<HashMap<String, Arc<Notify>>>>,
    /// 설치 스크립트와 실행 파일 내보내기 설정(M4, `hub.toml`의 `[dist]` 표)입니다.
    /// 표가 없으면 `None`이고, 그때 `/install.sh` 와 `/dist/…` 는 404입니다.
    dist: Option<Arc<DistConfig>>,
    /// Mattermost 슬래시 명령 설정(M5, `hub.toml`의 `[mattermost]` 표)입니다. 토큰은
    /// 들어 있지 않고 그 SHA-256만 있습니다. 표가 없으면 `None`이고, 그때
    /// `/api/v1/mattermost/command`는 404입니다.
    mattermost: Option<Arc<Mattermost>>,
}

impl AppState {
    /// 저장소·기기 목록·종료 신호로 상태를 만듭니다. 내보내기와 Mattermost 슬래시
    /// 명령은 꺼져 있습니다.
    pub fn new(store: Store, hosts: Vec<HostEntry>, shutdown: watch::Receiver<bool>) -> Self {
        let store = store.with_configured_hosts_if_unset(&hosts);
        Self {
            store: Arc::new(store),
            hosts: Arc::from(hosts),
            shutdown,
            action_rate: Arc::new(ActionRateLimit::operational()),
            action_waiters: Arc::new(Mutex::new(HashMap::new())),
            dist: None,
            mattermost: None,
        }
    }

    /// 내보내기 설정을 넣습니다. 허브 설정의 `[dist]` 표입니다(없으면 `None`).
    pub fn with_dist(mut self, dist: Option<DistConfig>) -> Self {
        self.dist = dist.map(Arc::new);
        self
    }

    /// Mattermost 슬래시 명령 설정을 넣습니다. 토큰 파일까지 읽은 설정입니다.
    /// `[mattermost]` 표가 없으면 `None`(끄짐)입니다.
    pub fn with_mattermost(mut self, mattermost: Option<Mattermost>) -> Self {
        self.mattermost = mattermost.map(Arc::new);
        self
    }

    /// 내보내기 설정입니다. `[dist]` 표가 없으면 `None`입니다.
    pub(crate) fn dist(&self) -> Option<&DistConfig> {
        self.dist.as_deref()
    }

    /// Mattermost 슬래시 명령 설정입니다. `[mattermost]` 표가 없으면 `None`입니다.
    pub(crate) fn mattermost(&self) -> Option<&Mattermost> {
        self.mattermost.as_deref()
    }

    /// 등록된 기기들입니다.
    pub(crate) fn hosts(&self) -> &[HostEntry] {
        &self.hosts
    }

    /// 저장소입니다. SQLite 호출은 동기라 async 핸들러 안에서는 [`AppState::blocking`]으로
    /// 불러야 합니다. 테스트가 SSE 수신자를 만들거나 주기 작업의 메서드를 직접 부를 때
    /// 씁니다.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// 저장소의 공유 핸들입니다. 블로킹 풀에서 데이터베이스를 여러 번 읽고 쓰는
    /// 작업자(알림 보내기)가 씁니다.
    pub(crate) fn store_handle(&self) -> Arc<Store> {
        Arc::clone(&self.store)
    }

    /// 허브 종료 신호의 수신자입니다.
    pub(crate) fn shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown.clone()
    }

    /// 원격 조작 요청의 속도 제한입니다.
    pub(crate) fn action_rate(&self) -> &ActionRateLimit {
        &self.action_rate
    }

    /// `host`를 기다리는 long-poll을 깨우는 통로입니다. 없으면 만듭니다.
    pub(crate) fn action_waiter(&self, host: &str) -> Arc<Notify> {
        Arc::clone(
            self.action_waiters
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(host.to_owned())
                .or_default(),
        )
    }

    /// `host`에게 줄 조작이 들어왔음을 알립니다. 그 기기를 기다리는 long-poll이
    /// 깨어나 다시 묻습니다.
    pub(crate) fn wake_actions(&self, host: &str) {
        if let Some(waiter) = self
            .action_waiters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(host)
        {
            waiter.notify_waiters();
        }
    }

    /// SQLite 작업을 블로킹 풀에서 돌립니다.
    ///
    /// `rusqlite`는 동기 라이브러리입니다. async 핸들러 안에서 바로 부르면 그동안
    /// 런타임 스레드 하나가 멈춰 다른 요청과 SSE 스트림이 함께 늦어집니다.
    pub(crate) async fn blocking<T, F>(&self, work: F) -> Result<T, AppError>
    where
        F: FnOnce(&Store) -> Result<T, HubError> + Send + 'static,
        T: Send + 'static,
    {
        let store = Arc::clone(&self.store);
        match tokio::task::spawn_blocking(move || work(&store)).await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(err)) => Err(AppError::from(err)),
            // 패닉 메시지는 옮기지 않습니다. 무엇이 섞였는지 알 수 없습니다.
            Err(_) => Err(AppError::task_panic()),
        }
    }
}

/// 원격 조작 요청의 속도 제한입니다(설계 §8.1: 1분에 10건).
///
/// 창은 **굴리고** 허브 전체를 묶습니다. 기기마다 따로 세지 않습니다. 운영자가
/// 실수로 단추를 여러 번 누르거나, tailnet 안의 누군가 요청을 쏟아내도 허브가
/// 기기에 건네는 조작의 수가 창마다 [`ACTION_RATE_LIMIT`]건을 넘지 않습니다.
///
/// 받아들인 요청만 세지 않고 **속도 제한 검사에 도달한 요청**을 모두 셉니다. 거절된
/// 요청도 데이터베이스를 읽고 기기를 깨우는 데 쓰이므로 세는 것이 맞습니다.
/// (머리글 검사와 `confirm` 검사를 통과하지 못한 요청은 여기에 오지 않습니다.)
pub struct ActionRateLimit {
    /// 창의 길이입니다.
    window: Duration,
    /// 창 안에서 받아들이는 요청의 수입니다.
    max: u32,
    /// 창 안에서 받아들인 요청의 시각들입니다. 앞이 가장 오래된 것입니다.
    hits: Mutex<VecDeque<Instant>>,
}

impl ActionRateLimit {
    /// 설계서의 값입니다: 1분에 10건.
    pub fn operational() -> Self {
        Self::new(
            Duration::from_secs(ACTION_RATE_WINDOW_SECS),
            ACTION_RATE_LIMIT,
        )
    }

    /// 창 `window` 동안 `max`건을 받아들이는 속도 제한입니다.
    pub fn new(window: Duration, max: u32) -> Self {
        Self {
            window,
            max,
            hits: Mutex::new(VecDeque::new()),
        }
    }

    /// 요청 하나를 받아들일지 정합니다. 받아들이면 그 시각을 기록합니다.
    pub fn admit(&self) -> bool {
        self.admit_at(Instant::now())
    }

    /// [`ActionRateLimit::admit`]와 같되 시각을 받습니다(시험용).
    ///
    /// 창을 벗어난(요청 시각에서 `window` 이상 지난) 기록은 먼저 버립니다. 창이
    /// 차 있으면 거짓이고, 거짓일 때는 기록하지 않습니다. 거절된 요청이 창을 더
    /// 길게 막지 않습니다.
    fn admit_at(&self, now: Instant) -> bool {
        let mut hits = self
            .hits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while hits
            .front()
            .is_some_and(|oldest| now.saturating_duration_since(*oldest) >= self.window)
        {
            let _ = hits.pop_front();
        }
        if u32::try_from(hits.len()).is_ok_and(|len| len >= self.max) {
            return false;
        }
        hits.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Duration = Duration::from_secs(60);

    fn at(base: Instant, secs: u64) -> Instant {
        base + Duration::from_secs(secs)
    }

    #[test]
    fn ten_requests_a_minute_are_admitted_and_the_eleventh_is_not() {
        let limit = ActionRateLimit::new(WINDOW, 10);
        let start = Instant::now();
        for secs in 0..10 {
            assert!(
                limit.admit_at(at(start, secs)),
                "request {secs} at second {secs}"
            );
        }
        assert!(
            !limit.admit_at(at(start, 59)),
            "the eleventh request inside the window is refused"
        );
        // 거절은 기록을 남기지 않습니다. 창이 비면 바로 받습니다.
        assert!(
            limit.admit_at(at(start, 60)),
            "the first slot frees after 60 s"
        );
    }

    #[test]
    fn the_window_rolls() {
        // 창은 고정 구간이 아니라 굴립니다. 0초에 든 요청은 60초에 빠집니다.
        let limit = ActionRateLimit::new(WINDOW, 2);
        let start = Instant::now();
        assert!(limit.admit_at(at(start, 0)));
        assert!(limit.admit_at(at(start, 30)));
        assert!(
            !limit.admit_at(at(start, 59)),
            "two hits are still inside the window"
        );
        assert!(!limit.admit_at(at(start, 59) + Duration::from_millis(999)));
        // 정확히 60초째에 첫 요청이 창을 벗어납니다.
        assert!(limit.admit_at(at(start, 60)));
        // 이제 창 안에는 30초와 60초의 두 요청이 있습니다.
        assert!(!limit.admit_at(at(start, 89)));
        assert!(limit.admit_at(at(start, 90)));
    }

    #[test]
    fn a_long_idle_period_clears_the_window() {
        let limit = ActionRateLimit::new(WINDOW, 10);
        let start = Instant::now();
        for secs in 0..10 {
            assert!(limit.admit_at(at(start, secs)));
        }
        assert!(
            limit.admit_at(at(start, 3_600)),
            "an hour later nothing is counted"
        );
    }

    #[test]
    fn the_operational_values_follow_the_spec() {
        let limit = ActionRateLimit::operational();
        assert_eq!(limit.window, Duration::from_secs(60));
        assert_eq!(limit.max, 10);
        assert_eq!(ACTION_RATE_LIMIT, 10);
        assert_eq!(ACTION_RATE_WINDOW_SECS, 60);
        // 시계 없이 부르는 쪽도 같은 규칙입니다.
        let start = Instant::now();
        assert!(limit.admit_at(start));
    }
}
