//! 토큰 사용량 수집 통합 테스트 (docs/tasks/m8.md §1.2·§1.5).
//!
//! 에이전트를 프로세스 안에서 돌리고(`ccwatch_agent::run`) 상대는 둘입니다.
//!
//! - **가짜 허브**(`FakeHub`): `127.0.0.1:0`에 띄운 아주 작은 HTTP 서버입니다. 받은
//!   요청의 본문을 그대로 남기고 끝점마다 정해 둔 상태 코드로 답합니다. **허브로
//!   나가는 본문 그 자체**를 보고, 실패(503·404)를 주입할 수 있습니다.
//! - **실제 허브**: 행이 `usage` 표에 어떻게 저장되는지를 봅니다.
//!
//! 기록 파일 조각은 손으로 만든 것이고 대화 글과 경로가 **일부러** 심어져 있습니다.
//! 허브로 가는 본문에 그 글자가 없는지가 이 파일의 가장 중요한 시험입니다. 실제
//! 기록 파일을 저장소에 넣지 않습니다.
//!
//! 실제 hook과 실제 바이너리를 함께 쓰는 시험은 `crates/ccwatch/tests/`에 있습니다.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use ccwatch_agent::AgentOptions;
use ccwatch_core::config::Config;
use ccwatch_core::envelope::ENVELOPE_VERSION;
use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::PROVIDER;
use ccwatch_core::envelope::Timestamp;
use ccwatch_hub::HostEntry;
use ccwatch_hub::HubConfig;
use ccwatch_hub::HubOptions;
use ccwatch_hub::serve;
use ccwatch_hub::sha256_hex;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

const TOKEN: &str = "agent-integration-token";
const HOST: &str = "mac-b";
const PID: u32 = 22_380;
const SESSION: &str = "caafa479-2eb5-46ea-a355-7cb7625fe2e2";
const MODEL: &str = "claude-opus-5-5";
/// 짧은 주기들입니다. 운영 값(1초·30초·1시간·60초·1초→60초)의 자릿수만 줄였습니다.
const POLL: Duration = Duration::from_millis(20);
const HEARTBEAT: Duration = Duration::from_millis(200);
const PRUNE: Duration = Duration::from_secs(3_600);
const USAGE: Duration = Duration::from_millis(40);
const BACKOFF_BASE: Duration = Duration::from_millis(20);
const BACKOFF_MAX: Duration = Duration::from_millis(100);
/// 어떤 일이 일어나기를 기다리는 상한입니다.
const PATIENCE: Duration = Duration::from_secs(10);

/// 심어 둔 글자들입니다. 허브로 가는 본문과 로그에 없어야 합니다.
const SECRETS: [&str; 4] = [
    "SECRET-CONVERSATION-TEXT",
    "secret-project",
    "secret_file.rs",
    "agent-a1.jsonl",
];

// ---- 가짜 허브 ----

/// 받은 요청 하나입니다.
#[derive(Debug, Clone)]
struct Request {
    method: String,
    path: String,
    body: String,
    /// 답한 상태 코드입니다.
    status: u16,
}

/// 가짜 허브가 돌아가는 동안 공유하는 상태입니다.
#[derive(Default)]
struct Shared {
    /// 받은 요청들입니다(차례대로).
    requests: Vec<Request>,
    /// 끝점 경로 → 앞으로 답할 상태 코드입니다. 비었으면 200입니다.
    script: HashMap<String, VecDeque<u16>>,
}

/// `127.0.0.1:0`에 띄운 가짜 허브입니다.
struct FakeHub {
    addr: std::net::SocketAddr,
    shared: Arc<Mutex<Shared>>,
    task: JoinHandle<()>,
}

impl FakeHub {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the loopback address");
        let addr = listener.local_addr().expect("an addr");
        let shared = Arc::new(Mutex::new(Shared::default()));
        let state = Arc::clone(&shared);
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let state = Arc::clone(&state);
                tokio::spawn(serve_connection(stream, state));
            }
        });
        Self { addr, shared, task }
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// `path`로 오는 요청에 답할 상태 코드를 차례로 적어 둡니다.
    fn script(&self, path: &str, statuses: &[u16]) {
        self.shared
            .lock()
            .expect("the shared state")
            .script
            .insert(path.to_owned(), statuses.iter().copied().collect());
    }

    /// 받은 요청 가운데 `path`로 온 `method` 요청의 본문들입니다.
    fn bodies(&self, method: &str, path: &str) -> Vec<String> {
        self.shared
            .lock()
            .expect("the shared state")
            .requests
            .iter()
            .filter(|request| request.method == method && request.path == path)
            .map(|request| request.body.clone())
            .collect()
    }

    /// 받은 요청 전부입니다.
    fn requests(&self) -> Vec<Request> {
        self.shared
            .lock()
            .expect("the shared state")
            .requests
            .clone()
    }
}

impl Drop for FakeHub {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// 연결 하나를 받아 요청마다 기록하고 답합니다. 연결은 다시 씁니다(keep-alive).
async fn serve_connection(mut stream: TcpStream, shared: Arc<Mutex<Shared>>) {
    let mut buffer: Vec<u8> = Vec::new();
    loop {
        let Some(head_end) = read_until_headers(&mut stream, &mut buffer).await else {
            return;
        };
        let head = String::from_utf8_lossy(&buffer[..head_end]).to_string();
        let content_length = head
            .lines()
            .filter_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .next()
            .unwrap_or(0);
        let body_end = head_end + 4 + content_length;
        while buffer.len() < body_end {
            let mut chunk = [0_u8; 16 * 1024];
            let read = match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(read) => read,
            };
            buffer.extend_from_slice(&chunk[..read]);
        }
        let body = String::from_utf8_lossy(&buffer[head_end + 4..body_end]).to_string();
        let mut line = head.lines().next().unwrap_or_default().split(' ');
        let method = line.next().unwrap_or_default().to_owned();
        let path = line.next().unwrap_or_default().to_owned();
        // 상태 코드: 정해 둔 것이 있으면 그것, 아니면 200입니다.
        let status = {
            let mut shared = shared.lock().expect("the shared state");
            shared
                .script
                .get_mut(&path)
                .and_then(|queue| queue.pop_front())
                .unwrap_or(200)
        };
        shared
            .lock()
            .expect("the shared state")
            .requests
            .push(Request {
                method: method.clone(),
                path: path.clone(),
                body: body.clone(),
                status,
            });
        let reply = if status == 200 {
            // 어느 끝점의 응답으로도 읽히는 글입니다(모르는 필드는 넘어갑니다).
            r#"{"inserted":0,"duplicates":0,"server_time":"2026-12-11T00:00:00.000Z","upserted":1}"#
        } else {
            r#"{"error":"injected failure"}"#
        };
        let reason = match status {
            200 => "OK",
            404 => "Not Found",
            _ => "Service Unavailable",
        };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: keep-alive\r\n\r\n{reply}",
            reply.len()
        );
        if stream.write_all(response.as_bytes()).await.is_err() {
            return;
        }
        buffer.drain(..body_end);
    }
}

/// 머리가 끝나는 곳을 찾을 때까지 읽습니다. 연결이 끊기면 `None`입니다.
async fn read_until_headers(stream: &mut TcpStream, buffer: &mut Vec<u8>) -> Option<usize> {
    loop {
        if let Some(at) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            return Some(at);
        }
        let mut chunk = [0_u8; 16 * 1024];
        let read = match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => return None,
            Ok(read) => read,
        };
        buffer.extend_from_slice(&chunk[..read]);
    }
}

// ---- 기기 ----

/// 에이전트의 state 디렉터리·토큰·설정과 기록 파일 조각을 갖춘 임시 공간입니다.
struct Device {
    _dir: tempfile::TempDir,
    state: PathBuf,
    home: PathBuf,
    /// 세션의 본문 기록 파일입니다.
    main: PathBuf,
    /// 세션의 서브에이전트 디렉터리입니다.
    subagents: PathBuf,
}

impl Device {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let state = dir.path().join("state");
        let home = dir.path().join("home");
        let projects = dir
            .path()
            .join("home/.claude/projects/-Users-me-secret-project");
        let main = projects.join(format!("{SESSION}.jsonl"));
        let subagents = projects.join(SESSION).join("subagents");
        std::fs::create_dir_all(&state).expect("state dir");
        std::fs::create_dir_all(subagents.join("model-calls")).expect("subagent dirs");
        Self {
            _dir: dir,
            state,
            home,
            main,
            subagents,
        }
    }

    /// 토큰 파일을 권한 `0600`으로 만들고 그 경로를 돌려줍니다.
    fn write_token(&self) -> PathBuf {
        let path = self.home.join("token");
        std::fs::write(&path, format!("{TOKEN}\n")).expect("token");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .expect("chmod 600");
        }
        path
    }

    /// hook이 세션의 기록 파일 경로를 적은 것으로 만듭니다.
    fn hooked(&self) -> &Self {
        assert!(
            ccwatch_agent::usage::paths::record(
                &self.state,
                SESSION,
                &self.main.display().to_string()
            )
            .expect("record the path"),
            "the hook writes the path once"
        );
        self
    }

    /// 이 기기의 에이전트 설정입니다. `extra`는 `[agent]` 표에 더할 줄입니다.
    fn options(&self, hub_url: String, extra: &str) -> AgentOptions {
        let token = self.write_token();
        let config = Config::from_toml(
            &format!(
                "host = '{HOST}'\n\n[agent]\nhub_url = '{hub_url}'\ntoken_file = '{}'\nheartbeat_secs = 1\nspool_keep_days = 0\n{extra}",
                token.display()
            ),
            HOST,
            &self.home,
        )
        .expect("a valid config");
        AgentOptions {
            poll_interval: POLL,
            heartbeat_interval: HEARTBEAT,
            prune_interval: PRUNE,
            usage_interval: USAGE,
            backoff_base: BACKOFF_BASE,
            backoff_max: BACKOFF_MAX,
            ..AgentOptions::from_config(&self.state, config, self.home.join("sessions"))
        }
    }

    fn spool(&self, name: &str) -> PathBuf {
        self.state.join("spool").join(name)
    }
}

/// 응답 줄 조각입니다. 내용 블록에 대화 글과 파일 경로가 심어져 있습니다.
fn assistant(id: &str, at: &str, input: u64, output: u64, sidechain: bool) -> String {
    json!({
        "parentUuid": "p",
        "isSidechain": sidechain,
        "cwd": "/Users/alice/secret-project",
        "sessionId": SESSION,
        "type": "assistant",
        "message": {
            "id": id,
            "model": MODEL,
            "role": "assistant",
            "content": [{
                "type": "tool_use",
                "name": "Edit",
                "input": {
                    "file_path": "/Users/alice/secret-project/src/secret_file.rs",
                    "old_string": "SECRET-CONVERSATION-TEXT",
                },
            }],
            "usage": {
                "input_tokens": input,
                "cache_creation_input_tokens": 49033,
                "cache_read_input_tokens": 41736,
                "output_tokens": output,
                "output_tokens_details": {"thinking_tokens": 284},
                "service_tier": "standard",
            },
        },
        "timestamp": at,
    })
    .to_string()
}

/// 사용자 줄 조각입니다(응답이 아니라 세지 않습니다).
fn user(text: &str, at: &str) -> String {
    json!({
        "type": "user",
        "isSidechain": false,
        "cwd": "/Users/alice/secret-project",
        "sessionId": SESSION,
        "message": {"role": "user", "content": text},
        "timestamp": at,
    })
    .to_string()
}

fn lines(parts: &[String]) -> String {
    let mut text = parts.join("\n");
    text.push('\n');
    text
}

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent dirs");
    }
    std::fs::write(path, text).expect("write a transcript snippet");
}

fn append(path: &Path, text: &str) {
    use std::io::Write as _;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .expect("open a transcript snippet");
    file.write_all(text.as_bytes())
        .expect("append a transcript snippet");
}

/// 묶음의 시각입니다(초 단위의 RFC 3339).
fn bucket(hour: u32) -> String {
    format!("2026-12-11T{hour:02}:00:00Z")
}

/// 허브로 가야 할 행 하나의 JSON입니다.
fn usage_row(source: &str, hour: u32, input: u64, output: u64, messages: u64) -> Value {
    json!({
        "session_id": SESSION,
        "model": MODEL,
        "source": source,
        "bucket": bucket(hour),
        "input": input,
        "output": output,
        "cache_creation": 49033 * messages,
        "cache_read": 41736 * messages,
        "thinking": 284 * messages,
        "messages": messages,
    })
}

// ---- 에이전트 ----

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

/// `condition`이 참이 될 때까지 기다립니다. 상한을 넘기면 실패합니다.
async fn wait_for(what: &str, mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(PATIENCE, async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

/// 잠시 기다립니다. "일어나지 않아야 하는 일"을 확인할 때 씁니다.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(400)).await;
}

/// 트리 안의 모든 키와 글자 값이 허용 목록 안에 있는지 확인합니다.
fn assert_only_allowed(node: &Value, keys: &[&str], texts: &[&str], where_: &str) {
    match node {
        Value::Object(map) => {
            for (name, value) in map {
                assert!(keys.contains(&name.as_str()), "{where_}: key {name:?}");
                assert_only_allowed(value, keys, texts, where_);
            }
        }
        Value::Array(items) => {
            for item in items {
                assert_only_allowed(item, keys, texts, where_);
            }
        }
        Value::String(text) => {
            assert!(texts.contains(&text.as_str()), "{where_}: text {text:?}");
        }
        Value::Number(_) | Value::Bool(_) | Value::Null => {}
    }
}

/// 허브로 가는 사용량 본문에 있어도 되는 키들입니다. 그 밖의 키는 어디에든 나오면
/// 안 됩니다.
const KEYS: [&str; 12] = [
    "host",
    "rows",
    "session_id",
    "model",
    "source",
    "bucket",
    "input",
    "output",
    "cache_creation",
    "cache_read",
    "thinking",
    "messages",
];

/// 사용량 본문에 있어도 되는 글자 값들입니다.
const TEXTS: [&str; 8] = [
    HOST,
    SESSION,
    MODEL,
    "main",
    "subagent",
    "2026-12-11T03:00:00Z",
    "2026-12-11T04:00:00Z",
    "2026-12-11T05:00:00Z",
];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_post_body_carries_only_ids_models_and_integers() {
    let hub = FakeHub::start().await;
    let device = Device::new();
    // 기록 파일 조각입니다. 같은 응답의 반복 줄, 응답이 아닌 줄, 깨진 줄이 섞여 있고
    // 대화 글과 경로가 심어져 있습니다.
    write(
        &device.main,
        &lines(&[
            user(
                "SECRET-CONVERSATION-TEXT: 이 파일을 고쳐 줘",
                "2026-12-11T03:05:00.000Z",
            ),
            "{\"type\":\"assistant\",\"broken\"".to_owned(),
            assistant("msg_1", "2026-12-11T03:10:00.000Z", 2, 341, false),
            assistant("msg_1", "2026-12-11T03:10:01.000Z", 2, 341, false),
            assistant("msg_2", "2026-12-11T03:59:59.999Z", 3, 10, false),
        ]),
    );
    write(
        &device.subagents.join("agent-a1.jsonl"),
        &lines(&[
            assistant("agent_a1", "2026-12-11T03:40:00.000Z", 6, 40, true),
            assistant("agent_a1", "2026-12-11T03:40:01.000Z", 6, 40, true),
            assistant("agent_a2", "2026-12-11T04:10:00.000Z", 7, 50, true),
        ]),
    );
    device.hooked();
    let agent = spawn_agent(device.options(hub.url(), ""));

    // 시작하자마자 그 세션을 살펴 묶음의 누계를 보냅니다.
    wait_for("the first usage POST", || {
        hub.bodies("POST", "/api/v1/usage").len() == 1
    })
    .await;
    let body = &hub.bodies("POST", "/api/v1/usage")[0];
    let json: Value = serde_json::from_str(body).expect("the body is JSON");
    assert_eq!(
        json,
        json!({
            "host": HOST,
            "rows": [
                usage_row("main", 3, 5, 351, 2),
                usage_row("subagent", 3, 6, 40, 1),
                usage_row("subagent", 4, 7, 50, 1),
            ],
        }),
        "반복 줄은 한 번만 세고 서브에이전트는 부모 세션의 subagent 묶음입니다"
    );

    // 기록 파일이 커지면 60초 살피기(여기서는 40ms)가 그 묶음의 새 누계를 보냅니다.
    append(
        &device.main,
        &lines(&[assistant("msg_3", "2026-12-11T03:50:00.000Z", 1, 1, false)]),
    );
    wait_for("the second usage POST", || {
        hub.bodies("POST", "/api/v1/usage").len() == 2
    })
    .await;
    let json: Value =
        serde_json::from_str(&hub.bodies("POST", "/api/v1/usage")[1]).expect("the body is JSON");
    assert_eq!(
        json,
        json!({
            "host": HOST,
            "rows": [usage_row("main", 3, 6, 352, 3)],
        }),
        "바뀐 묶음만, 누계로 보냅니다"
    );
    agent.stop().await;

    // 허브로 나간 모든 요청의 본문에 대화 글·경로·파일 이름이 없습니다. 이벤트·
    // 하트비트·사용량 모두입니다.
    for request in hub.requests() {
        for secret in SECRETS {
            assert!(
                !request.body.contains(secret),
                "{secret:?} leaked into {} {}: {}",
                request.method,
                request.path,
                request.body
            );
        }
    }
    let body = &hub.bodies("POST", "/api/v1/usage")[0];
    let tree: Value = serde_json::from_str(body).expect("the body is JSON");
    assert_only_allowed(&tree, &KEYS, &TEXTS, "the usage POST body");
    for word in [
        ".jsonl",
        "\"cwd\"",
        "\"path\"",
        "\"content\"",
        "\"message\"",
    ] {
        assert!(!body.contains(word), "{word:?} leaked: {body}");
    }
    // 상태 파일(기기 안)에는 경로가 있지만 그것은 기기를 떠나지 않습니다.
    let cursor = std::fs::read_to_string(
        device
            .state
            .join("usage/cursor")
            .join(format!("{SESSION}.json")),
    )
    .expect("a cursor file");
    assert!(cursor.contains("secret-project"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_post_is_sent_again_with_the_same_rows() {
    let hub = FakeHub::start().await;
    // 첫 사용량 요청은 503로 거절합니다(허브가 잠시 죽어 있던 상황).
    hub.script("/api/v1/usage", &[503]);
    let device = Device::new();
    write(
        &device.main,
        &lines(&[
            assistant("msg_1", "2026-12-11T03:10:00.000Z", 2, 341, false),
            assistant("msg_2", "2026-12-11T03:20:00.000Z", 3, 10, false),
        ]),
    );
    device.hooked();
    let agent = spawn_agent(device.options(hub.url(), ""));

    wait_for("the retry", || {
        hub.bodies("POST", "/api/v1/usage").len() == 2
    })
    .await;
    let bodies = hub.bodies("POST", "/api/v1/usage");
    assert_eq!(
        bodies[0], bodies[1],
        "실패한 행은 그대로 다시 보냅니다(별도의 spool이 필요 없습니다)"
    );
    let usage = hub
        .requests()
        .into_iter()
        .filter(|request| request.path == "/api/v1/usage")
        .map(|request| request.status)
        .collect::<Vec<_>>();
    assert_eq!(usage, [503, 200]);
    // 보내기가 풀린 뒤에는 같은 행을 되풀이하지 않습니다.
    settle().await;
    assert_eq!(hub.bodies("POST", "/api/v1/usage").len(), 2);
    agent.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_final_refusal_drops_the_rows_and_pauses_without_stopping_the_agent() {
    let hub = FakeHub::start().await;
    // 이 끝점이 없는 옛 허브의 모양입니다(404). 다시 보내도 같은 답입니다.
    hub.script("/api/v1/usage", &[404, 200]);
    let device = Device::new();
    write(
        &device.main,
        &lines(&[assistant(
            "msg_1",
            "2026-12-11T03:10:00.000Z",
            2,
            341,
            false,
        )]),
    );
    device.hooked();
    // 거절 동안에도 spool 배송은 그대로 갑니다.
    let now = Timestamp::now().unix_timestamp();
    let envelope = Envelope {
        v: ENVELOPE_VERSION,
        provider: PROVIDER.to_owned(),
        host: HOST.to_owned(),
        seq: 1,
        ts: Timestamp::from_unix_secs(now).expect("valid"),
        claude_pid: Some(PID),
        proc_start: None,
        parent_claude_pid: None,
        parent_proc_start: None,
        entrypoint: None,
        event: "Stop".to_owned(),
        session_id: SESSION.to_owned(),
        cwd: "/Users/alice/secret-project".to_owned(),
        data: serde_json::Map::new(),
    };
    write(
        &device.spool(&format!("{}.jsonl", envelope.ts.utc_date_compact())),
        &format!("{}\n", envelope.to_json_line().expect("serializable")),
    );
    let agent = spawn_agent(device.options(hub.url(), ""));

    wait_for("the ingested event", || {
        !hub.bodies("POST", "/api/v1/ingest").is_empty()
    })
    .await;
    wait_for("the refused usage POST", || {
        !hub.bodies("POST", "/api/v1/usage").is_empty()
    })
    .await;
    // 404 뒤에는 10분간 보내기를 쉽니다. 기다리는 행은 버려졌습니다.
    settle().await;
    settle().await;
    let usage = hub
        .requests()
        .into_iter()
        .filter(|request| request.path == "/api/v1/usage")
        .map(|request| request.status)
        .collect::<Vec<_>>();
    assert_eq!(usage, [404], "no retry after a final refusal");
    // 하트비트는 계속 나갑니다. 에이전트는 멈추지 않습니다.
    wait_for("a heartbeat", || {
        !hub.bodies("POST", "/api/v1/heartbeat").is_empty()
    })
    .await;
    agent.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_trigger_envelope_makes_the_collector_read_that_session_at_once() {
    let hub = FakeHub::start().await;
    let device = Device::new();
    write(
        &device.main,
        &lines(&[assistant(
            "msg_1",
            "2026-12-11T03:10:00.000Z",
            2,
            341,
            false,
        )]),
    );
    device.hooked();
    // 살피기 주기를 길게 해서 트리거 없이는 (시험 시간 안에) 다시 읽지 않게 합니다.
    let mut options = device.options(hub.url(), "");
    options.usage_interval = Duration::from_secs(3_600);
    let agent = spawn_agent(options);
    wait_for("the first usage POST", || {
        hub.bodies("POST", "/api/v1/usage").len() == 1
    })
    .await;

    // 기록 파일에 응답이 하나 더해졌습니다.
    append(
        &device.main,
        &lines(&[assistant("msg_2", "2026-12-11T03:50:00.000Z", 3, 10, false)]),
    );
    let envelope = |seq: u64, event: &str| Envelope {
        v: ENVELOPE_VERSION,
        provider: PROVIDER.to_owned(),
        host: HOST.to_owned(),
        seq,
        ts: Timestamp::now(),
        claude_pid: Some(PID),
        proc_start: None,
        parent_claude_pid: None,
        parent_proc_start: None,
        entrypoint: None,
        event: event.to_owned(),
        session_id: SESSION.to_owned(),
        cwd: "/Users/alice/secret-project".to_owned(),
        data: serde_json::Map::new(),
    };
    let spool = device.spool(&format!("{}.jsonl", Timestamp::now().utc_date_compact()));
    // 트리거가 아닌 봉투는 수집기를 깨우지 않습니다.
    write(
        &spool,
        &format!(
            "{}\n",
            envelope(1, "PreToolUse")
                .to_json_line()
                .expect("serializable")
        ),
    );
    wait_for("the ingested event", || {
        !hub.bodies("POST", "/api/v1/ingest").is_empty()
    })
    .await;
    settle().await;
    assert_eq!(hub.bodies("POST", "/api/v1/usage").len(), 1);

    // 트리거 봉투(`Stop`)를 보낸 직후 그 세션을 읽습니다.
    append(
        &spool,
        &format!(
            "{}\n",
            envelope(2, "Stop").to_json_line().expect("serializable")
        ),
    );
    wait_for("the second usage POST", || {
        hub.bodies("POST", "/api/v1/usage").len() == 2
    })
    .await;
    let json: Value =
        serde_json::from_str(&hub.bodies("POST", "/api/v1/usage")[1]).expect("the body is JSON");
    assert_eq!(json["rows"][0]["messages"], 2);
    assert_eq!(json["rows"][0]["input"], 5);
    agent.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turning_usage_off_leaves_the_transcripts_alone() {
    let hub = FakeHub::start().await;
    let device = Device::new();
    write(
        &device.main,
        &lines(&[assistant(
            "msg_1",
            "2026-12-11T03:10:00.000Z",
            2,
            341,
            false,
        )]),
    );
    // hook이 켜져 있을 때 적은 경로 파일이 남아 있어도 수집기는 돌지 않습니다.
    device.hooked();
    let agent = spawn_agent(device.options(hub.url(), "usage = false\n"));
    wait_for("a heartbeat", || {
        !hub.bodies("POST", "/api/v1/heartbeat").is_empty()
    })
    .await;
    settle().await;
    settle().await;
    assert!(hub.bodies("POST", "/api/v1/usage").is_empty());
    assert!(
        !device.state.join("usage/cursor").exists(),
        "상태 파일도 만들지 않습니다"
    );
    agent.stop().await;
}

// ---- 실제 허브 ----

/// `127.0.0.1:0`에 띄운 실제 허브입니다.
struct RealHub {
    handle: ccwatch_hub::HubHandle,
    /// 허브의 데이터베이스입니다. 시험이 별도의 연결로 읽습니다.
    db: PathBuf,
    /// 데이터베이스가 든 임시 공간입니다. 허브가 도는 동안 살아 있어야 합니다.
    _dir: tempfile::TempDir,
}

impl RealHub {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the loopback address");
        let addr = listener.local_addr().expect("an addr");
        let dir = tempfile::tempdir().expect("temp dir");
        let db = dir.path().join("hub.db");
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

    /// `usage` 표의 행을 (기기, 출처, 묶음, 입력, 출력, 응답 수)으로 돌려줍니다.
    fn usage_rows(&self) -> Vec<(String, String, String, i64, i64, i64)> {
        let Ok(conn) = rusqlite::Connection::open(&self.db) else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT host, source, bucket, input, output, messages FROM usage
             ORDER BY source, bucket",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })
        .expect("query")
        .map(|row| row.expect("a row"))
        .collect()
    }

    /// 기기가 hub에 `online`으로 보이는지입니다.
    fn online(&self) -> bool {
        let Ok(conn) = rusqlite::Connection::open(&self.db) else {
            return false;
        };
        conn.query_row(
            "SELECT COUNT(*) FROM hosts WHERE status = 'online'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .is_ok_and(|count| count == 1)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_real_hub_stores_the_bucket_totals_the_agent_sends() {
    let hub = RealHub::start().await;
    let device = Device::new();
    write(
        &device.main,
        &lines(&[
            assistant("msg_1", "2026-12-11T03:10:00.000Z", 2, 341, false),
            assistant("msg_1", "2026-12-11T03:10:01.000Z", 2, 341, false),
            assistant("msg_2", "2026-12-11T04:20:00.000Z", 3, 10, false),
        ]),
    );
    write(
        &device.subagents.join("agent-a1.jsonl"),
        &lines(&[assistant(
            "agent_a1",
            "2026-12-11T03:40:00.000Z",
            6,
            40,
            true,
        )]),
    );
    device.hooked();
    let agent = spawn_agent(device.options(hub.url(), ""));
    wait_for("the rows in the hub", || hub.usage_rows().len() == 3).await;
    agent.stop().await;
    let expected = [
        (
            HOST.to_owned(),
            "main".to_owned(),
            "2026-12-11T03:00:00.000Z".to_owned(),
            2,
            341,
            1,
        ),
        (
            HOST.to_owned(),
            "main".to_owned(),
            "2026-12-11T04:00:00.000Z".to_owned(),
            3,
            10,
            1,
        ),
        (
            HOST.to_owned(),
            "subagent".to_owned(),
            "2026-12-11T03:00:00.000Z".to_owned(),
            6,
            40,
            1,
        ),
    ];
    assert_eq!(
        hub.usage_rows(),
        expected,
        "같은 응답의 반복 줄은 한 번만 세고, 묶음 시각은 hub의 열 꼴로 저장됩니다"
    );

    // 에이전트를 다시 띄우면 모든 묶음을 다시 보냅니다(허브와 맞추기). 행은 누계라
    // 그대로입니다(덮어쓰기만).
    let agent = spawn_agent(device.options(hub.url(), ""));
    wait_for("the restarted agent", || hub.online()).await;
    settle().await;
    agent.stop().await;
    assert_eq!(hub.usage_rows(), expected);

    // 읽기 끝점이 그 합계를 기기별로 돌려줍니다. 기간은 시험용 시각을 덮도록 정합니다.
    let json: Value = reqwest::get(format!(
        "{}/api/v1/usage?from=2026-12-01T00:00:00Z&to=2027-01-01T00:00:00Z&group=model",
        hub.url()
    ))
    .await
    .expect("the report")
    .json()
    .await
    .expect("json");
    assert_eq!(json["groups"][0]["model"], MODEL);
    assert_eq!(
        counters(&json["total"]),
        [11, 391, 147_099, 125_208, 852, 3, 272_709]
    );
    hub.handle.stop().await.expect("a graceful stop");
}

/// 합계를 (입력, 출력, 캐시 생성, 캐시 읽기, 사고, 응답 수, 합계)으로 옮깁니다.
fn counters(json: &Value) -> Vec<u64> {
    [
        "input",
        "output",
        "cache_creation",
        "cache_read",
        "thinking",
        "messages",
        "total",
    ]
    .map(|key| {
        json[key]
            .as_u64()
            .unwrap_or_else(|| panic!("{key} in {json}"))
    })
    .to_vec()
}
