//! `actions` 모듈의 시험: 공통 확인(§7)과 에이전트가 시작할 때의 준비(§6).
//!
//! 살아 있는 프로세스를 상대로 하는 시험(kill 성공·`start differs`·`not a claude
//! process`·실제 tmux)은 `tests/actions.rs`에 있습니다.

use super::*;
use std::path::Path;

const SESSION: &str = "caafa479-2eb5-46ea-a355-7cb7625fe2e2";
const NONCE_A: &str = "0123456789abcdef0123456789abcdef";
const NONCE_B: &str = "fedcba9876543210fedcba9876543210";
/// 이 기기에 없는 pid입니다. macOS·Linux 어느 쪽에서도 존재할 수 없습니다.
const MISSING_PID: u32 = 2_000_000_000;
/// 시험의 기준 시각입니다(`2026-12-04T06:20:00.000Z`).
const NOW: i64 = 1_796_379_720;

fn at(secs: i64) -> Timestamp {
    Timestamp::from_unix_secs(secs).expect("valid timestamp")
}

/// `NOW`에 만들어 60초 뒤 만료되는 kill 조작입니다.
fn kill(nonce: &str) -> AgentAction {
    AgentAction {
        action_id: "0f0f0f0f-1111-4222-8333-444444444444".to_owned(),
        kind: ActionKind::Kill,
        session_id: SESSION.to_owned(),
        pid: Some(MISSING_PID),
        proc_start: Some(at(NOW - 10)),
        cwd: String::new(),
        nonce: nonce.to_owned(),
        issued_at: at(NOW),
        expires_at: at(NOW + 60),
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    state: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let state = dir.path().join("state");
        std::fs::create_dir_all(&state).expect("state dir");
        Self { _dir: dir, state }
    }

    fn nonces_path(&self) -> PathBuf {
        layout::nonces_path(&self.state)
    }

    /// `allowed`만 허락하는 실행기입니다. 레지스트리·최근 봉투 표는 비어 있습니다.
    fn executor(&self, allowed: &[ActionKind]) -> ActionExecutor {
        ActionExecutor::new(ExecutorOptions {
            remote_actions: allowed.to_vec(),
            claude: None,
            tmux: None,
            tmux_socket: TMUX_SOCKET.to_owned(),
            registry: Registry::open(self.state.join("sessions")),
            recent: Arc::new(Mutex::new(RecentEnvelopes::new(8))),
            nonces_path: self.nonces_path(),
            claude_config_dir: None,
            path_env: OsString::new(),
            identity: Identity::current(),
            timing: ActionTiming::OPERATIONAL,
        })
    }

    /// 지금 기록된 nonce의 수입니다. 파일이 없으면 0입니다.
    fn recorded_nonces(&self) -> usize {
        nonces::load(&self.nonces_path())
            .expect("the nonce file is readable")
            .len()
    }
}

fn detail(result: &ActionResult) -> &str {
    result.detail.as_deref().unwrap_or_default()
}

#[tokio::test]
async fn a_kind_this_device_does_not_allow_is_rejected_before_anything_is_recorded() {
    let fx = Fixture::new();
    let executor = fx.executor(&[ActionKind::Kill]);
    let mut resume = kill(NONCE_A);
    resume.kind = ActionKind::Resume;
    let result = executor.execute_at(&resume, at(NOW)).await;
    assert_eq!(result, ActionResult::rejected("not allowed on this device"));
    assert_eq!(
        fx.recorded_nonces(),
        0,
        "the nonce is not used up by a refused kind"
    );
    assert!(!fx.nonces_path().exists());

    // 빈 목록은 아무것도 허락하지 않습니다.
    let result = fx.executor(&[]).execute_at(&kill(NONCE_B), at(NOW)).await;
    assert_eq!(detail(&result), "not allowed on this device");
}

#[tokio::test]
async fn an_expired_action_is_rejected_with_thirty_seconds_of_clock_skew() {
    let fx = Fixture::new();
    let executor = fx.executor(&[ActionKind::Kill]);
    // 만료 30초 뒤까지는 받습니다(시계 차이).
    let result = executor.execute_at(&kill(NONCE_A), at(NOW + 60 + 30)).await;
    assert_ne!(
        detail(&result),
        "expired",
        "exactly 30 s past is still inside the skew"
    );
    assert_eq!(
        detail(&result),
        "pid not running",
        "it went on to the kill checks"
    );
    assert_eq!(fx.recorded_nonces(), 1);
    // 31초 뒤면 거절이고, nonce도 기록하지 않습니다.
    let result = executor.execute_at(&kill(NONCE_B), at(NOW + 60 + 31)).await;
    assert_eq!(result, ActionResult::rejected("expired"));
    assert_eq!(fx.recorded_nonces(), 1, "an expired action is not recorded");
}

#[tokio::test]
async fn an_action_issued_in_the_future_is_rejected() {
    let fx = Fixture::new();
    let executor = fx.executor(&[ActionKind::Kill]);
    let mut future = kill(NONCE_A);
    future.issued_at = at(NOW + 31);
    let result = executor.execute_at(&future, at(NOW)).await;
    assert_eq!(result, ActionResult::rejected("issued_at is in the future"));
    assert_eq!(fx.recorded_nonces(), 0);
    // 30초 미래까지는 시계 차이로 봅니다.
    let mut ahead = kill(NONCE_A);
    ahead.issued_at = at(NOW + 30);
    ahead.expires_at = at(NOW + 90);
    let result = executor.execute_at(&ahead, at(NOW)).await;
    assert_eq!(detail(&result), "pid not running");
    assert_eq!(fx.recorded_nonces(), 1);
}

#[tokio::test]
async fn the_nonce_is_recorded_before_execution_and_a_replay_is_rejected_even_after_a_restart() {
    let fx = Fixture::new();
    // 이 조작은 kill 확인에서 거절됩니다(pid가 없습니다). 그래도 nonce는 이미
    // 기록되어 있습니다. "실행하기 전에 적는"다는 뜻입니다.
    let result = fx
        .executor(&[ActionKind::Kill])
        .execute_at(&kill(NONCE_A), at(NOW))
        .await;
    assert_eq!(detail(&result), "pid not running");
    assert_eq!(fx.recorded_nonces(), 1);

    // 같은 nonce가 다시 왔습니다. 시각은 그때그때 맞춰져 있습니다.
    let replay = kill(NONCE_A);
    let result = fx
        .executor(&[ActionKind::Kill])
        .execute_at(&replay, at(NOW))
        .await;
    assert_eq!(result, ActionResult::rejected("nonce reused"));
    assert_eq!(
        fx.recorded_nonces(),
        1,
        "the same nonce is not recorded twice"
    );

    // 에이전트가 다시 시작했습니다(새 실행기). 파일에서 되읽은 기록도 압니다.
    let restarted = fx.executor(&[ActionKind::Kill]);
    let replay = kill(NONCE_A);
    let result = restarted.execute_at(&replay, at(NOW)).await;
    assert_eq!(result, ActionResult::rejected("nonce reused"));
    // 다른 nonce는 새 조작입니다.
    let result = restarted.execute_at(&kill(NONCE_B), at(NOW)).await;
    assert_eq!(detail(&result), "pid not running");
    assert_eq!(fx.recorded_nonces(), 2);
}

#[tokio::test]
async fn a_session_id_that_is_not_a_uuid_is_never_passed_on() {
    let fx = Fixture::new();
    let executor = fx.executor(&[ActionKind::Kill, ActionKind::Resume]);
    let mut nonce = 0_u32;
    for bad in [
        "s-1",
        "",
        "../../etc/passwd",
        "caafa479-2eb5-46ea-a355-7cb7625fe2eg",
        "$(rm -rf /); echo hi",
        "caafa479-2eb5-46ea-a355-7cb7625fe2e2 extra",
    ] {
        for kind in [ActionKind::Kill, ActionKind::Resume] {
            // 세션 id 확인은 nonce 기록 **뒤**입니다(명세 §7의 순서). 그래서 조작마다
            // 다른 nonce를 씁니다. 같은 nonce면 앞선 확인에서 "nonce reused"입니다.
            let mut action = kill(&format!("{nonce:032x}"));
            nonce += 1;
            action.session_id = bad.to_owned();
            action.kind = kind;
            let result = executor.execute_at(&action, at(NOW)).await;
            assert_eq!(
                result,
                ActionResult::rejected("bad session id"),
                "{kind} {bad:?}"
            );
        }
    }
    // 조작마다 nonce가 기록되었습니다(여섯 id × 두 종류 = 열두 개).
    assert_eq!(
        fx.recorded_nonces(),
        12,
        "the nonce check comes first and records it"
    );
}

#[tokio::test]
async fn an_unreadable_nonce_file_stops_every_action() {
    // nonce를 모른 채 실행하면 재생을 막을 수 없습니다. 파일을 고칠 때까지 거절합니다.
    let fx = Fixture::new();
    std::fs::write(fx.nonces_path(), "not json").expect("a corrupt file");
    let result = fx
        .executor(&[ActionKind::Kill])
        .execute_at(&kill(NONCE_A), at(NOW))
        .await;
    assert_eq!(result, ActionResult::rejected("cannot record the nonce"));
    // 고치면(지우면) 다시 받습니다.
    std::fs::remove_file(fx.nonces_path()).expect("fixed");
    let result = fx
        .executor(&[ActionKind::Kill])
        .execute_at(&kill(NONCE_A), at(NOW))
        .await;
    assert_eq!(detail(&result), "pid not running");
}

#[tokio::test]
async fn the_common_checks_run_in_the_spec_order() {
    let fx = Fixture::new();
    // 허락하지 않은 종류 + 만료: 종류가 먼저입니다.
    let mut action = kill(NONCE_A);
    action.kind = ActionKind::Resume;
    let result = fx
        .executor(&[ActionKind::Kill])
        .execute_at(&action, at(NOW + 1_000))
        .await;
    assert_eq!(detail(&result), "not allowed on this device");
    // 만료 + 미래 시각 + 나쁜 세션 id: 만료가 먼저입니다.
    let mut action = kill(NONCE_A);
    action.issued_at = at(NOW + 5_000);
    action.expires_at = at(NOW + 5_060);
    action.session_id = "nope".to_owned();
    let result = fx
        .executor(&[ActionKind::Kill])
        .execute_at(&action, at(NOW))
        .await;
    assert_eq!(detail(&result), "issued_at is in the future");
    let mut action = kill(NONCE_A);
    action.session_id = "nope".to_owned();
    let result = fx
        .executor(&[ActionKind::Kill])
        .execute_at(&action, at(NOW + 5_000))
        .await;
    assert_eq!(detail(&result), "expired");
    assert_eq!(fx.recorded_nonces(), 0);
    // 재사용된 nonce + 나쁜 세션 id: nonce가 먼저입니다.
    let mut first = kill(NONCE_B);
    first.session_id = "nope".to_owned();
    let result = fx
        .executor(&[ActionKind::Kill])
        .execute_at(&first, at(NOW))
        .await;
    assert_eq!(detail(&result), "bad session id");
    let result = fx
        .executor(&[ActionKind::Kill])
        .execute_at(&first, at(NOW))
        .await;
    assert_eq!(detail(&result), "nonce reused");
}

// ---- 시작할 때의 준비(§6) ----

/// 가짜 tmux(`-V`에 `version`이라고 답합니다)를 둔 `dir/name` 디렉터리의 `PATH`입니다.
/// `version`이 없으면 tmux 없는 디렉터리입니다.
fn fake_bin(dir: &Path, name: &str, version: Option<&str>) -> OsString {
    let bin = dir.join(name);
    std::fs::create_dir_all(&bin).expect("bin dir");
    if let Some(version) = version {
        let path = bin.join("tmux");
        std::fs::write(&path, format!("#!/bin/sh\necho 'tmux {version}'\n")).expect("fake tmux");
        executable(&path);
    }
    bin.into_os_string()
}

#[cfg(unix)]
fn executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
}

#[cfg(not(unix))]
fn executable(_path: &Path) {}

/// 에이전트 설정입니다. `keys`는 `[agent]` 표의 나머지 키들입니다(`remote_actions`·
/// `claude_path`). 시험이 정합니다.
fn agent_options(src: &str, home: &Path, path_env: Option<OsString>) -> AgentOptions {
    let state = home.join("state");
    let config = ccwatch_core::config::Config::from_toml(
        &format!("[agent]\nhub_url = 'http://127.0.0.1:9'\n{src}"),
        "mac-b",
        home,
    )
    .expect("a valid config");
    AgentOptions {
        path_env,
        ..AgentOptions::from_config(&state, config, home.join("sessions"))
    }
}

fn kinds(capabilities: &Capabilities) -> Vec<&str> {
    capabilities
        .remote_actions
        .iter()
        .map(String::as_str)
        .collect()
}

#[test]
fn nothing_is_allowed_by_default_so_nothing_is_polled() {
    let home = tempfile::tempdir().expect("temp dir");
    let options = agent_options(
        "",
        home.path(),
        Some(fake_bin(home.path(), "bin", Some("3.8"))),
    );
    let remote = resolve(
        &options,
        Registry::disabled(),
        Arc::new(Mutex::new(RecentEnvelopes::operational())),
    )
    .expect("resolved");
    assert_eq!(kinds(&remote.capabilities), Vec::<&str>::new());
    assert!(
        remote.executor.is_none(),
        "an empty remote_actions means no polling at all"
    );
    // tmux이 있어도 능력은 사실 그대로 알립니다. 허브는 `tmux`만 보고 resume을
    // 만들지 않습니다. 목록이 비어 있으면 어느 조작도 요청할 수 없습니다.
    assert!(remote.capabilities.tmux);
}

#[test]
fn kill_needs_nothing_but_being_listed() {
    let home = tempfile::tempdir().expect("temp dir");
    // tmux도 claude도 없는 기기입니다.
    let options = agent_options(
        "remote_actions = ['kill', 'resume']\n",
        home.path(),
        Some(fake_bin(home.path(), "bin", None)),
    );
    let config = options.config.agent.clone();
    assert_eq!(
        kinds(
            &resolve(
                &options,
                Registry::disabled(),
                Arc::new(Mutex::new(RecentEnvelopes::operational()))
            )
            .expect("resolved")
            .capabilities
        ),
        ["kill"],
        "resume is dropped without tmux"
    );
    assert_eq!(
        config.remote_actions,
        [ActionKind::Kill, ActionKind::Resume]
    );
    assert!(!options.path_env.as_ref().expect("set").is_empty());
}

#[test]
fn resume_needs_a_usable_tmux_and_a_claude_executable() {
    let home = tempfile::tempdir().expect("temp dir");
    let recent = || Arc::new(Mutex::new(RecentEnvelopes::operational()));

    // 둘 다 있습니다: tmux 3.8은 `PATH`, claude는 홈의 기본 경로에 있습니다.
    let path_env = fake_bin(home.path(), "tmux-new", Some("3.8"));
    std::fs::create_dir_all(home.path().join(".local/bin")).expect("bin");
    let claude = home.path().join(".local/bin/claude");
    std::fs::write(&claude, "#!/bin/sh\n").expect("claude");
    executable(&claude);
    let options = agent_options(
        "remote_actions = ['kill', 'resume']\n",
        home.path(),
        Some(path_env.clone()),
    );
    let remote = resolve(&options, Registry::disabled(), recent()).expect("resolved");
    assert_eq!(kinds(&remote.capabilities), ["kill", "resume"]);
    assert!(remote.capabilities.tmux);
    let executor = remote.executor.expect("an executor");
    assert_eq!(executor.tmux_socket, TMUX_SOCKET);
    assert_eq!(
        executor.nonces_path,
        home.path().join("state").join("nonces.json")
    );

    // tmux이 3.2라면 resume은 빠지고 `tmux`도 거짓입니다. kill은 남습니다.
    let options = agent_options(
        "remote_actions = ['kill', 'resume']\n",
        home.path(),
        Some(fake_bin(home.path(), "tmux-old", Some("3.2a"))),
    );
    let remote = resolve(&options, Registry::disabled(), recent()).expect("resolved");
    assert_eq!(kinds(&remote.capabilities), ["kill"]);
    assert!(!remote.capabilities.tmux);

    // tmux의 버전을 읽을 수 없으면(`master`) 없는 것과 같습니다.
    let options = agent_options(
        "remote_actions = ['resume']\n",
        home.path(),
        Some(fake_bin(home.path(), "tmux-dev", Some("master"))),
    );
    let remote = resolve(&options, Registry::disabled(), recent()).expect("resolved");
    assert!(remote.capabilities.remote_actions.is_empty());
    assert!(
        remote.executor.is_some(),
        "resume is configured, so the executor still exists to refuse it"
    );

    // tmux은 있는데 claude가 없으면 resume만 빠집니다. tmux 능력은 그대로입니다.
    std::fs::remove_file(&claude).expect("no claude");
    let options = agent_options(
        "remote_actions = ['kill', 'resume']\n",
        home.path(),
        Some(path_env),
    );
    let remote = resolve(&options, Registry::disabled(), recent()).expect("resolved");
    assert_eq!(kinds(&remote.capabilities), ["kill"]);
    assert!(
        remote.capabilities.tmux,
        "tmux usable (>= 3.3) is reported independently"
    );
}

#[test]
fn a_configured_claude_path_that_cannot_run_stops_the_agent() {
    let home = tempfile::tempdir().expect("temp dir");
    let options = agent_options(
        &format!(
            "remote_actions = ['kill']\nclaude_path = '{}'\n",
            home.path().join("missing").display()
        ),
        home.path(),
        None,
    );
    let err = resolve(
        &options,
        Registry::disabled(),
        Arc::new(Mutex::new(RecentEnvelopes::operational())),
    )
    .expect_err("must refuse to start");
    assert!(matches!(err, AgentError::ClaudePath { .. }), "{err:?}");
    assert!(err.to_string().contains("claude_path"), "{err}");
}

#[cfg(unix)]
#[test]
fn a_configured_claude_path_beats_the_one_on_path() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().expect("temp dir");
    let tmux_bin = fake_bin(home.path(), "tmux-bin", Some("3.3a"));
    std::fs::create_dir_all(home.path().join("path-bin")).expect("dir");
    let on_path = home.path().join("path-bin/claude");
    std::fs::write(&on_path, "#!/bin/sh\n").expect("claude on PATH");
    std::fs::set_permissions(&on_path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    // `PATH`에는 tmux의 디렉터리와 claude의 디렉터리가 둘 다 있습니다.
    let tmux_dir = PathBuf::from(tmux_bin);
    let claude_dir = home.path().join("path-bin");
    let path_env = std::env::join_paths([tmux_dir.as_path(), claude_dir.as_path()]).expect("join");
    let chosen = home.path().join("chosen/claude");
    std::fs::create_dir_all(chosen.parent().expect("parent")).expect("dir");
    std::fs::write(&chosen, "#!/bin/sh\n").expect("the chosen claude");
    std::fs::set_permissions(&chosen, std::fs::Permissions::from_mode(0o755)).expect("chmod");

    let src = "remote_actions = ['resume']\nclaude_path = '~/chosen/claude'\n".to_string();
    let options = agent_options(&src, home.path(), Some(path_env.clone()));
    let remote = resolve(
        &options,
        Registry::disabled(),
        Arc::new(Mutex::new(RecentEnvelopes::operational())),
    )
    .expect("resolved");
    let executor = remote.executor.expect("an executor");
    assert_eq!(executor.claude.as_deref(), Some(chosen.as_path()));
    assert_eq!(kinds(&remote.capabilities), ["resume"]);

    // 적지 않으면 `PATH`의 claude를 씁니다.
    let options = agent_options("remote_actions = ['resume']\n", home.path(), Some(path_env));
    let remote = resolve(
        &options,
        Registry::disabled(),
        Arc::new(Mutex::new(RecentEnvelopes::operational())),
    )
    .expect("resolved");
    assert_eq!(
        remote.executor.expect("an executor").claude.as_deref(),
        Some(on_path.as_path())
    );
}
