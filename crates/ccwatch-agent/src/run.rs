//! 에이전트 본체: 설정을 받아 spool 배송·하트비트·정리·원격 조작을 돌립니다.
//!
//! ```text
//! poll(1초) ──▶ ship_once ──┬─ Idle  → 1초 뒤 다시
//!                          ├─ Sent  → 곧바로 다음 묶음 (밀린 것을 빠르게 비움)
//!                          └─ Failed→ 백오프(1초→60초, 지터) 뒤 다시
//! heartbeat(30초) ──▶ 프로세스 목록과 능력을 허브에 POST
//! prune(1시간) ──▶ 확인된 오래된 spool 파일 삭제
//! actions(별도 작업, M3) ──▶ 허브를 long-poll로 묻고 받은 조작을 실행 (`actions::poll`)
//! usage(별도 작업, M8) ──▶ 트리거 봉투를 보낸 직후·60초마다 기록 파일의 토큰 수를 모아 POST (`usage::ship`)
//! ```
//!
//! 세 일은 한 루프 안에서 `tokio::select!`로 번갈아 돌고, 종료 신호
//! (SIGTERM/SIGINT)를 가장 먼저 봅니다. 다만 **한 번 시작한 요청은 끝까지
//! 기다립니다.** 요청이 2xx로 끝하면 커서를 저장하고 그 다음에 루프를 빠져나가므로,
//! 종료 시점에 진행 중이던 묶음이 반쯤 처리된 채로 남지 않습니다.
//!
//! 원격 조작은 **다른 tokio 작업**에서 돕니다. long-poll은 25초를 기다리고 kill은
//! 최대 13초 걸리므로 배송 루프 안에 두면 spool 배송이 밀립니다. 설정의
//! `remote_actions`가 비어 있으면 그 작업을 띄우지도 않습니다.
//!
//! 토큰 사용량 수집(M8, [`crate::usage`])도 다른 작업입니다. 기록 파일을 읽는 일은
//! 블로킹 풀에서 하지만 파일이 크면 시간이 걸리므로 배송 루프와 나눕니다. 배송
//! 루프는 트리거 봉투(`Stop`·`SubagentStop`·`SessionEnd`·`PreCompact`)가 든 묶음을
//! 허브가 받으면 그 세션 id를 수집기에 넘기기만 합니다. 설정 `[agent] usage`가
//! 거짓이면 작업을 띄우지 않습니다.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use ccwatch_core::config::Config;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::Capabilities;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::actions;
use crate::actions::ActionExecutor;
use crate::actions::RecentEnvelopes;
use crate::backoff::Backoff;
use crate::client::HttpFailure;
use crate::client::HubClient;
use crate::cursor;
use crate::error::AgentError;
use crate::layout;
use crate::prune;
use crate::registry::Registry;
use crate::spool;
use crate::token;
use crate::usage;

/// 에이전트 실행 파일의 버전입니다. 하트비트의 `agent_version`으로 나갑니다.
pub const AGENT_VERSION: &str = ccwatch_core::version::FULL_VERSION;

/// spool을 살피는 기본 주기입니다(명세: 1초).
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// spool을 정리하는 기본 주기입니다(명세: 한 시간).
pub const DEFAULT_PRUNE_INTERVAL: Duration = Duration::from_secs(3600);

/// 토큰 사용량 수집기가 `paths/`의 세션을 살피는 기본 주기입니다(M8 명세: 60초).
pub const DEFAULT_USAGE_INTERVAL: Duration = usage::DEFAULT_SCAN_INTERVAL;

/// 종료 신호 뒤에 사용량 수집기 작업이 끝나기를 기다리는 상한입니다.
///
/// 수집기의 요청 하나는 연결 상한(10초)과 요청 상한(30초) 안에 끝나지만, 기록 파일을
/// 파일을 읽는 블로킹 작업은 중간에 멈추지 못합니다. 상한을 넘기면 작업을 버리는
/// 데, 그래도 안전합니다. 상태는 늘 한 파일에 원자적으로 저장되고 행은 누계라
/// 다시 보내면 되기 때문입니다. launchd의 `ExitTimeOut`(60초) 안에 들도록 짧게
/// 둡니다.
const USAGE_STOP_GRACE: Duration = Duration::from_secs(10);

/// 종료 신호 뒤에 원격 조작 작업이 끝나기를 기다리는 상한입니다.
///
/// 진행 중인 kill은 최대 13초, resume은 수 초 걸리고, 결과 보고의 첫 시도는 허브가
/// 죽어 있어도 연결 상한(10초) 안에 끝납니다. launchd의 `ExitTimeOut`(60초) 안에
/// 들어야 SIGKILL을 받지 않습니다.
pub const ACTION_STOP_GRACE: Duration = Duration::from_secs(30);

/// 타임아웃 등 주기의 최솟값입니다. 0초 주기는 반복문을 멈추지 않습니다.
const MIN_INTERVAL: Duration = Duration::from_millis(1);

/// 에이전트를 띄우기 전에 공통으로 준비한 것입니다.
///
/// `ccwatch agent`와 `ccwatch agent --check`([`crate::check`])가 같은 준비를 씁니다.
/// 그래서 `--check`가 통과한 설정·토큰·능력은 에이전트를 띄울 때도 그대로
/// 쓰입니다. 파일 읽기는 토큰 파일과 `claude_path`만입니다. spool과 커서는
/// 에이전트 쪽에서만 엽니다.
pub struct Prepared {
    /// 기기 이름입니다(설정의 `host`).
    pub host: String,
    /// 설정에 적은 허브 주소입니다.
    pub hub_url: String,
    /// 허브 클라이언트입니다. 토큰은 그 안에만 있습니다.
    pub client: HubClient,
    /// 세션 레지스트리입니다.
    pub registry: Registry,
    /// 하트비트에 보내는 기기의 능력입니다. 시작할 때 한 번 정합니다.
    pub capabilities: Capabilities,
    /// 원격 조작 실행기입니다. `remote_actions`가 비어 있으면 `None`입니다.
    pub executor: Option<Arc<ActionExecutor>>,
    /// 최근에 보낸 봉투의 "프로세스 → 세션" 표입니다. 배송이 쓰고 원격 조작이 읽습니다.
    pub recent: Arc<Mutex<RecentEnvelopes>>,
}

impl Prepared {
    /// 시작 검사를 하고 에이전트가 쓸 것들을 준비합니다.
    ///
    /// 실패하면 그 이유입니다: `[agent] hub_url` 누락, 토큰 파일의 권한이 `0600`이
    /// 아님, `[agent] claude_path`가 실행할 수 없는 파일임.
    pub fn prepare(options: &AgentOptions) -> Result<Self, AgentError> {
        let hub_url = options
            .config
            .agent
            .hub_url
            .as_deref()
            .filter(|url| !url.trim().is_empty())
            .ok_or(AgentError::MissingHubUrl)?
            .to_owned();
        let (host, client) = connect(&options.config)?;
        let registry = if options.config.agent.use_session_registry {
            Registry::open(options.registry_dir.clone())
        } else {
            Registry::disabled()
        };
        let recent = Arc::new(Mutex::new(RecentEnvelopes::operational()));
        // 원격 조작을 준비합니다. 설정 `claude_path`가 실행할 수 없으면 여기서
        // 멈춥니다(설정 오류).
        let remote = actions::resolve(options, registry.clone(), Arc::clone(&recent))?;
        Ok(Self {
            host,
            hub_url,
            client,
            registry,
            capabilities: remote.capabilities,
            executor: remote.executor,
            recent,
        })
    }
}

/// 설정만으로 허브에 접속할 클라이언트를 만듭니다.
///
/// 기기 이름과 허브 클라이언트입니다. 파일 읽기는 토큰 파일뿐입니다. 상주하지 않고
/// 허브로 보내기만 하는 명령(`ccwatch usage backfill`, M8)이 에이전트의 시작 검사
/// 없이 씁니다. 실패하면 그 이유입니다: `[agent] hub_url` 누락, 토큰 파일의 권한이
/// `0600`이 아님.
pub fn connect(config: &Config) -> Result<(String, HubClient), AgentError> {
    let hub_url = config
        .agent
        .hub_url
        .as_deref()
        .filter(|url| !url.trim().is_empty())
        .ok_or(AgentError::MissingHubUrl)?;
    let token = token::load(&config.agent.token_file)?;
    let client = HubClient::new(hub_url, token)?;
    Ok((config.host.clone(), client))
}

/// 하트비트 하나를 보내지 못한 이유입니다.
#[derive(Debug)]
pub(crate) enum BeatError {
    /// 프로세스 목록을 읽지 못했습니다. 하트비트를 **보내지 않았습니다**.
    Processes(std::io::Error),
    /// 허브에 닿지 않았거나 허브가 받지 않았습니다.
    Hub(HttpFailure),
}

/// 하트비트 하나를 만들어 보냅니다. 에이전트 루프와 `--check`가 같은 것을 보냅니다.
///
/// 살아 있는 프로세스 수를 돌려줍니다. 프로세스를 못 읽으면 보내지 않습니다. 빈
/// 목록을 보내면 허브가 모든 세션을 죽은 것으로 세기 때문입니다.
pub(crate) async fn send_heartbeat(
    client: &HubClient,
    host: &str,
    registry: &Registry,
    capabilities: &Capabilities,
) -> Result<usize, BeatError> {
    let processes = ccwatch_proc::list_claude_processes().map_err(BeatError::Processes)?;
    let heartbeat = crate::heartbeat::build(
        host,
        AGENT_VERSION,
        crate::heartbeat::os_name(),
        crate::heartbeat::arch_name(),
        &processes,
        Some(registry),
        capabilities,
        Timestamp::now(),
    );
    client.heartbeat(&heartbeat).await.map_err(BeatError::Hub)?;
    Ok(heartbeat.processes.len())
}

/// 에이전트를 띄우는 데 필요한 것들입니다.
///
/// 바이너리가 경로와 설정을 해석해 채우고, [`run`]은 파일을 읽지 않습니다(토큰
/// 파일, spool, nonce 기록은 예외). 테스트는 임시 경로와 짧은 주기를 직접 넣습니다.
#[derive(Debug, Clone)]
pub struct AgentOptions {
    /// state 디렉터리입니다. 여기에 `spool/`, `agent-cursor.json`, `nonces.json`이
    /// 있습니다.
    pub state_dir: PathBuf,
    /// 기기 설정입니다. `[agent]` 표가 들어 있어야 합니다.
    pub config: Config,
    /// 세션 레지스트리 디렉터리입니다(보통 `~/.claude/sessions`).
    /// `config.agent.use_session_registry`가 거짓이면 읽지 않습니다.
    pub registry_dir: PathBuf,
    /// spool을 살피는 주기입니다.
    pub poll_interval: Duration,
    /// 하트비트 주기입니다. 보통 `config.agent.heartbeat_secs`입니다.
    pub heartbeat_interval: Duration,
    /// spool을 정리하는 주기입니다. 사용량 수집기가 끝난 세션의 파일을 지우는
    /// 주기이기도 합니다(M8: 기존 정리와 같은 자리).
    pub prune_interval: Duration,
    /// 토큰 사용량 수집기가 `paths/`의 세션을 살피는 주기입니다(M8 명세: 60초).
    /// 수집기가 꺼져 있으면(`[agent] usage = false`) 쓰이지 않습니다.
    pub usage_interval: Duration,
    /// 재시도 대기의 시작과 상한입니다.
    pub backoff_base: Duration,
    /// 재시도 대기의 상한입니다.
    pub backoff_max: Duration,
    /// Claude Code 설정 디렉터리입니다(보통 `~/.claude`, `CLAUDE_CONFIG_DIR`가 있으면
    /// 그 값). 원격 resume이 transcript(`projects/*/<id>.jsonl`)를 여기서 찾습니다.
    ///
    /// `None`이면 transcript를 찾을 수 없어 resume은 늘 "no transcript"로 거절됩니다.
    /// 기본값은 `<홈>/.claude`입니다.
    pub claude_config_dir: Option<PathBuf>,
    /// tmux과 `claude`를 찾고 이어 간 세션의 `PATH`를 만들 때 쓰는 `PATH`입니다.
    ///
    /// `None`(기본값)이면 에이전트가 시작할 때 프로세스의 `PATH`를 읽습니다. 테스트는
    /// 가짜 실행 파일이 든 디렉터리를 직접 넣습니다.
    pub path_env: Option<OsString>,
}

impl AgentOptions {
    /// 설정에서 기본 주기로 만듭니다. `heartbeat_interval`은 설정의
    /// `heartbeat_secs`입니다.
    pub fn from_config(
        state_dir: impl Into<PathBuf>,
        config: Config,
        registry_dir: impl Into<PathBuf>,
    ) -> Self {
        let claude_config_dir = Some(config.home_dir().join(".claude"));
        let heartbeat_secs = config.agent.heartbeat_secs;
        Self {
            state_dir: state_dir.into(),
            config,
            registry_dir: registry_dir.into(),
            poll_interval: DEFAULT_POLL_INTERVAL,
            heartbeat_interval: Duration::from_secs(heartbeat_secs),
            prune_interval: DEFAULT_PRUNE_INTERVAL,
            usage_interval: DEFAULT_USAGE_INTERVAL,
            backoff_base: crate::backoff::DEFAULT_BASE,
            backoff_max: crate::backoff::DEFAULT_MAX,
            claude_config_dir,
            path_env: None,
        }
    }
}

/// 에이전트를 종료 신호가 올 때까지 돌립니다.
///
/// 시작 검사에 실패하면(토큰 파일 권한, `hub_url` 누락 등) 오류를 돌려주고
/// 돌지 않습니다. 돌다가 생긴 오류는 로그로 남기고 계속합니다. 허브가 죽어도
/// spool에 쌓이만 있으니 기다리는 것이 맞기 때문입니다.
pub async fn run(
    options: AgentOptions,
    shutdown: impl Future<Output = ()>,
) -> Result<(), AgentError> {
    let agent = Agent::start(options)?;
    agent.run(shutdown).await;
    Ok(())
}

/// 종료 신호(SIGTERM, SIGINT)를 기다리며 에이전트를 돌립니다. 바이너리의 끝점입니다.
///
/// 자신의 tokio 런타임을 만듭니다. `hook`·`ls`는 런타임이 필요 없어 가볍게
/// 남아 있어야 하기 때문에, 런타임은 이 함수 안에서만 삽니다.
pub fn run_until_signal(options: AgentOptions) -> Result<(), AgentError> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("ccwatch-agent")
        .enable_all()
        .build()
        .map_err(AgentError::Runtime)?
        .block_on(async {
            let terminate =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .map_err(AgentError::Signal)?;
            let interrupt =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
                    .map_err(AgentError::Signal)?;
            let mut terminate = terminate;
            let mut interrupt = interrupt;
            let shutdown = async move {
                tokio::select! {
                    _ = terminate.recv() => tracing::info!("SIGTERM"),
                    _ = interrupt.recv() => tracing::info!("SIGINT"),
                }
            };
            run(options, shutdown).await
        })
}

/// 돌고 있는 에이전트입니다.
struct Agent {
    host: String,
    /// state 디렉터리입니다. 사용량 수집기(M8)가 `usage/` 아래를 쓰는 데 씁니다.
    state_dir: PathBuf,
    spool: spool::Spool,
    cursor_path: PathBuf,
    client: HubClient,
    registry: Registry,
    /// 하트비트에 보내는 기기의 능력입니다. 시작할 때 한 번 정합니다.
    capabilities: Capabilities,
    /// 원격 조작 실행기입니다. `remote_actions`가 비어 있으면 `None`입니다.
    actions: Option<Arc<ActionExecutor>>,
    /// 최근에 보낸 봉투의 "프로세스 → 세션" 표입니다. 배송이 쓰고 원격 조작이 읽습니다.
    recent: Arc<Mutex<RecentEnvelopes>>,
    heartbeat_interval: Duration,
    poll_interval: Duration,
    prune_interval: Duration,
    /// 사용량 수집기의 살피기 주기입니다(M8).
    usage_interval: Duration,
    /// 사용량 수집기가 켜져 있는지입니다(설정 `[agent] usage`).
    usage_enabled: bool,
    /// 사용량 수집기 작업에 트리거를 넣는 통로입니다(M8). 수집기가 꺼져 있으면
    /// `None`입니다.
    usage_tx: Option<mpsc::Sender<usage::Trigger>>,
    keep_days: u64,
    backoff: Backoff,
    /// 마지막으로 경고로 남긴 안내문입니다. 일(되감음·배송·하트비트)마다 하나씩
    /// 두어, 같은 안내가 반복되면 다시 쓰지 않습니다.
    last_notice: [Option<String>; 3],
}

/// 띄워 둔 사용량 수집기 작업입니다(M8).
struct UsageWorker {
    /// 종료 신호입니다.
    stop: tokio::sync::watch::Sender<bool>,
    /// 작업의 손잡이입니다.
    task: JoinHandle<()>,
}

/// 안내문을 따로 세는 일입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// 커서를 되감았습니다.
    Rewind,
    /// 배송과 정리입니다.
    Ship,
    /// 하트비트입니다.
    Beat,
}

impl Slot {
    /// `last_notice` 배열의 위치입니다.
    const fn index(self) -> usize {
        match self {
            Self::Rewind => 0,
            Self::Ship => 1,
            Self::Beat => 2,
        }
    }
}

/// 한 차례 배송의 결과입니다.
enum Outcome {
    /// 보낼 것이 없습니다.
    Idle,
    /// 허브가 확인했고 커서를 저장했습니다. 보낸 이벤트 없이 건너뛴 줄만 있었던
    /// 경우(커서만 앞으로 감)도 여기에 듭니다.
    Acked,
    /// 하지 못했습니다. 커서는 그대로입니다.
    Failed,
}

/// 주기가 0이 아니도록 바로잡습니다.
fn at_least_min(value: Duration) -> Duration {
    value.max(MIN_INTERVAL)
}

impl Agent {
    /// 시작 검사를 하고 에이전트를 만듭니다.
    fn start(options: AgentOptions) -> Result<Self, AgentError> {
        let Prepared {
            host,
            hub_url: _,
            client,
            registry,
            capabilities,
            executor,
            recent,
        } = Prepared::prepare(&options)?;
        let agent = Self {
            host,
            state_dir: options.state_dir.clone(),
            spool: spool::Spool::new(layout::spool_dir(&options.state_dir)),
            cursor_path: layout::cursor_path(&options.state_dir),
            client,
            registry,
            capabilities,
            actions: executor,
            recent,
            heartbeat_interval: at_least_min(options.heartbeat_interval),
            poll_interval: at_least_min(options.poll_interval),
            prune_interval: at_least_min(options.prune_interval),
            usage_interval: at_least_min(options.usage_interval),
            usage_enabled: options.config.agent.usage,
            usage_tx: None,
            keep_days: options.config.agent.spool_keep_days,
            backoff: Backoff::new(options.backoff_base, options.backoff_max),
            last_notice: [None, None, None],
        };
        tracing::info!(
            host = %agent.host,
            spool = %agent.spool.dir().display(),
            heartbeat = ?agent.heartbeat_interval,
            usage = agent.usage_enabled,
            "ccwatch agent {} starting",
            AGENT_VERSION
        );
        Ok(agent)
    }

    /// 토큰 사용량 수집기 작업을 띄웁니다. 설정 `[agent] usage`가 거짓이면 `None`입니다.
    fn start_usage(&mut self) -> Option<UsageWorker> {
        if !self.usage_enabled {
            return None;
        }
        let (tx, rx) = mpsc::channel(usage::TRIGGER_CAPACITY);
        self.usage_tx = Some(tx);
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(usage::ship(
            self.client.clone(),
            self.host.clone(),
            usage::ShipOptions {
                state_dir: self.state_dir.clone(),
                scan_interval: self.usage_interval,
                prune_interval: self.prune_interval,
                backoff_base: self.backoff.base(),
                backoff_max: self.backoff.max(),
            },
            stopped,
            rx,
        ));
        Some(UsageWorker { stop, task })
    }

    /// 사용량 수집기 작업에 종료 신호를 보내고 끝나기를 기다립니다.
    ///
    /// 상한([`USAGE_STOP_GRACE`])을 넘기면 작업을 멈추고 경고를 남깁니다. 상태 파일은
    /// 원자적으로만 바뀌므로 멈춰도 안전합니다.
    async fn stop_usage(worker: Option<UsageWorker>) {
        let Some(UsageWorker { stop, mut task }) = worker else {
            return;
        };
        let _ = stop.send(true);
        match tokio::time::timeout(USAGE_STOP_GRACE, &mut task).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => tracing::warn!("the usage task exited abruptly during shutdown"),
            Err(_) => {
                task.abort();
                tracing::warn!(
                    grace = ?USAGE_STOP_GRACE,
                    "the usage task did not stop in time; stopping it forcefully"
                );
            }
        }
    }

    /// 허브가 받은 묶음에 트리거 봉투가 있으면 사용량 수집기에 그 세션을 알립니다.
    ///
    /// 통로가 가득 차면 버립니다. 수집기가 60초마다 `paths/`의 세션을 살피므로
    /// 잃는 것이 없습니다. 수집기가 꺼져 있으면 아무것도 하지 않습니다.
    fn trigger_usage(&self, triggers: &[usage::Trigger]) {
        let Some(tx) = &self.usage_tx else {
            return;
        };
        for trigger in triggers {
            let _ = tx.try_send(trigger.clone());
        }
    }

    /// 종료 신호가 올 때까지 돌립니다.
    async fn run(mut self, shutdown: impl Future<Output = ()>) {
        let mut shutdown = std::pin::pin!(shutdown);
        // 원격 조작 루프입니다. 허락한 조작이 없으면 띄우지 않습니다.
        let mut worker = self.actions.clone().map(|executor| {
            let (stop, stopped) = tokio::sync::watch::channel(false);
            let poller = actions::poll::Poller::new(
                self.client.clone(),
                executor,
                Backoff::new(self.backoff_base(), self.backoff_max()),
            );
            let task = tokio::spawn(poller.run(stopped));
            (stop, task)
        });
        // 토큰 사용량 수집기(M8)입니다. `[agent] usage`가 거짓이면 띄우지 않습니다.
        let mut usage_worker = self.start_usage();
        let mut beat = tokio::time::interval(self.heartbeat_interval);
        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut sweep = tokio::time::interval(self.prune_interval);
        sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut next_ship = tokio::time::Instant::now();
        loop {
            tokio::select! {
                // 종료 신호를 가장 먼저 봅니다. 밀린 하트비트나 배송 뒤에 종료가
                // 밀리지 않게 합니다.
                biased;
                _ = &mut shutdown => break,
                _ = beat.tick() => self.heartbeat_once().await,
                _ = sweep.tick() => self.prune_once(),
                _ = tokio::time::sleep_until(next_ship) => {
                    match self.ship_once().await {
                        Outcome::Idle => {
                            self.backoff.reset();
                            next_ship = tokio::time::Instant::now() + self.poll_interval;
                        }
                        Outcome::Acked => {
                            self.backoff.reset();
                            // 곧바로 다음 묶음을 봅니다. 밀린 것을 1초씩 쉬지 않고
                            // 비웁니다. 다른 가지가 준비되었으면 먼저 돕니다.
                            next_ship = tokio::time::Instant::now();
                        }
                        Outcome::Failed => {
                            let delay = self.backoff.next_delay();
                            next_ship = tokio::time::Instant::now() + delay;
                        }
                    }
                }
            }
        }
        self.stop_actions(worker.take()).await;
        Self::stop_usage(usage_worker.take()).await;
        tracing::info!("ccwatch agent stopped");
    }

    /// 백오프의 시작과 상한입니다. 원격 조작 루프가 같은 값을 쓰게 합니다.
    fn backoff_base(&self) -> Duration {
        self.backoff.base()
    }

    fn backoff_max(&self) -> Duration {
        self.backoff.max()
    }

    /// 원격 조작 루프에 종료 신호를 보내고 끝나기를 기다립니다.
    ///
    /// 받은 조작은 끝까지 실행합니다. 상한을 넘기면 작업을 멈추고 경고를 남깁니다.
    async fn stop_actions(
        &self,
        worker: Option<(
            tokio::sync::watch::Sender<bool>,
            tokio::task::JoinHandle<()>,
        )>,
    ) {
        let Some((stop, mut task)) = worker else {
            return;
        };
        let _ = stop.send(true);
        match tokio::time::timeout(ACTION_STOP_GRACE, &mut task).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => tracing::warn!("the remote action task exited abruptly during shutdown"),
            Err(_) => {
                task.abort();
                tracing::warn!(
                    grace = ?ACTION_STOP_GRACE,
                    "the remote action task did not stop in time; stopping it forcefully"
                );
            }
        }
    }

    /// 같은 안내가 연달아 반복되지 않게 경고를 남깁니다.
    fn notice(&mut self, slot: Slot, message: impl Into<String>) {
        let message = message.into();
        let last = &mut self.last_notice[slot.index()];
        if last.as_deref() == Some(message.as_str()) {
            return;
        }
        tracing::warn!("{message}");
        *last = Some(message);
    }

    /// 안내를 지웁니다. 그 일이 다시 잘 풀리기 시작했을 때 부릅니다.
    fn clear_notice(&mut self, slot: Slot) {
        self.last_notice[slot.index()] = None;
    }

    /// spool을 한 차례 살펴 다음 묶음을 보냅니다.
    async fn ship_once(&mut self) -> Outcome {
        let loaded = match cursor::load(&self.cursor_path) {
            Ok(cursor) => cursor,
            Err(err) => {
                // 커서를 못 읽으면 어디까지 보냈는지 모릅니다. 건드리지 않습니다.
                self.notice(
                    Slot::Ship,
                    format!("cannot read the cursor; shipping is paused: {err}"),
                );
                return Outcome::Failed;
            }
        };
        let saved = std::fs::metadata(&self.cursor_path)
            .and_then(|meta| meta.modified())
            .ok();
        let collected = match spool::collect(&self.spool, &self.host, &loaded, saved) {
            Ok(collected) => collected,
            Err(err) => {
                self.notice(
                    Slot::Ship,
                    format!("cannot read the spool; will retry: {err}"),
                );
                return Outcome::Failed;
            }
        };
        match &collected.rewound {
            // 되감았습니다. 다시 보내는 것은 안전하지만(허브가 중복을 버림) 알려
            // 두어야 원인을 살필 수 있습니다. 되감음이 끝나면 안내를 지웁니다.
            Some(rewind) => self.notice(
                Slot::Rewind,
                format!(
                    "the shipping cursor was rewound; some lines will be sent again: {rewind:?}"
                ),
            ),
            None => self.clear_notice(Slot::Rewind),
        }
        let Some(mut batch) = collected.batch else {
            return Outcome::Idle;
        };
        // 트리거 신호는 본문을 보내기 전에 꺼내 둡니다. `batch.body`는 보내면서
        // 옮겨 가기 때문입니다.
        let triggers = std::mem::take(&mut batch.usage_triggers);
        if batch.skipped > 0 {
            tracing::warn!(
                skipped = batch.skipped,
                events = batch.events,
                "skipping spool lines that are not v1 envelopes (torn or corrupt lines)"
            );
        }
        if batch.restamped > 0 {
            tracing::info!(
                lines = batch.restamped,
                host = %self.host,
                "spool lines written under another host name are sent as this host"
            );
        }
        // 원격 kill은 "그 프로세스의 세션 id"를 레지스트리에서 모를 때 이 표를 봅니다.
        // 보낸 봉투의 프로세스를 여기 적어 둡니다.
        self.remember_processes(&batch);

        // 2xx를 받기 전에는 커서를 건드리지 않습니다.
        let response = if batch.events == 0 {
            // 보낼 이벤트 없이 건너뛴 줄만 있습니다. 보낼 것이 없으니 커서만
            // 앞으로 갑니다.
            None
        } else {
            match self.client.ingest(batch.body).await {
                Ok(response) => {
                    // 허브가 받았습니다. 트리거 봉투의 세션을 사용량 수집기에 알립니다
                    // (M8: "spool에서 보낸 직후").
                    self.trigger_usage(&triggers);
                    Some(response)
                }
                Err(failure) => {
                    self.notice(
                        Slot::Ship,
                        format!(
                            "cannot ship events to the hub: {failure} ({})",
                            failure.advice()
                        ),
                    );
                    return Outcome::Failed;
                }
            }
        };
        match cursor::save(&self.cursor_path, &batch.next) {
            Ok(()) => {
                tracing::debug!(
                    events = batch.events,
                    skipped = batch.skipped,
                    inserted = response.map(|response| response.inserted),
                    duplicates = response.map(|response| response.duplicates),
                    file = %batch.next.file,
                    offset = batch.next.offset,
                    "batch acknowledged; the cursor is saved"
                );
            }
            Err(err) => {
                // 허브는 받았지만 커서를 남기지 못했습니다. 다음 차례에 같은 묶음을
                // 다시 보내면 허브가 중복으로 버립니다.
                self.notice(
                    Slot::Ship,
                    format!(
                        "the hub took the batch but the cursor was not saved; it will be sent again: {err}"
                    ),
                );
                return Outcome::Failed;
            }
        }
        // 배송이 다시 풀렸습니다. 앞선 실패 안내는 잊습니다.
        self.clear_notice(Slot::Ship);
        Outcome::Acked
    }

    /// 묶음에 든 봉투의 프로세스를 "프로세스 → 세션" 표에 적습니다.
    fn remember_processes(&self, batch: &spool::Batch) {
        let mut recent = self
            .recent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for process in &batch.processes {
            recent.record(process.pid, process.proc_start, &process.session_id);
        }
    }

    /// 하트비트 하나를 보냅니다.
    async fn heartbeat_once(&mut self) {
        match send_heartbeat(&self.client, &self.host, &self.registry, &self.capabilities).await {
            Ok(processes) => {
                tracing::debug!(processes, "heartbeat acknowledged");
                self.clear_notice(Slot::Beat);
            }
            Err(BeatError::Processes(err)) => {
                // 프로세스를 못 읽었는데 빈 목록을 보내면 허브가 모든 세션을 죽은
                // 것으로 셉니다. 보내지 않고 다음 주기를 기다립니다.
                self.notice(
                    Slot::Beat,
                    format!("cannot list processes; heartbeat skipped: {err}"),
                );
            }
            Err(BeatError::Hub(failure)) => {
                self.notice(
                    Slot::Beat,
                    format!(
                        "the hub did not take the heartbeat: {failure} ({})",
                        failure.advice()
                    ),
                );
            }
        }
    }

    /// 확인이 끝난 오래된 spool 파일을 지웁니다.
    fn prune_once(&mut self) {
        let cursor = match cursor::load(&self.cursor_path) {
            Ok(cursor) => cursor,
            Err(err) => {
                // 커서를 모르면 무엇이 확인됐는지 모릅니다. 아무것도 지우지 않습니다.
                self.notice(
                    Slot::Ship,
                    format!("cannot read the cursor; spool pruning is skipped: {err}"),
                );
                return;
            }
        };
        match prune::prune(&self.spool, &cursor, self.keep_days, Timestamp::now()) {
            Ok(pruned) if pruned.deleted.is_empty() => {}
            Ok(pruned) => {
                tracing::info!(files = ?pruned.deleted, "deleted acknowledged spool files")
            }
            Err(err) => self.notice(Slot::Ship, format!("cannot prune the spool: {err}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_follow_the_spec() {
        assert_eq!(DEFAULT_POLL_INTERVAL, Duration::from_secs(1));
        assert_eq!(DEFAULT_PRUNE_INTERVAL, Duration::from_secs(3600));
        assert_eq!(DEFAULT_USAGE_INTERVAL, Duration::from_secs(60));
        assert_eq!(crate::backoff::DEFAULT_BASE, Duration::from_secs(1));
        assert_eq!(crate::backoff::DEFAULT_MAX, Duration::from_secs(60));
        assert_eq!(AGENT_VERSION, ccwatch_core::version::FULL_VERSION);
        assert!(
            AGENT_VERSION.starts_with(concat!(env!("CARGO_PKG_VERSION"), "+")),
            "{AGENT_VERSION}"
        );
        // 원격 조작 작업이 끝나기를 기다리는 상한은 launchd의 `ExitTimeOut`(60초) 안에
        // 들어야 합니다.
        assert!(ACTION_STOP_GRACE < Duration::from_secs(60));
    }

    #[test]
    fn options_come_from_the_config() {
        let config = ccwatch_core::config::Config::from_toml(
            "[agent]\nhub_url = 'http://127.0.0.1:7878'\nheartbeat_secs = 5\nspool_keep_days = 3\n",
            "mac-a",
            "/Users/alice",
        )
        .expect("valid config");
        let options =
            AgentOptions::from_config("/tmp/state", config, "/Users/alice/.claude/sessions");
        assert_eq!(options.state_dir, PathBuf::from("/tmp/state"));
        assert_eq!(options.heartbeat_interval, Duration::from_secs(5));
        assert_eq!(
            options.registry_dir,
            PathBuf::from("/Users/alice/.claude/sessions")
        );
        assert_eq!(options.config.agent.spool_keep_days, 3);
        assert_eq!(options.poll_interval, DEFAULT_POLL_INTERVAL);
        assert_eq!(options.prune_interval, DEFAULT_PRUNE_INTERVAL);
        assert_eq!(options.usage_interval, DEFAULT_USAGE_INTERVAL);
        // 토큰 사용량 수집은 기본값으로 켜져 있습니다.
        assert!(options.config.agent.usage);
        // transcript는 홈의 `.claude` 아래에서 찾고, `PATH`는 시작할 때 읽습니다.
        assert_eq!(
            options.claude_config_dir,
            Some(PathBuf::from("/Users/alice/.claude"))
        );
        assert_eq!(options.path_env, None);
        assert!(options.config.agent.remote_actions.is_empty());
    }

    #[test]
    fn zero_intervals_are_lifted_off_zero() {
        assert_eq!(at_least_min(Duration::ZERO), MIN_INTERVAL);
        assert_eq!(at_least_min(Duration::from_secs(3)), Duration::from_secs(3));
    }
}
