//! `ccwatch agent` 하위 명령 통합 테스트. 실제 바이너리를 띄웁니다.
//!
//! - 시작 검사: 토큰 파일 권한, `hub_url`, 설정·환경 변수의 값.
//! - 실제 허브를 상대로 하트비트를 보내고 SIGTERM에 exit 0으로 멈춥니다.
//!
//! state 디렉터리·설정·토큰·세션 레지스트리는 모두 임시 디렉터리입니다. 실제
//! `~/.claude`, `~/.config/ccwatch`, `~/.local/state/ccwatch`는 읽지도 쓰지도
//! 않습니다. 유실 시험은 `e2e_loss.rs`에 있습니다.

mod common;

use std::process::Command;

use common::Sandbox;
use common::assert_silent;
use common::m1::ChildProcess;
use common::m1::HOST;
use common::m1::TOKEN;
use common::m1::hook_payload;
use common::m1::scalar;
use common::m1::start_hub;
use common::m1::stored_seqs;
use common::m1::wait_for;
use common::m1::write_token;
use common::run_hook;
use common::text;

/// 연결이 즉시 거절되는 루프백 주소입니다(discard 포트). 시작 검사만 시험합니다.
const DEAD_HUB: &str = "http://127.0.0.1:9";

/// `[agent]` 설정이 든 기기 설정을 씁니다.
fn write_agent_config(sandbox: &Sandbox, token_path: &std::path::Path) {
    sandbox.write_config(&format!(
        "host = '{HOST}'\n\n[agent]\nhub_url = '{DEAD_HUB}'\ntoken_file = '{}'\n",
        token_path.display()
    ));
}

/// `ccwatch agent [인자]`를 실행합니다. (성공 여부, stderr)를 돌려줍니다.
fn run_agent(sandbox: &Sandbox, env: &[(&str, &str)], args: &[&str]) -> (bool, String) {
    let mut command = sandbox.command();
    command.arg("agent").args(args);
    for (key, value) in env {
        command.env(key, value);
    }
    let output = command.output().expect("run ccwatch agent");
    (output.status.success(), text(&output.stderr))
}

#[cfg(unix)]
fn chmod(path: &std::path::Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
}

#[test]
fn agent_refuses_a_token_file_that_is_not_owner_only() {
    let sandbox = Sandbox::new();
    let token_path = sandbox.root().join("token");
    write_token(&token_path);
    write_agent_config(&sandbox, &token_path);
    #[cfg(unix)]
    chmod(&token_path, 0o644);

    let (ok, stderr) = run_agent(&sandbox, &[], &[]);
    assert!(!ok, "a 0644 token file must stop the agent");
    assert!(stderr.contains("chmod 600"), "{stderr}");
    assert!(
        stderr.contains("0644"),
        "the offending mode is named: {stderr}"
    );
    assert!(!stderr.contains(TOKEN), "the token never reaches the log");
    // 아무것도 시작하지 않았습니다. 커서도 없습니다.
    assert!(!sandbox.state().join("agent-cursor.json").exists());
}

#[cfg(unix)]
#[test]
fn agent_accepts_a_token_file_with_mode_0600() {
    let sandbox = Sandbox::new();
    let token_path = sandbox.root().join("token");
    write_token(&token_path);
    write_agent_config(&sandbox, &token_path);
    chmod(&token_path, 0o600);

    // 시작 검사는 통과합니다. 허브가 없어도 에이전트는 기다리며, SIGTERM에 멈춥니다.
    let mut command = sandbox.command();
    command
        .arg("agent")
        .env("CCWATCH_SESSIONS_DIR", sandbox.root().join("sessions"))
        .env("CCWATCH_AGENT_POLL_MS", "20");
    let child = ChildProcess::spawn(command);
    // 시작 로그가 나온 뒤에 신호를 보냅니다. 시작이 끝나기 전의 SIGTERM은 기본
    // 동작(즉시 종료)으로 처리되어 우아한 종료를 시험할 수 없습니다.
    child.wait_for_log("starting");
    let (exit, stderr) = child.terminate();
    assert!(exit.success(), "stderr: {stderr}");
    assert!(stderr.contains("stopped"), "{stderr}");
}

#[test]
fn agent_refuses_to_start_without_a_hub_url() {
    let sandbox = Sandbox::new();
    sandbox.write_config(&format!("host = '{HOST}'\n"));
    let (ok, stderr) = run_agent(&sandbox, &[], &[]);
    assert!(!ok);
    assert!(stderr.contains("hub_url"), "{stderr}");
}

#[test]
fn agent_rejects_a_malformed_config() {
    let sandbox = Sandbox::new();
    // `[agent]` 표의 모르는 키입니다(오타).
    sandbox.write_config(&format!(
        "host = '{HOST}'\n\n[agent]\nhub_url = '{DEAD_HUB}'\nheartbeat_sec = 5\n"
    ));
    let (ok, stderr) = run_agent(&sandbox, &[], &[]);
    assert!(!ok, "an unknown [agent] key must stop the agent");
    assert!(stderr.contains("heartbeat_sec"), "{stderr}");
}

#[test]
fn agent_rejects_an_unusable_interval_override() {
    let sandbox = Sandbox::new();
    let token_path = sandbox.root().join("token");
    write_token(&token_path);
    write_agent_config(&sandbox, &token_path);
    for (key, value) in [
        ("CCWATCH_AGENT_POLL_MS", "soon"),
        ("CCWATCH_AGENT_POLL_MS", "0"),
        ("CCWATCH_AGENT_BACKOFF_MS", "-5"),
    ] {
        let (ok, stderr) = run_agent(&sandbox, &[(key, value)], &[]);
        assert!(!ok, "{key}={value:?} must be refused");
        assert!(stderr.contains(key), "{stderr}");
    }
}

// ---- `agent --check` (M4 §3) ----

/// `ccwatch agent --check` 명령입니다. 홈·세션 레지스트리·`PATH`가 모두 임시
/// 디렉터리라, 기계에 tmux이나 `claude`가 설치돼 있어도 결과가 같습니다
/// (`remote_actions=[] tmux=false`).
fn check_command(sandbox: &Sandbox) -> Command {
    let mut command = sandbox.command();
    command
        .arg("agent")
        .arg("--check")
        .env("HOME", sandbox.root())
        .env("CCWATCH_SESSIONS_DIR", sandbox.root().join("sessions"))
        .env("PATH", sandbox.root().join("empty-bin"));
    command
}

/// (종료 코드, stdout, stderr)입니다.
fn codes(output: &std::process::Output) -> (Option<i32>, String, String) {
    (
        output.status.code(),
        text(&output.stdout),
        text(&output.stderr),
    )
}

/// `hub_url`을 가리키는 기기 설정을 쓰고 토큰 파일을 돌려줍니다.
fn write_check_config(sandbox: &Sandbox, hub_url: &str, token: &str) -> std::path::PathBuf {
    let token_path = sandbox.root().join("token");
    std::fs::write(&token_path, format!("{token}\n")).expect("token");
    #[cfg(unix)]
    chmod(&token_path, 0o600);
    sandbox.write_config(&format!(
        "host = '{HOST}'\n\n[agent]\nhub_url = '{hub_url}'\ntoken_file = '{}'\n",
        token_path.display()
    ));
    token_path
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn check_exits_0_and_prints_the_ok_line_when_the_hub_takes_a_heartbeat() {
    let sandbox = Sandbox::new();
    let hub_dir = tempfile::tempdir().expect("temp dir");
    let db = hub_dir.path().join("hub.db");
    let hub = start_hub("127.0.0.1:0".parse().expect("addr"), &db).await;
    let hub_url = format!("http://{}", hub.local_addr);
    write_check_config(&sandbox, &hub_url, TOKEN);

    let output = check_command(&sandbox)
        .output()
        .expect("run ccwatch agent --check");
    let (code, stdout, stderr) = codes(&output);
    assert_eq!(code, Some(0), "stdout: {stdout}stderr: {stderr}");
    assert_eq!(
        stdout,
        format!("OK host={HOST} hub={hub_url} remote_actions=[] tmux=false\n")
    );
    assert_eq!(stderr, "", "--check does not log");

    // 확인은 상주하지 않고 끝났지만, 하트비트 하나는 허브에 닿았습니다.
    assert_eq!(
        scalar(
            &db,
            "SELECT COUNT(*) FROM hosts WHERE name = 'mac-b' AND status = 'online'"
        ),
        1
    );
    // spool과 커서는 건드리지 않습니다.
    assert!(
        !sandbox.state().join("agent-cursor.json").exists(),
        "--check never ships the spool"
    );
    hub.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn check_exits_1_and_names_the_missing_hash_on_a_401() {
    let sandbox = Sandbox::new();
    let hub_dir = tempfile::tempdir().expect("temp dir");
    let db = hub_dir.path().join("hub.db");
    let hub = start_hub("127.0.0.1:0".parse().expect("addr"), &db).await;
    let hub_url = format!("http://{}", hub.local_addr);
    // 허브에 등록되지 않은 토큰입니다. 처음 설치한 직후의 상태입니다.
    write_check_config(&sandbox, &hub_url, "a-token-the-hub-does-not-know");

    let output = check_command(&sandbox)
        .output()
        .expect("run ccwatch agent --check");
    let (code, stdout, stderr) = codes(&output);
    assert_eq!(code, Some(1), "a 401 is exit 1; stdout: {stdout}");
    assert!(
        stdout.starts_with("FAIL heartbeat: the hub answered 401 Unauthorized"),
        "{stdout}"
    );
    assert!(stdout.contains("hash not in hub.toml yet"), "{stdout}");
    assert!(stdout.contains("ccwatch token show-hash"), "{stdout}");
    assert_eq!(stderr, "");
    assert!(
        !stdout.contains("a-token-the-hub-does-not-know")
            && !stderr.contains("a-token-the-hub-does-not-know"),
        "the token never reaches the output: {stdout}{stderr}"
    );
    // 허브는 그 하트비트를 받지 않았습니다(`hub.toml`에 등록된 기기 행은 `never`로만 있습니다).
    assert_eq!(
        scalar(
            &db,
            "SELECT COUNT(*) FROM hosts WHERE last_heartbeat_at IS NOT NULL"
        ),
        0
    );
    hub.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn check_exits_1_without_sending_a_heartbeat_when_the_hub_is_unreachable() {
    let sandbox = Sandbox::new();
    // 연결이 즉시 거절되는 루프백 주소입니다.
    write_check_config(&sandbox, DEAD_HUB, TOKEN);

    let output = check_command(&sandbox)
        .output()
        .expect("run ccwatch agent --check");
    let (code, stdout, stderr) = codes(&output);
    assert_eq!(
        code,
        Some(1),
        "an unreachable hub is exit 1; stdout: {stdout}"
    );
    assert!(
        stdout.starts_with(&format!("FAIL health: cannot reach the hub at {DEAD_HUB}:")),
        "{stdout}"
    );
    assert!(stdout.contains("hub_url"), "the fix is named: {stdout}");
    assert_eq!(stderr, "");
    assert!(!stdout.contains(TOKEN), "{stdout}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn check_exits_1_and_names_the_host_on_a_403() {
    let sandbox = Sandbox::new();
    let hub_dir = tempfile::tempdir().expect("temp dir");
    let db = hub_dir.path().join("hub.db");
    // 토큰은 `mac-b`으로 등록되어 있는데 기기 이름을 다르게 적었습니다.
    let hub = start_hub("127.0.0.1:0".parse().expect("addr"), &db).await;
    let hub_url = format!("http://{}", hub.local_addr);
    let token_path = write_check_config(&sandbox, &hub_url, TOKEN);
    sandbox.write_config(&format!(
        "host = 'mac-c'\n\n[agent]\nhub_url = '{hub_url}'\ntoken_file = '{}'\n",
        token_path.display()
    ));

    let output = check_command(&sandbox)
        .output()
        .expect("run ccwatch agent --check");
    let (code, stdout, stderr) = codes(&output);
    assert_eq!(code, Some(1), "stdout: {stdout}");
    assert!(
        stdout.starts_with("FAIL heartbeat: the hub answered 403 Forbidden"),
        "{stdout}"
    );
    assert!(
        stdout.contains("(mac-c)"),
        "the device name is named: {stdout}"
    );
    assert!(!stdout.contains(TOKEN), "{stdout}");
    assert_eq!(stderr, "");
    hub.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn check_reports_the_failing_step_for_a_token_mode_and_a_broken_config() {
    let sandbox = Sandbox::new();
    // 토큰 파일 권한이 `0600`이 아닙니다. 허브에는 묻지도 않습니다.
    let token_path = write_check_config(&sandbox, DEAD_HUB, TOKEN);
    #[cfg(unix)]
    chmod(&token_path, 0o644);
    let output = check_command(&sandbox).output().expect("run the check");
    let (code, stdout, _) = codes(&output);
    assert_eq!(code, Some(1));
    assert!(stdout.starts_with("FAIL token: "), "{stdout}");
    assert!(
        stdout.contains("0644") && stdout.contains("chmod 600"),
        "{stdout}"
    );
    assert!(!stdout.contains(TOKEN), "{stdout}");

    // 설정 파일을 해석할 수 없습니다(`[agent]` 표의 오타).
    sandbox.write_config(&format!(
        "host = '{HOST}'\n\n[agent]\nhub_url = '{DEAD_HUB}'\nheartbeat_sec = 5\n"
    ));
    let output = check_command(&sandbox).output().expect("run the check");
    let (code, stdout, _) = codes(&output);
    assert_eq!(code, Some(1));
    assert!(stdout.starts_with("FAIL config: "), "{stdout}");
    assert!(stdout.contains("heartbeat_sec"), "{stdout}");

    // `hub_url`이 없습니다.
    sandbox.write_config(&format!("host = '{HOST}'\n"));
    let output = check_command(&sandbox).output().expect("run the check");
    let (code, stdout, _) = codes(&output);
    assert_eq!(code, Some(1));
    assert!(stdout.starts_with("FAIL config: "), "{stdout}");
    assert!(stdout.contains("hub_url"), "{stdout}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_heartbeats_to_a_real_hub_and_exits_cleanly_on_sigterm() {
    let sandbox = Sandbox::new();
    let hub_dir = tempfile::tempdir().expect("temp dir");
    let db = hub_dir.path().join("hub.db");
    let hub = start_hub("127.0.0.1:0".parse().expect("addr"), &db).await;
    let hub_url = format!("http://{}", hub.local_addr);

    // `--config`로 경로를 정합니다. `CCWATCH_CONFIG`는 일부러 뺍니다.
    let token_path = sandbox.root().join("token");
    write_token(&token_path);
    let config_path = sandbox.root().join("device.toml");
    std::fs::write(
        &config_path,
        format!(
            "host = '{HOST}'\n\n[agent]\nhub_url = '{hub_url}'\ntoken_file = '{}'\nheartbeat_secs = 1\n",
            token_path.display()
        ),
    )
    .expect("write the device config");

    let mut command = sandbox.command();
    command
        .args(["agent", "--config"])
        .arg(&config_path)
        .env_remove("CCWATCH_CONFIG")
        .env("CCWATCH_SESSIONS_DIR", sandbox.root().join("sessions"))
        .env("CCWATCH_AGENT_POLL_MS", "20");
    let child = ChildProcess::spawn(command);

    // 하트비트가 도착해 기기가 `online`입니다. 하트비트 주기는 1초입니다.
    wait_for("the first heartbeat", || {
        scalar(
            &db,
            &format!("SELECT COUNT(*) FROM hosts WHERE name = '{HOST}' AND status = 'online'"),
        ) == 1
    })
    .await;
    // 기기 이름·운영 체제·에이전트 버전(빌드 메타데이터 포함)이 적혀 있습니다.
    let expected_version = ccwatch_agent::AGENT_VERSION;
    assert!(
        expected_version.starts_with(concat!(env!("CARGO_PKG_VERSION"), "+")),
        "{expected_version}"
    );
    assert_eq!(
        scalar(
            &db,
            &format!(
                "SELECT COUNT(*) FROM hosts WHERE name = '{HOST}' AND os IS NOT NULL AND agent_version = '{expected_version}'"
            )
        ),
        1
    );
    // 이벤트의 기기 이름도 설정의 `host`입니다.
    let output = run_hook(&sandbox, hook_payload("cli-session", 0).as_bytes());
    assert_silent(&output);
    wait_for("the hooked event", || stored_seqs(&db) == [1]).await;
    assert_eq!(
        scalar(&db, "SELECT COUNT(*) FROM events WHERE host_id = 1"),
        1
    );

    let (exit, stderr) = child.terminate();
    assert!(
        exit.success(),
        "the agent exits 0 on SIGTERM; stderr: {stderr}"
    );
    assert!(stderr.contains("stopped"), "{stderr}");
    assert!(
        !stderr.contains(TOKEN),
        "the token never reaches the log: {stderr}"
    );
    hub.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wrong_token_is_reported_and_events_are_kept() {
    let sandbox = Sandbox::new();
    let hub_dir = tempfile::tempdir().expect("temp dir");
    let db = hub_dir.path().join("hub.db");
    let hub = start_hub("127.0.0.1:0".parse().expect("addr"), &db).await;
    let hub_url = format!("http://{}", hub.local_addr);

    // 허브에 등록되지 않은 토큰입니다.
    let token_path = sandbox.root().join("token");
    std::fs::write(&token_path, "a-token-the-hub-does-not-know\n").expect("token");
    #[cfg(unix)]
    chmod(&token_path, 0o600);
    std::fs::write(
        sandbox.config(),
        format!(
            "host = '{HOST}'\n\n[agent]\nhub_url = '{hub_url}'\ntoken_file = '{}'\nheartbeat_secs = 1\n",
            token_path.display()
        ),
    )
    .expect("config");

    let output = run_hook(&sandbox, hook_payload("kept", 0).as_bytes());
    assert_silent(&output);
    let child = ChildProcess::spawn_agent(&sandbox);
    // 에이전트가 401을 받고 그 사실을 로그에 남길 때까지 기다립니다.
    wait_for("the 401 notice in the agent log", || {
        child.stderr().contains("401")
    })
    .await;
    let (exit, stderr) = child.terminate();
    assert!(exit.success(), "stderr: {stderr}");

    // 401 안내가 로그에 남습니다. 토큰 값은 어디에도 없습니다.
    assert!(stderr.contains("401"), "{stderr}");
    assert!(stderr.contains("token"), "{stderr}");
    assert!(
        !stderr.contains("a-token-the-hub-does-not-know"),
        "{stderr}"
    );

    // 이벤트는 spool에 그대로 있고 커서는 나아가지 않습니다.
    assert_eq!(sandbox.envelopes().len(), 1, "the event stays in the spool");
    assert!(
        !sandbox.state().join("agent-cursor.json").exists(),
        "the cursor does not move before a 2xx"
    );
    assert!(stored_seqs(&db).is_empty(), "the hub stored nothing");
    hub.stop().await.expect("a graceful stop");
}

#[test]
fn version_flag_prints_semver_commit_and_date() {
    let sandbox = Sandbox::new();
    let out = sandbox
        .command()
        .arg("--version")
        .output()
        .expect("run ccwatch --version");
    assert!(out.status.success(), "{}", common::text(&out.stderr));
    let stdout = common::text(&out.stdout);
    assert_eq!(
        stdout,
        format!("ccwatch {}\n", ccwatch_core::version::CLI_VERSION)
    );
    assert!(
        stdout.starts_with(concat!("ccwatch ", env!("CARGO_PKG_VERSION"), " (")),
        "{stdout}"
    );
    assert!(stdout.ends_with(")\n"), "{stdout}");
}
