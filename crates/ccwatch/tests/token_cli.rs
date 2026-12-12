//! `ccwatch token init` / `ccwatch token show-hash` 통합 테스트 (docs/tasks/m4.md §1·§6).
//!
//! 실제 바이너리를 띄웁니다. 토큰 파일·설정·홈은 모두 임시 디렉터리입니다. 기본
//! 경로(`~/.config/ccwatch/token`)가 실제 홈을 건드리지 않도록 `HOME`도 바꿉니다.
//!
//! - `init`: 토큰 파일이 없으면 권한 `0600`으로 만들고 stdout에 **해시 블록만**
//!   출력합니다. 토큰은 어느 출력에도 없습니다.
//! - 다시 실행하면 파일을 건드리지 않고 같은 블록을 출력합니다.
//! - 권한이 `0600`이 아닌 파일은 거절하고 고치지 않습니다.
//! - `show-hash`: 있는 파일의 블록을 출력합니다.

mod common;

use std::path::Path;
use std::process::Command;
use std::time::SystemTime;

use ccwatch_hub::HubConfig;
use ccwatch_hub::sha256_hex;
use common::Sandbox;
use common::text;

/// `init`이 출력하는 `[[hosts]]` 블록의 모양입니다.
fn block(name: &str, sha: &str) -> String {
    format!("[[hosts]]\nname = \"{name}\"\ntoken_sha256 = \"{sha}\"\n")
}

/// 블록에서 (기기 이름, 해시)를 읽습니다. 모양이 다르면 실패합니다.
fn parts(stdout: &str) -> (String, String) {
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(
        lines.len(),
        3,
        "the block is exactly three lines: {stdout:?}"
    );
    assert_eq!(lines[0], "[[hosts]]", "{stdout:?}");
    let name = lines[1]
        .strip_prefix("name = \"")
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or_else(|| panic!("not a name line: {:?}", lines[1]));
    let sha = lines[2]
        .strip_prefix("token_sha256 = \"")
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or_else(|| panic!("not a hash line: {:?}", lines[2]));
    (name.to_owned(), sha.to_owned())
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;

    std::fs::metadata(path).expect("stat").permissions().mode() & 0o777
}

/// `ccwatch token …` 명령입니다. 홈은 샌드박스입니다.
fn token_command(sandbox: &Sandbox) -> Command {
    let mut command = sandbox.command();
    command.env("HOME", sandbox.root());
    command
}

/// `args`를 `ccwatch`에 넘겨 돌리고 (성공 여부, stdout, stderr)를 돌려줍니다.
fn run(sandbox: &Sandbox, args: &[&str]) -> (bool, String, String) {
    let output = token_command(sandbox)
        .args(args)
        .output()
        .expect("run ccwatch token");
    (
        output.status.success(),
        text(&output.stdout),
        text(&output.stderr),
    )
}

/// 파일의 수정 시각입니다. 같은 시각이면 건드리지 않은 것입니다.
fn modified(path: &Path) -> SystemTime {
    std::fs::metadata(path)
        .expect("stat")
        .modified()
        .expect("a modification time")
}

#[test]
fn init_creates_a_private_token_and_prints_only_the_hash_block() {
    let sandbox = Sandbox::new();
    let token_file = sandbox.root().join("home/.config/ccwatch/token");
    let path = token_file.display().to_string();
    let (ok, stdout, stderr) = run(
        &sandbox,
        &["token", "init", "--token-file", &path, "--host", "linux-a"],
    );
    assert!(ok, "{stderr}");
    assert_eq!(stderr, "", "init does not log");

    // 출력은 블록 하나뿐입니다. 해시는 64자 소문자 16진수입니다.
    let (name, sha) = parts(&stdout);
    assert_eq!(name, "linux-a");
    assert_eq!(sha.len(), 64, "{sha}");
    assert!(
        sha.bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "{sha}"
    );
    assert_eq!(stdout, block("linux-a", &sha), "nothing else is printed");

    // 토큰 파일은 한 줄(끝에 개행)이고 권한은 정확히 `0600`입니다.
    let contents = std::fs::read_to_string(&token_file).expect("read the token file");
    let token = contents.trim();
    assert_eq!(contents, format!("{token}\n"));
    assert_eq!(
        token.len(),
        43,
        "32 bytes of URL-safe base64 without padding"
    );
    assert!(
        token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
        "{token}"
    );
    #[cfg(unix)]
    assert_eq!(mode(&token_file), 0o600);
    assert_eq!(sha256_hex(token), sha, "the block carries the token's hash");

    // 토큰 자체는 어느 출력에도 없습니다. 해시만 나갑니다.
    assert!(!stdout.contains(token), "the token leaked to stdout");
    assert!(!stderr.contains(token), "the token leaked to stderr");

    // 우리가 만든 디렉터리들은 소유자만 볼 수 있습니다(`0700`).
    #[cfg(unix)]
    for dir in [
        token_file.parent().expect("a parent").to_path_buf(),
        sandbox.root().join("home/.config"),
        sandbox.root().join("home"),
    ] {
        assert_eq!(mode(&dir), 0o700, "{}", dir.display());
    }

    // 블록은 그대로 `hub.toml`에 쓸 수 있고, 그 해시로 토큰이 맞습니다.
    let config = HubConfig::from_toml(&format!("db = 'x'\n{stdout}")).expect("valid hub.toml");
    assert_eq!(config.hosts.len(), 1);
    assert_eq!(config.hosts[0].name, "linux-a");
    assert_eq!(config.hosts[0].token_sha256, sha256_hex(token));
}

#[test]
fn init_is_idempotent_and_never_rewrites_an_existing_token() {
    let sandbox = Sandbox::new();
    let token_file = sandbox.root().join("token");
    let path = token_file.display().to_string();
    let args = ["token", "init", "--token-file", &path, "--host", "linux-a"];
    let first = run(&sandbox, &args);
    assert!(first.0, "{}", first.2);
    let before = std::fs::read_to_string(&token_file).expect("read");
    let modified_before = modified(&token_file);

    // 아주 빠르게 다시 불러도 수정 시각이 같을 수는 있지만, 내용과 출력은 같아야
    // 합니다. 파일은 다시 쓰이지 않으므로 수정 시각도 그대로입니다.
    let second = run(&sandbox, &args);
    assert!(second.0, "{}", second.2);
    assert_eq!(second.1, first.1, "the same block for the same token");
    assert_eq!(std::fs::read_to_string(&token_file).expect("read"), before);
    assert_eq!(
        modified(&token_file),
        modified_before,
        "the file is not touched"
    );
    #[cfg(unix)]
    assert_eq!(mode(&token_file), 0o600);

    // 다른 이름을 준다면 같은 토큰으로 다른 블록입니다. 토큰은 그대로입니다.
    let (name, sha) = parts(&first.1);
    let (_, other, _) = run(
        &sandbox,
        &["token", "init", "--token-file", &path, "--host", "mac-c"],
    );
    assert_eq!(other, block("mac-c", &sha));
    assert_eq!(
        std::fs::read_to_string(&token_file).expect("read"),
        before,
        "the token is never rotated by init"
    );
    assert_ne!(name, "mac-c");
}

#[test]
fn init_refuses_a_token_file_everyone_can_read_and_leaves_it_alone() {
    let sandbox = Sandbox::new();
    let token_file = sandbox.root().join("token");
    std::fs::write(&token_file, "existing-token-value\n").expect("token");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&token_file, std::fs::Permissions::from_mode(0o644))
            .expect("chmod 644");
    }

    let path = token_file.display().to_string();
    let (ok, stdout, stderr) = run(
        &sandbox,
        &["token", "init", "--token-file", &path, "--host", "linux-a"],
    );
    assert!(!ok, "a 0644 token file must be refused");
    assert_eq!(stdout, "", "no block is printed for a refused file");
    assert!(stderr.contains("0644"), "{stderr}");
    assert!(stderr.contains("chmod 600"), "the fix is named: {stderr}");
    assert!(
        !stdout.contains("existing-token-value") && !stderr.contains("existing-token-value"),
        "the token never reaches an error: {stderr}"
    );
    // 덮어쓰지도, 권한을 고치지도 않았습니다.
    assert_eq!(
        std::fs::read_to_string(&token_file).expect("read"),
        "existing-token-value\n"
    );
    #[cfg(unix)]
    assert_eq!(mode(&token_file), 0o644);

    // `show-hash`도 같은 규칙으로 읽습니다.
    let (ok, stdout, stderr) = run(
        &sandbox,
        &[
            "token",
            "show-hash",
            "--token-file",
            &path,
            "--host",
            "linux-a",
        ],
    );
    assert!(!ok);
    assert_eq!(stdout, "");
    assert!(stderr.contains("chmod 600"), "{stderr}");
}

#[test]
fn show_hash_prints_the_block_of_an_existing_token() {
    let sandbox = Sandbox::new();
    let token_file = sandbox.root().join("token");
    let path = token_file.display().to_string();
    let (ok, stdout, _) = run(
        &sandbox,
        &["token", "init", "--token-file", &path, "--host", "linux-a"],
    );
    assert!(ok);
    let (ok, shown, stderr) = run(
        &sandbox,
        &[
            "token",
            "show-hash",
            "--token-file",
            &path,
            "--host",
            "linux-a",
        ],
    );
    assert!(ok, "{stderr}");
    assert_eq!(shown, stdout, "show-hash prints the same block");
    assert_eq!(stderr, "");

    // 없는 파일은 만들지 않고 사실을 알립니다.
    let missing = sandbox.root().join("missing-token");
    let missing_path = missing.display().to_string();
    let (ok, stdout, stderr) = run(
        &sandbox,
        &[
            "token",
            "show-hash",
            "--token-file",
            &missing_path,
            "--host",
            "linux-a",
        ],
    );
    assert!(!ok);
    assert_eq!(stdout, "");
    assert!(stderr.contains("missing-token"), "{stderr}");
    assert!(!missing.exists(), "show-hash never creates the file");
}

#[test]
fn token_file_and_host_default_to_the_config() {
    let sandbox = Sandbox::new();
    // `~`는 (바꾼) 홈으로 펼쳐집니다. 에이전트가 읽을 바로 그 파일입니다.
    sandbox.write_config("host = 'linux-a'\n\n[agent]\ntoken_file = '~/.config/ccwatch/token'\n");
    let (ok, stdout, stderr) = run(&sandbox, &["token", "init"]);
    assert!(ok, "{stderr}");
    let (name, _) = parts(&stdout);
    assert_eq!(name, "linux-a", "the block names the device's `host`");
    let token_file = sandbox.root().join(".config/ccwatch/token");
    assert!(token_file.is_file(), "{}", token_file.display());
    #[cfg(unix)]
    assert_eq!(mode(&token_file), 0o600);

    // `--host`는 블록의 이름만 바꿉니다. 토큰 파일은 그대로입니다.
    let (ok, stdout, stderr) = run(&sandbox, &["token", "show-hash", "--host", "other"]);
    assert!(ok, "{stderr}");
    assert_eq!(parts(&stdout).0, "other");

    // 설정에 `host`가 없으면 짧은 호스트 이름입니다(에이전트가 보내는 이름과 같습니다).
    sandbox.write_config("");
    let (ok, stdout, stderr) = run(&sandbox, &["token", "show-hash"]);
    assert!(ok, "{stderr}");
    assert!(!parts(&stdout).0.is_empty());

    // 설정 파일이 없어도(막 설치한 기기) 기본 경로 `~/.config/ccwatch/token`을 씁니다.
    let fresh = Sandbox::new();
    assert!(!fresh.config().exists());
    let (ok, stdout, stderr) = run(&fresh, &["token", "init", "--host", "linux-a"]);
    assert!(ok, "{stderr}");
    assert_eq!(parts(&stdout).0, "linux-a");
    assert!(fresh.root().join(".config/ccwatch/token").is_file());
}

#[test]
fn an_existing_directory_keeps_its_mode_and_a_broken_config_does_not_block_explicit_paths() {
    let sandbox = Sandbox::new();
    // 이미 있는 디렉터리(0755)는 건드리지 않습니다.
    let dir = sandbox.root().join("existing");
    std::fs::create_dir(&dir).expect("dir");
    let token_file = dir.join("token");
    let path = token_file.display().to_string();
    let (ok, stdout, stderr) = run(
        &sandbox,
        &["token", "init", "--token-file", &path, "--host", "linux-a"],
    );
    assert!(ok, "{stderr}");
    assert_eq!(stdout, block("linux-a", &parts(&stdout).1));
    #[cfg(unix)]
    {
        assert_eq!(
            mode(&dir),
            0o755,
            "only directories we create are made 0700"
        );
        assert_eq!(mode(&token_file), 0o600);
    }

    // 설정이 깨져 있어도 경로와 이름을 둘 다 지정했으면 읽지 않고 진행합니다.
    sandbox.write_config("host = 'x'\n[agent]\nhub_url = 7\n");
    let other = sandbox.root().join("other-token");
    let other_path = other.display().to_string();
    let (ok, stdout, stderr) = run(
        &sandbox,
        &[
            "token",
            "init",
            "--token-file",
            &other_path,
            "--host",
            "linux-a",
        ],
    );
    assert!(ok, "{stderr}");
    assert_eq!(parts(&stdout).0, "linux-a");
    assert!(other.is_file());
}

#[test]
fn init_refuses_a_name_the_hub_would_reject() {
    let sandbox = Sandbox::new();
    let token_file = sandbox.root().join("token");
    let path = token_file.display().to_string();
    for name in ["", " padded", "two words "] {
        let (ok, stdout, stderr) = run(
            &sandbox,
            &["token", "init", "--token-file", &path, "--host", name],
        );
        assert!(!ok, "{name:?} must be refused");
        assert_eq!(stdout, "", "no block for {name:?}");
        assert!(stderr.contains("name"), "{stderr}");
        assert!(
            !token_file.exists(),
            "no token is made for a name that cannot be registered"
        );
    }
}

#[test]
fn help_lists_the_token_subcommands_and_the_agent_check_flag() {
    let sandbox = Sandbox::new();
    let top = token_command(&sandbox)
        .arg("--help")
        .output()
        .expect("--help");
    assert!(top.status.success());
    let top = text(&top.stdout);
    for name in [
        "token",
        "hook",
        "ls",
        "install-hooks",
        "uninstall-hooks",
        "agent",
        "hub",
    ] {
        assert!(top.contains(name), "{name} missing from help");
    }

    let listed = token_command(&sandbox)
        .args(["token", "--help"])
        .output()
        .expect("token --help");
    assert!(listed.status.success());
    let token = text(&listed.stdout);
    assert!(token.contains("init"), "{token}");
    assert!(token.contains("show-hash"), "{token}");

    let init = token_command(&sandbox)
        .args(["token", "init", "--help"])
        .output()
        .expect("token init --help");
    assert!(init.status.success());
    let init = text(&init.stdout);
    assert!(init.contains("--token-file"), "{init}");
    assert!(init.contains("--host"), "{init}");
    let show = token_command(&sandbox)
        .args(["token", "show-hash", "--help"])
        .output()
        .expect("token show-hash --help");
    assert!(show.status.success());
    let show = text(&show.stdout);
    assert!(show.contains("--token-file"), "{show}");
    assert!(show.contains("--host"), "{show}");

    let agent = token_command(&sandbox)
        .args(["agent", "--help"])
        .output()
        .expect("agent --help");
    assert!(agent.status.success());
    assert!(
        text(&agent.stdout).contains("--check"),
        "{}",
        text(&agent.stdout)
    );
}
