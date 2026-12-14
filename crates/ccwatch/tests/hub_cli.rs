//! `ccwatch hub` 하위 명령 통합 테스트. 실제 바이너리를 띄웁니다.
//!
//! - `gen-token`: 토큰과 `[[hosts]]` 블록을 출력하고 아무것도 쓰지 않습니다.
//! - `notify-test` (M2): 모든 sink에 시험 메시지를 한 건씩 보내고 sink마다 한 줄을
//!   출력합니다. 주소와 토큰은 출력하지 않습니다.
//! - `hub`: 설정을 읽고 UI·API를 제공하다가 SIGTERM에 exit 0으로 멈춥니다.
//!
//! 설정 파일·데이터베이스·비밀 파일은 모두 임시 디렉터리에 있습니다. 기본 경로
//! (`/etc/ccwatch/hub.toml`)로 실행하는 시험은 없습니다. 가짜 sink는 `127.0.0.1:0`에만
//! 띄웁니다.

mod common;

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU16;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use ccwatch_core::envelope::Timestamp;
use ccwatch_hub::HubConfig;
use ccwatch_hub::sha256_hex;
use common::Sandbox;
use common::listing;
use common::m1::ChildProcess;
use common::m1::HOST;
use common::m1::TOKEN;
use common::m1::body;
use common::m1::free_port;
use common::m1::http_get;
use common::m1::http_post;
use common::m1::status;
use common::m1::try_http_get;
use common::text;
use serde_json::json;

/// `ccwatch hub gen-token <name>`를 임시 디렉터리에서 실행합니다.
/// (성공 여부, stdout, stderr)를 돌려줍니다.
fn gen_token(sandbox: &Sandbox, name: &str) -> (bool, String, String) {
    let output = sandbox
        .command()
        .args(["hub", "gen-token", name])
        .current_dir(sandbox.root())
        .output()
        .expect("run ccwatch hub gen-token");
    (
        output.status.success(),
        text(&output.stdout),
        text(&output.stderr),
    )
}

#[test]
fn gen_token_prints_a_token_and_a_hosts_block_and_writes_nothing() {
    let sandbox = Sandbox::new();
    let (ok, stdout, stderr) = gen_token(&sandbox, "mac-b");
    assert!(ok, "{stderr}");
    assert_eq!(stderr, "", "gen-token does not log");

    // 첫 줄이 토큰입니다. 32바이트를 URL 안전 base64로 쓴 43자입니다.
    let mut parts = stdout.split("\n\n");
    let token = parts.next().expect("the token line");
    assert_eq!(token.len(), 43, "{token:?}");
    assert!(
        token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
        "URL-safe base64: {token}"
    );
    assert!(!token.contains('='), "no padding");

    // 그 뒤가 `hub.toml`에 붙여 넣을 `[[hosts]]` 블록입니다. 해시가 맞습니다.
    let block = parts.next().expect("the hosts block");
    assert!(block.starts_with("[[hosts]]\n"), "{block}");
    assert!(block.contains("name = \"mac-b\"\n"), "{block}");
    assert_eq!(
        block,
        format!(
            "[[hosts]]\nname = \"mac-b\"\ntoken_sha256 = \"{}\"\n",
            sha256_hex(token)
        )
    );
    assert!(parts.next().is_none(), "nothing else is printed: {stdout}");
    let config = HubConfig::from_toml(&format!("db = 'x.db'\n{block}"))
        .expect("the block is valid TOML for hub.toml");
    assert_eq!(config.hosts.len(), 1);
    assert_eq!(config.hosts[0].name, "mac-b");
    assert_eq!(config.hosts[0].token_sha256, sha256_hex(token));

    // 아무것도 쓰지 않았습니다.
    assert_eq!(listing(sandbox.root()), Vec::<String>::new());

    // 부를 때마다 다른 토큰입니다.
    let (_, again, _) = gen_token(&sandbox, "mac-b");
    assert_ne!(again, stdout);
}

#[test]
fn gen_token_refuses_a_name_it_cannot_register() {
    let sandbox = Sandbox::new();
    for name in ["", " mac-b"] {
        let (ok, stdout, stderr) = gen_token(&sandbox, name);
        assert!(!ok, "{name:?} must be refused");
        assert!(stdout.is_empty(), "no token is printed for {name:?}");
        assert!(stderr.contains("name"), "{stderr}");
    }
    assert_eq!(listing(sandbox.root()), Vec::<String>::new());
}

#[test]
fn hub_refuses_a_config_it_cannot_use() {
    let sandbox = Sandbox::new();

    // 파일이 없습니다.
    let missing = sandbox.root().join("missing.toml");
    let output = sandbox
        .command()
        .args(["hub", "--config"])
        .arg(&missing)
        .output()
        .expect("run ccwatch hub");
    assert!(!output.status.success());
    let stderr = text(&output.stderr);
    assert!(stderr.contains("missing.toml"), "{stderr}");

    // `listen`이 주소가 아닙니다.
    let bad = sandbox.root().join("bad.toml");
    std::fs::write(&bad, "listen = 'nope'\ndb = 'hub.db'\n").expect("write config");
    let output = sandbox
        .command()
        .args(["hub", "--config"])
        .arg(&bad)
        .output()
        .expect("run ccwatch hub");
    assert!(!output.status.success());
    assert!(
        text(&output.stderr).contains("listen"),
        "{}",
        text(&output.stderr)
    );

    // `db`가 없습니다.
    let no_db = sandbox.root().join("no-db.toml");
    std::fs::write(&no_db, "listen = '127.0.0.1:7878'\n").expect("write config");
    let output = sandbox
        .command()
        .args(["hub", "--config"])
        .arg(&no_db)
        .output()
        .expect("run ccwatch hub");
    assert!(!output.status.success());
    assert!(
        text(&output.stderr).contains("db is missing"),
        "{}",
        text(&output.stderr)
    );
    assert!(
        !sandbox.root().join("hub.db").exists(),
        "nothing was created"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hub_serves_the_ui_and_stops_cleanly_on_sigterm() {
    let sandbox = Sandbox::new();
    let port = free_port();
    let db = sandbox.root().join("hub.db");
    let config_path = sandbox.root().join("hub.toml");
    std::fs::write(
        &config_path,
        format!(
            "listen = '127.0.0.1:{port}'\ndb = '{}'\n\n[[hosts]]\nname = '{HOST}'\ntoken_sha256 = '{}'\n",
            db.display(),
            sha256_hex(TOKEN)
        ),
    )
    .expect("write hub.toml");

    // `--config`로 경로를 정합니다. 기본 경로(`/etc/ccwatch/hub.toml`)는 쓰지 않습니다.
    let mut command = sandbox.command();
    command.args(["hub", "--config"]).arg(&config_path);
    let child = ChildProcess::spawn(command);

    // 서버가 받을 때까지 기다립니다.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if try_http_get(port, "/healthz").is_some_and(|response| status(&response) == 200) {
            break;
        }
        assert!(Instant::now() < deadline, "the hub did not start listening");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // 상태 확인은 정확히 `ok`입니다.
    let health = http_get(port, "/healthz");
    assert_eq!(status(&health), 200);
    assert_eq!(body(&health), "ok");
    assert_eq!(body(&http_get(port, "/readyz")), "ok");

    // 내장 UI와 공개 읽기 엔드포인트입니다.
    let index = http_get(port, "/");
    assert_eq!(status(&index), 200);
    assert!(index.contains("text/html"), "{index}");
    assert!(body(&index).contains("lang=\"ko\""));
    assert!(body(&index).contains("ccwatch"));

    // CSP는 응답 헤더로 옵니다. `<meta http-equiv>`로 주면 `frame-ancestors`를
    // 브라우저가 무시합니다. 본문에는 CSP `<meta>`가 없습니다.
    let wire = index.to_ascii_lowercase();
    let (head, _) = wire.split_once("\r\n\r\n").expect("headers then body");
    assert!(
        head.contains("content-security-policy: default-src 'none'"),
        "{head}"
    );
    assert!(head.contains("frame-ancestors 'none'"), "{head}");
    assert!(head.contains("x-content-type-options: nosniff"), "{head}");
    assert!(!body(&index).contains("content-security-policy"), "{index}");
    let hosts = http_get(port, "/api/v1/hosts");
    assert_eq!(status(&hosts), 200);
    // M11 1단계: 시작 시 `hub.toml`의 기기가 미리 등록되어 `presence: "never"`로 보입니다.
    let initial: serde_json::Value =
        serde_json::from_str(body(&hosts)).expect("hosts response is json");
    assert_eq!(initial["hub_version"], ccwatch_hub::HUB_VERSION);
    assert_eq!(initial["hosts"].as_array().map(Vec::len), Some(1));
    assert_eq!(initial["hosts"][0]["name"], HOST);
    assert_eq!(initial["hosts"][0]["status"], "offline");
    assert_eq!(initial["hosts"][0]["presence"], "never");
    assert_eq!(initial["hosts"][0]["configured"], true);
    assert_eq!(status(&http_get(port, "/api/v1/sessions?all=1")), 200);

    // 쓰기 엔드포인트는 토큰을 검사합니다.
    let heartbeat = json!({
        "v": 1, "host": HOST, "ts": "2026-12-04T05:12:33.120Z", "agent_version": "0.1.0",
        "capabilities": {"remote_actions": [], "tmux": false}, "processes": []
    })
    .to_string();
    let accepted = http_post(port, "/api/v1/heartbeat", Some(TOKEN), &heartbeat);
    assert_eq!(status(&accepted), 200, "{accepted}");
    assert!(body(&accepted).contains("\"server_time\""));
    let rejected = http_post(port, "/api/v1/heartbeat", Some("wrong-token"), &heartbeat);
    assert_eq!(status(&rejected), 401, "{rejected}");
    let hosts = http_get(port, "/api/v1/hosts");
    assert!(
        body(&hosts).contains("\"status\":\"online\""),
        "{}",
        body(&hosts)
    );

    // SIGTERM에 exit 0으로 멈춥니다. 로그는 stderr에 있고 토큰은 없습니다.
    let (exit, stderr) = child.terminate();
    assert!(
        exit.success(),
        "the hub exits 0 on SIGTERM; stderr: {stderr}"
    );
    assert!(stderr.contains("listening"), "{stderr}");
    assert!(
        !stderr.contains(TOKEN),
        "the token never reaches the log: {stderr}"
    );
    assert!(
        db.exists(),
        "the database was created at the configured path"
    );

    // 포트를 놓아 줍니다.
    assert!(
        std::net::TcpListener::bind(("127.0.0.1", port)).is_ok(),
        "the port is free again"
    );
}

#[test]
fn help_lists_the_m1_subcommands_and_their_flags() {
    let sandbox = Sandbox::new();
    let top = sandbox.command().arg("--help").output().expect("--help");
    assert!(top.status.success());
    for name in [
        "hook",
        "ls",
        "install-hooks",
        "uninstall-hooks",
        "agent",
        "hub",
    ] {
        assert!(text(&top.stdout).contains(name), "{name} missing from help");
    }

    let hub = sandbox
        .command()
        .args(["hub", "--help"])
        .output()
        .expect("hub --help");
    assert!(hub.status.success());
    let hub = text(&hub.stdout);
    assert!(hub.contains("gen-token"), "{hub}");
    // M2: 알림 시험 보조 동작도 안내에 있습니다.
    assert!(hub.contains("notify-test"), "{hub}");
    assert!(
        hub.contains("/etc/ccwatch/hub.toml"),
        "the default config path is documented: {hub}"
    );
    assert!(hub.contains("--config"), "{hub}");

    let agent = sandbox
        .command()
        .args(["agent", "--help"])
        .output()
        .expect("agent --help");
    assert!(agent.status.success());
    assert!(
        text(&agent.stdout).contains("--config"),
        "{}",
        text(&agent.stdout)
    );
}

// ---- `hub notify-test` (M2) ----

/// 가짜 알림 sink가 받은 요청 하나입니다.
#[derive(Debug, Clone)]
struct SinkRequest {
    /// 요청 경로입니다. webhook은 `/hooks/<비밀>`입니다.
    path: String,
    /// 소문자 머리글 이름과 값입니다.
    headers: Vec<(String, String)>,
    body: String,
}

#[derive(Default)]
struct SinkState {
    requests: Mutex<Vec<SinkRequest>>,
    /// webhook으로 오는 요청에 답할 상태 코드입니다. ntfy는 늘 200입니다.
    webhook_status: AtomicU16,
    /// 받은 연결의 수입니다.
    connections: AtomicU16,
    /// 연결을 처리하다 난 오류입니다.
    errors: Mutex<Vec<String>>,
}

/// `127.0.0.1:0`의 가짜 알림 sink입니다. 모든 요청을 기록하고 답합니다. 스레드 하나로
/// 돌고 버리면 멈춥니다.
struct FakeSink {
    port: u16,
    state: Arc<SinkState>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeSink {
    fn spawn() -> Self {
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("bind the loopback address");
        let port = listener.local_addr().expect("an addr").port();
        listener.set_nonblocking(true).expect("nonblocking");
        let state = Arc::new(SinkState {
            // `derive(Default)`는 0을 두므로 직접 200으로 둡니다.
            webhook_status: AtomicU16::new(200),
            ..SinkState::default()
        });
        let stop = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn({
            let state = Arc::clone(&state);
            let stop = Arc::clone(&stop);
            move || serve(listener, state, stop)
        });
        Self {
            port,
            state,
            stop,
            thread: Some(thread),
        }
    }

    /// 경로가 `prefix`로 시작하는 요청들입니다.
    fn of(&self, prefix: &str) -> Vec<SinkRequest> {
        self.state
            .requests
            .lock()
            .expect("the request log")
            .iter()
            .filter(|request| request.path.starts_with(prefix))
            .cloned()
            .collect()
    }

    fn received(&self) -> usize {
        self.state.requests.lock().expect("the request log").len()
    }
}

impl Drop for FakeSink {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl SinkRequest {
    /// 머리글 값입니다.
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// 연결을 하나씩 받습니다. 멈추라는 신호가 올 때까지 돕니다.
fn serve(listener: std::net::TcpListener, state: Arc<SinkState>, stop: Arc<AtomicBool>) {
    loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                state.connections.fetch_add(1, Ordering::SeqCst);
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                if let Err(err) = answer(&mut stream, &state) {
                    state
                        .errors
                        .lock()
                        .expect("the error log")
                        .push(err.to_string());
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(err) => {
                eprintln!("the fake notification sink stopped: {err}");
                return;
            }
        }
    }
}

/// 요청을 본문까지 읽어 기록한 뒤 상태 코드로 답합니다.
fn answer(stream: &mut std::net::TcpStream, state: &SinkState) -> std::io::Result<()> {
    use std::io::Read;
    use std::io::Write;

    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 4096];
    let head_end = loop {
        if let Some(at) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break at + 4;
        }
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            // 머리글도 못 받고 끊긴 연결은 기록할 것이 없습니다.
            return Ok(());
        }
        bytes.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&bytes[..head_end]).into_owned();
    let content_length = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    while bytes.len() < head_end + content_length {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
    let body_end = (head_end + content_length).min(bytes.len());
    let path = head.split_whitespace().nth(1).unwrap_or_default();
    let status = if path.starts_with("/hooks/") {
        state.webhook_status.load(Ordering::SeqCst)
    } else {
        200
    };
    let recorded = SinkRequest {
        path: path.to_owned(),
        headers: head
            .lines()
            .skip(1)
            .filter_map(|line| {
                line.split_once(':')
                    .map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_owned()))
            })
            .collect(),
        body: String::from_utf8_lossy(&bytes[head_end..body_end]).into_owned(),
    };
    state
        .requests
        .lock()
        .expect("the request log")
        .push(recorded);
    let reason = if status == 200 { "OK" } else { "Not OK" };
    let response =
        format!("HTTP/1.1 {status} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    stream.write_all(response.as_bytes())?;
    stream.flush()
}

/// 비밀 파일을 만들고 권한을 `mode`로 둡니다.
fn write_secret(path: &Path, text: &str, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;

    std::fs::write(path, text).expect("write the secret");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
}

/// ntfy(토큰 파일)와 webhook(주소 파일)을 둔 `hub.toml`을 쓰고 그 경로를 돌려줍니다.
/// 비밀 파일은 둘 다 권한 `0600`입니다. `username`은 webhook sink의 `username` 줄이고,
/// `None`이면 그 줄을 쓰지 않습니다.
fn notify_hub_toml(sandbox: &Sandbox, sink: &FakeSink, username: Option<&str>) -> PathBuf {
    let token_file = sandbox.root().join("ntfy-token");
    let url_file = sandbox.root().join("webhook-url");
    write_secret(&token_file, "tk_SECRET-BEARER-TOKEN\n", 0o600);
    write_secret(
        &url_file,
        &format!("http://127.0.0.1:{}/hooks/SECRET-PATH-TOKEN", sink.port),
        0o600,
    );
    let username_line = match username {
        Some(username) => format!("username = '{username}'\n"),
        None => String::new(),
    };
    let config = sandbox.root().join("hub.toml");
    std::fs::write(
        &config,
        format!(
            "db = '{}'\n\
             [notify]\nui_base_url = 'http://hub.test'\n\
             [[notify.sinks]]\nkind = 'ntfy'\nurl = 'http://127.0.0.1:{}/ntfy'\ntoken_file = '{}'\n\
             [[notify.sinks]]\nkind = 'webhook'\nurl_file = '{}'\n{}",
            sandbox.root().join("hub.db").display(),
            sink.port,
            token_file.display(),
            url_file.display(),
            username_line,
        ),
    )
    .expect("write hub.toml");
    config
}

/// `ccwatch hub notify-test --config <경로>`를 돌리고 (종료 코드, stdout, stderr)를
/// 돌려줍니다. 안내 문서에 적은 꼴대로 `--config`를 보조 동작 **뒤**에 둡니다.
fn notify_test(sandbox: &Sandbox, config: &Path) -> (Option<i32>, String, String) {
    let mut command = sandbox.command();
    command.args(["hub", "notify-test", "--config"]).arg(config);
    let output = command.output().expect("run ccwatch hub notify-test");
    (
        output.status.code(),
        text(&output.stdout),
        text(&output.stderr),
    )
}

#[test]
fn notify_test_sends_one_message_to_every_sink_without_printing_secrets() {
    let sandbox = Sandbox::new();
    let sink = FakeSink::spawn();
    let config = notify_hub_toml(&sandbox, &sink, None);

    let (code, stdout, stderr) = notify_test(&sandbox, &config);
    assert_eq!(
        code,
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}\nconnections: {}, errors: {:?}, requests: {:?}",
        sink.state.connections.load(Ordering::SeqCst),
        sink.state.errors.lock().expect("the error log"),
        sink.of("/"),
    );
    assert_eq!(stderr, "", "notify-test does not log");
    assert_eq!(stdout, "sink 1 (ntfy): OK\nsink 2 (webhook): OK\n");
    for secret in [
        "SECRET-PATH-TOKEN",
        "tk_SECRET-BEARER-TOKEN",
        "127.0.0.1",
        "://",
    ] {
        assert!(
            !stdout.contains(secret) && !stderr.contains(secret),
            "{secret:?} leaked. stdout: {stdout}stderr: {stderr}"
        );
    }
    // 허브를 띄우지 않으므로 데이터베이스도 만들지 않습니다.
    assert!(!sandbox.root().join("hub.db").exists());

    // ntfy: 제목은 머리글로, 글은 본문으로, 토큰은 Bearer로 싣습니다.
    let ntfy = sink.of("/ntfy");
    assert_eq!(ntfy.len(), 1, "exactly one test message per sink");
    assert_eq!(
        ntfy[0].header("authorization"),
        Some("Bearer tk_SECRET-BEARER-TOKEN")
    );
    assert_eq!(ntfy[0].header("priority"), Some("default"));
    let title = ntfy[0].header("title").expect("a Title header");
    assert!(
        title.starts_with("=?UTF-8?B?") && title.ends_with("?="),
        "the Korean title is an encoded word: {title}"
    );
    assert!(
        ntfy[0].body.starts_with("ccwatch 알림 시험\n"),
        "{:?}",
        ntfy[0].body
    );

    // webhook: `{"text": "…", "username": "…"}`뿐입니다. 글은 ntfy와 같고 `username`은
    // 적지 않았으니 기본값입니다.
    let webhook = sink.of("/hooks/");
    assert_eq!(webhook.len(), 1);
    let body: serde_json::Value = serde_json::from_str(&webhook[0].body).expect("the body is JSON");
    assert_eq!(body.as_object().map(serde_json::Map::len), Some(2));
    assert_eq!(body["text"], ntfy[0].body);
    assert_eq!(body["username"], "ccwatch");
    assert_eq!(webhook[0].header("content-type"), Some("application/json"));
}

#[test]
fn notify_test_posts_as_the_username_a_webhook_sink_is_given() {
    let sandbox = Sandbox::new();
    let sink = FakeSink::spawn();
    let config = notify_hub_toml(&sandbox, &sink, Some("mac-b-ops"));

    let (code, stdout, stderr) = notify_test(&sandbox, &config);
    assert_eq!(
        code,
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}\nrequests: {:?}",
        sink.of("/")
    );
    // 적은 이름이 본문의 `username`으로 나가고 글은 그대로입니다.
    let ntfy = sink.of("/ntfy");
    let webhook = sink.of("/hooks/");
    assert_eq!(ntfy.len(), 1);
    assert_eq!(webhook.len(), 1);
    let body: serde_json::Value = serde_json::from_str(&webhook[0].body).expect("the body is JSON");
    assert_eq!(body.as_object().map(serde_json::Map::len), Some(2));
    assert_eq!(body["username"], "mac-b-ops");
    assert_eq!(body["text"], ntfy[0].body);
}

#[test]
fn notify_test_reports_a_failing_sink_and_exits_1() {
    let sandbox = Sandbox::new();
    let sink = FakeSink::spawn();
    sink.state.webhook_status.store(500, Ordering::SeqCst);
    let config = notify_hub_toml(&sandbox, &sink, None);

    let (code, stdout, stderr) = notify_test(&sandbox, &config);
    assert_eq!(code, Some(1), "a failing sink is exit 1");
    assert!(
        stdout.contains("sink 1 (ntfy): OK"),
        "the sink that accepted is still OK: {stdout}"
    );
    assert!(
        stdout.contains("sink 2 (webhook): failed — HTTP 500 Internal Server Error"),
        "the failure names the status code only: {stdout}"
    );
    assert!(
        stderr.contains("1 of 2 notification sinks failed"),
        "{stderr}"
    );
    for secret in ["SECRET-PATH-TOKEN", "tk_SECRET-BEARER-TOKEN", "://"] {
        assert!(
            !stdout.contains(secret) && !stderr.contains(secret),
            "{secret:?} leaked. stdout: {stdout}stderr: {stderr}"
        );
    }
}

#[test]
fn notify_test_refuses_to_read_a_secret_file_everyone_can_read() {
    let sandbox = Sandbox::new();
    let sink = FakeSink::spawn();
    let config = notify_hub_toml(&sandbox, &sink, None);
    // `fs::write`가 만드는 권한(0644) 그대로 둡니다.
    write_secret(
        &sandbox.root().join("webhook-url"),
        "http://127.0.0.1:1/hooks/SECRET-PATH-TOKEN",
        0o644,
    );

    let (code, stdout, stderr) = notify_test(&sandbox, &config);
    assert_eq!(code, Some(1));
    assert_eq!(stdout, "", "no result lines when nothing could be tested");
    assert!(
        stderr.contains("0644") && stderr.contains("chmod 600"),
        "the fix is named: {stderr}"
    );
    assert!(!stderr.contains("SECRET"), "{stderr}");
    // 비밀을 확인하기 전에는 아무것도 보내지 않습니다.
    assert_eq!(sink.received(), 0);
}

#[test]
fn notify_test_needs_a_notify_table_and_a_sink() {
    let sandbox = Sandbox::new();
    // `[notify]` 표가 없으면 알림이 꺼져 있어 시험할 것이 없습니다.
    let off = sandbox.root().join("off.toml");
    std::fs::write(&off, "db = 'hub.db'\n").expect("write hub.toml");
    let (code, stdout, stderr) = notify_test(&sandbox, &off);
    assert_eq!(code, Some(1));
    assert_eq!(stdout, "");
    assert!(stderr.contains("no [notify] table"), "{stderr}");

    // 표는 있지만 sink가 없습니다.
    let empty = sandbox.root().join("empty.toml");
    std::fs::write(&empty, "db = 'hub.db'\n[notify]\n").expect("write hub.toml");
    let (code, stdout, stderr) = notify_test(&sandbox, &empty);
    assert_eq!(code, Some(1));
    assert_eq!(stdout, "");
    assert!(stderr.contains("no [[notify.sinks]] entries"), "{stderr}");

    // 설정 파일이 없습니다.
    let (code, _, stderr) = notify_test(&sandbox, &sandbox.root().join("missing.toml"));
    assert_eq!(code, Some(1));
    assert!(stderr.contains("missing.toml"), "{stderr}");
}

// ---- 유령 세션 정리 (2026-12-14 설계 §1) ----

/// 유령 세션 시험의 재료입니다: 나흘 전에 마지막 이벤트가 온 죽은 세션 하나와
/// 방금 시작한 세션 하나입니다. `hub prune`은 서버를 띄우지 않고 이 데이터베이스를
/// 곧바로 읽습니다.
fn seed_ghosts(db: &Path, config: &Path) {
    // 저장소를 한 번 열어 스키마를 만듭니다.
    drop(ccwatch_hub::Store::open(db, time::Duration::seconds(1_800)).expect("open the store"));
    let now = Timestamp::now();
    let days_ago = |days: i64| {
        now.checked_sub(time::Duration::days(days))
            .expect("valid")
            .to_string()
    };
    let conn = rusqlite::Connection::open(db).expect("open the database");
    conn.execute(
        "INSERT INTO hosts (name, status) VALUES ('mac-b', 'online')",
        [],
    )
    .expect("host");
    conn.execute(
        "INSERT INTO sessions (session_id, host_id, pid, project, state, state_since,
                               last_event_at, started_at, view_json)
         VALUES ('dead-old', 1, NULL, '~/working/a', 'dead', ?1, ?1, ?1, ?2)",
        rusqlite::params![days_ago(4), "{}"],
    )
    .expect("dead session");
    conn.execute(
        "INSERT INTO transitions (at, kind, session_id, host_id, state)
         VALUES (?1, 'session', 'dead-old', 1, 'dead')",
        rusqlite::params![days_ago(4)],
    )
    .expect("dead transition");
    conn.execute(
        "INSERT INTO sessions (session_id, host_id, pid, project, state, state_since,
                               last_event_at, started_at, view_json)
         VALUES ('fresh', 1, NULL, '~/working/a', 'working', ?1, ?1, ?1, ?2)",
        rusqlite::params![now.to_string(), "{}"],
    )
    .expect("fresh session");
    conn.execute(
        "INSERT INTO transitions (at, kind, session_id, host_id, state)
         VALUES (?1, 'session', 'fresh', 1, 'working')",
        rusqlite::params![now.to_string()],
    )
    .expect("fresh transition");
    // `hub prune`이 읽는 최소한의 설정 파일입니다.
    let text = format!(
        "listen = '127.0.0.1:7878'\ndb = '{}'\n[[hosts]]\nname = 'mac-b'\ntoken_sha256 = '{}'\n",
        db.display(),
        sha256_hex("token"),
    );
    std::fs::write(config, text).expect("write the config");
}

/// `ccwatch hub prune …`을 실행해 (성공 여부, stdout, stderr)를 돌려줍니다.
fn prune(sandbox: &Sandbox, config: &Path, extra: &[&str]) -> (bool, String, String) {
    let mut command = sandbox.command();
    command
        .args(["hub", "prune"])
        .arg("--config")
        .arg(config)
        .args(extra);
    let output = command.output().expect("run ccwatch hub prune");
    (
        output.status.success(),
        text(&output.stdout),
        text(&output.stderr),
    )
}

#[test]
fn prune_dry_run_lists_candidates_and_apply_hides_them() {
    let sandbox = Sandbox::new();
    let db = sandbox.root().join("hub.db");
    let config = sandbox.root().join("hub.toml");
    seed_ghosts(&db, &config);

    // 시험 실행(기본): 후보와 사유를 출력하고 아무것도 쓰지 않습니다.
    let (ok, stdout, stderr) = prune(&sandbox, &config, &["--dry-run"]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("stale_dead"), "{stdout}");
    assert!(stdout.contains("오래된 죽음"), "{stdout}");
    assert!(stdout.contains("dead-old"), "{stdout}");
    assert!(!stdout.contains(" fresh "), "{stdout}");
    assert!(stdout.contains("유령 후보 1개"), "{stdout}");
    {
        let conn = rusqlite::Connection::open(&db).expect("open");
        let hides: i64 = conn
            .query_row("SELECT COUNT(*) FROM session_hides", [], |row| row.get(0))
            .expect("count");
        assert_eq!(hides, 0, "dry-run writes nothing");
    }

    // 적용: 숨김 표를 채우고 다시 실행하면 유지됩니다.
    let (ok, stdout, stderr) = prune(&sandbox, &config, &["--apply"]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("1개 숨김"), "{stdout}");
    {
        let conn = rusqlite::Connection::open(&db).expect("open");
        let (id, reason): (String, String) = conn
            .query_row("SELECT session_id, reason FROM session_hides", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .expect("the hide row");
        assert_eq!((id.as_str(), reason.as_str()), ("dead-old", "stale_dead"));
    }
    let (ok, stdout, stderr) = prune(&sandbox, &config, &["--apply"]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("1개 숨김 유지"), "{stdout}");

    // `--dry-run`과 `--apply`를 함께 쓸 수 없습니다.
    let (ok, _, stderr) = prune(&sandbox, &config, &["--dry-run", "--apply"]);
    assert!(!ok, "conflicting flags must fail");
    assert!(stderr.contains("cannot be used with"), "{stderr}");
}
