//! 원격 조작 (docs/tasks/m3.md §6–§7, 설계 §8).
//!
//! 허브가 보낸 조작을 **에이전트가** 받아들이거나 거절합니다. 허브가 털려도 이
//! 규칙 밖의 일은 일어나지 않아야 합니다(설계 §3.1-4).
//!
//! - [`resolve`]: 에이전트가 시작할 때 기기가 할 수 있는 일을 정합니다(능력 목록과
//!   실행기).
//! - [`ActionExecutor`]: 조작 하나를 검사하고 실행합니다. 모든 조작에 공통인 네 가지
//!   확인이 여기 있고, kill은 [`kill`]에, resume은 [`resume`]에 있습니다.
//! - [`nonces`]: 한 번 쓴 nonce의 기록(`<state>/nonces.json`).
//! - [`recent`]: 배송 경로가 남기는 "프로세스 → 세션"의 작은 표.
//! - [`tmux`]·[`claude`]: resume의 준비물을 찾습니다.
//! - [`poll`]: 허브를 long-poll로 묻고 결과를 보고하는 루프.
//!
//! # 로그에 nonce 없음
//!
//! 조작의 nonce는 로그에 적지 않습니다. [`AgentAction`]의 `Debug`는 nonce를 가리고,
//! 로그 매크로에는 `action_id`·`kind`·`session_id`만 넘깁니다.
//!
//! # 공통 확인(§7)
//!
//! 어떤 조작이든 네 가지를 **차례로** 확인하고, 첫 실패를 `rejected`로 보고합니다.
//!
//! 1. 이 기기의 `remote_actions`에 있는 종류인가.
//! 2. 만료되지 않았는가(시계 차이 30초를 더함). 만든 시각이 30초 넘게 미래여도 안 됩니다.
//! 3. 처음 보는 nonce인가. **실행하기 전에** nonce를 파일에 적습니다.
//! 4. 세션 id가 UUID 모양인가. 그 밖의 값은 프로세스에 넘기지 않습니다.

pub mod claude;
pub mod kill;
pub mod nonces;
pub mod poll;
pub mod recent;
pub mod resume;
pub mod tmux;

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::ACTION_CLOCK_SKEW_SECS;
use ccwatch_core::wire::ActionKind;
use ccwatch_core::wire::ActionOutcome;
use ccwatch_core::wire::ActionResult;
use ccwatch_core::wire::AgentAction;
use ccwatch_core::wire::Capabilities;
use ccwatch_core::wire::TMUX_SOCKET;
use ccwatch_core::wire::is_uuid_form;

use crate::error::AgentError;
use crate::layout;
use crate::registry::Registry;
use crate::run::AgentOptions;

pub use kill::Timing as KillTiming;
pub use recent::RecentEnvelopes;
pub use tmux::TmuxInstall;
pub use tmux::TmuxVersion;

/// 에이전트가 조작을 거절한 이유입니다.
///
/// [`Rejection::detail`]은 허브에 보고하는 짧은 영어 설명입니다. 화면의 "원격 조작
/// 이력"과 알림에 그대로 보입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rejection {
    /// 이 기기의 `remote_actions`에 없는 조작입니다(§7-1).
    NotAllowed,
    /// 유효 시간이 지났습니다. 시계 차이 30초를 더했는데도 지났습니다(§7-2).
    Expired,
    /// 만든 시각이 시계 차이 30초를 넘게 미래입니다(§7-2).
    FromTheFuture,
    /// 이 기기에서 이미 본 nonce입니다. 앞서 실행한 요청의 재생입니다(§7-3).
    NonceReused,
    /// nonce를 기록할 수 없어 "처음 보는 nonce"임을 보일 수 없습니다.
    NonceUnverifiable,
    /// 세션 id가 UUID 모양(`^[0-9a-fA-F-]{36}$`)이 아닙니다(§7-4).
    BadSessionId,
    /// pid가 살아 있지 않습니다(끝났거나 읽을 수 없습니다).
    PidNotRunning,
    /// 그 pid의 프로세스가 `claude`가 아닙니다.
    NotClaude,
    /// 프로세스의 시작 시각이 요청과 다릅니다(pid 재사용).
    StartDiffers,
    /// 프로세스가 다른 사용자의 것입니다.
    DifferentUser,
    /// 그 프로세스의 세션 id가 요청과 다릅니다.
    SessionDiffers,
    /// 어느 출처도 그 프로세스의 세션 id를 모릅니다.
    SessionUnknown,
    /// 대상이 에이전트 자신의 pid입니다.
    OwnPid,
    /// 대상이 pid 1입니다.
    PidOne,
    /// resume에 쓸 tmux(3.3 이상)이 없습니다.
    TmuxMissing,
    /// resume에 쓸 `claude` 실행 파일이 없습니다.
    ClaudeNotFound,
    /// 그 세션 id로 살아 있는 프로세스가 있습니다(중복 resume 방지).
    SessionRunning,
    /// 세션의 transcript가 없습니다.
    TranscriptMissing,
    /// `cwd`가 존재하는 디렉터리의 절대 경로가 아닙니다.
    CwdMissing,
}

impl Rejection {
    /// 허브에 보고하는 짧은 영어 설명입니다.
    pub const fn detail(self) -> &'static str {
        match self {
            Self::NotAllowed => "not allowed on this device",
            Self::Expired => "expired",
            Self::FromTheFuture => "issued_at is in the future",
            Self::NonceReused => "nonce reused",
            Self::NonceUnverifiable => "cannot record the nonce",
            Self::BadSessionId => "bad session id",
            Self::PidNotRunning => "pid not running",
            Self::NotClaude => "not a claude process",
            Self::StartDiffers => "process start differs",
            Self::DifferentUser => "different user",
            Self::SessionDiffers => "session differs",
            Self::SessionUnknown => "session unknown",
            Self::OwnPid => "refusing to signal the agent's own process",
            Self::PidOne => "refusing to signal pid 1",
            Self::TmuxMissing => "tmux missing",
            Self::ClaudeNotFound => "claude not found",
            Self::SessionRunning => "session is running",
            Self::TranscriptMissing => "no transcript",
            Self::CwdMissing => "cwd missing",
        }
    }
}

/// 에이전트 자신입니다. kill은 자신에게 시그널을 보내지 않고, 같은 사용자의 프로세스에만
/// 시그널을 보냅니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    /// 에이전트 프로세스의 pid입니다.
    pub pid: i32,
    /// 에이전트를 돌리는 사용자의 실제 uid입니다.
    pub uid: u32,
}

impl Identity {
    /// 지금 실행 중인 에이전트 자신입니다.
    pub fn current() -> Self {
        Self {
            pid: i32::try_from(std::process::id()).unwrap_or(i32::MAX),
            uid: ccwatch_proc::own_uid(),
        }
    }
}

/// 원격 조작이 기다리는 시간들입니다. 운영은 설계서의 값이고 시험은 짧게 줄입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionTiming {
    /// SIGTERM을 보낸 뒤 기다리는 시간들입니다.
    pub kill: KillTiming,
    /// tmux 세션을 연 뒤 살아 있는지 확인하기까지 기다리는 시간입니다.
    pub resume_settle: Duration,
}

impl ActionTiming {
    /// 설계서의 값들입니다: kill은 10초 뒤 SIGKILL, 3초 더. resume은 3초 뒤 확인.
    pub const OPERATIONAL: Self = Self {
        kill: KillTiming::OPERATIONAL,
        resume_settle: resume::SETTLE,
    };
}

/// 실행기를 만들 때 필요한 것들입니다.
///
/// 운영은 [`resolve`]가 채웁니다. 시험은 가짜 tmux·claude와 짧은 시간들을 직접
/// 넣습니다. 소켓 이름은 여기(생성자 인자)로만 바꿀 수 있습니다. 설정에는 없습니다.
#[derive(Debug, Clone)]
pub struct ExecutorOptions {
    /// 이 기기가 허락하는 원격 조작입니다(설정 `[agent] remote_actions`).
    pub remote_actions: Vec<ActionKind>,
    /// resume에 쓸 `claude` 실행 파일입니다. 없으면 resume은 거절됩니다.
    pub claude: Option<PathBuf>,
    /// resume에 쓸 tmux입니다(3.3 이상). 없으면 resume은 거절됩니다.
    pub tmux: Option<TmuxInstall>,
    /// tmux 소켓 이름입니다. 운영은 [`TMUX_SOCKET`] 하나뿐입니다.
    pub tmux_socket: String,
    /// 세션 레지스트리입니다.
    pub registry: Registry,
    /// 배송 경로가 남기는 "프로세스 → 세션" 표입니다.
    pub recent: Arc<Mutex<RecentEnvelopes>>,
    /// nonce 기록 파일의 경로입니다.
    pub nonces_path: PathBuf,
    /// Claude Code 설정 디렉터리입니다(`~/.claude` 또는 `CLAUDE_CONFIG_DIR`).
    /// transcript를 여기서 찾습니다. 모르면 `None`이고, resume은 "no transcript"로
    /// 거절됩니다.
    pub claude_config_dir: Option<PathBuf>,
    /// 에이전트의 `PATH`입니다. 이어 간 세션 안의 `PATH`를 만들 때 씁니다.
    pub path_env: OsString,
    /// 에이전트 자신의 pid·uid입니다.
    pub identity: Identity,
    /// 기다리는 시간들입니다.
    pub timing: ActionTiming,
}

/// 원격 조작 실행기입니다. 여러 작업이 함께 쓸 수 있습니다(`Sync`).
///
/// 상태는 바뀌지 않습니다. nonce 기록과 최근 봉투 표는 파일과 공유 표에 있고, 프로세스
/// 정보는 조작마다 **지금** 다시 스캔합니다.
#[derive(Debug)]
pub struct ActionExecutor {
    remote_actions: Vec<ActionKind>,
    claude: Option<PathBuf>,
    tmux: Option<TmuxInstall>,
    tmux_socket: String,
    registry: Registry,
    recent: Arc<Mutex<RecentEnvelopes>>,
    nonces_path: PathBuf,
    claude_config_dir: Option<PathBuf>,
    path_env: OsString,
    identity: Identity,
    timing: ActionTiming,
}

impl ActionExecutor {
    /// 실행기를 만듭니다.
    pub fn new(options: ExecutorOptions) -> Self {
        let ExecutorOptions {
            remote_actions,
            claude,
            tmux,
            tmux_socket,
            registry,
            recent,
            nonces_path,
            claude_config_dir,
            path_env,
            identity,
            timing,
        } = options;
        Self {
            remote_actions,
            claude,
            tmux,
            tmux_socket,
            registry,
            recent,
            nonces_path,
            claude_config_dir,
            path_env,
            identity,
            timing,
        }
    }

    /// 조작 하나를 지금 검사하고 실행합니다.
    pub async fn execute(&self, action: &AgentAction) -> ActionResult {
        self.execute_at(action, Timestamp::now()).await
    }

    /// [`ActionExecutor::execute`]와 같되 시각을 받습니다(시험용).
    pub async fn execute_at(&self, action: &AgentAction, now: Timestamp) -> ActionResult {
        if let Some(reason) = self.common_checks(action, now) {
            tracing::warn!(
                action_id = %action.action_id,
                kind = %action.kind,
                session_id = %action.session_id,
                reason = reason.detail(),
                "remote action rejected by this device"
            );
            return ActionResult::rejected(reason.detail());
        }
        let result = match action.kind {
            ActionKind::Kill => kill::run(self, action).await,
            ActionKind::Resume => resume::run(self, action).await,
        };
        let detail = result.detail.as_deref().unwrap_or_default();
        match result.status {
            ActionOutcome::Succeeded => tracing::info!(
                action_id = %action.action_id,
                kind = %action.kind,
                session_id = %action.session_id,
                detail,
                "remote action succeeded"
            ),
            ActionOutcome::Rejected => tracing::warn!(
                action_id = %action.action_id,
                kind = %action.kind,
                session_id = %action.session_id,
                detail,
                "remote action rejected by this device"
            ),
            ActionOutcome::Failed => tracing::warn!(
                action_id = %action.action_id,
                kind = %action.kind,
                session_id = %action.session_id,
                detail,
                "remote action failed on this device"
            ),
        }
        result
    }

    /// 모든 조작에 공통인 확인입니다(모듈 문서 참고). 첫 실패를 돌려줍니다.
    ///
    /// 통과하면 nonce가 이미 기록되어 있습니다. 그 뒤의 확인(kill·resume 각각의
    /// 준비물)이 실패해도 그 nonce는 다시 쓸 수 없습니다.
    fn common_checks(&self, action: &AgentAction, now: Timestamp) -> Option<Rejection> {
        if !self.remote_actions.contains(&action.kind) {
            return Some(Rejection::NotAllowed);
        }
        let now_secs = now.unix_timestamp();
        let skew = ACTION_CLOCK_SKEW_SECS;
        if now_secs > action.expires_at.unix_timestamp().saturating_add(skew) {
            return Some(Rejection::Expired);
        }
        if action.issued_at.unix_timestamp() > now_secs.saturating_add(skew) {
            return Some(Rejection::FromTheFuture);
        }
        match nonces::load(&self.nonces_path) {
            Ok(mut seen) => {
                if seen.contains(&action.nonce) {
                    return Some(Rejection::NonceReused);
                }
                if let Err(err) = seen.insert(&action.nonce, action.expires_at, now) {
                    tracing::error!(
                        action_id = %action.action_id,
                        error = %err,
                        "cannot record the nonce of a remote action; it is not executed"
                    );
                    return Some(Rejection::NonceUnverifiable);
                }
            }
            Err(err) => {
                tracing::error!(
                    action_id = %action.action_id,
                    error = %err,
                    "cannot read the nonce file; no remote action is executed until it is readable"
                );
                return Some(Rejection::NonceUnverifiable);
            }
        }
        if !is_uuid_form(&action.session_id) {
            return Some(Rejection::BadSessionId);
        }
        None
    }

    /// 그 프로세스의 세션 id입니다. 레지스트리가 먼저이고, 없으면 최근 봉투입니다.
    /// 둘 다 모르면 `None`입니다.
    pub(crate) fn known_session(&self, pid: u32, proc_start: Option<Timestamp>) -> Option<String> {
        if let Some(entry) = self.registry.read(pid) {
            return Some(entry.session_id);
        }
        let recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
        recent.session_of(pid, proc_start).map(str::to_owned)
    }

    /// 그 세션 id로 살아 있는 프로세스가 있는지 알려 줍니다.
    ///
    /// 두 출처를 봅니다. 살아 있는 `claude` 프로세스마다 레지스트리의 세션 id를 읽고,
    /// 최근 봉투 표에서 그 세션을 마지막으로 보낸 프로세스가 아직 살아 있는지
    /// 봅니다. 프로세스를 못 읽으면 `Err`입니다. "돌지 않는다"를 확인할 수 없어서
    /// 부르는 쪽이 실패로 처리합니다.
    pub(crate) fn session_is_running(&self, session_id: &str) -> io::Result<bool> {
        for (pid, _) in ccwatch_proc::list_claude_processes()? {
            let pid = u32::try_from(pid).unwrap_or(u32::MAX);
            if self
                .registry
                .read(pid)
                .is_some_and(|entry| entry.session_id == session_id)
            {
                return Ok(true);
            }
        }
        let holders = {
            let recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
            recent.pids_of_session(session_id)
        };
        for (pid, proc_start) in holders {
            let alive = i32::try_from(pid)
                .ok()
                .and_then(ccwatch_proc::proc_info)
                .is_some_and(|info| {
                    let started = i64::try_from(info.start_unix_secs)
                        .ok()
                        .and_then(Timestamp::from_unix_secs);
                    recent::same_start(started, proc_start)
                });
            if alive {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// 에이전트가 시작할 때 정한 원격 조작 준비 상태입니다.
#[derive(Debug, Clone)]
pub struct Remote {
    /// 하트비트에 보낼 능력 목록입니다.
    pub capabilities: Capabilities,
    /// 원격 조작 실행기입니다. 설정에 허락한 조작이 하나도 없으면 `None`이고, 그때는
    /// 허브에 묻지도 않습니다.
    pub executor: Option<Arc<ActionExecutor>>,
}

/// 에이전트가 시작할 때 원격 조작을 준비합니다(§6).
///
/// - `claude`를 찾습니다. 설정 `claude_path`가 있는데 실행할 수 없으면 오류이고
///   에이전트는 시작하지 않습니다.
/// - tmux을 찾고 버전을 봅니다. 3.3 미만이거나 버전을 읽을 수 없으면 없는 것으로 봅니다.
/// - 능력 목록을 정합니다. `remote_actions`는 설정 그대로인데, `resume`은 tmux과
///   `claude`가 모두 있어야 들어가고, 하나라도 없으면 빼고 경고를 남깁니다.
///   `tmux`는 "tmux을 쓸 수 있다(3.3 이상)"는 뜻입니다.
pub fn resolve(
    options: &AgentOptions,
    registry: Registry,
    recent: Arc<Mutex<RecentEnvelopes>>,
) -> Result<Remote, AgentError> {
    let agent = &options.config.agent;
    let path_env = options
        .path_env
        .clone()
        .or_else(|| std::env::var_os("PATH"));
    let claude = claude::find(
        agent.claude_path.as_deref(),
        path_env.as_deref(),
        options.config.home_dir(),
    )?;
    let tmux = tmux::find(path_env.as_deref());

    let mut remote_actions: Vec<String> = Vec::new();
    for kind in &agent.remote_actions {
        if *kind == ActionKind::Resume {
            if tmux.is_none() {
                tracing::warn!(
                    "[agent] remote_actions asks for resume, but there is no usable tmux (3.3 or newer) on PATH; the hub is told this device cannot resume"
                );
                continue;
            }
            if claude.is_none() {
                tracing::warn!(
                    "[agent] remote_actions asks for resume, but no claude executable was found (claude_path, PATH, ~/.local/bin/claude); the hub is told this device cannot resume"
                );
                continue;
            }
        }
        remote_actions.push(kind.as_str().to_owned());
    }
    if !remote_actions.is_empty() {
        tracing::info!(
            remote_actions = ?remote_actions,
            tmux = ?tmux.as_ref().map(|install| install.version),
            "remote actions are enabled on this device"
        );
    }
    let executor = (!agent.remote_actions.is_empty()).then(|| {
        Arc::new(ActionExecutor::new(ExecutorOptions {
            remote_actions: agent.remote_actions.clone(),
            claude: claude.clone(),
            tmux: tmux.clone(),
            tmux_socket: TMUX_SOCKET.to_owned(),
            registry,
            recent,
            nonces_path: layout::nonces_path(&options.state_dir),
            claude_config_dir: options.claude_config_dir.clone(),
            path_env: path_env.clone().unwrap_or_default(),
            identity: Identity::current(),
            timing: ActionTiming::OPERATIONAL,
        }))
    });
    Ok(Remote {
        capabilities: Capabilities {
            remote_actions,
            tmux: tmux.is_some(),
        },
        executor,
    })
}

#[cfg(test)]
mod tests;
