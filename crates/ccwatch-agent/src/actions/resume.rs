//! 원격 resume (설계 §8.3, docs/tasks/m3.md §7.2).
//!
//! 죽었거나 끝난 세션을 **전용 tmux 소켓**(`-L ccwatch`)의 새 세션에서 다시 엽니다.
//! 사용자가 평소 쓰는 tmux과 완전히 분리되어 있습니다.
//!
//! ```text
//! tmux -L <소켓> new-session -d -s ccw-<8자 16진수> -c <cwd> \
//!      -e PATH=<claude가 있는 디렉터리>:<에이전트의 PATH> \
//!      -- <claude 경로> --resume <세션 id> --permission-mode default
//! ```
//!
//! # tmux 안전 규칙(설계 §8.3)
//!
//! - 소켓 이름은 상수이고, 시험만 생성자 인자로 바꿉니다(설정으로는 못 바꿉니다).
//! - 세션 이름은 에이전트가 만들고 `^ccw-[0-9a-f]{8}$`인지 검사한 뒤에만 씁니다.
//! - `send-keys`를 쓰지 않습니다. 기본 소켓은 건드리지 않습니다. tmux 서버를
//!   끝내지도 않습니다(자기가 만든 세션만 만들고, 지우지도 않습니다).
//! - 권한 모드는 항상 `default`입니다. 원래 세션의 bypass·자동 승인 모드를 이어받지
//!   않습니다.
//! - 명령은 인자 벡터로 넘깁니다. 셸을 거치지 않고 글자를 이어 붙이지도 않습니다.

use std::ffi::OsStr;
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::Command;
use std::process::Stdio;
use std::time::Duration;

use ccwatch_core::wire::ActionResult;
use ccwatch_core::wire::AgentAction;
use ccwatch_core::wire::is_tmux_session_name;

use super::ActionExecutor;
use super::Rejection;
use super::tmux::TmuxInstall;
use super::tmux::new_session_name;

/// `new-session`이 성공한 뒤 세션이 아직 살아 있는지 확인하기까지 기다리는 시간입니다.
///
/// `claude`가 바로 끝나면 tmux 세션도 함께 사라집니다. 바로 물으면 아직 살아 있는
/// 것처럼 보일 수 있어 잠시 기다립니다.
pub const SETTLE: Duration = Duration::from_secs(3);

/// tmux의 stderr 앞에서 결과 설명에 넣는 글자 수입니다.
pub const STDERR_CHARS: usize = 200;

/// 이어 갈 때 고정하는 권한 모드입니다.
const PERMISSION_MODE: &str = "default";

/// 조작 하나를 실행합니다. 준비물이나 확인이 못 미치면 거절입니다.
pub(crate) async fn run(executor: &ActionExecutor, action: &AgentAction) -> ActionResult {
    let (tmux, claude) = match (executor.tmux.as_ref(), executor.claude.as_ref()) {
        (Some(tmux), Some(claude)) => (tmux, claude),
        (None, _) => return ActionResult::rejected(Rejection::TmuxMissing.detail()),
        (Some(_), None) => return ActionResult::rejected(Rejection::ClaudeNotFound.detail()),
    };
    if !transcript_exists(executor.claude_config_dir.as_deref(), &action.session_id) {
        return ActionResult::rejected(Rejection::TranscriptMissing.detail());
    }
    // 프로세스를 못 읽으면 "돌지 않고 있다"를 확인할 수 없습니다. 거절 이유도 아닙니다.
    match executor.session_is_running(&action.session_id) {
        Ok(true) => return ActionResult::rejected(Rejection::SessionRunning.detail()),
        Ok(false) => {}
        Err(err) => return ActionResult::failed(format!("cannot list processes: {err}")),
    }
    if !is_usable_cwd(&action.cwd) {
        return ActionResult::rejected(Rejection::CwdMissing.detail());
    }
    launch(executor, action, tmux, claude).await
}

/// 세션의 transcript(`<claude_dir>/projects/*/<session_id>.jsonl`)이 있는지 알려 줍니다.
///
/// `claude_config_dir`은 `~/.claude` 또는 `CLAUDE_CONFIG_DIR`입니다. 모르면(`None`)
/// 없는 것으로 봅니다. 호출자가 세션 id의 모양을 이미 검사했으므로(`is_uuid_form`)
/// 경로 구분자는 들어 있을 수 없습니다.
pub(crate) fn transcript_exists(claude_config_dir: Option<&Path>, session_id: &str) -> bool {
    let Some(root) = claude_config_dir else {
        return false;
    };
    let Ok(entries) = std::fs::read_dir(root.join("projects")) else {
        return false;
    };
    entries
        .filter_map(Result::ok)
        .any(|entry| entry.path().join(format!("{session_id}.jsonl")).is_file())
}

/// `cwd`가 지금 존재하는 디렉터리의 절대 경로인지 알려 줍니다.
pub(crate) fn is_usable_cwd(cwd: &str) -> bool {
    let path = Path::new(cwd);
    path.is_absolute() && path.is_dir()
}

/// tmux 세션을 만들고 3초 뒤에 살아 있는지 확인합니다.
async fn launch(
    executor: &ActionExecutor,
    action: &AgentAction,
    tmux: &TmuxInstall,
    claude: &Path,
) -> ActionResult {
    let name = match new_session_name() {
        Ok(name) => name,
        Err(err) => return ActionResult::failed(format!("cannot make a tmux session name: {err}")),
    };
    // 이름은 에이전트가 만들지만 쓰기 전에 검사합니다(§8.3). 어긋나면 실패입니다.
    if !is_tmux_session_name(&name) {
        return ActionResult::failed("the generated tmux session name is malformed");
    }

    let mut command = Command::new(&tmux.path);
    command
        .arg("-L")
        .arg(&executor.tmux_socket)
        .arg("new-session")
        .arg("-d")
        .arg("-s")
        .arg(&name)
        .arg("-c")
        .arg(&action.cwd)
        .arg("-e")
        .arg(child_path(claude, &executor.path_env))
        .arg("--")
        .arg(claude)
        .arg("--resume")
        .arg(&action.session_id)
        .arg("--permission-mode")
        .arg(PERMISSION_MODE);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let output = match tokio::task::spawn_blocking(move || command.output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(err)) => return ActionResult::failed(format!("cannot run tmux: {err}")),
        Err(_) => return ActionResult::failed("cannot run tmux: the task was stopped"),
    };
    if !output.status.success() {
        return ActionResult::failed(stderr_head(&output.stderr, output.status.code()));
    }

    tokio::time::sleep(executor.timing.resume_settle).await;
    match has_session(&tmux.path, &executor.tmux_socket, &name).await {
        Ok(true) => {
            let mut result = ActionResult::succeeded(format!(
                "tmux -L {} attach -t {name}",
                executor.tmux_socket
            ));
            result.tmux_session = Some(name);
            result
        }
        Ok(false) => ActionResult::failed("claude exited right away"),
        Err(err) => ActionResult::failed(format!(
            "cannot ask tmux whether the session is alive: {err}"
        )),
    }
}

/// tmux 세션 안의 `PATH`입니다: `<claude가 있는 디렉터리>:<에이전트의 PATH>`.
///
/// 이어 간 `claude`가 안에서 다시 `claude`를 부를 수 있어야 합니다. 에이전트의 `PATH`가
/// 비어 있으면 claude가 있는 디렉터리 하나입니다.
pub(crate) fn child_path(claude: &Path, agent_path: &OsStr) -> OsString {
    let mut value = OsString::from("PATH=");
    if let Some(dir) = claude.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        value.push(dir.as_os_str());
    }
    if !agent_path.is_empty() {
        if value != OsStr::new("PATH=") {
            value.push(":");
        }
        value.push(agent_path);
    }
    value
}

/// tmux가 남긴 stderr의 앞부분입니다. 비어 있으면 끝난 코드로 말합니다.
pub(crate) fn stderr_head(stderr: &[u8], code: Option<i32>) -> String {
    let text: String = String::from_utf8_lossy(stderr)
        .trim()
        .chars()
        .take(STDERR_CHARS)
        .collect();
    if text.is_empty() {
        let code = code.map_or("a signal".to_owned(), |code| format!("status {code}"));
        return format!("tmux new-session exited with {code}");
    }
    text
}

/// `tmux -L <소켓> has-session -t <이름>`입니다. 살아 있으면 `Ok(true)`입니다.
async fn has_session(tmux: &Path, socket: &str, name: &str) -> io::Result<bool> {
    let mut command = Command::new(tmux);
    command
        .arg("-L")
        .arg(socket)
        .arg("has-session")
        .arg("-t")
        .arg(name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    tokio::task::spawn_blocking(move || command.status())
        .await
        .map_err(|_| io::Error::other("the task was stopped"))?
        .map(|status| status.success())
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use super::*;
    use ccwatch_core::envelope::Timestamp;
    use ccwatch_core::wire::ActionKind;
    use ccwatch_core::wire::ActionOutcome;
    use ccwatch_core::wire::TMUX_SOCKET;
    use ccwatch_core::wire::is_tmux_session_name;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::Mutex;

    use crate::actions::ActionExecutor;
    use crate::actions::ActionTiming;
    use crate::actions::ExecutorOptions;
    use crate::actions::Identity;
    use crate::actions::KillTiming;
    use crate::actions::RecentEnvelopes;
    use crate::actions::TmuxInstall;
    use crate::actions::TmuxVersion;
    use crate::actions::nonces;
    use crate::registry::Registry;

    const SESSION: &str = "caafa479-2eb5-46ea-a355-7cb7625fe2e2";
    /// 시험용 소켓 이름입니다. 운영 소켓(`ccwatch`)과 겹치지 않습니다.
    const SOCKET: &str = "ccwatch-test";

    /// 호출할 때마다 다른 nonce를 가진 resume 조작입니다. 공통 확인이 실행 전에
    /// nonce를 기록하므로, 같은 조작을 두 번 실행하면 두 번째는 "nonce reused"입니다.
    fn action(cwd: &Path) -> AgentAction {
        static NONCES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
        let nonce = NONCES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        AgentAction {
            action_id: "0f0f0f0f-1111-4222-8333-444444444444".to_owned(),
            kind: ActionKind::Resume,
            session_id: SESSION.to_owned(),
            pid: None,
            proc_start: None,
            cwd: cwd.to_string_lossy().into_owned(),
            nonce: format!("{nonce:032x}"),
            issued_at: Timestamp::now(),
            expires_at: Timestamp::from_unix_secs(Timestamp::now().unix_timestamp() + 60)
                .expect("valid"),
        }
    }

    /// 가짜 tmux 실행 파일입니다. 받은 인자를 `calls`에 한 줄로 적고, `has-session`이면
    /// `has_exit`로, `new-session`이면 stderr에 `stderr`를 쓰고 `new_exit`로 끝납니다.
    fn fake_tmux(dir: &Path, new_exit: i32, stderr: &str, has_exit: i32) -> TmuxInstall {
        let path = dir.join("tmux");
        let calls = dir.join("tmux-calls");
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' \"$*\" >> '{}'\n\
                 if [ \"$3\" = has-session ]; then exit {has_exit}; fi\n\
                 printf '%s' '{}' >&2\n\
                 exit {new_exit}\n",
                calls.display(),
                stderr.replace('\'', "'\\''"),
            ),
        )
        .expect("fake tmux");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        TmuxInstall {
            path,
            version: TmuxVersion { major: 3, minor: 8 },
        }
    }

    struct Fixture {
        dir: tempfile::TempDir,
        tmux: Option<TmuxInstall>,
        claude: Option<PathBuf>,
        claude_dir: Option<PathBuf>,
        cwd: PathBuf,
    }

    impl Fixture {
        /// transcript·작업 디렉터리·가짜 claude가 갖춰진 자리입니다. tmux은 시험이
        /// 정합니다.
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("temp dir");
            let claude_dir = dir.path().join("claude");
            std::fs::create_dir_all(claude_dir.join("projects/-Users-me-working-app"))
                .expect("project dir");
            std::fs::write(
                claude_dir
                    .join("projects/-Users-me-working-app")
                    .join(format!("{SESSION}.jsonl")),
                "{}\n",
            )
            .expect("transcript");
            let cwd = dir.path().join("work");
            std::fs::create_dir_all(&cwd).expect("cwd");
            let claude = dir.path().join("bin/claude");
            std::fs::create_dir_all(dir.path().join("bin")).expect("bin");
            std::fs::write(&claude, "#!/bin/sh\nexec sleep 300\n").expect("fake claude");
            std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755))
                .expect("chmod");
            Self {
                dir,
                tmux: None,
                claude: Some(claude),
                claude_dir: Some(claude_dir),
                cwd,
            }
        }

        /// 기다림 없이 돌아가는 실행기입니다.
        fn executor(&self) -> ActionExecutor {
            ActionExecutor::new(ExecutorOptions {
                remote_actions: vec![ActionKind::Kill, ActionKind::Resume],
                claude: self.claude.clone(),
                tmux: self.tmux.clone(),
                tmux_socket: SOCKET.to_owned(),
                registry: Registry::open(self.dir.path().join("sessions")),
                recent: Arc::new(Mutex::new(RecentEnvelopes::new(8))),
                nonces_path: self.dir.path().join("nonces.json"),
                claude_config_dir: self.claude_dir.clone(),
                path_env: std::env::join_paths(["/opt/homebrew/bin", "/usr/bin"]).expect("join"),
                identity: Identity::current(),
                timing: ActionTiming {
                    kill: KillTiming {
                        poll: Duration::from_millis(1),
                        term_polls: 1,
                        kill_polls: 1,
                    },
                    resume_settle: Duration::ZERO,
                },
            })
        }

        /// 가짜 tmux가 받은 명령들입니다.
        fn tmux_calls(&self) -> Vec<String> {
            std::fs::read_to_string(self.dir.path().join("tmux-calls"))
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }
    }

    fn detail(result: &ActionResult) -> &str {
        result.detail.as_deref().unwrap_or_default()
    }

    #[tokio::test]
    async fn resume_opens_the_session_on_the_dedicated_socket_in_default_mode() {
        let mut fx = Fixture::new();
        fx.tmux = Some(fake_tmux(fx.dir.path(), 0, "", 0));
        let result = fx
            .executor()
            .execute_at(&action(&fx.cwd), Timestamp::now())
            .await;
        assert_eq!(result.status, ActionOutcome::Succeeded, "{result:?}");
        let name = result.tmux_session.clone().expect("a tmux session name");
        assert!(is_tmux_session_name(&name), "{name}");
        assert_eq!(
            detail(&result),
            format!("tmux -L {SOCKET} attach -t {name}")
        );

        // 받은 명령은 둘입니다. 인자는 셸을 거치지 않은 벡터 그대로입니다.
        let calls = fx.tmux_calls();
        assert_eq!(calls.len(), 2, "{calls:?}");
        let words: Vec<&str> = calls[0].split_whitespace().collect();
        // `-L <소켓> new-session -d -s <이름> -c <cwd> -e PATH=<...> -- <claude> --resume <id> --permission-mode default`
        assert_eq!(words.len(), 16, "{words:?}");
        let at = |word: &str| words.iter().position(|w| *w == word).expect(word);
        assert_eq!(&words[0..4], &["-L", SOCKET, "new-session", "-d"][..]);
        assert_eq!(words[at("-s") + 1], name);
        assert_eq!(words[at("-c") + 1], fx.cwd.to_str().expect("utf-8 cwd"));
        let path_value = words[at("-e") + 1];
        assert!(path_value.starts_with("PATH="), "{path_value}");
        assert!(
            path_value.contains(fx.dir.path().join("bin").to_str().expect("utf-8")),
            "the directory of claude comes first: {path_value}"
        );
        assert!(
            path_value.ends_with("/opt/homebrew/bin:/usr/bin"),
            "{path_value}"
        );
        assert_eq!(
            words[at("--") + 1],
            fx.claude.as_ref().expect("claude").to_str().expect("utf-8")
        );
        assert_eq!(
            &words[at("--resume")..],
            &["--resume", SESSION, "--permission-mode", "default"][..]
        );
        // 3초 뒤가 아니라 바로 물어 본 것은 시험 시간들 때문입니다. 두 번째 명령은
        // `has-session -t <이름>`입니다.
        let check: Vec<&str> = calls[1].split_whitespace().collect();
        assert_eq!(check, ["-L", SOCKET, "has-session", "-t", name.as_str()]);
        // nonce는 실행 전에 기록되었습니다.
        assert!(
            nonces::load(&fx.dir.path().join("nonces.json"))
                .expect("load")
                .len()
                == 1
        );
        // 운영 소켓 이름은 상수 `ccwatch`입니다.
        assert_eq!(TMUX_SOCKET, "ccwatch");
        assert_eq!(super::SETTLE, Duration::from_secs(3));
    }

    #[tokio::test]
    async fn a_failing_new_session_reports_tmux_stderr() {
        let mut fx = Fixture::new();
        fx.tmux = Some(fake_tmux(fx.dir.path(), 1, "no space left on device", 0));
        let result = fx
            .executor()
            .execute_at(&action(&fx.cwd), Timestamp::now())
            .await;
        assert_eq!(result.status, ActionOutcome::Failed);
        assert_eq!(detail(&result), "no space left on device");
        assert_eq!(result.tmux_session, None);
        assert_eq!(fx.tmux_calls().len(), 1, "nothing is asked after a failure");
    }

    #[tokio::test]
    async fn a_dead_session_right_away_is_a_failure() {
        let mut fx = Fixture::new();
        // `new-session`은 성공하지만 3초 뒤 세션이 없습니다(claude가 바로 끝났습니다).
        fx.tmux = Some(fake_tmux(fx.dir.path(), 0, "", 1));
        let result = fx
            .executor()
            .execute_at(&action(&fx.cwd), Timestamp::now())
            .await;
        assert_eq!(result.status, ActionOutcome::Failed);
        assert_eq!(detail(&result), "claude exited right away");
        assert_eq!(result.tmux_session, None);
        assert_eq!(fx.tmux_calls().len(), 2);
    }

    #[tokio::test]
    async fn every_resume_precondition_is_checked_before_tmux_runs() {
        // tmux이 없습니다.
        let mut fx = Fixture::new();
        fx.tmux = None;
        let result = fx
            .executor()
            .execute_at(&action(&fx.cwd), Timestamp::now())
            .await;
        assert_eq!(result.status, ActionOutcome::Rejected);
        assert_eq!(detail(&result), "tmux missing");

        // claude를 못 찾았습니다.
        let mut fx = Fixture::new();
        fx.tmux = Some(fake_tmux(fx.dir.path(), 0, "", 0));
        fx.claude = None;
        let result = fx
            .executor()
            .execute_at(&action(&fx.cwd), Timestamp::now())
            .await;
        assert_eq!(detail(&result), "claude not found");

        // transcript가 없습니다.
        let mut fx = Fixture::new();
        fx.tmux = Some(fake_tmux(fx.dir.path(), 0, "", 0));
        fx.claude_dir = Some(fx.dir.path().join("elsewhere"));
        let result = fx
            .executor()
            .execute_at(&action(&fx.cwd), Timestamp::now())
            .await;
        assert_eq!(detail(&result), "no transcript");
        // 설정 디렉터리를 모르면 transcript도 모릅니다.
        fx.claude_dir = None;
        let result = fx
            .executor()
            .execute_at(&action(&fx.cwd), Timestamp::now())
            .await;
        assert_eq!(detail(&result), "no transcript");

        // 작업 디렉터리가 없습니다.
        let mut fx = Fixture::new();
        fx.tmux = Some(fake_tmux(fx.dir.path(), 0, "", 0));
        let result = fx
            .executor()
            .execute_at(&action(&fx.dir.path().join("gone")), Timestamp::now())
            .await;
        assert_eq!(detail(&result), "cwd missing");
        // 상대 경로도 안 됩니다.
        let mut relative = action(&fx.cwd);
        relative.cwd = "work".to_owned();
        let result = fx.executor().execute_at(&relative, Timestamp::now()).await;
        assert_eq!(detail(&result), "cwd missing");
        // 세션을 실행하는 tmux 명령은 한 번도 나가지 않았습니다.
        assert!(fx.tmux_calls().is_empty(), "{:?}", fx.tmux_calls());
    }

    #[tokio::test]
    async fn a_missing_tmux_binary_is_a_failure_not_a_rejection() {
        let mut fx = Fixture::new();
        fx.tmux = Some(TmuxInstall {
            path: fx.dir.path().join("nowhere/tmux"),
            version: TmuxVersion { major: 3, minor: 8 },
        });
        let result = fx
            .executor()
            .execute_at(&action(&fx.cwd), Timestamp::now())
            .await;
        assert_eq!(result.status, ActionOutcome::Failed);
        assert!(
            detail(&result).starts_with("cannot run tmux:"),
            "{}",
            detail(&result)
        );
    }

    #[tokio::test]
    async fn a_session_that_another_process_still_runs_is_not_resumed() {
        let mut fx = Fixture::new();
        fx.tmux = Some(fake_tmux(fx.dir.path(), 0, "", 0));
        let executor = fx.executor();
        // 최근 봉투 표에 이 세션을 보낸 프로세스가 있습니다. 그 프로세스는 이 시험
        // 프로세스 자신이라 살아 있습니다(시작 시각은 이 프로세스의 것입니다).
        let me = i32::try_from(std::process::id()).expect("pid fits");
        let started = ccwatch_proc::proc_info(me)
            .expect("readable")
            .start_unix_secs;
        executor.recent.lock().expect("lock").record(
            u32::try_from(me).expect("pid fits"),
            Timestamp::from_unix_secs(i64::try_from(started).expect("secs fit")),
            SESSION,
        );
        let result = executor
            .execute_at(&action(&fx.cwd), Timestamp::now())
            .await;
        assert_eq!(result.status, ActionOutcome::Rejected);
        assert_eq!(detail(&result), "session is running");
        assert!(fx.tmux_calls().is_empty(), "tmux is never asked");

        // 그 프로세스가 없어졌다면(시작 시각이 다른 pid) 세션은 돌지 않습니다.
        let mut fx = Fixture::new();
        fx.tmux = Some(fake_tmux(fx.dir.path(), 0, "", 0));
        let executor = fx.executor();
        let gone_pid = u32::try_from(me).expect("pid fits");
        executor.recent.lock().expect("lock").record(
            gone_pid,
            Some(Timestamp::UNIX_EPOCH),
            SESSION,
        );
        let result = executor
            .execute_at(&action(&fx.cwd), Timestamp::now())
            .await;
        assert_eq!(
            result.status,
            ActionOutcome::Succeeded,
            "{}",
            detail(&result)
        );
    }

    #[test]
    fn the_child_path_is_the_claude_directory_then_the_agent_path() {
        let dir = Path::new("/Users/alice/.local/bin");
        let joined = child_path(
            &dir.join("claude"),
            OsStr::new("/opt/homebrew/bin:/usr/bin"),
        );
        assert_eq!(
            joined,
            OsString::from("PATH=/Users/alice/.local/bin:/opt/homebrew/bin:/usr/bin")
        );
        // 에이전트의 `PATH`가 비어 있어도 `PATH=`는 둡니다.
        assert_eq!(
            child_path(&dir.join("claude"), OsStr::new("")),
            OsString::from("PATH=/Users/alice/.local/bin")
        );
        // claude가 현재 디렉터리에 있으면(부모가 비어 있으면) 앞에 붙이지 않습니다.
        assert_eq!(
            child_path(Path::new("claude"), OsStr::new("/usr/bin")),
            OsString::from("PATH=/usr/bin")
        );
    }

    #[test]
    fn tmux_stderr_is_cut_to_two_hundred_characters() {
        let long = "e".repeat(STDERR_CHARS + 50);
        assert_eq!(
            stderr_head(long.as_bytes(), Some(1)).chars().count(),
            STDERR_CHARS
        );
        assert_eq!(
            stderr_head(b"  \nsession created badly\n", Some(2)),
            "session created badly"
        );
        assert_eq!(
            stderr_head(b"", Some(1)),
            "tmux new-session exited with status 1"
        );
        assert_eq!(
            stderr_head(b"\xff", Some(3)),
            "\u{fffd}",
            "lossy, never a panic"
        );
        assert_eq!(
            stderr_head(b"", None),
            "tmux new-session exited with a signal"
        );
    }

    #[test]
    fn a_transcript_is_looked_up_under_every_project_directory() {
        let dir = tempfile::tempdir().expect("temp dir");
        let config = dir.path().join(".claude");
        assert!(!transcript_exists(Some(&config), SESSION));
        assert!(
            !transcript_exists(None, SESSION),
            "no config dir means no transcript"
        );
        std::fs::create_dir_all(config.join("projects")).expect("projects");
        assert!(!transcript_exists(Some(&config), SESSION));
        let project = config.join("projects/-Users-me-working-app");
        std::fs::create_dir_all(&project).expect("project");
        // 이름이 같은 디렉터리는 transcript가 아닙니다.
        std::fs::create_dir_all(project.join(format!("{SESSION}.jsonl"))).expect("a directory");
        assert!(!transcript_exists(Some(&config), SESSION));
        std::fs::remove_dir(project.join(format!("{SESSION}.jsonl"))).expect("remove");
        std::fs::write(project.join(format!("{SESSION}.jsonl")), "{}\n").expect("transcript");
        assert!(transcript_exists(Some(&config), SESSION));
        assert!(!transcript_exists(Some(&config), "another-session"));
        // 세션 id에 경로 구분자가 섞이면(검사를 빠져나온 경우) 다른 프로젝트의
        // transcript를 세션의 것으로 볼 수 없습니다.
        assert!(!transcript_exists(Some(&config), "../../projects"));
    }

    #[test]
    fn only_an_existing_absolute_directory_is_a_usable_cwd() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cwd = dir.path().join("work");
        std::fs::create_dir_all(&cwd).expect("cwd");
        let shown = cwd.to_string_lossy().into_owned();
        assert!(is_usable_cwd(&shown));
        assert!(!is_usable_cwd(&dir.path().join("gone").to_string_lossy()));
        assert!(!is_usable_cwd("work"));
        assert!(!is_usable_cwd(""));
        // 디렉터리가 아니라 파일입니다.
        let file = dir.path().join("file");
        std::fs::write(&file, "x").expect("file");
        assert!(!is_usable_cwd(&file.to_string_lossy()));
    }
}
