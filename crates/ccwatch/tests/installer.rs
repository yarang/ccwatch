//! 설치 스크립트(`deploy/install.sh`) 통합 테스트 (docs/tasks/m4.md §3·§6).
//!
//! 실제 `sh` 로 스크립트를 돌립니다. 허브는 `127.0.0.1` 에만 띄우고, `HOME` 도
//! 임시 디렉터리입니다. 실제 `~/.claude`·`~/.config/ccwatch`·`~/.local` 은 읽지도
//! 쓰지도 않습니다.
//!
//! - `shellcheck` 가 있으면 두 스크립트를 검사합니다. 없으면 그 사실을 알리고
//!   건너뜁니다.
//! - `--dry-run`: 허브가 내보내는 스크립트를 `sh -s` 의 표준입력으로 넘깁니다(사용자가
//!   붙여 넣는 `curl … | sh` 과 같은 길). 7단계를 출력하고 아무것도 쓰지 않습니다.
//! - 실제 설치: 허브의 `[dist] dir` 에 실행 파일을 두고 한 명령으로 설치합니다.
//!   토큰은 기기 안에서 만들어지고 출력에는 해시 블록만 나갑니다. 그 블록을 허브에
//!   넣고 다시 시작하면 `ccwatch agent --check` 가 통과합니다(운영자가 하는 일).
//! - 다시 실행: 실행 파일을 올리고(`ccwatch.prev` 를 남김) 토큰·설정·hook은
//!   그대로 둡니다.
//!
//! 서비스 등록 단계는 시험에서 `--no-service` 로 건너뜁니다. launchd·systemd 에
//! 실제로 등록하면 시험을 돌린 기기가 바뀌기 때문입니다. 그 단계의 출력은
//! dry-run 으로만 봅니다.

mod common;

use std::io::Write;
use std::net::SocketAddr;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Output;
use std::process::Stdio;
use std::time::SystemTime;

use ccwatch_hub::DistConfig;
use ccwatch_hub::HostEntry;
use ccwatch_hub::HubConfig;
use ccwatch_hub::HubHandle;
use ccwatch_hub::HubOptions;
use ccwatch_hub::serve;
use ccwatch_hub::sha256_hex;
use common::m1::HOST;
use common::m1::TOKEN;
use common::m1::body;
use common::m1::http_get;
use common::m1::status;
use common::text;
use tokio::net::TcpListener;

const INSTALL_SH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../deploy/install.sh");
const BUILD_DIST_SH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/build-dist.sh");
const DEVICE: &str = "testdev";
const OK_LINE: &str = "OK host=testdev hub=";

/// `shellcheck` 이 설치돼 있으면 두 스크립트가 깨끗한지 봅니다.
#[test]
fn shellcheck_is_clean_on_both_scripts() {
    let found = Command::new("shellcheck")
        .arg("--version")
        .stderr(Stdio::null())
        .output();
    let found = match found {
        Ok(found) if found.status.success() => found,
        _ => {
            eprintln!(
                "note: shellcheck is not installed here; deploy/install.sh and \
                 scripts/build-dist.sh were NOT linted in this run"
            );
            return;
        }
    };
    assert!(
        text(&found.stdout).contains("shellcheck"),
        "it is shellcheck"
    );
    for script in [INSTALL_SH, BUILD_DIST_SH] {
        let lint = Command::new("shellcheck")
            .args(["-s", "sh", script])
            .stderr(Stdio::null())
            .output()
            .expect("run shellcheck");
        assert!(
            lint.status.success(),
            "shellcheck {script}:\n{}",
            text(&lint.stdout)
        );
    }
}

/// `127.0.0.1` 의 실제 허브입니다. `[dist]` 로 설치 스크립트와 실행 파일을 내보냅니다.
struct Hub {
    handle: HubHandle,
    addr: SocketAddr,
    url: String,
    _db_dir: tempfile::TempDir,
}

impl Hub {
    /// `addr` 에 허브를 뜹니다(`127.0.0.1:0` 이면 빈 포트). `dist` 는 내보낼
    /// 디렉터리이고, 설치 스크립트에 적힐 주소는 이 허브의 주소입니다.
    async fn start(addr: SocketAddr, dist: &Path, hosts: Vec<HostEntry>) -> Self {
        let listener = TcpListener::bind(addr)
            .await
            .expect("bind the loopback address");
        let addr = listener.local_addr().expect("an addr");
        let db_dir = tempfile::tempdir().expect("temp dir");
        let config = HubConfig {
            listen: addr,
            db: db_dir.path().join("hub.db"),
            idle_after: time::Duration::seconds(1_800),
            hosts,
            notify: None,
            dist: Some(DistConfig {
                dir: dist.to_path_buf(),
                public_url: format!("http://{addr}"),
            }),
            mattermost: None,
            usage: ccwatch_hub::UsageConfig::default(),
        };
        let handle = serve(listener, config, HubOptions::default())
            .await
            .expect("the hub starts");
        Self {
            handle,
            addr,
            url: format!("http://{addr}"),
            _db_dir: db_dir,
        }
    }

    /// 허브가 내보내는 설치 스크립트 그대로입니다. 자리표시자가 주소로 바뀌어
    /// 있습니다.
    fn served_script(&self) -> String {
        let response = http_get(self.addr.port(), "/install.sh");
        assert_eq!(status(&response), 200, "{response}");
        body(&response).to_owned()
    }
}

/// 공통 도구의 토큰으로 등록된 기기 `mac-b` 입니다.
fn mac_b() -> HostEntry {
    HostEntry {
        name: HOST.to_owned(),
        token_sha256: sha256_hex(TOKEN),
    }
}

/// `ccwatch` 를 부를 때 새 기기의 모습으로 만드는 환경입니다. 시험을 돌린 셸의
/// 설정(`CCWATCH_*`)과 기계의 `tmux`·`claude` 가 결과를 바꾸지 않게 합니다.
fn fresh_device(command: &mut Command, home: &Path, empty_path: &Path) {
    command
        .env("HOME", home)
        .env("PATH", empty_path)
        .env_remove("CCWATCH_CONFIG")
        .env_remove("CCWATCH_STATE_DIR")
        .env_remove("CCWATCH_SESSIONS_DIR");
}

/// 설치 스크립트를 `sh -s` 의 표준입력으로 넘겨 돌립니다. 사용자의
/// `curl … | sh -s -- …` 과 같은 길입니다.
fn pipe_into_sh(script: &str, fresh: &Fresh, args: &[&str]) -> Output {
    pipe_into_sh_with_env(script, fresh, args, &[])
}

/// 추가 환경 변수(`CCWATCH_GITHUB_URL` 등)와 함께 설치 스크립트를 `sh -s` 로 돌립니다.
fn pipe_into_sh_with_env(
    script: &str,
    fresh: &Fresh,
    args: &[&str],
    extra_env: &[(&str, &str)],
) -> Output {
    let mut command = Command::new("sh");
    command
        .arg("-s")
        .arg("--")
        .args(args)
        // 스크립트가 쓰는 도구들(curl·sed·shasum)은 `PATH` 에 있어야 합니다. 시험을
        // 돌린 셸의 설정(`CCWATCH_*`)은 새 기기에 새어 들지 않게 뺍니다.
        .env("HOME", &fresh.home)
        .env("TMPDIR", &fresh.tmp)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env_remove("CCWATCH_CONFIG")
        .env_remove("CCWATCH_STATE_DIR")
        .env_remove("CCWATCH_SESSIONS_DIR")
        .env_remove("CCWATCH_GITHUB_URL")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in extra_env {
        command.env(key, value);
    }
    let mut child = command.spawn().expect("spawn sh");
    // 스크립트가 표준입력을 다 읽기 전에 끝나면(오류 선택지) 깨진 파이프는 무시합니다.
    let _ = child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(script.as_bytes());
    child.wait_with_output().expect("sh exits")
}

/// `path` 아래의 파일과 디렉터리 목록입니다(상대 경로, 정렬). 디렉터리는 `/` 로
/// 끝납니다.
fn tree(path: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let full = entry.path();
            let shown = full
                .strip_prefix(root)
                .expect("under the root")
                .to_string_lossy()
                .into_owned();
            if full.is_dir() {
                out.push(format!("{shown}/"));
                walk(root, &full, out);
            } else {
                out.push(shown);
            }
        }
    }
    let mut out = Vec::new();
    walk(path, path, &mut out);
    out.sort();
    out
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;

    std::fs::metadata(path).expect("stat").permissions().mode() & 0o777
}

fn modified(path: &Path) -> SystemTime {
    std::fs::metadata(path)
        .expect("stat")
        .modified()
        .expect("a modification time")
}

/// 각 단계가 한 번씩 출력됐는지 봅니다. `[1/7]` … `[7/7]`.
fn assert_seven_steps(stdout: &str) {
    for step in 1..=7 {
        let count = stdout
            .lines()
            .filter(|line| line.starts_with(&format!("[{step}/7] ")))
            .count();
        assert_eq!(count, 1, "step {step} is printed exactly once:\n{stdout}");
    }
    assert!(!stdout.contains("[8/7]"), "{stdout}");
}

/// 설치 출력에서 해시 블록의 `token_sha256` 값입니다.
fn printed_hash(stdout: &str) -> String {
    let line = stdout
        .lines()
        .find(|line| line.starts_with("token_sha256 = \""))
        .unwrap_or_else(|| panic!("the hash block is printed:\n{stdout}"));
    line.trim_start_matches("token_sha256 = \"")
        .trim_end_matches('"')
        .to_owned()
}

/// 실행 파일의 체크섬 줄입니다(`shasum -a 256` 형식: `<해시>  <이름>`).
fn checksum_line(dist: &Path, name: &str) -> String {
    let mut last_error = String::new();
    for mut tool in [vec!["shasum", "-a", "256"], vec!["sha256sum"]] {
        tool.push(name);
        match Command::new(tool[0])
            .args(&tool[1..])
            .current_dir(dist)
            .stderr(Stdio::null())
            .output()
        {
            Ok(out) if out.status.success() => return text(&out.stdout),
            Ok(out) => last_error = text(&out.stderr),
            Err(err) => last_error = err.to_string(),
        }
    }
    panic!("cannot write SHA256SUMS without shasum or sha256sum: {last_error}");
}

/// 임시 `HOME`(Claude Code 가 설치된 모양)과 `TMPDIR`, 허브의 dist 디렉터리입니다.
struct Fresh {
    _dir: tempfile::TempDir,
    home: PathBuf,
    tmp: PathBuf,
    dist: PathBuf,
}

impl Fresh {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join(".claude")).expect("Claude Code is installed");
        let tmp = dir.path().join("tmp");
        std::fs::create_dir_all(&tmp).expect("tmp");
        let dist = dir.path().join("dist");
        std::fs::create_dir_all(&dist).expect("dist");
        Self {
            _dir: dir,
            home,
            tmp,
            dist,
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.home.join(relative)
    }

    /// 설치된 `ccwatch agent --check` 를 사용자가 직접 돌립니다. 결과는 stdout 한
    /// 줄입니다.
    fn check(&self) -> Output {
        let mut command = Command::new(self.path(".local/bin/ccwatch"));
        command.args(["agent", "--check"]);
        fresh_device(&mut command, &self.home, &self.tmp);
        command.output().expect("run the installed ccwatch")
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dry_run_prints_the_seven_steps_and_writes_nothing() {
    let fresh = Fresh::new();
    let hub = Hub::start(
        "127.0.0.1:0".parse().expect("addr"),
        &fresh.dist,
        vec![mac_b()],
    )
    .await;
    let script = hub.served_script();
    assert!(
        script.contains(&format!("CCW_HUB='{}'", hub.url)),
        "the hub baked its own address into the script"
    );
    assert!(!script.contains("__CCWATCH_HUB_URL__"));
    let before = tree(&fresh.home);

    let out = pipe_into_sh(&script, &fresh, &["--host", DEVICE, "--dry-run"]);
    let stdout = text(&out.stdout);
    let stderr = text(&out.stderr);
    assert!(out.status.success(), "stdout:\n{stdout}\nstderr:\n{stderr}");
    assert_seven_steps(&stdout);
    assert_eq!(stderr, "", "a dry run has nothing to complain about");
    assert!(
        stdout.contains("dry-run: 아무것도 바꾸지 않습니다"),
        "{stdout}"
    );
    // 무엇을 할지 단계마다 알립니다.
    for expected in [
        "/dist/SHA256SUMS",
        "/.local/bin/ccwatch",
        "config.toml",
        "ccwatch token init",
        "ccwatch install-hooks",
        "[확인] ccwatch agent --check",
    ] {
        assert!(
            stdout.contains(expected),
            "{expected} is announced:\n{stdout}"
        );
    }
    assert!(
        stdout.contains(&format!("화면: {}/", hub.url)),
        "the hub URL to look at: {stdout}"
    );
    // 토큰은 만들지도 출력하지도 않습니다.
    assert!(!stdout.contains("token_sha256"), "{stdout}");
    // 7단계에서 하려는 일이 플랫폼에 맞게 적혀 있습니다.
    if std::env::consts::OS == "macos" {
        assert!(stdout.contains("launchctl bootstrap"), "{stdout}");
        assert!(stdout.contains("com.ccwatch.agent.plist"), "{stdout}");
    } else {
        assert!(
            stdout.contains("systemctl --user daemon-reload") || stdout.contains("systemd"),
            "{stdout}"
        );
    }

    // 아무것도 쓰지 않았습니다. 홈도 임시 디렉터리도 그대로입니다.
    assert_eq!(tree(&fresh.home), before, "the home is untouched");
    assert!(tree(&fresh.tmp).is_empty(), "no temp files are left");
    hub.handle.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_options_stop_before_the_first_step_and_write_nothing() {
    let fresh = Fresh::new();
    let hub = Hub::start(
        "127.0.0.1:0".parse().expect("addr"),
        &fresh.dist,
        vec![mac_b()],
    )
    .await;
    let script = hub.served_script();
    let before = tree(&fresh.home);

    // 첫 설치에는 기기 이름이 꼭 필요합니다. 허브에 묻기 전에 멈춥니다.
    let out = pipe_into_sh(&script, &fresh, &["--dry-run"]);
    let stdout = text(&out.stdout);
    assert!(!out.status.success(), "stdout:\n{stdout}");
    assert!(
        text(&out.stderr).contains("--host"),
        "{}",
        text(&out.stderr)
    );
    assert!(
        !stdout.contains("[1/7]"),
        "it stops before the hub is asked: {stdout}"
    );

    // 쓸 수 없는 기기 이름·원격 조작 값·허브 주소도 시작 전에 거절합니다.
    let too_long = "a".repeat(33);
    for (args, needle) in [
        (vec!["--host", "Bad_Name", "--dry-run"], "기기 이름"),
        (vec!["--host", "-x", "--dry-run"], "기기 이름"),
        (vec!["--host", too_long.as_str(), "--dry-run"], "32자"),
        (
            vec!["--host", DEVICE, "--allow-remote", "restart", "--dry-run"],
            "kill, resume",
        ),
        (
            vec!["--host", DEVICE, "--allow-remote", "kill,kill", "--dry-run"],
            "두 번",
        ),
        (vec!["--hub", "ftp://x", "--dry-run"], "http://"),
        (
            vec!["--hub", "http://x/?a=1", "--host", DEVICE, "--dry-run"],
            "쓸 수 없는 글자",
        ),
        (
            vec!["--host", DEVICE, "--release", "0.1.0", "--dry-run"],
            "latest 또는 vX.Y.Z",
        ),
        (
            vec!["--host", DEVICE, "--release", "v1.0", "--dry-run"],
            "latest 또는 vX.Y.Z",
        ),
        (
            vec!["--host", DEVICE, "--release", "v0.1.0/../x", "--dry-run"],
            "쓸 수 없는 글자",
        ),
        (
            vec!["--host", DEVICE, "--release=", "--dry-run"],
            "--release",
        ),
        (
            vec!["--host", DEVICE, "--repo", "noslash", "--dry-run"],
            "OWNER/NAME",
        ),
        (
            vec!["--host", DEVICE, "--repo", "a/b/c", "--dry-run"],
            "OWNER/NAME",
        ),
        (
            vec!["--host", DEVICE, "--repo", "../ccwatch", "--dry-run"],
            "OWNER/NAME",
        ),
        (
            vec!["--host", DEVICE, "--repo", "alice/..", "--dry-run"],
            "OWNER/NAME",
        ),
        (
            vec!["--host", DEVICE, "--repo", "a/b?q=1", "--dry-run"],
            "쓸 수 없는 글자",
        ),
        (vec!["--host", DEVICE, "--repo=", "--dry-run"], "--repo"),
        (vec!["--host"], "--host"),
        (vec!["--nope"], "모르는 선택지"),
    ] {
        let out = pipe_into_sh(&script, &fresh, &args);
        let stderr = text(&out.stderr);
        assert!(!out.status.success(), "{args:?} must be refused");
        assert!(stderr.contains(needle), "{args:?}: {stderr}");
        assert!(
            text(&out.stdout).is_empty(),
            "{args:?}: {}",
            text(&out.stdout)
        );
    }

    // 허브 주소가 틀리면 1단계에서 tailnet 안내와 함께 멈춥니다(실제 실행 시).
    let out = pipe_into_sh(
        &script,
        &fresh,
        &["--hub", "http://127.0.0.1:9", "--host", DEVICE],
    );
    assert!(!out.status.success());
    let stderr = text(&out.stderr);
    assert!(text(&out.stdout).contains("[1/7]"), "{}", text(&out.stdout));
    assert!(stderr.contains("허브에 닿지 않습니다"), "{stderr}");
    assert!(stderr.contains("tailnet"), "{stderr}");
    assert!(stderr.contains("Tailscale"), "{stderr}");

    assert_eq!(tree(&fresh.home), before, "nothing was written");
    assert!(tree(&fresh.tmp).is_empty());
    hub.handle.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_existing_config_is_kept_and_a_mismatching_host_stops_the_install() {
    let fresh = Fresh::new();
    let hub = Hub::start(
        "127.0.0.1:0".parse().expect("addr"),
        &fresh.dist,
        vec![mac_b()],
    )
    .await;
    let script = hub.served_script();
    let config = fresh.path(".config/ccwatch/config.toml");
    std::fs::create_dir_all(config.parent().expect("a parent")).expect("config dir");
    std::fs::write(
        &config,
        "host = \"other\"\n\n[agent]\nhub_url = \"http://10.0.0.20:7878\"\nremote_actions = [\"kill\"]\n",
    )
    .expect("an existing config");
    let modified_before = modified(&config);

    // 기존 설정의 기기 이름과 다른 `--host` 는 멈춥니다.
    let out = pipe_into_sh(&script, &fresh, &["--host", DEVICE, "--dry-run"]);
    assert!(!out.status.success(), "{}", text(&out.stdout));
    let stderr = text(&out.stderr);
    assert!(stderr.contains("other"), "{stderr}");
    assert!(stderr.contains(DEVICE), "{stderr}");
    assert!(
        text(&out.stdout).contains("[4/7]"),
        "it stops at the config step"
    );

    // 이름을 맞추면 진행하고, 설정을 고치지 않으며, 달라지는 것만 알립니다.
    let out = pipe_into_sh(
        &script,
        &fresh,
        &[
            "--host",
            "other",
            "--dry-run",
            "--allow-remote",
            "kill,resume",
        ],
    );
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout}{}", text(&out.stderr));
    assert!(
        stdout.contains("기존 설정이 있어 그대로 둡니다"),
        "{stdout}"
    );
    assert!(stdout.contains("http://10.0.0.20:7878"), "{stdout}");
    assert!(stdout.contains(&hub.url), "{stdout}");
    assert!(stdout.contains("remote_actions"), "{stdout}");
    assert_eq!(
        modified(&config),
        modified_before,
        "the config is not rewritten"
    );
    hub.handle.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_command_sets_up_a_fresh_device_and_only_the_hash_leaves_it() {
    let fresh = Fresh::new();
    let hub = Hub::start(
        "127.0.0.1:0".parse().expect("addr"),
        &fresh.dist,
        vec![mac_b()],
    )
    .await;
    let script = hub.served_script();

    // 운영자가 dry-run 으로 이 기기의 대상을 알아봅니다(2단계의 출력).
    let dry = pipe_into_sh(&script, &fresh, &["--host", DEVICE, "--dry-run"]);
    let target = text(&dry.stdout)
        .lines()
        .find(|line| line.contains("→ ccwatch-"))
        .and_then(|line| line.rsplit("ccwatch-").next())
        .unwrap_or_else(|| panic!("the platform step names the target:\n{}", text(&dry.stdout)))
        .to_owned();
    assert!(
        [
            "aarch64-apple-darwin",
            "x86_64-unknown-linux-musl",
            "aarch64-unknown-linux-musl",
            "x86_64-apple-darwin",
        ]
        .contains(&target.as_str()),
        "{target}"
    );

    // 운영자: build-dist 산출물을 허브의 dist 디렉터리에 둡니다. 시험에서는 이 시험의
    // 실행 파일이 그 역할을 합니다.
    let name = format!("ccwatch-{target}");
    let binary = std::fs::copy(env!("CARGO_BIN_EXE_ccwatch"), fresh.dist.join(&name))
        .expect("copy the binary into dist");
    assert!(binary > 0);
    std::fs::write(
        fresh.dist.join("SHA256SUMS"),
        checksum_line(&fresh.dist, &name),
    )
    .expect("SHA256SUMS");

    // 사용자: 한 명령.
    let out = pipe_into_sh(&script, &fresh, &["--host", DEVICE, "--no-service"]);
    let stdout = text(&out.stdout);
    let stderr = text(&out.stderr);
    assert!(out.status.success(), "stdout:\n{stdout}\nstderr:\n{stderr}");
    assert_seven_steps(&stdout);
    assert!(stdout.contains("--no-service"), "{stdout}");

    // 실행 파일: 내려받아 검사한 뒤 0755 로 설치됐고 바이트가 같습니다.
    let installed = fresh.path(".local/bin/ccwatch");
    assert_eq!(
        std::fs::read(&installed).expect("read"),
        std::fs::read(env!("CARGO_BIN_EXE_ccwatch")).expect("read")
    );
    #[cfg(unix)]
    assert_eq!(mode(&installed), 0o755);
    assert!(
        !fresh.path(".local/bin/ccwatch.prev").exists(),
        "there is no previous binary on a first install"
    );

    // 설정: 스크립트가 쓴 두 키뿐입니다. 원격 조작은 켜지 않았습니다.
    let config = fresh.path(".config/ccwatch/config.toml");
    assert_eq!(
        std::fs::read_to_string(&config).expect("read"),
        format!(
            "host = \"{DEVICE}\"\n\n[agent]\nhub_url = \"{}\"\n",
            hub.url
        )
    );
    #[cfg(unix)]
    {
        assert_eq!(mode(&config), 0o644, "the config holds no secret");
        assert_eq!(
            mode(config.parent().expect("a parent")),
            0o700,
            "created private"
        );
    }

    // 토큰: 기기 안에서 만들어졌고 권한은 0600 입니다. 출력에는 해시만 있습니다.
    let token_path = fresh.path(".config/ccwatch/token");
    let token = std::fs::read_to_string(&token_path)
        .expect("the token file")
        .trim()
        .to_owned();
    assert_eq!(token.len(), 43, "{token}");
    #[cfg(unix)]
    assert_eq!(mode(&token_path), 0o600);
    assert!(!stdout.contains(&token), "the token leaked to stdout");
    assert!(!stderr.contains(&token), "the token leaked to stderr");
    let hash = printed_hash(&stdout);
    assert_eq!(hash, sha256_hex(&token), "only the hash is printed");
    assert!(stdout.contains("[[hosts]]\n"), "{stdout}");
    assert!(
        stdout.contains(&format!("name = \"{DEVICE}\"\n")),
        "{stdout}"
    );
    // 해시 블록은 표시가 붙은 상자 안에 있고 다음에 할 일이 적혀 있습니다.
    assert!(stdout.contains('┌'), "{stdout}");
    assert!(stdout.contains('└'), "{stdout}");
    assert!(
        stdout.contains(
            "이 블록을 운영자에게 보내 hub.toml에 넣게 하십시오. 토큰 자체는 이 기기 밖으로 나가지 않습니다."
        ),
        "{stdout}"
    );

    // hook: 16 이벤트에 덧붙였습니다.
    let settings = fresh.path(".claude/settings.json");
    let settings_before = std::fs::read_to_string(&settings).expect("settings.json");
    assert_eq!(
        settings_before.matches("ccwatch hook").count(),
        16,
        "{settings_before}"
    );

    // 마지막 확인: 허브가 아직 이 기기의 해시를 모릅니다. 그 뜻이 적혀 있습니다.
    assert!(stdout.contains("[확인] ccwatch agent --check"), "{stdout}");
    assert!(
        stdout.contains("FAIL heartbeat: the hub answered 401 Unauthorized"),
        "{stdout}"
    );
    assert!(stdout.contains("hash not in hub.toml yet"), "{stdout}");

    // 건드린 곳은 허용된 곳뿐입니다.
    let mut expected_tree = [
        ".claude/",
        ".claude/settings.json",
        ".config/",
        ".config/ccwatch/",
        ".config/ccwatch/config.toml",
        ".config/ccwatch/token",
        ".local/",
        ".local/bin/",
        ".local/bin/ccwatch",
    ]
    .map(str::to_owned)
    .to_vec();
    assert_eq!(tree(&fresh.home), expected_tree);
    assert!(tree(&fresh.tmp).is_empty(), "the temp dir is cleaned up");

    // 운영자: 블록을 hub.toml 에 넣고 허브를 **같은 주소**로 다시 시작합니다.
    let addr = hub.addr;
    hub.handle.stop().await.expect("a graceful stop");
    let hosts = vec![
        mac_b(),
        HostEntry {
            name: DEVICE.to_owned(),
            token_sha256: hash.clone(),
        },
    ];
    let hub = Hub::start(addr, &fresh.dist, hosts).await;
    assert_eq!(
        hub.addr, addr,
        "the device config keeps pointing at the hub"
    );

    // 사용자: 이제 확인이 통과합니다. 기기에서 나간 것은 해시뿐인데 허브가 그
    // 토큰을 받아 들입니다.
    let check = fresh.check();
    assert!(check.status.success(), "{}", text(&check.stdout));
    assert_eq!(text(&check.stderr), "", "--check does not log");
    assert_eq!(
        text(&check.stdout),
        format!("{OK_LINE}{} remote_actions=[] tmux=false\n", hub.url)
    );

    // 다시 실행: 같은 명령을 한 번 더. 실행 파일을 올리고(이전 것은 ccwatch.prev)
    // 토큰·설정·hook은 그대로 둡니다. 허브가 해시를 알므로 마지막 확인이 통과합니다.
    let token_modified = modified(&token_path);
    let config_modified = modified(&config);
    let settings_modified = modified(&settings);
    let script = hub.served_script();
    let again = pipe_into_sh(&script, &fresh, &["--host", DEVICE, "--no-service"]);
    let again_out = text(&again.stdout);
    assert!(
        again.status.success(),
        "stdout:\n{again_out}\nstderr:\n{}",
        text(&again.stderr)
    );
    assert_seven_steps(&again_out);
    assert_eq!(
        std::fs::read_to_string(&token_path).expect("token"),
        format!("{token}\n"),
        "the token is never rotated"
    );
    assert_eq!(modified(&token_path), token_modified, "and never rewritten");
    assert_eq!(
        std::fs::read_to_string(&config).expect("config"),
        format!(
            "host = \"{DEVICE}\"\n\n[agent]\nhub_url = \"{}\"\n",
            hub.url
        )
    );
    assert_eq!(
        modified(&config),
        config_modified,
        "the config is not rewritten"
    );
    assert_eq!(
        std::fs::read_to_string(&settings).expect("settings"),
        settings_before,
        "install-hooks adds nothing on a second run"
    );
    assert_eq!(
        modified(&settings),
        settings_modified,
        "and does not rewrite it"
    );
    let prev = fresh.path(".local/bin/ccwatch.prev");
    assert_eq!(
        std::fs::read(&prev).expect("ccwatch.prev"),
        std::fs::read(env!("CARGO_BIN_EXE_ccwatch")).expect("read"),
        "the previous binary is kept"
    );
    #[cfg(unix)]
    assert_eq!(mode(&prev), 0o755);
    // 기존 토큰의 블록은 다시 상자에 넣지 않습니다. 해시는 같습니다.
    assert_eq!(
        printed_hash(&again_out),
        hash,
        "the same token, the same block"
    );
    assert!(
        !again_out.contains('┌'),
        "an existing token is not boxed again:\n{again_out}"
    );
    assert!(
        !again_out.contains("이 블록을 운영자에게 보내"),
        "{again_out}"
    );
    assert!(
        again_out.contains("기존 토큰을 그대로 씁니다"),
        "{again_out}"
    );
    assert!(
        again_out.contains(&format!("[확인] ccwatch agent --check\n{OK_LINE}")),
        "the hub now knows this device:\n{again_out}"
    );
    assert!(!again_out.contains("FAIL "), "{again_out}");
    assert!(
        !again_out.contains(&token),
        "the token never reaches the output"
    );
    expected_tree.push(".local/bin/ccwatch.prev".to_owned());
    expected_tree.sort();
    assert_eq!(tree(&fresh.home), expected_tree);
    assert!(tree(&fresh.tmp).is_empty(), "the temp dir is cleaned up");
    hub.handle.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn raw_script_requires_hub_and_defaults_to_github_releases() {
    let fresh = Fresh::new();
    let raw_script = std::fs::read_to_string(INSTALL_SH).expect("read deploy/install.sh");
    assert!(raw_script.contains("__CCWATCH_HUB_URL__"));

    // --help 는 새 옵션과 GitHub 직접 실행 경로를 안내합니다.
    let help = pipe_into_sh(&raw_script, &fresh, &["--help"]);
    assert!(help.status.success(), "{}", text(&help.stderr));
    let help_out = text(&help.stdout);
    for needle in [
        "--release TAG",
        "--repo OWNER/NAME",
        "yarang/ccwatch",
        "https://raw.githubusercontent.com/yarang/ccwatch/main/deploy/install.sh",
    ] {
        assert!(help_out.contains(needle), "{needle} in --help:\n{help_out}");
    }

    // raw 스크립트에서 --hub 를 빼면 1단계 전에 분명한 오류로 멈춥니다.
    let missing_hub = pipe_into_sh(&raw_script, &fresh, &["--host", DEVICE, "--dry-run"]);
    assert!(!missing_hub.status.success());
    let stderr = text(&missing_hub.stderr);
    assert!(stderr.contains("--hub URL"), "{stderr}");
    assert!(text(&missing_hub.stdout).is_empty());

    // raw 스크립트 + --hub + --dry-run (네트워크 없음): 기본 출처가 GitHub Releases latest 입니다.
    let latest_dry = pipe_into_sh(
        &raw_script,
        &fresh,
        &["--hub", "http://127.0.0.1:1", "--host", DEVICE, "--dry-run"],
    );
    let stdout = text(&latest_dry.stdout);
    assert!(
        latest_dry.status.success(),
        "stdout:\n{stdout}\nstderr:\n{}",
        text(&latest_dry.stderr)
    );
    assert_seven_steps(&stdout);
    assert!(
        stdout.contains("https://github.com/yarang/ccwatch/releases/latest/download/ccwatch-"),
        "{stdout}"
    );
    assert!(
        stdout.contains("https://github.com/yarang/ccwatch/releases/latest/download/SHA256SUMS"),
        "{stdout}"
    );
    assert!(!stdout.contains("/dist/"), "{stdout}");

    // --release v0.1.0 --repo alice/ccwatch 지정 시 해당 태그·저장소 URL을 씁니다.
    let tagged_dry = pipe_into_sh(
        &raw_script,
        &fresh,
        &[
            "--hub",
            "http://127.0.0.1:1",
            "--host",
            DEVICE,
            "--release",
            "v0.1.0",
            "--repo",
            "alice/ccwatch",
            "--dry-run",
        ],
    );
    let tagged_out = text(&tagged_dry.stdout);
    assert!(
        tagged_dry.status.success(),
        "stdout:\n{tagged_out}\nstderr:\n{}",
        text(&tagged_dry.stderr)
    );
    assert!(
        tagged_out.contains("https://github.com/alice/ccwatch/releases/download/v0.1.0/ccwatch-"),
        "{tagged_out}"
    );
    assert!(
        tagged_out.contains("https://github.com/alice/ccwatch/releases/download/v0.1.0/SHA256SUMS"),
        "{tagged_out}"
    );

    // 허브가 내보낸 스크립트에서도 --release 를 주면 GitHub Releases 로 전환됩니다.
    let hub = Hub::start(
        "127.0.0.1:0".parse().expect("addr"),
        &fresh.dist,
        vec![mac_b()],
    )
    .await;
    let served = hub.served_script();
    let override_dry = pipe_into_sh(
        &served,
        &fresh,
        &["--host", DEVICE, "--release", "v0.1.0", "--dry-run"],
    );
    let override_out = text(&override_dry.stdout);
    assert!(override_dry.status.success(), "{override_out}");
    assert!(
        override_out
            .contains("https://github.com/yarang/ccwatch/releases/download/v0.1.0/ccwatch-"),
        "{override_out}"
    );
    assert!(!override_out.contains("/dist/"), "{override_out}");

    // 허브가 내보낸 스크립트에서 --repo 만 명시해도 GitHub Releases latest 를 씁니다.
    let repo_only_dry = pipe_into_sh(
        &served,
        &fresh,
        &["--host", DEVICE, "--repo", "alice/ccwatch", "--dry-run"],
    );
    let repo_only_out = text(&repo_only_dry.stdout);
    assert!(repo_only_dry.status.success(), "{repo_only_out}");
    assert!(
        repo_only_out
            .contains("https://github.com/alice/ccwatch/releases/latest/download/ccwatch-"),
        "{repo_only_out}"
    );
    hub.handle.stop().await.expect("a graceful stop");
}

/// GitHub Releases HTTP 응답을 흉내 내는 로컬 루프백 서버입니다(외부 네트워크 없음).
struct MockGitHub {
    base_url: String,
    task: tokio::task::JoinHandle<()>,
}

impl MockGitHub {
    async fn start(asset_name: String, binary: Vec<u8>, sums: Vec<u8>) -> Self {
        use tokio::io::AsyncReadExt;
        use tokio::io::AsyncWriteExt;

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock github");
        let addr = listener.local_addr().expect("mock addr");
        let base_url = format!("http://{addr}");

        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let asset_name = asset_name.clone();
                let binary = binary.clone();
                let sums = sums.clone();
                tokio::spawn(async move {
                    let mut buf = [0_u8; 4096];
                    let Ok(n) = stream.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("");

                    // latest 경로는 실제 GitHub Releases 처럼 태그 경로로 302 리다이렉트합니다.
                    if let Some(file) =
                        path.strip_prefix("/yarang/ccwatch/releases/latest/download/")
                    {
                        let location = format!("/yarang/ccwatch/releases/download/v0.1.0/{file}");
                        let resp = format!(
                            "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        return;
                    }

                    let good_bin = format!("/yarang/ccwatch/releases/download/v0.1.0/{asset_name}");
                    let good_sums = "/yarang/ccwatch/releases/download/v0.1.0/SHA256SUMS";
                    let fork_bin = format!("/alice/ccwatch/releases/download/v0.1.0/{asset_name}");
                    let fork_sums = "/alice/ccwatch/releases/download/v0.1.0/SHA256SUMS";
                    let bad_bin = format!("/alice/badsum/releases/download/v0.1.0/{asset_name}");
                    let bad_sums = "/alice/badsum/releases/download/v0.1.0/SHA256SUMS";

                    let body_opt: Option<Vec<u8>> =
                        if path == good_bin || path == fork_bin || path == bad_bin {
                            Some(binary)
                        } else if path == good_sums || path == fork_sums {
                            Some(sums)
                        } else if path == bad_sums {
                            Some(format!("{}  {asset_name}\n", "0".repeat(64)).into_bytes())
                        } else {
                            None
                        };

                    if let Some(body) = body_opt {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes()).await;
                        let _ = stream.write_all(&body).await;
                    } else {
                        let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(resp.as_bytes()).await;
                    }
                });
            }
        });

        Self { base_url, task }
    }

    fn stop(self) {
        self.task.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn github_release_download_and_sha256_verification_work_against_local_fixture() {
    let fresh = Fresh::new();
    // 허브의 dist 디렉터리는 비워 둡니다(허브 /dist/ 가 아니라 mock GitHub 에서 받음을 증명).
    let hub = Hub::start(
        "127.0.0.1:0".parse().expect("addr"),
        &fresh.dist,
        vec![mac_b()],
    )
    .await;
    let raw_script = std::fs::read_to_string(INSTALL_SH).expect("read deploy/install.sh");

    // 현재 플랫폼 대상 이름을 알아봅니다.
    let dry = pipe_into_sh(
        &raw_script,
        &fresh,
        &["--hub", &hub.url, "--host", DEVICE, "--dry-run"],
    );
    let target = text(&dry.stdout)
        .lines()
        .find(|line| line.contains("→ ccwatch-"))
        .and_then(|line| line.rsplit("ccwatch-").next())
        .expect("platform target")
        .to_owned();
    let asset_name = format!("ccwatch-{target}");

    // 임시 픽스처 디렉터리에서 실제 ccwatch 바이너리의 SHA256SUMS 를 계산합니다.
    let fixture_dir = tempfile::tempdir().expect("fixture dir");
    let bin_bytes = std::fs::read(env!("CARGO_BIN_EXE_ccwatch")).expect("read binary");
    std::fs::write(fixture_dir.path().join(&asset_name), &bin_bytes).expect("write fixture bin");
    let sums = checksum_line(fixture_dir.path(), &asset_name);

    let mock = MockGitHub::start(asset_name.clone(), bin_bytes.clone(), sums.into_bytes()).await;

    // 1) raw 스크립트 + --hub: 기본 GitHub Releases latest (302 리다이렉트) → 검증·설치 성공.
    let out = pipe_into_sh_with_env(
        &raw_script,
        &fresh,
        &["--hub", &hub.url, "--host", DEVICE, "--no-service"],
        &[("CCWATCH_GITHUB_URL", &mock.base_url)],
    );
    let stdout = text(&out.stdout);
    let stderr = text(&out.stderr);
    assert!(out.status.success(), "stdout:\n{stdout}\nstderr:\n{stderr}");
    assert_seven_steps(&stdout);
    assert!(
        stdout.contains(&format!(
            "{}/yarang/ccwatch/releases/latest/download/{asset_name}",
            mock.base_url
        )),
        "{stdout}"
    );
    let installed = fresh.path(".local/bin/ccwatch");
    assert_eq!(std::fs::read(&installed).expect("installed"), bin_bytes);
    assert_eq!(
        std::fs::read_to_string(fresh.path(".config/ccwatch/config.toml")).expect("config"),
        format!(
            "host = \"{DEVICE}\"\n\n[agent]\nhub_url = \"{}\"\n",
            hub.url
        )
    );

    // 2) 허브가 내보낸 스크립트 + --release v0.1.0 --repo alice/ccwatch: 태그·저장소 지정 재설치.
    let served = hub.served_script();
    let rerun = pipe_into_sh_with_env(
        &served,
        &fresh,
        &[
            "--host",
            DEVICE,
            "--release",
            "v0.1.0",
            "--repo",
            "alice/ccwatch",
            "--no-service",
        ],
        &[("CCWATCH_GITHUB_URL", &mock.base_url)],
    );
    let rerun_out = text(&rerun.stdout);
    assert!(
        rerun.status.success(),
        "stdout:\n{rerun_out}\nstderr:\n{}",
        text(&rerun.stderr)
    );
    assert!(
        rerun_out.contains(&format!(
            "{}/alice/ccwatch/releases/download/v0.1.0/{asset_name}",
            mock.base_url
        )),
        "{rerun_out}"
    );
    assert!(fresh.path(".local/bin/ccwatch.prev").exists());

    // 3) 체크섬 불일치 저장소: 설치가 실패하고 기존 바이너리는 그대로 유지됩니다.
    let bad = pipe_into_sh_with_env(
        &served,
        &fresh,
        &[
            "--host",
            DEVICE,
            "--release",
            "v0.1.0",
            "--repo",
            "alice/badsum",
            "--no-service",
        ],
        &[("CCWATCH_GITHUB_URL", &mock.base_url)],
    );
    assert!(!bad.status.success(), "mismatched SHA256SUMS must fail");
    let bad_err = text(&bad.stderr);
    assert!(bad_err.contains("SHA-256"), "{bad_err}");
    assert_eq!(
        std::fs::read(&installed).expect("installed unchanged"),
        bin_bytes
    );

    mock.stop();
    hub.handle.stop().await.expect("a graceful stop");
}
