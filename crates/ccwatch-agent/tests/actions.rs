//! 원격 조작 통합 테스트 (docs/tasks/m3.md §9 "Agent integration", unix 전용).
//!
//! 살아 있는 프로세스를 상대로 합니다. 현재 시험 실행 파일을 `<임시>/claude`로
//! 하드 링크(파일 시스템이 다르면 복사)해 `fake_claude_sleeper` 진입점으로
//! 시작합니다(프로세스 이름이 `claude`인 가짜 Claude Code 세션).
//!
//! `/bin/sleep`을 복사하지 않는 이유:
//! - macOS(Apple Silicon): `/bin/sleep`은 Apple 서명 `arm64e` 플랫폼 바이너리라
//!   임시 경로로 복사해 실행하면 AMFI가 `SIGKILL (Code Signature Invalid / Launch
//!   Constraint Violation)`으로 죽입니다.
//! - Linux(Ubuntu 25.10+/26.04 `uutils` coreutils 등): `/bin/sleep`이 multicall
//!   바이너리라 `claude` 이름으로 실행하면 `coreutils: unknown program 'claude'`로
//!   즉시 종료합니다.
//!
//! - 검증을 통과한 kill은 성공하고 프로세스가 사라집니다.
//! - 시작 시각이 1초만 달라도, `claude`가 아니면, 세션이 다르면 거절하고 프로세스는
//!   살아 있습니다.
//! - 실제 허브를 두고 한 바퀴 돌아갑니다. 화면이 요청 → 에이전트가 long-poll로 받음 →
//!   실행 → 결과 보고 → 허브의 행이 `succeeded`.
//! - 실제 tmux(3.3 이상)가 있으면 resume으로 `ccw-` 세션이 전용 소켓에 열립니다.
//!   없으면 그 사실을 적고 건너뜁니다.
//!
//! 시험이 만든 프로세스와 tmux 서버는 시험이 실패해도 남지 않습니다(가드가 지웁니다).
//! tmux 서버는 **자기 소켓 이름으로만** 끕니다. 기본 소켓은 건드리지 않습니다.
//!
//! SIGTERM을 무시하는 프로세스(SIGKILL까지 가는 경로)는 여기서 만들 수 없습니다.
//! 대본은 프로세스 이름이 인터프리터로 보여 `claude`가 아니기 때문입니다. 그 경로는
//! `src/actions/kill.rs`의 가짜 대상 시험이 덮습니다.

#![cfg(unix)]

use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::process::Child;
use std::process::Command;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::time::Duration;
use std::time::Instant;

use ccwatch_agent::AgentOptions;
use ccwatch_agent::actions::ActionExecutor;
use ccwatch_agent::actions::ActionTiming;
use ccwatch_agent::actions::ExecutorOptions;
use ccwatch_agent::actions::Identity;
use ccwatch_agent::actions::RecentEnvelopes;
use ccwatch_agent::actions::TmuxInstall;
use ccwatch_agent::actions::kill::Timing;
use ccwatch_agent::actions::resume::SETTLE;
use ccwatch_agent::actions::tmux;
use ccwatch_agent::registry::Registry;
use ccwatch_core::envelope::PROVIDER;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::envelope::format_proc_start_seconds;
use ccwatch_core::wire::ActionKind;
use ccwatch_core::wire::ActionOutcome;
use ccwatch_core::wire::ActionResult;
use ccwatch_core::wire::AgentAction;
use ccwatch_core::wire::short_id;
use ccwatch_hub::HostEntry;
use ccwatch_hub::HubConfig;
use ccwatch_hub::HubOptions;
use ccwatch_hub::serve;
use ccwatch_hub::sha256_hex;
use serde_json::Value;
use serde_json::json;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

const SESSION: &str = "caafa479-2eb5-46ea-a355-7cb7625fe2e2";
const OTHER_SESSION: &str = "bbbfb000-1111-4222-8333-444444444444";
const TOKEN: &str = "actions-integration-token";
const HOST: &str = "mac-b";
/// 무엇을 기다리는 상한입니다.
const PATIENCE: Duration = Duration::from_secs(30);
/// 화면이 보내야 하는 머리글입니다.
const UI_HEADER: (&str, &str) = ("x-requested-with", "ccwatch");
/// 가짜 `claude` 자식 프로세스에 동작 모드를 알리는 환경 변수입니다.
const FAKE_CLAUDE_ENV: &str = "CCWATCH_TEST_FAKE_CLAUDE";
const FAKE_CLAUDE_SLEEP: &str = "sleep";
const FAKE_CLAUDE_EXIT: &str = "exit";

/// [`Fixture::claude`]가 자기 자신을 `claude` 이름으로 다시 띄워 실행하는 진입점입니다.
///
/// 일반 `cargo test`에서는 환경 변수가 없으므로 아무것도 하지 않고 바로 통과합니다.
#[test]
fn fake_claude_sleeper() {
    match std::env::var_os(FAKE_CLAUDE_ENV).as_deref() {
        Some(value) if value == OsStr::new(FAKE_CLAUDE_SLEEP) => {
            std::thread::sleep(Duration::from_secs(300));
        }
        Some(value) if value == OsStr::new(FAKE_CLAUDE_EXIT) => {}
        _ => {}
    }
}

fn at(secs: i64) -> Timestamp {
    Timestamp::from_unix_secs(secs).expect("valid timestamp")
}

fn chmod(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
}

/// 살아 있는 동안만 쓰는 자식 프로세스입니다. 버리면 죽입니다.
struct ChildGuard {
    child: Option<Child>,
    started: i64,
}

impl ChildGuard {
    /// 자식을 띄우고 프로세스 표에서 기대하는 정체(`expect_claude`)로 보일 때까지
    /// 기다립니다.
    fn spawn_observable(command: &mut Command, expect_claude: bool) -> Self {
        let mut child = command.spawn().expect("spawn");
        let pid = i32::try_from(child.id()).expect("pid fits");
        let deadline = Instant::now() + Duration::from_secs(10);
        let started = loop {
            if let Some(status) = child.try_wait().expect("try_wait") {
                panic!(
                    "test child pid {pid} exited early with {status} before becoming observable"
                );
            }
            if let Some(info) = ccwatch_proc::proc_info(pid)
                && ccwatch_proc::is_claude(&info) == expect_claude
            {
                break i64::try_from(info.start_unix_secs).expect("secs fit");
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for test child pid {pid} (expect_claude={expect_claude}) to become observable; last proc_info={:?}",
                ccwatch_proc::proc_info(pid),
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        Self {
            child: Some(child),
            started,
        }
    }

    fn pid(&self) -> u32 {
        self.child.as_ref().expect("running").id()
    }

    /// 이 프로세스의 시작 시각(유닉스 초)입니다.
    fn started(&self) -> i64 {
        self.started
    }

    /// 아직 살아 있는지입니다. 프로세스 표에서 봅니다(자식을 거두지 않습니다).
    fn is_alive(&self) -> bool {
        ccwatch_proc::proc_info(i32::try_from(self.pid()).expect("pid fits")).is_some()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// 시험 하나의 임시 공간입니다.
struct Fixture {
    dir: tempfile::TempDir,
    /// 가짜 `claude` 실행 파일과 그것을 담는 임시 디렉터리입니다. 한 번만 만들고
    /// 덮어쓰지 않아 여러 자식이 안전하게 공유합니다.
    claude_bin: OnceLock<(tempfile::TempDir, PathBuf)>,
}

impl Fixture {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().expect("temp dir"),
            claude_bin: OnceLock::new(),
        }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// 이름이 `claude`인 가짜 실행 파일의 경로입니다. 한 번 만든 뒤 덮어쓰지 않습니다.
    fn claude_binary(&self) -> &Path {
        let (_, path) = self.claude_bin.get_or_init(|| {
            let exe = std::env::current_exe().expect("current test executable");
            let target_tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
            if std::fs::create_dir_all(target_tmp).is_ok()
                && let Ok(bin_dir) = tempfile::tempdir_in(target_tmp)
            {
                let path = bin_dir.path().join("claude");
                if std::fs::hard_link(&exe, &path).is_ok() {
                    return (bin_dir, path);
                }
            }
            let bin_dir = tempfile::tempdir().expect("temp dir for fake claude");
            let path = bin_dir.path().join("claude");
            std::fs::copy(&exe, &path).expect("copy test binary as fake claude");
            chmod(&path, 0o755);
            (bin_dir, path)
        });
        path.as_path()
    }

    /// 프로세스 이름이 `claude`인 가짜 Claude Code 세션을 시작합니다.
    fn claude(&self) -> ChildGuard {
        let mut cmd = Command::new(self.claude_binary());
        cmd.env(FAKE_CLAUDE_ENV, FAKE_CLAUDE_SLEEP)
            .args([
                "--exact",
                "fake_claude_sleeper",
                "--nocapture",
                "--test-threads=1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        ChildGuard::spawn_observable(&mut cmd, true)
    }

    /// 이름이 `sleep`인 프로세스입니다(`claude`가 아닙니다).
    fn plain_sleep(&self) -> ChildGuard {
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg("300")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        ChildGuard::spawn_observable(&mut cmd, false)
    }

    /// 실행기가 읽는 세션 레지스트리입니다.
    fn registry(&self) -> Registry {
        Registry::open(self.path().join("sessions"))
    }

    /// `<pid>.json` 레지스트리 파일을 둡니다.
    fn registry_entry(&self, pid: u32, session: &str) {
        write_registry_entry(&self.path().join("sessions"), pid, session);
    }

    /// 실행기입니다. 준비물은 `extra`로 정합니다.
    fn executor(&self, extra: Extra) -> Arc<ActionExecutor> {
        Arc::new(ActionExecutor::new(ExecutorOptions {
            remote_actions: extra.remote_actions,
            claude: extra.claude,
            tmux: extra.tmux,
            tmux_socket: extra
                .tmux_socket
                .unwrap_or_else(|| "ccwatch-test".to_owned()),
            registry: self.registry(),
            recent: extra
                .recent
                .unwrap_or_else(|| Arc::new(Mutex::new(RecentEnvelopes::operational()))),
            nonces_path: self.path().join("nonces.json"),
            claude_config_dir: Some(self.path().join("claude-dir")),
            path_env: std::env::var_os("PATH").unwrap_or_default(),
            identity: extra.identity.unwrap_or_else(Identity::current),
            timing: ActionTiming {
                kill: Timing {
                    poll: Duration::from_millis(100),
                    term_polls: 20,
                    kill_polls: 5,
                },
                resume_settle: extra.resume_settle,
            },
        }))
    }
}

/// 시험이 정하는 실행기 준비물입니다.
struct Extra {
    remote_actions: Vec<ActionKind>,
    claude: Option<PathBuf>,
    tmux: Option<TmuxInstall>,
    tmux_socket: Option<String>,
    recent: Option<Arc<Mutex<RecentEnvelopes>>>,
    identity: Option<Identity>,
    resume_settle: Duration,
}

impl Extra {
    /// kill만 허락하고 아무 준비물도 없는 기본값입니다.
    fn kill() -> Self {
        Self {
            remote_actions: vec![ActionKind::Kill],
            claude: None,
            tmux: None,
            tmux_socket: None,
            recent: None,
            identity: None,
            resume_settle: Duration::ZERO,
        }
    }
}

fn write_registry_entry(dir: &Path, pid: u32, session: &str) {
    std::fs::create_dir_all(dir).expect("sessions dir");
    std::fs::write(
        dir.join(format!("{pid}.json")),
        json!({ "pid": pid, "sessionId": session, "entrypoint": "cli", "status": "busy" })
            .to_string(),
    )
    .expect("registry entry");
}

/// 지금부터 60초 동안 유효한 조작입니다. `cwd`는 빈 문자열입니다.
fn action(
    kind: ActionKind,
    nonce: &str,
    pid: Option<u32>,
    started: Option<i64>,
    session: &str,
) -> AgentAction {
    let now = Timestamp::now().unix_timestamp();
    AgentAction {
        action_id: "0f0f0f0f-1111-4222-8333-444444444444".to_owned(),
        kind,
        session_id: session.to_owned(),
        pid,
        proc_start: started.map(at),
        cwd: String::new(),
        nonce: nonce.to_owned(),
        issued_at: at(now),
        expires_at: at(now + 60),
    }
}

/// `label`을 32자 16진수 nonce로 만듭니다(시험마다 다른 nonce).
fn nonce(label: &str) -> String {
    format!("{label:0<32}")
}

fn detail(result: &ActionResult) -> &str {
    result.detail.as_deref().unwrap_or_default()
}

// ---- 실행기: 살아 있는 프로세스 상대 ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_verified_kill_ends_the_process() {
    let fx = Fixture::new();
    let claude = fx.claude();
    let started = claude.started();
    let pid = claude.pid();
    fx.registry_entry(pid, SESSION);
    let executor = fx.executor(Extra::kill());

    let result = executor
        .execute(&action(
            ActionKind::Kill,
            &nonce("a"),
            Some(pid),
            Some(started),
            SESSION,
        ))
        .await;
    assert_eq!(result.status, ActionOutcome::Succeeded, "{result:?}");
    assert_eq!(result, ActionResult::succeeded("terminated by SIGTERM"));
    assert!(!claude.is_alive(), "the process is gone");
    // nonce는 디스크에 기록되어 다시 실행할 수 없습니다.
    let recorded = std::fs::read_to_string(fx.path().join("nonces.json")).expect("nonce file");
    assert!(recorded.contains(&nonce("a")), "{recorded}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_time_that_differs_by_one_second_is_rejected_and_the_process_survives() {
    let fx = Fixture::new();
    let claude = fx.claude();
    let started = claude.started();
    let pid = claude.pid();
    fx.registry_entry(pid, SESSION);
    let executor = fx.executor(Extra::kill());

    for (label, wrong) in [("later", started + 1), ("earlier", started - 1)] {
        let result = executor
            .execute(&action(
                ActionKind::Kill,
                &nonce(label),
                Some(pid),
                Some(wrong),
                SESSION,
            ))
            .await;
        assert_eq!(
            result.status,
            ActionOutcome::Rejected,
            "{label}: {result:?}"
        );
        assert_eq!(detail(&result), "process start differs", "{label}");
        assert!(claude.is_alive(), "{label}: the process must survive");
    }
    // 시작 시각을 모르는 요청도 같은 프로세스라고 볼 수 없습니다.
    let result = executor
        .execute(&action(
            ActionKind::Kill,
            &nonce("none"),
            Some(pid),
            None,
            SESSION,
        ))
        .await;
    assert_eq!(detail(&result), "process start differs");
    assert!(claude.is_alive());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_process_that_is_not_claude_is_rejected() {
    let fx = Fixture::new();
    let sleep = fx.plain_sleep();
    let started = sleep.started();
    let pid = sleep.pid();
    fx.registry_entry(pid, SESSION);
    let result = fx
        .executor(Extra::kill())
        .execute(&action(
            ActionKind::Kill,
            &nonce("c"),
            Some(pid),
            Some(started),
            SESSION,
        ))
        .await;
    assert_eq!(detail(&result), "not a claude process");
    assert!(sleep.is_alive());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_session_of_the_process_must_equal_the_request() {
    let fx = Fixture::new();
    let claude = fx.claude();
    let started = claude.started();
    let pid = claude.pid();
    let executor = fx.executor(Extra::kill());

    // 레지스트리도 봉투도 없습니다. 누구도 그 프로세스의 세션을 모릅니다.
    let result = executor
        .execute(&action(
            ActionKind::Kill,
            &nonce("d"),
            Some(pid),
            Some(started),
            SESSION,
        ))
        .await;
    assert_eq!(detail(&result), "session unknown");
    assert!(claude.is_alive());

    // 레지스트리가 다른 세션이라고 말합니다.
    fx.registry_entry(pid, OTHER_SESSION);
    let result = executor
        .execute(&action(
            ActionKind::Kill,
            &nonce("e"),
            Some(pid),
            Some(started),
            SESSION,
        ))
        .await;
    assert_eq!(detail(&result), "session differs");
    assert!(claude.is_alive());

    // 레지스트리가 요청과 같은 세션을 말하면 통과합니다.
    fx.registry_entry(pid, SESSION);
    let result = executor
        .execute(&action(
            ActionKind::Kill,
            &nonce("f"),
            Some(pid),
            Some(started),
            SESSION,
        ))
        .await;
    assert_eq!(
        result.status,
        ActionOutcome::Succeeded,
        "{}",
        detail(&result)
    );
    assert!(!claude.is_alive());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_envelope_table_is_the_second_source_for_the_session() {
    let fx = Fixture::new();
    let claude = fx.claude();
    let started = claude.started();
    let pid = claude.pid();
    // 레지스트리는 비어 있습니다. 배송 경로가 봉투를 보냈다고 적어 둡니다.
    let recent = Arc::new(Mutex::new(RecentEnvelopes::operational()));
    recent
        .lock()
        .expect("lock")
        .record(pid, Some(at(started)), SESSION);
    let executor = fx.executor(Extra {
        recent: Some(Arc::clone(&recent)),
        ..Extra::kill()
    });
    let result = executor
        .execute(&action(
            ActionKind::Kill,
            &nonce("g"),
            Some(pid),
            Some(started),
            SESSION,
        ))
        .await;
    assert_eq!(
        result.status,
        ActionOutcome::Succeeded,
        "{}",
        detail(&result)
    );
    assert!(!claude.is_alive());

    // 시작 시각이 다르게 적혀 있으면(pid 재사용) 그 프로세스에 대해서는 아는 것이
    // 없습니다.
    let other = fx.claude();
    let other_pid = other.pid();
    let other_started = other.started();
    recent
        .lock()
        .expect("lock")
        .record(other_pid, Some(at(other_started + 5)), SESSION);
    let result = executor
        .execute(&action(
            ActionKind::Kill,
            &nonce("h"),
            Some(other_pid),
            Some(other_started),
            SESSION,
        ))
        .await;
    assert_eq!(detail(&result), "session unknown");
    assert!(other.is_alive());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agent_never_signals_itself() {
    let fx = Fixture::new();
    let claude = fx.claude();
    let started = claude.started();
    let pid = claude.pid();
    fx.registry_entry(pid, SESSION);
    // 에이전트 자신이 이 프로세스라면(시험을 위해 자신의 pid만 바꿉니다) 시그널을
    // 보내지 않습니다.
    let executor = fx.executor(Extra {
        identity: Some(Identity {
            pid: i32::try_from(pid).expect("pid fits"),
            uid: ccwatch_proc::own_uid(),
        }),
        ..Extra::kill()
    });
    let result = executor
        .execute(&action(
            ActionKind::Kill,
            &nonce("i"),
            Some(pid),
            Some(started),
            SESSION,
        ))
        .await;
    assert_eq!(
        detail(&result),
        "refusing to signal the agent's own process"
    );
    assert!(claude.is_alive());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pid_that_is_not_running_is_rejected() {
    let fx = Fixture::new();
    let executor = fx.executor(Extra::kill());
    // 이 기기에 없는 pid입니다(macOS·Linux 어느 쪽에서도 존재할 수 없습니다).
    let result = executor
        .execute(&action(
            ActionKind::Kill,
            &nonce("j"),
            Some(2_000_000_000),
            Some(1),
            SESSION,
        ))
        .await;
    assert_eq!(detail(&result), "pid not running");
    // pid를 모르는 조작도 살아 있지 않은 것과 같습니다.
    let result = executor
        .execute(&action(ActionKind::Kill, &nonce("k"), None, None, SESSION))
        .await;
    assert_eq!(detail(&result), "pid not running");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_zombie_process_is_rejected_as_not_running() {
    struct ZombieGuard(Option<Child>);
    impl Drop for ZombieGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    let fx = Fixture::new();
    let child = ZombieGuard(Some(
        Command::new(fx.claude_binary())
            .env(FAKE_CLAUDE_ENV, FAKE_CLAUDE_EXIT)
            .args([
                "--exact",
                "fake_claude_sleeper",
                "--nocapture",
                "--test-threads=1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn exiting fake claude"),
    ));
    let pid = child.0.as_ref().expect("child").id();
    // 자식이 종료해 좀비 상태가 될 때까지 기다리되 거두지 않습니다(`WNOWAIT`).
    let id = libc::id_t::from(pid);
    loop {
        let mut siginfo: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let rc =
            unsafe { libc::waitid(libc::P_PID, id, &mut siginfo, libc::WEXITED | libc::WNOWAIT) };
        if rc == 0 {
            break;
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        panic!("waitid(WEXITED | WNOWAIT) failed for pid {pid}: {err}");
    }

    fx.registry_entry(pid, SESSION);
    let executor = fx.executor(Extra::kill());
    let now = Timestamp::now().unix_timestamp();
    let result = executor
        .execute(&action(
            ActionKind::Kill,
            &nonce("z"),
            Some(pid),
            Some(now),
            SESSION,
        ))
        .await;
    drop(child);

    assert_eq!(result.status, ActionOutcome::Rejected, "{result:?}");
    assert_eq!(detail(&result), "pid not running");
}

// ---- 실제 tmux ----

/// 이 시험 전용 소켓의 tmux 서버입니다. 버리면 **그 소켓 이름으로** 서버를 끕니다.
struct TmuxServer {
    tmux: PathBuf,
    socket: String,
}

impl TmuxServer {
    fn new(install: &TmuxInstall, socket: String) -> Self {
        Self {
            tmux: install.path.clone(),
            socket,
        }
    }

    /// `tmux -L <소켓> has-session -t <이름>`이 살아 있는지입니다.
    fn has_session(&self, name: &str) -> bool {
        Command::new(&self.tmux)
            .args(["-L", &self.socket, "has-session", "-t", name])
            .status()
            .expect("run tmux has-session")
            .success()
    }
}

impl Drop for TmuxServer {
    fn drop(&mut self) {
        // 자기 소켓만 끕니다. 다른 소켓(기본 소켓 포함)은 건드리지 않습니다.
        let _ = Command::new(&self.tmux)
            .args(["-L", &self.socket, "kill-server"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_opens_a_ccw_session_in_a_test_tmux_socket() {
    let path_env = std::env::var_os("PATH");
    let Some(install) = tmux::find(path_env.as_deref()) else {
        eprintln!(
            "skipping resume_opens_a_ccw_session_in_a_test_tmux_socket: \
             no usable tmux (3.3 or newer) on PATH (the resume path is covered by the fake-tmux unit tests)"
        );
        return;
    };

    let fx = Fixture::new();
    // transcript와 가짜 claude(그냥 사는 대본), 작업 디렉터리를 둡니다.
    let project = fx.path().join("claude-dir/projects/-Users-me-work");
    std::fs::create_dir_all(&project).expect("project dir");
    std::fs::write(project.join(format!("{SESSION}.jsonl")), "{}\n").expect("transcript");
    let claude = fx.path().join("claude-dir/bin/claude");
    std::fs::create_dir_all(claude.parent().expect("parent")).expect("bin");
    std::fs::write(&claude, "#!/bin/sh\nexec sleep 300\n").expect("a fake claude");
    chmod(&claude, 0o755);
    let cwd = fx.path().join("work");
    std::fs::create_dir_all(&cwd).expect("cwd");

    // 운영 소켓(`ccwatch`)과 겹치지 않는 시험 전용 소켓입니다.
    let socket = format!("ccwatch-test-{}", std::process::id());
    let server = TmuxServer::new(&install, socket.clone());
    let executor = fx.executor(Extra {
        remote_actions: vec![ActionKind::Resume],
        claude: Some(claude),
        tmux: Some(install.clone()),
        tmux_socket: Some(socket.clone()),
        recent: None,
        identity: None,
        // 설계대로 3초 뒤에 살아 있는지 확인합니다.
        resume_settle: SETTLE,
    });
    let mut resume = action(ActionKind::Resume, &nonce("r"), None, None, SESSION);
    resume.cwd = cwd.to_string_lossy().into_owned();

    let result = executor.execute(&resume).await;
    assert_eq!(result.status, ActionOutcome::Succeeded, "{result:?}");
    let name = result
        .tmux_session
        .clone()
        .unwrap_or_else(|| panic!("a tmux session name: {result:?}"));
    assert!(ccwatch_core::wire::is_tmux_session_name(&name), "{name}");
    assert_eq!(
        detail(&result),
        format!("tmux -L {socket} attach -t {name}")
    );
    // 세션이 정말로 그 소켓에 살아 있습니다.
    assert!(
        server.has_session(&name),
        "the ccw- session is alive on the test socket"
    );
    // 권한 모드는 명령 줄에 `default`로 박혀 있습니다(가짜 claude는 인자를 남기지
    // 않으므로 모양은 단위 시험이 봅니다).
}

// ---- 실제 허브와 한 바퀴 ----

/// `127.0.0.1:0`의 실제 허브입니다.
struct Hub {
    handle: ccwatch_hub::HubHandle,
    db: PathBuf,
    _dir: tempfile::TempDir,
}

impl Hub {
    async fn start() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = dir.path().join("hub.db");
        let addr: std::net::SocketAddr = "127.0.0.1:0".parse().expect("addr");
        let listener = tokio::net::TcpListener::bind(addr)
            .await
            .expect("bind the loopback address");
        let config = HubConfig {
            listen: addr,
            db: db.clone(),
            idle_after: time::Duration::seconds(1_800),
            hosts: vec![HostEntry {
                name: HOST.to_owned(),
                token_sha256: sha256_hex(TOKEN),
            }],
            notify: None,
            dist: None,
            mattermost: None,
            usage: ccwatch_hub::UsageConfig::default(),
        };
        let handle = serve(listener, config, HubOptions::default())
            .await
            .expect("the hub starts");
        Self {
            handle,
            db,
            _dir: dir,
        }
    }

    fn url(&self) -> String {
        format!("http://{}", self.handle.local_addr)
    }

    /// `sql`로 텍스트 하나를 읽습니다. 없으면 `None`입니다.
    fn text<P: rusqlite::Params>(&self, sql: &str, params: P) -> Option<String> {
        let conn = rusqlite::Connection::open(&self.db).expect("open the database");
        conn.query_row(sql, params, |row| row.get(0)).ok()
    }

    /// 기기의 능력 목록입니다. 기기가 `online`이 된 뒤의 값입니다.
    fn capabilities(&self) -> Option<Value> {
        self.text(
            "SELECT capabilities_json FROM hosts WHERE name = 'mac-b' AND status = 'online'",
            [],
        )
        .map(|json| serde_json::from_str::<Value>(&json).expect("capabilities are JSON"))
    }

    /// `sql`로 숫자 하나를 읽습니다.
    fn count(&self, sql: &str) -> i64 {
        let conn = rusqlite::Connection::open(&self.db).expect("open the database");
        conn.query_row(sql, [], |row| row.get(0)).expect("a number")
    }

    /// 원격 조작 행의 `(상태, 결과 설명)`입니다. 없으면 `None`입니다.
    fn action(&self, session: &str) -> Option<(String, Option<String>)> {
        let conn = rusqlite::Connection::open(&self.db).expect("open the database");
        conn.query_row(
            "SELECT status, result_detail FROM actions WHERE session_id = ?1
             ORDER BY requested_at DESC, rowid DESC LIMIT 1",
            [session],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok()
    }

    /// 원격 조작표 전체입니다(시험이 실패했을 때 원인을 보려고 씁니다).
    fn dump_actions(&self) -> Vec<(String, String, String, Option<String>)> {
        let conn = rusqlite::Connection::open(&self.db).expect("open the database");
        let mut stmt = conn
            .prepare("SELECT session_id, kind, status, result_detail FROM actions ORDER BY rowid")
            .expect("prepare");
        stmt.query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .expect("query")
        .map(|row| row.expect("a row"))
        .collect()
    }
}

/// 프로세스 안에서 도는 에이전트입니다.
struct AgentProcess {
    task: JoinHandle<Result<(), ccwatch_agent::AgentError>>,
    stop: Option<oneshot::Sender<()>>,
}

fn spawn_agent(options: AgentOptions) -> AgentProcess {
    let (stop, stopped) = oneshot::channel();
    let task = tokio::spawn(ccwatch_agent::run(options, async move {
        let _ = stopped.await;
    }));
    AgentProcess {
        task,
        stop: Some(stop),
    }
}

impl AgentProcess {
    /// 종료 신호를 보내고 깨끗이 끝나기를 기다립니다.
    async fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        tokio::time::timeout(PATIENCE, &mut self.task)
            .await
            .expect("the agent stops on the shutdown signal")
            .expect("the agent task joins")
            .expect("the agent exits cleanly");
    }
}

impl Drop for AgentProcess {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// 기기의 설정·토큰·레지스트리가 든 임시 공간입니다.
struct Device {
    /// 디렉터리가 지워지지 않게 붙잡아 둡니다.
    _dir: tempfile::TempDir,
    /// 에이전트가 읽는 세션 레지스트리입니다.
    sessions: PathBuf,
    /// 에이전트를 띄울 옵션입니다. 주기는 짧게 줄였습니다.
    options: AgentOptions,
}

impl Device {
    /// `remote_actions`(예: `remote_actions = ['kill']\n`)를 허락한 기기입니다. 빈
    /// 문자열이면 원격 조작을 켜지 않습니다.
    fn new(hub_url: &str, remote_actions: &str) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let state = dir.path().join("state");
        std::fs::create_dir_all(state.join("spool")).expect("spool dir");
        let token = dir.path().join("token");
        std::fs::write(&token, format!("{TOKEN}\n")).expect("token");
        chmod(&token, 0o600);
        let sessions = dir.path().join("sessions");
        let config = ccwatch_core::config::Config::from_toml(
            &format!(
                "host = '{HOST}'\n\n[agent]\nhub_url = '{hub_url}'\ntoken_file = '{}'\nheartbeat_secs = 1\nspool_keep_days = 0\n{remote_actions}\n",
                token.display()
            ),
            HOST,
            dir.path(),
        )
        .expect("a valid config");
        Self {
            _dir: dir,
            sessions: sessions.clone(),
            options: AgentOptions {
                poll_interval: Duration::from_millis(20),
                heartbeat_interval: Duration::from_millis(200),
                prune_interval: Duration::from_millis(300),
                backoff_base: Duration::from_millis(20),
                backoff_max: Duration::from_millis(100),
                ..AgentOptions::from_config(&state, config, sessions.clone())
            },
        }
    }
}

/// `condition`이 참이 될 때까지 기다립니다. 상한을 넘기면 실패합니다.
async fn wait_for(what: &str, mut condition: impl FnMut() -> bool) -> Result<(), String> {
    tokio::time::timeout(PATIENCE, async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .map_err(|_| format!("timed out waiting for {what}"))
}

/// 세션 행을 만드는 이벤트 봉투입니다. 프로세스는 `(pid, started + offset)`입니다.
fn envelope(seq: u64, session: &str, pid: u32, started: i64, offset: i64) -> Value {
    json!({
        "v": 1,
        "provider": PROVIDER,
        "host": HOST,
        "seq": seq,
        "ts": Timestamp::now().to_string(),
        "claude_pid": pid,
        "proc_start": format_proc_start_seconds(at(started + offset)),
        "event": "UserPromptSubmit",
        "session_id": session,
        "cwd": "/Users/alice/working/app",
        "data": {},
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_kill_requested_from_the_screen_runs_on_the_device_and_is_reported() {
    let hub = Hub::start().await;
    let device = Device::new(&hub.url(), "remote_actions = ['kill']\n");
    // 복사한 `claude` 파일이 실행되는 동안 임시 디렉터리가 살아 있어야 합니다. 디렉터리를
    // 버리면 파일이 지워져, 아직 exec 전인 자식이 실패해 죽습니다.
    let fx = Fixture::new();
    let claude = fx.claude();
    let pid = claude.pid();
    let started = claude.started();
    // 에이전트가 읽는 레지스트리가 그 프로세스의 세션을 말합니다.
    write_registry_entry(&device.sessions, pid, SESSION);
    let agent = spawn_agent(device.options.clone());

    // 하트비트가 도착해 기기가 `online`이고, 능력은 kill 하나입니다(tmux은 기기에
    // 있느냐에 따라 달라질 수 있어 보지 않습니다).
    wait_for("the host to come online advertising kill", || {
        hub.capabilities()
            .is_some_and(|caps| caps["remote_actions"] == json!(["kill"]))
    })
    .await
    .expect("the agent advertises kill");

    let http = reqwest::Client::new();
    let base = hub.url();
    let mut seq = 0;
    let mut ingest = |session: &str, offset: i64| {
        seq += 1;
        let body = json!({
            "host": HOST,
            "events": [envelope(seq, session, pid, started, offset)],
        });
        let http = http.clone();
        let base = base.clone();
        async move {
            let response = http
                .post(format!("{base}/api/v1/ingest"))
                .bearer_auth(TOKEN)
                .json(&body)
                .send()
                .await
                .expect("the hub answers");
            assert_eq!(response.status(), reqwest::StatusCode::OK);
        }
    };

    // 살아 있는 세션 하나와, 같은 프로세스가 돌린 옛 세션 하나입니다. 기기의 레지스트리는
    // 이제 새 세션만 가리킵니다.
    ingest(SESSION, 0).await;
    ingest(OTHER_SESSION, 0).await;

    // 1) 옛 세션의 kill은 기기가 거절합니다. 프로세스는 살아 있지만 그 프로세스의
    //    세션(레지스트리)이 요청과 다릅니다.
    let response = http
        .post(format!("{base}/api/v1/sessions/{OTHER_SESSION}/actions"))
        .header(UI_HEADER.0, UI_HEADER.1)
        .json(&json!({ "kind": "kill", "confirm": short_id(OTHER_SESSION) }))
        .send()
        .await
        .expect("the hub answers");
    assert_eq!(response.status(), reqwest::StatusCode::CREATED);
    let body: Value = response.json().await.expect("json");
    assert_eq!(body["status"], "pending");
    assert!(
        body.get("nonce").is_none(),
        "the nonce never reaches the operator: {body}"
    );
    wait_for(
        "the kill of the other session to be rejected on the device",
        || {
            hub.action(OTHER_SESSION).is_some_and(|(status, detail)| {
                status == "rejected" && detail.as_deref() == Some("session differs")
            })
        },
    )
    .await
    .unwrap_or_else(|err| panic!("{err}; actions table: {:?}", hub.dump_actions()));
    assert!(
        claude.is_alive(),
        "a rejected kill leaves the process alone"
    );

    // 2) 살아 있는 세션의 kill은 실행되고 결과가 허브에 돌아옵니다.
    let response = http
        .post(format!("{base}/api/v1/sessions/{SESSION}/actions"))
        .header(UI_HEADER.0, UI_HEADER.1)
        .json(&json!({ "kind": "kill", "confirm": short_id(SESSION) }))
        .send()
        .await
        .expect("the hub answers");
    assert_eq!(response.status(), reqwest::StatusCode::CREATED);
    let body: Value = response.json().await.expect("json");
    assert_eq!(body["kind"], "kill");
    assert_eq!(body["status"], "pending");
    assert!(
        body.get("nonce").is_none(),
        "the nonce never reaches the operator: {body}"
    );
    assert!(
        body["requested_by"]
            .as_str()
            .is_some_and(|by| by.starts_with("ui@")),
        "{}",
        body["requested_by"]
    );
    wait_for("the verified kill to succeed on the device", || {
        hub.action(SESSION).is_some_and(|(status, detail)| {
            status == "succeeded" && detail.as_deref() == Some("terminated by SIGTERM")
        })
    })
    .await
    .unwrap_or_else(|err| panic!("{err}; actions table: {:?}", hub.dump_actions()));
    assert!(!claude.is_alive(), "the process is gone");

    // 상세 API의 이력에 결과가 보이고 nonce는 없습니다.
    let detail: Value = http
        .get(format!("{base}/api/v1/sessions/{SESSION}"))
        .send()
        .await
        .expect("the hub answers")
        .json()
        .await
        .expect("json");
    let history = detail["actions"].as_array().expect("an action history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["status"], "succeeded");
    assert_eq!(history[0]["result_detail"], "terminated by SIGTERM");
    let text = detail.to_string();
    assert!(!text.contains("nonce"), "{text}");

    agent.stop().await;
    hub.handle.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_that_allows_nothing_is_never_sent_an_action() {
    // 원격 조작을 켜지 않은 기기입니다. 허브는 능력 목록이 비어 있어 요청을 받지도
    // 않습니다(409 not_allowed). 에이전트는 묻지도 않습니다.
    let hub = Hub::start().await;
    let device = Device::new(&hub.url(), "");
    let agent = spawn_agent(device.options.clone());
    wait_for("the host to come online with no remote actions", || {
        hub.capabilities()
            .is_some_and(|caps| caps["remote_actions"] == json!([]))
    })
    .await
    .expect("the agent advertises nothing");

    let http = reqwest::Client::new();
    let base = hub.url();
    let response = http
        .post(format!("{base}/api/v1/ingest"))
        .bearer_auth(TOKEN)
        .json(&json!({
            "host": HOST,
            "events": [{
                "v": 1, "provider": PROVIDER, "host": HOST, "seq": 1,
                "ts": Timestamp::now().to_string(),
                "claude_pid": null, "proc_start": null,
                "event": "UserPromptSubmit", "session_id": SESSION,
                "cwd": "/Users/alice/working/app", "data": {},
            }],
        }))
        .send()
        .await
        .expect("the hub answers");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let response = http
        .post(format!("{base}/api/v1/sessions/{SESSION}/actions"))
        .header(UI_HEADER.0, UI_HEADER.1)
        .json(&json!({ "kind": "kill", "confirm": short_id(SESSION) }))
        .send()
        .await
        .expect("the hub answers");
    assert_eq!(response.status(), reqwest::StatusCode::CONFLICT);
    let body: Value = response.json().await.expect("json");
    assert_eq!(body["error"], "not_allowed");
    assert_eq!(
        hub.count("SELECT COUNT(*) FROM actions"),
        0,
        "no row is ever made for a device that allows nothing"
    );
    agent.stop().await;
    hub.handle.stop().await.expect("a graceful stop");
}
