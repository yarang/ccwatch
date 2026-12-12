//! Mattermost 고정 상태 글 통합 테스트 (docs/tasks/m5-2.md §6-4, §6-1).
//!
//! 실제 허브(`serve`, `127.0.0.1:0`)와 `127.0.0.1:0`에 띄운 작은 axum 가짜
//! Mattermost를 놓고 실제 HTTP로 오가는 것을 봅니다. 작업자의 시간 논리(debounce·
//! 주기·다시 시도 간격)는 멈춘 시계로 `src/mattermost/status.rs`의 단위 시험이 봅니다.
//! 여기서는 짧은 시간만 씁니다.
//!
//! - 시작하자마자 `POST /api/v4/posts`(Bearer, 채널·본문) → `POST …/pin`이 나가고 글
//!   id가 데이터베이스의 `kv` 표에 남습니다.
//! - 상태가 바뀌면 저장된 글을 `PUT /api/v4/posts/{id}/patch`로 고칩니다. debounce 안의
//!   변화는 한 번에 합쳐지고, 본문이 같으면 보내지 않습니다.
//! - 404가 오면 새 글을 만듭니다. 302는 따라가지 않고 실패로 봅니다.
//! - 허브를 다시 시작하면 같은 글을 고칩니다(새로 만들지 않습니다).
//! - 봇 토큰 파일 권한이 느슨하면 허브가 시작하지 않습니다. 봇 토큰은 로그 어디에도
//!   새지 않고, 401에는 "봇 토큰이 맞지 않습니다" 경고가 남습니다.
//!
//! 글 머리의 "갱신" 시각은 `allowed_user_ids`의 첫 사용자의 시간대로 적습니다(M5 4단계).
//! 이 파일의 가짜 Mattermost는 사용자 프로필 조회(`GET /api/v4/users/{id}`)에 404로
//! 답하므로 허브는 대체 시간대 `UTC`로 적습니다. 사용자의 시간대를 읽는 경로는
//! `tests/mattermost_timezone.rs`가 봅니다.
//!
//! 비밀 파일의 권한을 검사하는 일은 POSIX 권한이 있는 플랫폼에서만 의미가 있어
//! 이 파일 전체가 유닉스 전용입니다.

#![cfg(unix)]

use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::Once;
use std::sync::OnceLock;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::Uri;
use axum::response::IntoResponse;
use axum::response::Response;
use ccwatch_core::envelope::ENVELOPE_VERSION;
use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::PROVIDER;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::HEARTBEAT_VERSION;
use ccwatch_core::wire::short_id;
use ccwatch_hub::HostEntry;
use ccwatch_hub::HubConfig;
use ccwatch_hub::HubHandle;
use ccwatch_hub::HubOptions;
use ccwatch_hub::MattermostConfig;
use ccwatch_hub::MattermostStatusConfig;
use ccwatch_hub::StatusOptions;
use ccwatch_hub::serve;
use ccwatch_hub::sha256_hex;
use serde_json::Value;
use serde_json::json;
use time::Duration as TimeDuration;
use time::PrimitiveDateTime;
use time::format_description;
use time::macros::format_description;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

/// 봇 토큰입니다. 로그·응답·오류 어디에도 새면 안 됩니다.
const BOT_TOKEN: &str = "mm-status-SECRET-bot-token";
/// 봇 토큰을 실은 머리글입니다.
const BEARER: &str = "Bearer mm-status-SECRET-bot-token";
/// 슬래시 명령 토큰입니다. `[mattermost]` 표의 필수 키라 함께 둡니다.
const COMMAND_TOKEN: &str = "mm-status-SECRET-command-token";
/// 고정 글을 올리는 채널입니다(명세 §1의 예시).
const CHANNEL: &str = "chan01example0000000000001";
const MAC_B: &str = "mac-b";
const TOKEN_MAC_B: &str = "token-for-mac-b";
const MAC_B_AUTH: (&str, &str) = ("authorization", "Bearer token-for-mac-b");
/// `kv` 표에 고정 글의 id가 든 키입니다(docs/tasks/m5-2.md §2).
const KV_POST_ID: &str = "mattermost.status.post_id";
/// `kv` 표에 그 글의 채널이 든 키입니다.
const KV_CHANNEL_ID: &str = "mattermost.status.channel_id";
/// 무엇을 기다리는 상한입니다. 시험이 여럿이 함께 돌므로 넉넉히 둡니다.
const PATIENCE: Duration = Duration::from_secs(20);
/// 시험이 쓰는 debounce입니다.
const DEBOUNCE_MS: i64 = 150;
/// 시험이 쓰는 다시 시도 간격입니다(60밀리초, 상한 120밀리초).
const RETRY: Duration = Duration::from_millis(60);
const RETRY_MAX: Duration = Duration::from_millis(120);

const STAMP: &[format_description::FormatItem] =
    format_description!("[year]-[month]-[day] [hour]:[minute]");

// ---- 로그 잡기 ----

/// 잡은 로그입니다. 모든 수준(DEBUG·TRACE 포함)을 담습니다.
static LOGS: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
static INSTALL_LOGS: Once = Once::new();
static LOGS_ARE_OURS: AtomicBool = AtomicBool::new(false);

/// 전역 구독자를 한 번만 설치하고 잡은 로그의 버퍼를 돌려줍니다(`tests/notify.rs`와
/// 같은 방식).
fn capture_logs() -> Arc<Mutex<Vec<u8>>> {
    let logs = Arc::clone(LOGS.get_or_init(|| Arc::new(Mutex::new(Vec::new()))));
    INSTALL_LOGS.call_once(|| {
        let buffer = Arc::clone(&logs);
        let layer = tracing_subscriber::fmt::layer()
            .with_target(false)
            .with_writer(move || LogWriter(Arc::clone(&buffer)));
        let installed = tracing_subscriber::registry()
            .with(layer)
            .try_init()
            .is_ok();
        LOGS_ARE_OURS.store(installed, Ordering::SeqCst);
    });
    logs
}

/// 로그 한 줄을 버퍼에 씁니다.
struct LogWriter(Arc<Mutex<Vec<u8>>>);

impl io::Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `from`부터 잡은 로그입니다.
fn logs_since(logs: &Arc<Mutex<Vec<u8>>>, from: usize) -> String {
    let captured = logs.lock().unwrap_or_else(PoisonError::into_inner).clone();
    String::from_utf8_lossy(&captured[from.min(captured.len())..]).into_owned()
}

/// 로그 잡기가 돌아가는지 확인하고 시작 위치를 돌려줍니다.
fn log_mark() -> (Arc<Mutex<Vec<u8>>>, usize) {
    let logs = capture_logs();
    assert!(
        LOGS_ARE_OURS.load(Ordering::SeqCst),
        "our capture must be the global subscriber, or this test proves nothing"
    );
    let before = logs.lock().unwrap_or_else(PoisonError::into_inner).len();
    (logs, before)
}

// ---- 가짜 Mattermost ----

/// Mattermost 끝점의 종류입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Endpoint {
    /// `POST /api/v4/posts`: 새 글입니다.
    Create,
    /// `PUT /api/v4/posts/{id}/patch`: 글을 고칩니다.
    Patch,
    /// `POST /api/v4/posts/{id}/pin`: 글을 고정합니다.
    Pin,
    /// 그 밖의 요청입니다(예: 리다이렉트를 따라갔다면 오는 `/elsewhere`, 사용자 프로필
    /// 조회 `GET /api/v4/users/{id}`). 이 가짜는 여기에 404로 답합니다.
    Other,
}

impl Endpoint {
    /// 메서드와 경로로 끝점을 가립니다.
    fn of(method: &Method, path: &str) -> Self {
        match (method, path) {
            (&Method::POST, "/api/v4/posts") => Self::Create,
            (&Method::PUT, path)
                if path.starts_with("/api/v4/posts/") && path.ends_with("/patch") =>
            {
                Self::Patch
            }
            (&Method::POST, path)
                if path.starts_with("/api/v4/posts/") && path.ends_with("/pin") =>
            {
                Self::Pin
            }
            _ => Self::Other,
        }
    }
}

/// 가짜 서버가 끝점에 내는 답입니다. (401은 결정표가 아니라 `Authorization` 머리글이
/// 맞지 않을 때 냅니다.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    /// 정상입니다(만들기 201, 나머지 200).
    Ok,
    /// 404입니다. 글이 없습니다.
    NotFound,
    /// 302 `/elsewhere`입니다. 허브가 따라가면 `/elsewhere`로 요청이 옵니다.
    Redirect,
}

/// 가짜 Mattermost가 받은 요청 하나입니다.
#[derive(Debug, Clone)]
struct Received {
    method: Method,
    path: String,
    /// `Authorization` 머리글 값입니다. 없으면 `None`입니다.
    authorization: Option<String>,
    content_type: Option<String>,
    /// JSON 본문입니다. 본문이 없거나 JSON이 아니면 `Null`입니다.
    body: Value,
    /// 도착한 시각입니다.
    at: Instant,
}

impl Received {
    /// 본문의 글(`message`)입니다.
    fn message(&self) -> &str {
        self.body["message"].as_str().unwrap_or_default()
    }
}

struct FakeState {
    /// 맞는 봇 토큰입니다. 다른 `Authorization` 머리글은 401로 답합니다.
    expected_token: String,
    received: Mutex<Vec<Received>>,
    /// 끝점별로 차례로 내는 답입니다. 그 끝점의 앞 항목을 하나씩 씁니다. 비면
    /// 정상입니다.
    script: Mutex<VecDeque<(Endpoint, Answer)>>,
    /// 다음 새 글의 번호입니다.
    next_id: AtomicU64,
}

/// Mattermost의 오류 응답 본문입니다.
fn error(status: StatusCode, id: &str, message: &str) -> Response {
    (
        status,
        Json(json!({
            "id": id,
            "message": message,
            "status_code": status.as_u16(),
            "is_oauth": false,
        })),
    )
        .into_response()
}

/// 가짜 Mattermost의 끝점입니다. 요청을 기록한 뒤 결정표대로 답합니다.
async fn receive(
    State(state): State<Arc<FakeState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().to_owned();
    let endpoint = Endpoint::of(&method, &path);
    let text = String::from_utf8_lossy(&body).into_owned();
    let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    state
        .received
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(Received {
            method: method.clone(),
            path: path.clone(),
            authorization: header("authorization"),
            content_type: header("content-type"),
            body: body.clone(),
            at: Instant::now(),
        });
    let expected = format!("Bearer {}", state.expected_token);
    if header("authorization").as_deref() != Some(expected.as_str()) {
        return error(
            StatusCode::UNAUTHORIZED,
            "api.context.session_expired.app_error",
            "Invalid or expired session, please login again.",
        );
    }
    let answer = {
        let mut script = state.script.lock().unwrap_or_else(PoisonError::into_inner);
        // 그 끝점의 결정 중 앞의 하나를 씁니다. 다른 끝점의 결정은 그대로 둡니다.
        script
            .iter()
            .position(|(at, _)| *at == endpoint)
            .and_then(|index| script.remove(index))
            .map_or(Answer::Ok, |(_, answer)| answer)
    };
    let post_id = path
        .trim_start_matches("/api/v4/posts/")
        .trim_end_matches("/patch")
        .trim_end_matches("/pin")
        .to_owned();
    match (endpoint, answer) {
        (Endpoint::Create, Answer::Ok) => {
            let n = state.next_id.fetch_add(1, Ordering::SeqCst) + 1;
            let post = json!({
                "id": format!("post{n}"),
                "create_at": 0,
                "update_at": 0,
                "edit_at": 0,
                "delete_at": 0,
                "is_pinned": false,
                "user_id": "botuser00000000000000000",
                "channel_id": body["channel_id"],
                "root_id": "",
                "message": body["message"],
                "type": "",
            });
            (StatusCode::CREATED, Json(post)).into_response()
        }
        (Endpoint::Patch, Answer::Ok) => (
            StatusCode::OK,
            Json(json!({ "id": post_id, "message": body["message"], "is_pinned": true })),
        )
            .into_response(),
        (Endpoint::Pin, Answer::Ok) => {
            (StatusCode::OK, Json(json!({ "status": "OK" }))).into_response()
        }
        (_, Answer::NotFound) => error(
            StatusCode::NOT_FOUND,
            "app.post.get.app_error",
            "We could not find the post.",
        ),
        (_, Answer::Redirect) => (
            StatusCode::FOUND,
            [("location", "/elsewhere")],
            String::new(),
        )
            .into_response(),
        (Endpoint::Other, Answer::Ok) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `127.0.0.1:0`의 가짜 Mattermost입니다. 버리면 서버를 멈춥니다.
struct FakeMattermost {
    state: Arc<FakeState>,
    /// `http://127.0.0.1:<port>`입니다.
    url: String,
    task: Option<JoinHandle<()>>,
}

impl FakeMattermost {
    /// 봇 토큰이 `expected_token`인 서버를 띄웁니다. 다른 토큰으로 온 요청은 401로
    /// 답합니다.
    async fn spawn(expected_token: &str) -> Self {
        let state = Arc::new(FakeState {
            expected_token: expected_token.to_owned(),
            received: Mutex::new(Vec::new()),
            script: Mutex::new(VecDeque::new()),
            next_id: AtomicU64::new(0),
        });
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the loopback address");
        let addr = listener.local_addr().expect("an addr");
        let app = Router::new()
            .fallback(receive)
            .with_state(Arc::clone(&state));
        let task = tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app).await {
                tracing::warn!(error = %err, "the fake Mattermost stopped");
            }
        });
        Self {
            state,
            url: format!("http://{addr}"),
            task: Some(task),
        }
    }

    /// 앞으로 `endpoint`로 오는 요청이 이 답들로 차례로 응답받게 합니다.
    fn script(&self, answers: &[(Endpoint, Answer)]) {
        self.state
            .script
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(answers.iter().copied());
    }

    /// 받은 요청 가운데 `endpoint`로 온 것들입니다.
    fn of(&self, endpoint: Endpoint) -> Vec<Received> {
        self.state
            .received
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|request| Endpoint::of(&request.method, &request.path) == endpoint)
            .cloned()
            .collect()
    }

    /// 받은 요청 전부입니다.
    fn all(&self) -> Vec<Received> {
        self.state
            .received
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 받은 요청 가운데 경로가 `path`인 것이 있는지입니다.
    fn saw_path(&self, path: &str) -> bool {
        self.all().iter().any(|request| request.path == path)
    }
}

impl Drop for FakeMattermost {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// `endpoint`로 온 요청이 `n`개가 될 때까지 기다립니다.
async fn wait_count(mm: &FakeMattermost, what: &str, endpoint: Endpoint, n: usize) {
    tokio::time::timeout(PATIENCE, async {
        while mm.of(endpoint).len() < n {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "timed out waiting for {what}; the fake Mattermost got {:?}",
            mm.all()
                .iter()
                .map(|request| (request.method.clone(), request.path.clone()))
                .collect::<Vec<_>>()
        )
    });
}

/// `duration` 동안 `condition`이 계속 참인지 봅니다.
async fn assert_stays(what: &str, duration: Duration, mut condition: impl FnMut() -> bool) {
    let started = Instant::now();
    while started.elapsed() < duration {
        assert!(condition(), "not true the whole time: {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(condition(), "not true at the end: {what}");
}

// ---- 도구: 설정·허브·기기 요청 ----

/// 앞 차례가 쓰기 권한을 걷었을 수 있으니 파일을 새로 만듭니다.
fn write_secret(path: &Path, text: &str, mode: u32) {
    use std::os::unix::fs::PermissionsExt;

    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => panic!("remove the old secret: {err}"),
    }
    std::fs::write(path, text).expect("write the secret");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
}

/// 시험 하나가 쓰는 임시 공간입니다: 데이터베이스와 비밀 파일 두 개.
struct Parts {
    _dir: tempfile::TempDir,
    db: PathBuf,
    bot_token_file: PathBuf,
    command_token_file: PathBuf,
}

/// 비밀 파일 두 개(0600)를 둔 공간입니다.
fn parts() -> Parts {
    let dir = tempfile::tempdir().expect("temp dir");
    let bot_token_file = dir.path().join("mattermost-bot-token");
    let command_token_file = dir.path().join("mattermost-command-token");
    write_secret(&bot_token_file, &format!("  {BOT_TOKEN}\n"), 0o600);
    write_secret(&command_token_file, COMMAND_TOKEN, 0o600);
    let db = dir.path().join("hub.db");
    Parts {
        _dir: dir,
        db,
        bot_token_file,
        command_token_file,
    }
}

/// 고정 상태 글이 켜진 허브 설정입니다. 주기는 시험 도중에 울리지 않게 길게 둡니다.
fn config(parts: &Parts, api_url: &str, channel: &str) -> HubConfig {
    HubConfig {
        listen: "127.0.0.1:9".parse().expect("addr"),
        db: parts.db.clone(),
        idle_after: TimeDuration::seconds(1_800),
        hosts: vec![HostEntry {
            name: MAC_B.to_owned(),
            token_sha256: sha256_hex(TOKEN_MAC_B),
        }],
        notify: None,
        dist: None,
        mattermost: Some(MattermostConfig {
            command_token_file: parts.command_token_file.clone(),
            allowed_user_ids: vec!["user01example0000000000001".to_owned()],
            // 대체 시간대입니다(M5 4단계). 적지 않았을 때의 기본값과 같습니다.
            timezone: "UTC".to_owned(),
            status: Some(MattermostStatusConfig {
                api_url: api_url.to_owned(),
                bot_token_file: parts.bot_token_file.clone(),
                channel_id: channel.to_owned(),
                // 운영 범위(5초~10분) 밖의 짧은 값입니다. 시험이 직접 만드는 설정이라
                // TOML 검사를 거치지 않습니다.
                debounce: TimeDuration::milliseconds(DEBOUNCE_MS),
                refresh: TimeDuration::seconds(3_600),
            }),
            // 글의 버튼(M5 3단계)은 `tests/mattermost_actions.rs`가 봅니다.
            actions: None,
        }),
        usage: ccwatch_hub::UsageConfig::default(),
    }
}

/// 다시 시도 간격을 줄인 허브 선택 사항입니다.
fn options() -> HubOptions {
    HubOptions {
        mattermost_status: StatusOptions {
            retry: RETRY,
            retry_max: RETRY_MAX,
        },
        ..HubOptions::default()
    }
}

/// `127.0.0.1:0`에 묶인 리스너입니다.
async fn loopback() -> TcpListener {
    TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the loopback address")
}

/// 허브를 띄웁니다.
async fn start(config: HubConfig) -> HubHandle {
    serve(loopback().await, config, options())
        .await
        .expect("the hub starts")
}

/// 봉투의 일련 번호를 돌립니다. 같은 기기에서 같은 `seq`는 중복으로 버려지므로 봉투마다
/// 새 번호를 씁니다.
fn next_seq() -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    SEQ.fetch_add(1, Ordering::SeqCst)
}

/// 살아 있는 세션 하나의 봉투 둘입니다. 이벤트 시각이 3일 반 전이라 상태가 된 때는
/// 시험 도중에 글의 "지속"이 바뀌지 않습니다.
fn start_of(session: &str) -> Vec<Envelope> {
    let old = Timestamp::from_unix_secs(Timestamp::now().unix_timestamp() - 3 * 86_400 - 1_800)
        .expect("a time");
    let envelope = |seq: u64, event: &str, data: Value| Envelope {
        v: ENVELOPE_VERSION,
        provider: PROVIDER.to_owned(),
        host: MAC_B.to_owned(),
        seq,
        ts: old,
        claude_pid: Some(22_380),
        proc_start: None,
        parent_claude_pid: None,
        parent_proc_start: None,
        entrypoint: None,
        event: event.to_owned(),
        session_id: session.to_owned(),
        cwd: "/opt/repos/ccwatch".to_owned(),
        data: data.as_object().cloned().unwrap_or_default(),
    };
    vec![
        envelope(next_seq(), "SessionStart", json!({"source": "startup"})),
        envelope(next_seq(), "UserPromptSubmit", json!({})),
    ]
}

/// 떠 있는 허브에 요청을 보내는 도구입니다.
struct Device {
    base: String,
    client: reqwest::Client,
}

impl Device {
    fn new(hub: &HubHandle) -> Self {
        Self {
            base: format!("http://{}", hub.local_addr),
            client: reqwest::Client::new(),
        }
    }

    /// 기기 토큰으로 JSON 본문을 보냅니다. 성공(200)이어야 합니다.
    async fn post(&self, path: &str, body: &Value) {
        let response = self
            .client
            .post(format!("{}{path}", self.base))
            .header(MAC_B_AUTH.0, MAC_B_AUTH.1)
            .json(body)
            .send()
            .await
            .expect("the hub answers");
        let status = response.status();
        let text = response.text().await.expect("a body");
        assert_eq!(status, reqwest::StatusCode::OK, "{path}: {text}");
    }

    /// 기기에서 세션 하나를 알립니다. 저장소에 `session` 메시지가 납니다.
    async fn add_session(&self, session: &str) {
        let body = json!({"host": MAC_B, "events": start_of(session)});
        self.post("/api/v1/ingest", &body).await;
    }

    /// 프로세스가 없는 하트비트입니다. 기기가 처음 보고되면 `host` 메시지가 납니다.
    /// 세션은 그대로라 글의 본문은 바뀌지 않습니다.
    async fn heartbeat(&self) {
        let body = json!({
            "v": HEARTBEAT_VERSION,
            "host": MAC_B,
            "ts": "2026-12-09T00:00:00.000Z",
            "agent_version": "0.1.0",
            "capabilities": {"remote_actions": [], "tmux": false},
            "processes": [],
        });
        self.post("/api/v1/heartbeat", &body).await;
    }
}

/// 데이터베이스의 `kv` 표에서 `key`의 값입니다.
fn kv(db: &Path, key: &str) -> Option<String> {
    let conn = rusqlite::Connection::open(db).expect("open the database");
    conn.query_row("SELECT value FROM kv WHERE key = ?1", [key], |row| {
        row.get(0)
    })
    .ok()
}

/// JSON 객체의 키 목록입니다(적힌 순서대로).
fn keys(object: &serde_json::Map<String, Value>) -> Vec<&str> {
    object.keys().map(String::as_str).collect()
}

/// `YYYY-MM-DD HH:MM`을 분 단위 정수로 바꿉니다(시간대 없는 벽시계 그대로). 읽을 수
/// 없으면 `None`입니다.
fn minutes(stamp: &str) -> Option<i64> {
    let wall_clock = PrimitiveDateTime::parse(stamp, STAMP).ok()?;
    Some(wall_clock.assume_utc().unix_timestamp() / 60)
}

/// 글의 첫 줄이 "갱신 <지금 UTC>"인지 확인하고 본문의 나머지 줄을 돌려줍니다.
///
/// 이 가짜는 첫 사용자의 프로필 조회에 답하지 않으므로 허브는 대체 시간대 `UTC`로
/// 적습니다(M5 4단계).
fn check_time_line(message: &str) -> Vec<&str> {
    let mut lines = message.lines();
    let first = lines.next().expect("a first line");
    let rest = lines.collect::<Vec<_>>();
    let stamp = first
        .strip_prefix("#### 📋 현재 세션 — 갱신 ")
        .and_then(|rest| rest.strip_suffix(" UTC"))
        .unwrap_or_else(|| panic!("unexpected first line: {first:?} in {message}"));
    // 분 단위로 적습니다. 허브가 쓴 때와 시험이 본 때 사이에 분이 바뀔 수 있습니다.
    // 시각은 시간대의 벽시계 그대로 적히므로 지금도 같은 시간대의 벽시계로 셉니다.
    let now = Timestamp::now().unix_timestamp() / 60;
    assert!(
        minutes(stamp).is_some_and(|written| (written - now).abs() <= 1),
        "the time line must be now in UTC: {stamp:?} is {:?} minutes, now is about {now} minutes past the epoch",
        minutes(stamp)
    );
    rest
}

// ---- §6-4 실제 HTTP ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_hub_creates_pins_and_patches_the_post_through_the_real_api() {
    let (logs, before) = log_mark();
    let parts = parts();
    let mm = FakeMattermost::spawn(BOT_TOKEN).await;
    let config = config(&parts, &mm.url, CHANNEL);
    let hub = start(config.clone()).await;
    let device = Device::new(&hub);

    // 1. 시작하자마자 새 글을 올리고 고정합니다.
    wait_count(&mm, "the post to be created", Endpoint::Create, 1).await;
    wait_count(&mm, "the post to be pinned", Endpoint::Pin, 1).await;
    let create = mm.of(Endpoint::Create).remove(0);
    assert_eq!(create.method, Method::POST);
    assert_eq!(create.path, "/api/v4/posts");
    assert_eq!(create.authorization.as_deref(), Some(BEARER));
    assert_eq!(create.content_type.as_deref(), Some("application/json"));
    assert_eq!(
        keys(create.body.as_object().expect("a JSON object")),
        ["channel_id", "message"],
        "the body has exactly the two keys of the spec"
    );
    assert_eq!(create.body["channel_id"], CHANNEL);
    assert_eq!(
        create.body["id"],
        Value::Null,
        "no id is sent when creating"
    );
    let pin = mm.of(Endpoint::Pin).remove(0);
    assert_eq!(
        (pin.method.as_str(), pin.path.as_str()),
        ("POST", "/api/v4/posts/post1/pin")
    );
    assert_eq!(pin.authorization.as_deref(), Some(BEARER));
    assert_eq!(pin.body, Value::Null, "pinning sends no body");
    assert_eq!(kv(&parts.db, KV_POST_ID).as_deref(), Some("post1"));
    assert_eq!(kv(&parts.db, KV_CHANNEL_ID).as_deref(), Some(CHANNEL));

    // 글의 모양입니다. 세션이 없으면 표 대신 "없습니다"입니다.
    let rest = check_time_line(create.message());
    assert_eq!(
        rest,
        [
            "**진행 중 0개**",
            "진행 중인 세션이 없습니다.",
            "_`/ccw ls`·`/ccw show <id>`로 자세히 볼 수 있습니다._",
        ]
    );
    assert!(!create.message().ends_with('\n'));

    // 2. 저장소에 변화가 생겨도 본문이 같으면 보내지 않습니다.
    device.heartbeat().await;
    assert_stays(
        "no patch while the body is unchanged",
        Duration::from_millis(700),
        || mm.of(Endpoint::Patch).is_empty(),
    )
    .await;

    // 3. debounce 안에 상태가 세 번 바뀌면 한 번만 고칩니다.
    device
        .add_session("0b1d96c1-2222-4333-8444-555566667777")
        .await;
    device
        .add_session("bbbb2222-2222-4333-8444-555566667777")
        .await;
    device
        .add_session("cccc3333-2222-4333-8444-555566667777")
        .await;
    wait_count(&mm, "the merged patch", Endpoint::Patch, 1).await;
    let patch = mm.of(Endpoint::Patch).remove(0);
    assert_eq!(patch.method, Method::PUT);
    assert_eq!(patch.path, "/api/v4/posts/post1/patch");
    assert_eq!(patch.authorization.as_deref(), Some(BEARER));
    assert_eq!(patch.content_type.as_deref(), Some("application/json"));
    assert_eq!(
        keys(patch.body.as_object().expect("a JSON object")),
        ["message"],
        "the body has exactly the one key of the spec"
    );
    let rest = check_time_line(patch.message());
    assert_eq!(
        rest[0], "**진행 중 3개** · 🔵 작업 중 3",
        "the heartbeat above made the host online, so its sessions show their own state"
    );
    // 표의 한 행입니다. 칸은 `ls`와 같습니다(홈 아래가 아닌 cwd라 프로젝트는
    // `opt/repos`, 프롬프트가 없어 `-`, 지속은 3일 반 전부터).
    assert!(
        patch
            .message()
            .contains("| 🔵 작업 중 | mac-b | opt/repos | `0b1d96c1` | - | 3일 |"),
        "{}",
        patch.message()
    );
    assert_eq!(
        patch.message().lines().count(),
        1 + 1 + 2 + 3 + 1,
        "{}",
        patch.message()
    );
    for session in [
        "0b1d96c1-2222-4333-8444-555566667777",
        "bbbb2222-2222-4333-8444-555566667777",
        "cccc3333-2222-4333-8444-555566667777",
    ] {
        assert!(
            patch
                .message()
                .contains(&format!("`{}`", short_id(session))),
            "{} is missing: {}",
            short_id(session),
            patch.message()
        );
    }
    assert_stays(
        "one patch for three changes",
        Duration::from_millis(500),
        || mm.of(Endpoint::Patch).len() == 1,
    )
    .await;

    // 4. 글이 지워졌다면(404) 같은 자리에서 바로 새 글을 올립니다.
    mm.script(&[(Endpoint::Patch, Answer::NotFound)]);
    device
        .add_session("dddd4444-2222-4333-8444-555566667777")
        .await;
    wait_count(&mm, "the replacement to be pinned", Endpoint::Pin, 2).await;
    let patches = mm.of(Endpoint::Patch);
    assert_eq!(
        patches.len(),
        2,
        "the deleted post is patched once, then replaced"
    );
    assert_eq!(patches[1].path, "/api/v4/posts/post1/patch");
    let creates = mm.of(Endpoint::Create);
    assert_eq!(creates.len(), 2);
    assert_eq!(creates[1].body["channel_id"], CHANNEL);
    assert!(
        creates[1].message().contains("`dddd4444`"),
        "{}",
        creates[1].message()
    );
    let pins = mm.of(Endpoint::Pin);
    let pinned: Vec<&str> = pins.iter().map(|request| request.path.as_str()).collect();
    assert_eq!(
        pinned,
        ["/api/v4/posts/post1/pin", "/api/v4/posts/post2/pin"]
    );
    assert_eq!(kv(&parts.db, KV_POST_ID).as_deref(), Some("post2"));
    assert_eq!(kv(&parts.db, KV_CHANNEL_ID).as_deref(), Some(CHANNEL));

    // 5. 리다이렉트는 따라가지 않습니다. 실패로 봅니다. 302는 글을 고치는 다른
    //    끝점으로 넘기는 데 쓰일 수 있어, 토큰을 실은 채 따라가면 안 됩니다.
    mm.script(&[(Endpoint::Patch, Answer::Redirect)]);
    device
        .add_session("eeee5555-2222-4333-8444-555566667777")
        .await;
    wait_count(&mm, "the redirected patch", Endpoint::Patch, 3).await;
    wait_count(&mm, "the retry after the redirect", Endpoint::Patch, 4).await;
    let patches = mm.of(Endpoint::Patch);
    assert!(
        patches[3].at.duration_since(patches[2].at) >= RETRY.mul_f64(0.8),
        "the retry waits for the backoff: {:?}",
        patches[3].at.duration_since(patches[2].at)
    );
    assert!(
        patches[3].message().contains("`eeee5555`"),
        "{}",
        patches[3].message()
    );
    assert!(!mm.saw_path("/elsewhere"), "a redirect is not followed");
    assert_stays(
        "nothing after the retry",
        Duration::from_millis(300),
        || mm.of(Endpoint::Patch).len() == 4,
    )
    .await;
    let fresh = logs_since(&logs, before);
    assert!(
        fresh.contains("cannot update the Mattermost status post; retrying"),
        "the capture must see the hub's own warning; got: {fresh}"
    );
    assert!(
        fresh.contains("HTTP 302"),
        "the kind of failure is logged: {fresh}"
    );

    // 6. 허브를 다시 시작하면 저장된 글을 고칩니다. 새로 만들지 않습니다.
    hub.stop().await.expect("a graceful stop");
    let hub = start(config).await;
    wait_count(&mm, "the patch after the restart", Endpoint::Patch, 5).await;
    assert_eq!(mm.of(Endpoint::Create).len(), 2, "no third post");
    assert_eq!(mm.of(Endpoint::Patch)[4].path, "/api/v4/posts/post2/patch");
    hub.stop().await.expect("a graceful stop");

    // 7. 로그에는 시간들만 남고 토큰·주소는 없습니다.
    let fresh = logs_since(&logs, before);
    assert!(
        fresh.contains("keeping a pinned status post on Mattermost"),
        "the capture must see the hub's own start log; got: {fresh}"
    );
    for never in [BOT_TOKEN, "SECRET", "/api/v4/"] {
        assert!(
            !fresh.contains(never),
            "{never:?} leaked into the logs:\n{fresh}"
        );
    }
}

// ---- 401 ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejected_bot_token_is_reported_and_backs_off() {
    let (logs, before) = log_mark();
    let parts = parts();
    // 서버는 다른 토큰을 기다립니다. 허브의 봇 토큰은 401로 거절됩니다.
    let mm = FakeMattermost::spawn("the-token-the-server-knows").await;
    let hub = start(config(&parts, &mm.url, CHANNEL)).await;

    // 실패하면 다시 시도하되 간격이 늘어납니다(60밀리초 → 120밀리초 → 상한).
    wait_count(&mm, "four refused attempts", Endpoint::Create, 4).await;
    let creates = mm.of(Endpoint::Create);
    for request in &creates {
        assert_eq!(
            request.authorization.as_deref(),
            Some(BEARER),
            "every attempt carries the configured token"
        );
    }
    for (pair, gap) in creates.windows(2).zip([RETRY, RETRY_MAX, RETRY_MAX]) {
        let waited = pair[1].at.duration_since(pair[0].at);
        assert!(
            waited >= gap.mul_f64(0.8),
            "the gap must grow to the cap: {waited:?} (want at least {gap:?})"
        );
    }
    assert!(mm.of(Endpoint::Pin).is_empty());
    assert!(mm.of(Endpoint::Patch).is_empty());
    assert_eq!(
        kv(&parts.db, KV_POST_ID),
        None,
        "nothing is saved on failure"
    );

    // 401에는 "봇 토큰이 맞지 않습니다" 경고가 남습니다. 토큰 값은 어디에도 없습니다.
    let fresh = logs_since(&logs, before);
    assert!(
        fresh.contains("does not accept the bot token (HTTP 401)"),
        "the capture must see the hub's own warning; got: {fresh}"
    );
    assert!(
        !fresh.contains("cannot update the Mattermost status post"),
        "a wrong token is not logged as a generic failure: {fresh}"
    );
    for never in [
        BOT_TOKEN,
        "SECRET",
        "the-token-the-server-knows",
        "/api/v4/",
    ] {
        assert!(
            !fresh.contains(never),
            "{never:?} leaked into the logs:\n{fresh}"
        );
    }

    // 다시 시도를 기다리던 중에도 종료 신호로 끝납니다.
    let stopped = hub.stop().await;
    assert!(stopped.is_ok(), "a graceful stop: {stopped:?}");
    assert_stays(
        "no more attempts after the stop",
        Duration::from_millis(400),
        || mm.of(Endpoint::Create).len() == 4,
    )
    .await;
}

// ---- §6-1 설정: 토큰 파일 ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_loose_bot_token_file_stops_the_hub_from_starting() {
    let parts = parts();
    // 가짜 서버를 띄우지 않은 주소입니다. 시작 검사에서 막히므로 요청이 나가지 않습니다.
    let unreachable = config(&parts, "http://127.0.0.1:8065", CHANNEL);

    // `fs::write`는 0644로 만듭니다. 느슨한 권한으로는 시작하지 않습니다. 오류에는
    // 경로와 권한만 들어가고 토큰은 들어가지 않습니다. 슬래시 명령 토큰(0600)은
    // 이미 지났으므로 막는 것은 봇 토큰 파일입니다.
    write_secret(&parts.bot_token_file, BOT_TOKEN, 0o644);
    let err = serve(loopback().await, unreachable.clone(), options())
        .await
        .err()
        .expect("0644 must stop the hub");
    let text = err.to_string();
    assert!(
        text.ends_with(
            "mattermost-bot-token has mode 0644; run `chmod 600` (or `chmod 640`) on it"
        ),
        "{text}"
    );
    assert!(!text.contains("SECRET"), "{text}");
    assert!(!format!("{err:?}").contains("SECRET"), "{err:?}");
    assert!(
        !parts.db.exists(),
        "the database is opened only after every secret file is read"
    );

    // 비어 있거나 여러 줄인 파일도 시작하지 못하게 합니다. 어느 오류에도 내용이 없습니다.
    for content in ["   \n", "SECRET-FIRST\nSECRET-SECOND"] {
        write_secret(&parts.bot_token_file, content, 0o600);
        let err = serve(loopback().await, unreachable.clone(), options())
            .await
            .err()
            .expect("an unusable file must stop the hub");
        assert!(!err.to_string().contains("SECRET"), "{content:?} -> {err}");
    }
    assert!(!parts.db.exists());

    // 0640이면 시작합니다. 파일의 앞뒤 공백·개행은 뗀 값이 머리글로 나갑니다.
    let mm = FakeMattermost::spawn(BOT_TOKEN).await;
    write_secret(&parts.bot_token_file, &format!("{BOT_TOKEN}\n"), 0o640);
    let hub = start(config(&parts, &mm.url, CHANNEL)).await;
    wait_count(&mm, "the post to be created", Endpoint::Create, 1).await;
    assert_eq!(
        mm.of(Endpoint::Create)[0].authorization.as_deref(),
        Some(BEARER)
    );
    hub.stop().await.expect("a graceful stop");
}

// ---- 설정 해석(TOML) ----

#[test]
fn the_status_table_parses_inside_the_mattermost_table() {
    // 설정 구조는 `src/mattermost/config.rs`의 단위 시험이 자세히 봅니다. 여기서는
    // 바깥에서 보이는 모양(TOML → 공개된 설정 구조)만 확인합니다.
    let config = HubConfig::from_toml(&format!(
        "db = 'x'\n\
         [mattermost]\ncommand_token_file = '/command'\nallowed_user_ids = ['u1']\n\
         [mattermost.status]\n\
         api_url = 'http://127.0.0.1:8065/'\n\
         bot_token_file = '{BOT_FILE}'\n\
         channel_id = '{CHANNEL}'\n",
        BOT_FILE = "/bot",
    ))
    .expect("valid");
    let status = config
        .mattermost
        .as_ref()
        .and_then(|mattermost| mattermost.status.as_ref())
        .expect("the pinned post is on");
    assert_eq!(status.api_url, "http://127.0.0.1:8065");
    assert_eq!(status.channel_id, CHANNEL);
    assert_eq!(status.debounce, TimeDuration::seconds(30));
    assert_eq!(status.refresh, TimeDuration::seconds(300));
    // 대체 시간대를 적지 않으면 `UTC`입니다(M5 4단계 §3). 시각은 사용자의 시간대로
    // 적으므로 고정 상태 글 표에는 더 이상 시간대 키가 없습니다. 옛 `utc_offset`을
    // 적으면 모르는 키 오류입니다.
    let mattermost = config.mattermost.as_ref().expect("the slash command is on");
    assert_eq!(mattermost.timezone, "UTC");
    let err = HubConfig::from_toml(&format!(
        "db = 'x'\n\
         [mattermost]\ncommand_token_file = '/command'\nallowed_user_ids = ['u1']\n\
         [mattermost.status]\n\
         api_url = 'http://127.0.0.1:8065/'\n\
         bot_token_file = '/bot'\n\
         channel_id = '{CHANNEL}'\n\
         utc_offset = '+09:00'\n"
    ))
    .expect_err("utc_offset was removed in M5 4");
    assert!(err.to_string().contains("utc_offset"), "{err}");
    // `Debug` 출력에는 경로만 보입니다. 토큰은 파일에 있고 아직 읽지 않았습니다.
    let shown = format!("{config:?}");
    assert!(shown.contains("/bot"), "{shown}");
    assert!(!shown.contains("SECRET"), "{shown}");
}
