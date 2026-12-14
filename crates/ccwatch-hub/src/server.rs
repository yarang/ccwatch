//! 허브 실행: HTTP 서버와 뒤에서 도는 작업자의 생명주기.
//!
//! ```text
//! serve(listener, config, options)
//!   ├─ HTTP 서버      axum::serve + 우아한 종료
//!   ├─ 기기 감시      10초마다: 90초 하트비트가 없는 기기를 offline (§6.3)
//!   │                  같은 주기로: 만료된 원격 조작과 보고 없는 조작을 끝냄 (M3 §3)
//!   ├─ 보관 기간      시작할 때와 24시간마다: 오래된 이벤트·세션·알림·조작 기록·토큰 사용량 삭제 (§5.3, M8)
//!   ├─ 승인 대기      15초마다: 오래 승인을 기다리는 세션을 알림 큐에 (M2 §5)
//!   ├─ 고정 상태 글    Mattermost 채널의 고정 글을 상태 변화마다 고침 (M5 2단계 §3)
//!   └─ 알림 보내기    큐의 행을 ntfy·webhook으로 (M2 §5)
//! ```
//! 뒤의 둘(승인 대기·알림 보내기)은 `hub.toml`에 `[notify]` 표가 있을 때만 띄웁니다.
//! 고정 상태 글은 `[mattermost.status]` 표가 있을 때만 띄웁니다.
//!
//! [`HubHandle::stop`]은 종료 신호를 모두에게 보내고 서버가 끝나기를 기다립니다.
//! 기다림에는 상한이 있어, 응답하지 않는 연결 때문에 프로세스가 안 끝나는 일이
//! 없습니다. 열려 있는 SSE 연결도 종료 신호를 받으면 스스로 끝납니다.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use ccwatch_core::envelope::Timestamp;
use tokio::net::TcpListener;
use tokio::signal::unix::SignalKind;
use tokio::sync::mpsc;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

use crate::config::HubConfig;
use crate::error::HubError;
use crate::mattermost;
use crate::mattermost::status::StatusOptions;
use crate::notify;
use crate::notify::SendOptions;
use crate::notify::sender::WAKE_CAPACITY;
use crate::state::AppState;
use crate::store::Store;
use crate::store::alerts::AlertOptions;

/// 허브 실행 파일의 버전입니다.
pub const HUB_VERSION: &str = ccwatch_core::version::FULL_VERSION;

/// 운영에서 쓰는 시간 간격들입니다. 테스트는 짧게 줄여 씁니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HubOptions {
    /// 이 시간 동안 하트비트가 없으면 기기를 `offline`으로 둡니다(§6.3: 90초).
    pub offline_after: Duration,
    /// 기기 상태를 살피는 주기입니다(명세: 10초).
    pub sweep_interval: Duration,
    /// 보관 기간을 적용하는 주기입니다(명세: 하루). 시작할 때 한 번 돕니다.
    pub retention_interval: Duration,
    /// 이벤트를 보관하는 기간입니다(§5.3: 30일).
    pub events_keep: time::Duration,
    /// 끝났거나 죽은 세션을 보관하는 기간입니다(§5.3: 90일).
    pub sessions_keep: time::Duration,
    /// 종료 신호 뒤에 서버가 끝나기를 기다리는 상한입니다.
    pub shutdown_grace: Duration,
    /// 승인 대기 알림을 살피는 주기입니다(M2 §5: 15초). 첫 틱은 시작하자마자 옵니다.
    pub approval_interval: Duration,
    /// 알림 보내기의 시간들입니다(속도 제한 창 10분, 다시 보내기 5초·30초·2분).
    pub notify: SendOptions,
    /// 고정 상태 글(M5 2단계)이 실패한 뒤 다시 시도하는 시간들입니다(30초부터 10분까지).
    pub mattermost_status: StatusOptions,
}

impl Default for HubOptions {
    /// 설계서의 값들입니다.
    fn default() -> Self {
        Self {
            offline_after: Duration::from_secs(90),
            sweep_interval: Duration::from_secs(10),
            retention_interval: Duration::from_secs(24 * 60 * 60),
            events_keep: time::Duration::days(30),
            sessions_keep: time::Duration::days(90),
            shutdown_grace: Duration::from_secs(10),
            approval_interval: Duration::from_secs(15),
            notify: SendOptions::default(),
            mattermost_status: StatusOptions::default(),
        }
    }
}

/// 돌고 있는 허브입니다.
///
/// 버리면(drop) 서버와 작업자를 멈춥니다. 우아하게 멈추려면 [`HubHandle::stop`]을
/// 부르십시오.
pub struct HubHandle {
    /// 실제로 묶인 주소입니다. `127.0.0.1:0`으로 묶었다면 여기에 포트가 있습니다.
    pub local_addr: SocketAddr,
    shutdown: watch::Sender<bool>,
    server: JoinHandle<io::Result<()>>,
    workers: Vec<JoinHandle<()>>,
    grace: Duration,
}

impl HubHandle {
    /// 우아하게 멈춥니다.
    ///
    /// 1. 종료 신호를 보냅니다. SSE 스트림과 작업자가 끝납니다.
    /// 2. 작업자가 끝나기를 기다립니다.
    /// 3. 서버가 진행 중인 응답을 마무리하고 끝나기를 기다립니다. 상한
    ///    (`shutdown_grace`)을 넘기면 강제로 멈추고 경고를 남깁니다.
    pub async fn stop(mut self) -> Result<(), HubError> {
        let _ = self.shutdown.send(true);
        for worker in self.workers.drain(..) {
            if worker.await.is_err() {
                tracing::warn!("a background worker exited abruptly during shutdown");
            }
        }
        match tokio::time::timeout(self.grace, &mut self.server).await {
            Ok(Ok(Ok(()))) => Ok(()),
            Ok(Ok(Err(err))) => Err(HubError::Server(err)),
            Ok(Err(_)) => Err(HubError::TaskJoin),
            Err(_) => {
                tracing::warn!(
                    grace = ?self.grace,
                    "the server did not stop in time; stopping it forcefully"
                );
                self.server.abort();
                Ok(())
            }
        }
    }

    /// 갑자기 멈춥니다. 열린 연결은 끊기고 진행 중인 요청은 사라집니다.
    ///
    /// 테스트에서 허브가 죽는 상황을 만들 때 씁니다. 운영에서는 [`Self::stop`]을
    /// 쓰십시오.
    pub fn abort(&self) {
        let _ = self.shutdown.send(true);
        self.server.abort();
        for worker in &self.workers {
            worker.abort();
        }
    }

    /// 서버 작업이 끝났는지 알려 줍니다.
    pub fn is_finished(&self) -> bool {
        self.server.is_finished()
    }
}

impl Drop for HubHandle {
    fn drop(&mut self) {
        // `stop`을 부르지 않고 버려져도 서버가 남아 돌지 않게 합니다.
        let _ = self.shutdown.send(true);
        self.server.abort();
        for worker in &self.workers {
            worker.abort();
        }
    }
}

/// 이미 묶인 리스너에서 허브를 돌립니다.
///
/// 테스트는 `127.0.0.1:0`에 묶은 리스너를 넘기고 [`HubHandle::local_addr`]로
/// 포트를 얻습니다. 데이터베이스는 여기서 열므로, 같은 파일로 다시 부르면 앞서
/// 저장한 상태를 그대로 이어 씁니다.
pub async fn serve(
    listener: TcpListener,
    config: HubConfig,
    options: HubOptions,
) -> Result<HubHandle, HubError> {
    let local_addr = listener.local_addr().map_err(HubError::Server)?;
    // 알림이 켜져 있으면 비밀 파일을 **먼저** 읽습니다. 권한이 느슨한 파일이 있으면
    // 소켓을 열기 전에 시작을 거절합니다.
    let notify = match &config.notify {
        Some(notify) => Some(notify.resolve().map_err(HubError::Config)?),
        None => None,
    };
    // Mattermost 슬래시 명령(M5)의 토큰 파일도 같은 규칙으로 여기서 읽습니다. 알림의
    // 화면 주소는 목록이 30행을 넘을 때 남은 세션을 볼 곳으로 씁니다. 글의 버튼(M5
    // 3단계)의 서명 키와 Mattermost API 클라이언트도 여기서 같이 준비됩니다. 대체
    // 시간대(`[mattermost] timezone`, M5 4단계)도 여기서 시스템 tzdb에서 찾습니다.
    //
    // 고정 상태 글(M5 2단계)의 봇 토큰 파일도 같습니다. `[mattermost.status]` 표가 있을
    // 때만 읽습니다. 봇 토큰은 글자로 들고 있지 않고 Mattermost API 클라이언트 안에만
    // 있습니다. 그 클라이언트는 글의 버튼과 사용자 시간대 조회(M5 4단계)가 슬래시 명령
    // 쪽 상태(`AppState`)로 쓰고, 고정 상태 글 작업자는 자기 것을 따로 만듭니다.
    let (mattermost, status, status_timezone) = match &config.mattermost {
        Some(section) => {
            let ui_base_url = config
                .notify
                .as_ref()
                .and_then(|notify| notify.ui_base_url.clone());
            let mattermost = section.resolve(ui_base_url).map_err(HubError::Config)?;
            // 고정 상태 글의 "갱신" 시각은 `allowed_user_ids`의 첫 사용자의 시간대입니다
            // (M5 4단계 §4). 상태가 들어 있는 동안에만 만들 수 있어서 여기서 받아 둡니다.
            let status_timezone = mattermost.status_timezone();
            let status = match &section.status {
                Some(status) => Some(status.resolve().map_err(HubError::Config)?),
                None => None,
            };
            (Some(mattermost), status, Some(status_timezone))
        }
        None => (None, None, None),
    };
    if let Some(mattermost_config) = &config.mattermost {
        // 토큰과 그 해시는 적지 않습니다. 경로, 사용자 수, 대체 시간대만 남깁니다.
        tracing::info!(
            token_file = %mattermost_config.command_token_file.display(),
            users = mattermost_config.allowed_user_ids.len(),
            fallback_time_zone = %mattermost_config.timezone,
            "serving the Mattermost slash command at /api/v1/mattermost/command"
        );
    }
    let (wake, wake_rx) = mpsc::channel(WAKE_CAPACITY);
    let store = {
        let path = config.db.clone();
        let idle_after = config.idle_after;
        let providers = config.usage.providers.clone();
        let hosts = config.hosts.clone();
        let alerts = notify.as_ref().map(|notify| AlertOptions {
            recovery: notify.recovery,
            ui_base_url: notify.ui_base_url.clone(),
            approval_after: notify.approval_after,
            // M9 2단계: 임시 실행의 죽음·오류·승인 대기 알림은 `[notify] headless`를
            // 켜야만 큐에 들어갑니다.
            headless: notify.headless,
            wake: wake.clone(),
        });
        tokio::task::spawn_blocking(move || {
            // 모델 이름으로 제공자를 정하는 운영자의 규칙(M8 2단계)을 넣고,
            // `hub.toml`의 모든 기기를 `hosts` 표에 미리 올려 둡니다(M11 1단계).
            // 아직 하트비트가 없는 기기도 `presence: "never"`로 목록에 보이게 하기
            // 위해서이며, 이미 있는 기기의 하트비트 정보는 건드리지 않습니다.
            Store::open_with_alerts(&path, idle_after, alerts)?
                .with_usage_providers(providers)
                .sync_configured_hosts(&hosts)
        })
        .await
        .map_err(|_| HubError::TaskPanicked)??
    };
    let (shutdown, shutdown_rx) = watch::channel(false);
    let state = AppState::new(store, config.hosts, shutdown_rx.clone())
        .with_dist(config.dist.clone())
        .with_mattermost(mattermost);
    if let Some(dist) = state.dist() {
        tracing::info!(
            dir = %dist.dir.display(),
            public_url = %dist.public_url,
            "serving /install.sh and the files under /dist/"
        );
    }
    let router = crate::app(state.clone());
    if let Some(actions) = state
        .mattermost()
        .and_then(|mattermost| mattermost.actions())
    {
        // 서명 키와 봇 토큰은 적지 않습니다. 경로와 시간만 남깁니다.
        tracing::info!(
            secret_file = %actions.secret_file().display(),
            expires = ?actions.expires(),
            "serving the Mattermost buttons at /api/v1/mattermost/action and /api/v1/mattermost/dialog"
        );
    }
    // 알림에 다는 Mattermost 버튼(M5 3단계)입니다. `[mattermost.actions]` 표가 없으면
    // 없습니다.
    let buttons = state
        .mattermost()
        .and_then(|mattermost| mattermost.actions().cloned());

    let server_shutdown = shutdown_rx.clone();
    let server = tokio::spawn(async move {
        // 연결 정보(피어 주소)를 요청에 싣습니다. 원격 조작 요청의 `requested_by`
        // (`ui@<피어 주소>`)가 여기서 나옵니다.
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(wait_for_shutdown(server_shutdown))
        .await
    });
    let sweeper = tokio::spawn(sweep_loop(
        state.clone(),
        options.sweep_interval,
        options.offline_after,
    ));
    let retention = tokio::spawn(retention_loop(
        state.clone(),
        options.retention_interval,
        options.events_keep,
        options.sessions_keep,
    ));
    let mut workers = vec![sweeper, retention];
    // 고정 상태 글이 켜져 있으면 작업자를 띄웁니다. 설정과 시간대 출처는 둘 다
    // `[mattermost]` 표가 있어야만 있으므로 늘 함께입니다.
    if let Some((status, timezone)) = status.zip(status_timezone) {
        // 주소·채널 id·토큰은 적지 않습니다. 시간들만 남깁니다.
        tracing::info!(
            debounce = ?status.debounce(),
            refresh = ?status.refresh(),
            "keeping a pinned status post on Mattermost"
        );
        workers.push(mattermost::status::spawn(
            state.clone(),
            status,
            timezone,
            options.mattermost_status,
        ));
    }
    if let Some(notify) = notify {
        workers.push(notify::sender::spawn(
            state.clone(),
            notify,
            options.notify,
            wake_rx,
            buttons,
        ));
        workers.push(tokio::spawn(approval_loop(
            state,
            options.approval_interval,
        )));
    }
    Ok(HubHandle {
        local_addr,
        shutdown,
        server,
        workers,
        grace: options.shutdown_grace,
    })
}

/// 허브를 띄우고 SIGTERM·SIGINT를 기다렸다가 우아하게 멈춥니다. 바이너리의
/// 끝점입니다.
///
/// 자신의 tokio 런타임을 만듭니다. `hook`·`ls`는 런타임이 필요 없기 때문입니다.
pub fn run(config: HubConfig, options: HubOptions) -> Result<(), HubError> {
    tokio::runtime::Builder::new_multi_thread()
        .thread_name("ccwatch-hub")
        .enable_all()
        .build()
        .map_err(HubError::Runtime)?
        .block_on(async {
            let listener =
                TcpListener::bind(config.listen)
                    .await
                    .map_err(|source| HubError::Bind {
                        addr: config.listen,
                        source,
                    })?;
            let handle = serve(listener, config, options).await?;
            tracing::info!(
                addr = %handle.local_addr,
                "ccwatch hub {HUB_VERSION} listening"
            );
            shutdown_signal().await?;
            handle.stop().await
        })
}

/// SIGTERM이나 SIGINT를 한 번 기다립니다.
async fn shutdown_signal() -> Result<(), HubError> {
    let mut terminate =
        tokio::signal::unix::signal(SignalKind::terminate()).map_err(HubError::Signal)?;
    let mut interrupt =
        tokio::signal::unix::signal(SignalKind::interrupt()).map_err(HubError::Signal)?;
    tokio::select! {
        _ = terminate.recv() => tracing::info!("received SIGTERM; shutting down"),
        _ = interrupt.recv() => tracing::info!("received SIGINT; shutting down"),
    }
    Ok(())
}

/// 종료 신호를 기다리는 future입니다. 송신자가 사라져도 끝납니다.
async fn wait_for_shutdown(mut shutdown: watch::Receiver<bool>) {
    let _ = shutdown.changed().await;
}

/// 주기가 0이 아니도록 바로잡습니다. 0초 주기는 `interval`이 받지 않습니다.
pub(crate) fn at_least_one_ms(interval: Duration) -> Duration {
    interval.max(Duration::from_millis(1))
}

/// 10초마다 하트비트가 끊긴 기기를 `offline`으로 표시합니다(§6.3). 같은 주기로
/// 만료된 원격 조작을 끝냅니다(M3 §3).
async fn sweep_loop(state: AppState, interval: Duration, offline_after: Duration) {
    let mut tick = tokio::time::interval(at_least_one_ms(interval));
    // 한 번 밀린 뒤 몰아서 돌지 않습니다.
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut shutdown = state.shutdown();
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            _ = tick.tick() => {
                let now = Timestamp::now();
                let marked = state
                    .blocking(move |store| store.mark_offline_hosts(now, offline_after))
                    .await;
                match marked {
                    Ok(0) => {}
                    Ok(count) => tracing::debug!(count, "marked hosts offline"),
                    Err(err) => tracing::warn!(error = %err, "cannot mark offline hosts; retrying on the next sweep"),
                }
                // 만료된 `pending`와 보고가 없는 `delivered`를 끝냅니다. 기기가
                // 조작을 받고도 결과를 보고하지 않으면 운영자가 영원히 기다리게
                // 되므로, 이것도 주기적으로 거둡니다.
                let now = Timestamp::now();
                let expired = state.blocking(move |store| store.expire_actions(now)).await;
                match expired {
                    Ok(0) => {}
                    Ok(count) => tracing::debug!(count, "ended expired remote actions"),
                    Err(err) => tracing::warn!(error = %err, "cannot expire remote actions; retrying on the next sweep"),
                }
            }
        }
    }
}

/// 15초마다 승인 대기가 오래된 세션을 찾아 알림 큐에 넣습니다(M2 §5).
///
/// 첫 틱은 시작하자마자 옵니다. 그래도 허브를 다시 시작한 직후에 옛 상태가 알림이
/// 되지 않습니다. 이미 보낸 에피소드는 무시되고, 임계값을 넘은 지 한 시간이 넘은
/// 것은 넣지 않습니다(`store::alerts`).
async fn approval_loop(state: AppState, interval: Duration) {
    let mut tick = tokio::time::interval(at_least_one_ms(interval));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut shutdown = state.shutdown();
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            _ = tick.tick() => {
                let now = Timestamp::now();
                let queued = state
                    .blocking(move |store| store.approval_alerts(now))
                    .await;
                match queued {
                    Ok(0) => {}
                    Ok(count) => tracing::debug!(count, "queued approval alerts"),
                    Err(err) => tracing::warn!(error = %err, "cannot check for approval alerts; retrying on the next tick"),
                }
            }
        }
    }
}

/// 시작할 때와 그 뒤 24시간마다 보관 기간을 적용합니다(M1 명세 7번).
async fn retention_loop(
    state: AppState,
    interval: Duration,
    events_keep: time::Duration,
    sessions_keep: time::Duration,
) {
    let mut tick = tokio::time::interval(at_least_one_ms(interval));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut shutdown = state.shutdown();
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            _ = tick.tick() => {
                // 첫 번째 틱은 바로 와서 시작할 때 한 번 돕니다.
                let now = Timestamp::now();
                let retained = state
                    .blocking(move |store| store.retain(now, events_keep, sessions_keep))
                    .await;
                match retained {
                    Ok(report) if report == Default::default() => {}
                    Ok(report) => tracing::info!(
                        events = report.events_deleted,
                        sessions = report.sessions_deleted,
                        excerpts = report.excerpts_cleared,
                        notifications = report.notifications_deleted,
                        transitions = report.transitions_deleted,
                        usage = report.usage_deleted,
                        links = report.links_deleted,
                        "applied the retention policy"
                    ),
                    Err(err) => tracing::warn!(error = %err, "cannot apply the retention policy; retrying later"),
                }
            }
        }
    }
}
