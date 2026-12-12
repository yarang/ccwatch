//! Mattermost 버튼·대화상자 통합 테스트 (docs/tasks/m5-3.md §6).
//!
//! - `[mattermost.actions]` 없음 → 두 끝점은 404. 본문 해석 실패 → 400.
//! - `/ccw show`의 응답은 세션 상태가 허락하는 버튼만 답니다. 진행 중인 원격 조작이
//!   있거나 표가 없으면 `attachments` 자체가 없습니다. 버튼의 `context`는 이 파일이
//!   따로 계산한 HMAC-SHA256과 글자까지 같습니다.
//! - 버튼 끝점: 권한 없음·서명 틀림·만료·`trigger_id` 없음·세션 없음은 200과 글,
//!   열기 성공은 `{}`이고 가짜 Mattermost가 받은 `trigger_id`·`url`·`state`를 확인합니다.
//! - 대화상자 끝점: 취소 → `{}`, `confirm` 틀림 → `errors.confirm`, 성공 → 조작 생성·
//!   `requested_by`·채널 글, 거절·속도 제한 글, 서명 틀림.
//! - webhook 알림은 `mattermost_actions = true`이고 표가 있을 때만 버튼을 답니다.
//!   꺼져 있으면 본문이 예전과 글자까지 같습니다.
//! - 서명 키와 봇 토큰은 응답·로그 어디에도 새지 않습니다.
//!
//! `/ccw show`는 시각을 쓰기 전에 명령을 친 사용자의 시간대를 묻습니다(M5 4단계). 이
//! 파일의 가짜 Mattermost는 그 조회(`GET /api/v4/users/{id}`)에 404로 답하므로 허브는
//! 대체 시간대 `UTC`로 씁니다. 시간대를 읽는 경로는 `tests/mattermost_timezone.rs`가
//! 봅니다. 여기서는 그 조회가 봇 토큰으로 `allowed_user_ids`의 사용자에게만 나가는지와,
//! 그 외에는 글을 만드는 데 API를 부르지 않는지만 봅니다.
//!
//! 서버를 띄우지 않고 라우터에 `oneshot`으로 요청을 보냅니다. 끝점이 Mattermost API를
//! 부르는 일은 `127.0.0.1:0`에 띄운 작은 axum 가짜 Mattermost를 상대로 실제 HTTP로
//! 봅니다(Bearer 머리글·경로·본문). 알림에 버튼이 다는 일은 실제 허브(`serve`)로
//! 봅니다. 데이터베이스는 모두 임시 디렉터리에 있습니다.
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
use axum::body::Body;
use axum::body::Bytes;
use axum::body::to_bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::Method;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::Uri;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use ccwatch_core::envelope::ENVELOPE_VERSION;
use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::PROVIDER;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::HEARTBEAT_VERSION;
use ccwatch_core::wire::short_id;
use ccwatch_hub::AppState;
use ccwatch_hub::HubConfig;
use ccwatch_hub::HubOptions;
use ccwatch_hub::Store;
use ccwatch_hub::app;
use ccwatch_hub::serve;
use ccwatch_hub::sha256_hex;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tower::ServiceExt;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

const TOKEN_MAC_B: &str = "token-for-mac-b";
const MAC_B: &str = "mac-b";
const MAC_B_AUTH: (&str, &str) = ("authorization", "Bearer token-for-mac-b");
const PID: u32 = 22_380;
/// 프로세스 시작 시각입니다: 2024-12-01T16:24:02Z.
const T0: i64 = 1_733_070_242;
const PROC_START: &str = "2024-12-01T16:24:02Z";
/// 시험 세션의 작업 디렉터리입니다.
const CWD: &str = "/opt/repos/ccwatch";

/// 살아 있는 `working` 세션입니다.
const SESSION: &str = "0b1d96c1-2222-4333-8444-555566667777";
/// 승인을 기다리는 세션입니다.
const APPROVAL: &str = "bbbb2222-2222-4333-8444-555566667777";
/// 정상 종료한 세션입니다.
const ENDED: &str = "cccc3333-2222-4333-8444-555566667777";
/// 프로세스가 사라진 세션입니다.
const DEAD: &str = "dddd4444-2222-4333-8444-555566667777";
/// 오류로 끝난 세션입니다.
const ERRORED: &str = "eeee5555-2222-4333-8444-555566667777";
/// 레지스트리가 `busy`가 아닌 다른 상태로 알린 세션입니다(`starting`).
const STARTING: &str = "ffff6666-2222-4333-8444-555566667777";
/// 레지스트리가 `idle`로 알린 세션입니다(`waiting_input`, 오래되면 `idle`).
const WAITING: &str = "aaaa7777-2222-4333-8444-555566667777";

/// 슬래시 명령 토큰입니다. 로그·응답·오류 어디에도 새면 안 됩니다.
const COMMAND_TOKEN: &str = "mm-buttons-SECRET-command-token";
/// 봇 토큰입니다. 로그·응답·오류 어디에도 새면 안 됩니다.
const BOT_TOKEN: &str = "mm-buttons-SECRET-bot-token";
/// 버튼 서명 키입니다(32바이트 이상). 로그·응답·오류 어디에도 새면 안 됩니다.
const ACTION_KEY: &str = "mm-buttons-SECRET-action-key-0123456789abcdef";
/// 32바이트 미만의 서명 키입니다.
const SHORT_KEY: &str = "mm-buttons-SECRET-short-key";
/// 명령을 쓸 수 있는 Mattermost 사용자 id입니다(명세 §1의 예시).
const ALLOWED: &str = "user01example0000000000001";
/// 목록에 없는 사용자 id입니다.
const STRANGER: &str = "zzyxwvu0987654321";
/// 버튼이 채널에 알림을 올리는 채널입니다(26자).
const CHANNEL: &str = "chan01example0000000000001";
/// Mattermost가 버튼·대화상자로 부르는 hub 주소입니다.
const HUB_URL: &str = "http://100.64.0.10:7878";

const COMMAND_PATH: &str = "/api/v1/mattermost/command";
const ACTION_PATH: &str = "/api/v1/mattermost/action";
const DIALOG_PATH: &str = "/api/v1/mattermost/dialog";
/// 화면이 보내는 머리글입니다. 버튼 끝점은 이것을 요구하지 않습니다.
const UI_HEADER: (&str, &str) = ("x-requested-with", "ccwatch");

const FORBIDDEN: &str = "이 명령을 쓸 권한이 없습니다.";
const EXPIRED: &str = "버튼이 만료됐거나 올바르지 않습니다. /ccw show <id>로 다시 여세요.";
const NO_TRIGGER: &str = "대화상자를 열 수 없습니다.";
const NO_SESSION: &str = "그런 세션이 없습니다.";
const CONFIRM_ERROR: &str = "세션 id의 앞 8자를 정확히 입력해야 합니다.";
const RATE_LIMITED: &str = "원격 조작 요청이 너무 잦습니다. 1분 뒤 다시 시도해 주세요.";
const BUSY: &str = "이 세션에는 아직 끝나지 않은 원격 조작이 있습니다. 결과를 기다려 주세요.";
const OFFLINE: &str = "기기가 연결돼 있지 않습니다.";
const BODY_ERROR: &str = "the request body is not a JSON object in the shape Mattermost sends";
const INTRO: &str = "세션 id 앞 8자를 적으세요.";

/// 하루입니다(초). `expires`의 기본값(7일)을 확인하는 데 씁니다.
const DAY: i64 = 86_400;
/// 무엇을 기다리는 상한입니다. 시험이 여럿이 함께 돌므로 넉넉히 둡니다.
const PATIENCE: Duration = Duration::from_secs(20);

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

// ---- 허브와 따로 계산하는 서명 ----

/// RFC 2104의 HMAC-SHA256입니다. 허브가 버튼에 적는 서명과 글자까지 같은지 맞춰
/// 봅니다. 아래 시험이 RFC 4231의 벡터로 이 함수 자체를 먼저 확인합니다.
fn hmac_sha256(key: &[u8], message: &[u8]) -> Vec<u8> {
    const BLOCK: usize = 64;
    let mut block = [0_u8; BLOCK];
    if key.len() > BLOCK {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let inner: Vec<u8> = block
        .iter()
        .map(|byte| byte ^ 0x36)
        .chain(message.iter().copied())
        .collect();
    let outer: Vec<u8> = block
        .iter()
        .map(|byte| byte ^ 0x5c)
        .chain(Sha256::digest(&inner))
        .collect();
    Sha256::digest(&outer).to_vec()
}

/// 바이트를 소문자 16진수로 씁니다.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `v1\n{a}\n{s}\n{exp}`의 서명입니다(명세 §2). 키는 서명 키 파일에 든 것입니다.
fn signature(a: &str, s: &str, exp: i64) -> String {
    hex(&hmac_sha256(
        ACTION_KEY.as_bytes(),
        format!("v1\n{a}\n{s}\n{exp}").as_bytes(),
    ))
}

/// 세션 `s`의 `kind` 버튼의 `context`입니다. 만료 시각은 `exp`입니다.
fn signed_context(a: &str, s: &str, exp: i64) -> Value {
    json!({ "a": a, "s": s, "exp": exp, "sig": signature(a, s, exp) })
}

/// 세션 `s`의 `kind` 대화상자의 `state`입니다.
fn signed_state(a: &str, s: &str, exp: i64) -> String {
    format!("{a}.{s}.{exp}.{}", signature(a, s, exp))
}

#[test]
fn the_test_hmac_is_rfc_2104_hmac_sha256() {
    // RFC 4231의 시험 벡터 1·2·6입니다.
    assert_eq!(
        hex(&hmac_sha256(&[0x0b; 20], b"Hi There")),
        "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7" // check-public: allow-test-vector
    );
    assert_eq!(
        hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843" // check-public: allow-test-vector
    );
    assert_eq!(
        hex(&hmac_sha256(
            &[0xaa; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First"
        )),
        "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54" // check-public: allow-test-vector
    );
    assert!(ACTION_KEY.len() >= 32, "{}", ACTION_KEY.len());
    assert!(SHORT_KEY.len() < 32, "{}", SHORT_KEY.len());
}

// ---- 가짜 Mattermost ----

/// Mattermost 끝점의 종류입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Endpoint {
    /// `POST /api/v4/posts`: 새 글입니다.
    Create,
    /// `POST /api/v4/actions/dialogs/open`: 대화상자를 엽니다.
    OpenDialog,
    /// `GET /api/v4/users/{id}`: 사용자 프로필입니다(M5 4단계). `/ccw show`가 명령을 친
    /// 사용자의 시간대를 묻습니다.
    User,
    /// 그 밖의 요청입니다(고정 글·리다이렉트를 따라갔다면 오는 `/elsewhere`).
    Other,
}

impl Endpoint {
    /// 메서드와 경로로 끝점을 가립니다.
    fn of(method: &Method, path: &str) -> Self {
        match (method, path) {
            (&Method::POST, "/api/v4/posts") => Self::Create,
            (&Method::POST, "/api/v4/actions/dialogs/open") => Self::OpenDialog,
            (&Method::GET, path) if path.starts_with("/api/v4/users/") => Self::User,
            _ => Self::Other,
        }
    }
}

/// 가짜 서버가 끝점에 내는 답입니다. (401은 결정표가 아니라 `Authorization` 머리글이
/// 맞지 않을 때 냅니다.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    /// 정상입니다(만들기 201, 대화상자 200).
    Ok,
    /// 이 상태 코드로 답합니다.
    Status(u16),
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
}

/// 가짜 Mattermost의 상태입니다.
struct FakeState {
    received: Mutex<Vec<Received>>,
    /// 끝점별로 차례로 내는 답입니다. 그 끝점의 앞 항목을 하나씩 씁니다. 비면
    /// 정상입니다.
    script: Mutex<VecDeque<(Endpoint, Answer)>>,
    /// 다음 새 글의 번호입니다.
    next_id: AtomicU64,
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
        });
    let expected = format!("Bearer {BOT_TOKEN}");
    if header("authorization").as_deref() != Some(expected.as_str()) {
        return StatusCode::UNAUTHORIZED.into_response();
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
    match (endpoint, answer) {
        (Endpoint::Create, Answer::Ok) => {
            let n = state.next_id.fetch_add(1, Ordering::SeqCst) + 1;
            (
                StatusCode::CREATED,
                Json(json!({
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
                })),
            )
                .into_response()
        }
        (Endpoint::OpenDialog, Answer::Ok) => (StatusCode::OK, Json(json!({}))).into_response(),
        // 사용자의 시간대는 알려 주지 않습니다. 허브는 대체 시간대 `UTC`로 글을 쓰고,
        // 버튼·대화상자에는 영향이 없습니다.
        (Endpoint::User, Answer::Ok) => StatusCode::NOT_FOUND.into_response(),
        (_, Answer::Status(code)) => StatusCode::from_u16(code)
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
            .into_response(),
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
    async fn spawn() -> Self {
        let state = Arc::new(FakeState {
            received: Mutex::new(Vec::new()),
            script: Mutex::new(VecDeque::new()),
            next_id: AtomicU64::new(0),
        });
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the loopback address");
        let addr = listener.local_addr().expect("an addr");
        let router = Router::new()
            .fallback(receive)
            .with_state(Arc::clone(&state));
        let task = tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, router).await {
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

    /// 받은 요청 전부입니다.
    fn all(&self) -> Vec<Received> {
        self.state
            .received
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 받은 요청 가운데 `endpoint`로 온 것들입니다.
    fn of(&self, endpoint: Endpoint) -> Vec<Received> {
        self.all()
            .into_iter()
            .filter(|request| Endpoint::of(&request.method, &request.path) == endpoint)
            .collect()
    }

    /// 받은 글 만들기 요청 가운데 본문이 `message`로 시작하는 것들입니다. 고정 상태
    /// 글과 대화상자 알림 글을 가리는 데 씁니다.
    fn posts_with_message(&self, message: &str) -> Vec<Received> {
        self.of(Endpoint::Create)
            .into_iter()
            .filter(|request| {
                request.body["message"]
                    .as_str()
                    .is_some_and(|text| text.starts_with(message))
            })
            .collect()
    }

    /// 받은 요청 가운데 경로가 `path`인 것이 있는지입니다.
    fn saw_path(&self, path: &str) -> bool {
        self.all().iter().any(|request| request.path == path)
    }

    /// 받은 요청 가운데 사용자 프로필 조회가 아닌 것들입니다. `/ccw show`는 시각을 적기
    /// 전에 명령을 친 사용자의 시간대를 묻습니다(M5 4단계). 글·버튼 때문에 부른 호출만
    /// 보려면 그 조회를 빼야 합니다.
    fn except_users(&self) -> Vec<Received> {
        self.all()
            .into_iter()
            .filter(|request| Endpoint::of(&request.method, &request.path) != Endpoint::User)
            .collect()
    }

    /// 받은 사용자 프로필 조회가 모두 봇 토큰으로 `ALLOWED`를 대상으로 한 것인지
    /// 확인하고 그 수를 돌려줍니다.
    fn check_user_lookups(&self) -> usize {
        let lookups = self.of(Endpoint::User);
        let bearer = format!("Bearer {BOT_TOKEN}");
        for request in &lookups {
            assert_eq!(request.method, Method::GET, "{request:?}");
            assert_eq!(
                request.path,
                format!("/api/v4/users/{ALLOWED}"),
                "{request:?}"
            );
            assert_eq!(
                request.authorization.as_deref(),
                Some(bearer.as_str()),
                "{request:?}"
            );
        }
        lookups.len()
    }
}

impl Drop for FakeMattermost {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

// ---- 도구: 설정·상태 ----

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

/// 시험 하나가 쓰는 임시 공간입니다: 데이터베이스와 비밀 파일 네 개.
struct Parts {
    /// 임시 디렉터리입니다. 시험이 끝날 때까지 남습니다.
    _dir: tempfile::TempDir,
    db: PathBuf,
    command_token: PathBuf,
    bot_token: PathBuf,
    action_secret: PathBuf,
    webhook_url: PathBuf,
}

impl Parts {
    /// 비밀 파일 네 개(0600)를 둔 공간입니다. webhook 주소 파일은 빈 파일입니다.
    /// 알림에 쓸 때는 [`webhook_url`]로 채웁니다.
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = |name: &str| dir.path().join(name);
        write_secret(&file("command-token"), COMMAND_TOKEN, 0o600);
        write_secret(&file("bot-token"), &format!("  {BOT_TOKEN}\n"), 0o600);
        write_secret(&file("action-secret"), &format!("{ACTION_KEY}\n"), 0o600);
        write_secret(&file("webhook-url"), "http://127.0.0.1:1/unused", 0o600);
        Self {
            db: file("hub.db"),
            command_token: file("command-token"),
            bot_token: file("bot-token"),
            action_secret: file("action-secret"),
            webhook_url: file("webhook-url"),
            _dir: dir,
        }
    }

    /// `hub.toml`의 앞부분입니다: 데이터베이스와 기기 하나.
    fn head(&self) -> String {
        format!(
            "db = '{}'\nlisten = '127.0.0.1:9'\n[[hosts]]\nname = '{MAC_B}'\ntoken_sha256 = '{}'\n",
            self.db.display(),
            sha256_hex(TOKEN_MAC_B)
        )
    }

    /// `[mattermost]`·`[mattermost.status]` 표입니다. `mm_url`은 가짜 Mattermost의
    /// 주소입니다.
    fn mattermost_tables(&self, mm_url: &str) -> String {
        format!(
            "[mattermost]\ncommand_token_file = '{}'\nallowed_user_ids = ['{ALLOWED}']\n\
             [mattermost.status]\napi_url = '{mm_url}'\nbot_token_file = '{}'\n\
             channel_id = '{CHANNEL}'\ndebounce = '5s'\nrefresh = '1h'\n",
            self.command_token.display(),
            self.bot_token.display()
        )
    }

    /// `[mattermost.actions]` 표입니다. `expires`는 7일(기본값)입니다.
    fn actions_table(&self) -> String {
        format!(
            "[mattermost.actions]\nhub_url = '{HUB_URL}/'\nsecret_file = '{}'\n",
            self.action_secret.display()
        )
    }

    /// webhook sink 하나(주소는 [`webhook_url`])가 있는 알림 표입니다. `buttons`가
    /// 참이면 `mattermost_actions = true`입니다.
    fn notify_table(&self, buttons: bool) -> String {
        format!(
            "[notify]\napproval_after = '1s'\n[[notify.sinks]]\nkind = 'webhook'\nurl_file = '{}'\n{}\n",
            self.webhook_url.display(),
            if buttons {
                "mattermost_actions = true"
            } else {
                "username = 'ccwatch'"
            }
        )
    }

    /// webhook 주소 파일을 바꿉니다.
    fn set_webhook_url(&self, url: &str) {
        write_secret(&self.webhook_url, url, 0o600);
    }
}

/// 라우터를 `oneshot`으로 부르는 시험이 쓰는 허브입니다.
struct TestApp {
    parts: Parts,
    app: Router,
    /// 라우터와 같은 상태입니다. `sessions_json`으로 저장소를 직접 읽을 때 씁니다.
    state: AppState,
}

/// 글의 버튼을 켤지입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Buttons {
    /// `[mattermost.actions]` 표가 없습니다.
    Off,
    /// 표가 있습니다.
    On,
}

/// `127.0.0.1:0`에 묶인 리스너입니다.
async fn loopback() -> TcpListener {
    TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the loopback address")
}

/// 가짜 Mattermost `mm`를 상대로 하는 라우터입니다. `idle_after`는 저장소를 열 때
/// 쓰는 값입니다(`idle` 상태를 짧은 시간에 만들기 위해 줄입니다).
fn test_app(mm: &FakeMattermost, buttons: Buttons, idle_after: time::Duration) -> TestApp {
    let parts = Parts::new();
    let mut toml = format!("{}{}", parts.head(), parts.mattermost_tables(&mm.url));
    if buttons == Buttons::On {
        toml.push_str(&parts.actions_table());
    }
    let config = HubConfig::from_toml(&toml).expect("a valid hub.toml");
    let store = Store::open(&config.db, idle_after).expect("open");
    let state = AppState::new(store, config.hosts.clone(), watch::channel(false).1)
        .with_mattermost(
            config
                .mattermost
                .as_ref()
                .map(|mattermost| mattermost.resolve(None).expect("the secrets are read")),
        );
    let app = app(state.clone());
    TestApp { parts, app, state }
}

/// 시험용 허브 선택 사항입니다. 기기가 금방 오프라인되고 승인 대기 티커가 자주
/// 돕니다. 다시 시도 간격도 짧습니다.
fn options() -> HubOptions {
    HubOptions {
        offline_after: Duration::from_millis(600),
        sweep_interval: Duration::from_millis(50),
        // 보관 작업이 시험 도중에 돌지 않게 충분히 길게 둡니다.
        retention_interval: Duration::from_secs(3_600),
        approval_interval: Duration::from_millis(100),
        ..HubOptions::default()
    }
}

// ---- 도구: 요청 ----

/// 끝점의 응답 하나입니다.
struct Reply {
    status: StatusCode,
    json: Option<Value>,
    text: String,
    content_type: Option<String>,
}

impl Reply {
    /// 200 응답의 `text` 필드입니다(Mattermost가 사용자에게 보여 주는 마크다운).
    fn markdown(&self) -> &str {
        self.json
            .as_ref()
            .and_then(|json| json["text"].as_str())
            .unwrap_or_default()
    }

    /// `{"error": "…"}`의 `error` 글자입니다.
    fn error(&self) -> &str {
        self.json
            .as_ref()
            .and_then(|json| json["error"].as_str())
            .unwrap_or_default()
    }

    /// JSON 본문이 객체이면 그 키 목록입니다(적힌 순서대로).
    fn keys(&self) -> Vec<&str> {
        self.json
            .as_ref()
            .and_then(Value::as_object)
            .map(|object| object.keys().map(String::as_str).collect())
            .unwrap_or_default()
    }

    /// 200이고 `application/json`으로 온 본문이 `expected`인지 확인합니다.
    fn ok(self, expected: &Value) {
        assert_eq!(self.status, StatusCode::OK, "{}", self.text);
        assert_eq!(
            self.content_type.as_deref(),
            Some("application/json"),
            "{}",
            self.text
        );
        assert_eq!(self.json.as_ref(), Some(expected), "{}", self.text);
    }
}

/// 요청 하나를 `oneshot`으로 보냅니다.
async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Vec<u8>>,
) -> Reply {
    let mut request = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let body = body.map(Body::from).unwrap_or_else(Body::empty);
    let request = request.body(body).expect("a valid request");
    let response = app.clone().oneshot(request).await.expect("a response");
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let bytes = to_bytes(response.into_body(), 8 * 1024 * 1024)
        .await
        .expect("a body");
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let json = serde_json::from_str(&text).ok();
    Reply {
        status,
        json,
        text,
        content_type,
    }
}

/// JSON 본문으로 `POST uri`를 보냅니다.
async fn post_json(app: &Router, uri: &str, body: &Value) -> Reply {
    send(
        app,
        Method::POST,
        uri,
        &[(header::CONTENT_TYPE.as_str(), "application/json")],
        Some(body.to_string().into_bytes()),
    )
    .await
}

/// Mattermost가 버튼 누름으로 보내는 모양 그대로입니다. 쓰지 않는 필드도 싣습니다.
fn button_body(user_id: Option<&str>, trigger_id: Option<&str>, context: Value) -> Value {
    let mut body = json!({
        "user_id": user_id,
        "post_id": "post1",
        "channel_id": "c1",
        "team_id": "t1",
        "type": "button",
        "data_source": "",
        "context": context,
    });
    if let Some(trigger_id) = trigger_id {
        body["trigger_id"] = json!(trigger_id);
    }
    body
}

/// Mattermost가 대화상자 제출로 보내는 모양 그대로입니다. 같은 내용이 `data` 아래에도
/// 한 번 더 있습니다.
fn dialog_body(user_id: Option<&str>, state: Option<&str>, confirm: Option<&str>) -> Value {
    let submission = match confirm {
        Some(confirm) => json!({ "confirm": confirm }),
        None => json!({}),
    };
    json!({
        "type": "dialog_submission",
        "url": format!("{HUB_URL}{DIALOG_PATH}"),
        "data": {
            "url": format!("{HUB_URL}{DIALOG_PATH}"),
            "callback_id": "ccwatch-action",
            "state": state,
            "user_id": user_id,
            "channel_id": "c1",
            "team_id": "t1",
            "submission": submission,
            "cancelled": false,
        },
        "user_id": user_id,
        "channel_id": "c1",
        "team_id": "t1",
        "submission": submission,
        "file_ids": [],
        "callback_id": "ccwatch-action",
        "state": state,
        "cancelled": false,
    })
}

/// 허용된 사용자가 `/ccw <text>`를 칩니다. `X-Requested-With` 머리글은 없습니다.
async fn slash(app: &Router, text: &str) -> Reply {
    let form = serde_urlencoded::to_string([
        ("token", COMMAND_TOKEN),
        ("team_id", "t1"),
        ("user_id", ALLOWED),
        ("user_name", "ops.user_1"),
        ("command", "/ccw"),
        ("text", text),
    ])
    .expect("encodable");
    send(
        app,
        Method::POST,
        COMMAND_PATH,
        &[(
            header::CONTENT_TYPE.as_str(),
            "application/x-www-form-urlencoded",
        )],
        Some(form.into_bytes()),
    )
    .await
}

/// `/ccw show <prefix>`의 응답 글입니다.
async fn show(app: &Router, prefix: &str) -> Reply {
    slash(app, &format!("show {prefix}")).await
}

// ---- 도구: 세션 만들기 ----

/// 봉투의 일련 번호를 돌립니다. 같은 기기에서 같은 `seq`는 중복으로 버려지므로 봉투마다
/// 새 번호를 씁니다.
fn next_seq() -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    SEQ.fetch_add(1, Ordering::SeqCst)
}

/// 기본 프로세스 `(PID, T0)`의 봉투입니다.
fn envelope(session: &str, event: &str, data: Value) -> Envelope {
    envelope_of(PID, session, event, data)
}

/// 프로세스 `pid`의 봉투입니다. 이벤트 시각은 지금부터 몇 분 전부터 `seq`초 간격입니다.
fn envelope_of(pid: u32, session: &str, event: &str, data: Value) -> Envelope {
    let seq = next_seq();
    let now = Timestamp::now().unix_timestamp();
    Envelope {
        v: ENVELOPE_VERSION,
        provider: PROVIDER.to_owned(),
        host: MAC_B.to_owned(),
        seq,
        ts: Timestamp::from_unix_secs(now - 300 + i64::try_from(seq).expect("small"))
            .expect("valid"),
        claude_pid: Some(pid),
        proc_start: Timestamp::from_unix_secs(T0),
        parent_claude_pid: None,
        parent_proc_start: None,
        entrypoint: None,
        event: event.to_owned(),
        session_id: session.to_owned(),
        cwd: CWD.to_owned(),
        data: data.as_object().cloned().unwrap_or_default(),
    }
}

fn alive_process() -> Value {
    json!({"pid": PID, "proc_start": PROC_START, "exe": "claude"})
}

/// 프로세스를 모르는 봉투입니다. 하트비트에 그 프로세스가 없어도 죽지 않습니다.
/// 죽어야 하는 세션만 [`envelope`](프로세스 `PID`를 앎)으로 보냅니다.
fn orphan_envelope(session: &str, event: &str, data: Value) -> Envelope {
    let mut orphan = envelope(session, event, data);
    orphan.claude_pid = None;
    orphan.proc_start = None;
    orphan
}

/// 세션 레지스트리가 프로세스 `pid`를 세션 `session`·상태 `status`로 알린 모양입니다.
/// `busy`는 `working`, `idle`은 `waiting_input`, 그 밖은 `starting`이 됩니다.
fn registry_process(pid: u32, session: &str, status: &str) -> Value {
    json!({
        "pid": pid,
        "proc_start": PROC_START,
        "exe": "claude",
        "session_id": session,
        "name": null,
        "registry_status": status,
        "cwd": CWD,
        "entrypoint": null,
    })
}

/// 시험이 살아 있게 두는 프로세스들입니다. `DEAD`의 프로세스(`PID + 3`)는 없습니다.
fn living_processes() -> Value {
    json!([
        alive_process(),
        registry_process(PID + 1, STARTING, "waiting"),
        registry_process(PID + 2, WAITING, "idle"),
    ])
}

/// 모든 능력을 가진 하트비트 본문입니다. `processes`는 지금 살아 있는 프로세스들입니다.
fn heartbeat_body(processes: Value) -> Value {
    json!({
        "v": HEARTBEAT_VERSION,
        "host": MAC_B,
        "ts": "2024-12-01T16:25:00.000Z",
        "agent_version": "0.1.0",
        "capabilities": {"remote_actions": ["kill", "resume"], "tmux": true},
        "processes": processes,
    })
}

async fn post_heartbeat(app: &Router, processes: Value) {
    let (status, text) = send_json(app, "/api/v1/heartbeat", &heartbeat_body(processes)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
}

async fn post_ingest(app: &Router, events: &[Envelope]) {
    let body = json!({"host": MAC_B, "events": events});
    let (status, text) = send_json(app, "/api/v1/ingest", &body).await;
    assert_eq!(status, StatusCode::OK, "{text}");
}

/// 기기 토큰으로 JSON 본문을 보냅니다. 성공(200)이어야 합니다.
async fn send_json(app: &Router, path: &str, body: &Value) -> (StatusCode, String) {
    let reply = send(
        app,
        Method::POST,
        path,
        &[
            MAC_B_AUTH,
            (header::CONTENT_TYPE.as_str(), "application/json"),
        ],
        Some(body.to_string().into_bytes()),
    )
    .await;
    (reply.status, reply.text)
}

/// 기기를 `online`으로 두고(모든 능력) 여러 상태의 세션을 만듭니다.
///
/// - `SESSION`: 살아 있고 마지막 프롬프트가 있는 `working` 세션
/// - `APPROVAL`: `needs_approval`
/// - `STARTING`: 레지스트리 상태가 `waiting` → `starting`
/// - `WAITING`: 레지스트리 상태가 `idle` → `waiting_input` (오래되면 `idle`)
/// - `ENDED`: 정상 종료 → `ended`
/// - `ERRORED`: 오류로 끝남 → `errored`
/// - `DEAD`: 자기 프로세스(`PID + 3`)가 하트비트에 2회 연속 없음 → `dead`
///
/// 다른 세션의 프로세스는 하트비트에 계속 실려 살아 있습니다.
async fn seed(app: &Router) {
    post_heartbeat(app, living_processes()).await;
    post_ingest(
        app,
        &[
            envelope(SESSION, "SessionStart", json!({"source": "startup"})),
            envelope(
                SESSION,
                "UserPromptSubmit",
                json!({"prompt_excerpt": "슬라이드에 Mattermost 지원을 추가해 줘"}),
            ),
            envelope(APPROVAL, "PermissionRequest", json!({"tool_name": "Bash"})),
            envelope(ENDED, "SessionStart", json!({"source": "startup"})),
            envelope(ENDED, "SessionEnd", json!({"reason": "exit"})),
            envelope(ERRORED, "StopFailure", json!({"error": "api_error"})),
            envelope_of(PID + 3, DEAD, "SessionStart", json!({"source": "startup"})),
            envelope_of(PID + 3, DEAD, "UserPromptSubmit", json!({})),
        ],
    )
    .await;
    post_heartbeat(app, living_processes()).await;
    post_heartbeat(app, living_processes()).await;
}

/// 저장소가 `session_id`인 행에 적은 `column`의 값입니다(글자로). 없으면 `-`입니다.
fn store_column(hub: &TestApp, session_id: &str, column: &str) -> String {
    let rows = hub
        .state
        .store()
        .sessions_json(Timestamp::now(), true)
        .expect("sessions");
    let row = rows
        .iter()
        .find(|row| row["session_id"] == session_id)
        .expect("the session is listed");
    match &row[column] {
        Value::String(value) if !value.is_empty() => value.clone(),
        Value::Null => "-".to_owned(),
        other => panic!("unexpected {column}: {other}"),
    }
}

/// 데이터베이스의 `actions` 행 수입니다.
fn action_count(hub: &TestApp) -> i64 {
    let conn = rusqlite::Connection::open(&hub.parts.db).expect("open the database");
    conn.query_row("SELECT COUNT(*) FROM actions", [], |row| row.get(0))
        .expect("a number")
}

/// 데이터베이스의 `actions` 행에서 `column`의 값들입니다(오래된 것부터, 글자로).
fn stored(hub: &TestApp, column: &str) -> Vec<String> {
    let conn = rusqlite::Connection::open(&hub.parts.db).expect("open the database");
    let mut stmt = conn
        .prepare(&format!("SELECT {column} FROM actions ORDER BY rowid"))
        .expect("prepare");
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .expect("query");
    rows.collect::<Result<Vec<_>, _>>().expect("rows")
}

/// 기기가 long-poll로 조작을 하나 가져갑니다(없으면 실패).
async fn take_one(app: &Router) -> Value {
    let reply = send(
        app,
        Method::GET,
        "/api/v1/actions/next?wait=0",
        &[MAC_B_AUTH],
        None,
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    reply.json.expect("json")
}

/// 기기가 조작을 거절했다고 보고합니다.
async fn report_rejected(app: &Router, action_id: &str) {
    let reply = send(
        app,
        Method::POST,
        &format!("/api/v1/actions/{action_id}/result"),
        &[
            MAC_B_AUTH,
            (header::CONTENT_TYPE.as_str(), "application/json"),
        ],
        Some(
            json!({"status": "rejected", "detail": "pid not running"})
                .to_string()
                .into_bytes(),
        ),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
}

/// `/ccw show`의 응답 하나를 확인합니다. `kinds`는 달린 버튼의 (id, style) 목록입니다.
/// 빈 목록이면 `attachments` 키 자체가 없어야 합니다. 돌려주는 것은 달린 버튼들의
/// `integration.context`입니다.
async fn check_show(
    hub: &TestApp,
    session: &str,
    prefix: &str,
    state: &str,
    kinds: &[(&str, &str)],
) -> Vec<Value> {
    assert_eq!(
        store_column(hub, session, "display_state"),
        state,
        "{session}"
    );
    let reply = show(&hub.app, prefix).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    let json = reply.json.as_ref().expect("json");
    assert!(
        reply.markdown().starts_with("- 상태: "),
        "{}",
        reply.markdown()
    );
    if kinds.is_empty() {
        // 달 것이 없으면 `attachments` 키 자체가 없습니다. 응답은 예전과 같은 두
        // 키뿐입니다.
        assert_eq!(reply.keys(), ["response_type", "text"], "{json}");
        return Vec::new();
    }
    assert_eq!(
        reply.keys(),
        ["response_type", "text", "attachments"],
        "{json}"
    );
    assert_eq!(json["response_type"], "ephemeral");
    assert_eq!(json["attachments"].as_array().map(Vec::len), Some(1));
    let actions = json["attachments"][0]["actions"]
        .as_array()
        .expect("actions");
    assert_eq!(actions.len(), kinds.len(), "{json}");
    let now = Timestamp::now().unix_timestamp();
    let mut contexts = Vec::new();
    for (action, (id, style)) in actions.iter().zip(kinds) {
        assert_eq!(action["id"], *id, "{action}");
        assert_eq!(action["name"], *id, "{action}");
        assert_eq!(action["type"], "button", "{action}");
        assert_eq!(action["style"], *style, "{action}");
        assert_eq!(
            action.as_object().map(serde_json::Map::len),
            Some(5),
            "{action}"
        );
        let integration = &action["integration"];
        assert_eq!(
            integration["url"],
            format!("{HUB_URL}{ACTION_PATH}"),
            "{action}"
        );
        let context = &integration["context"];
        // 서명은 이 파일이 키로 따로 계산한 HMAC-SHA256과 글자까지 같습니다. 만료는
        // 지금부터 기본값(7일) 뒤입니다.
        assert_eq!(
            context.as_object().map(serde_json::Map::len),
            Some(4),
            "{context}"
        );
        assert_eq!(context["a"], *id, "{context}");
        assert_eq!(context["s"], session, "{context}");
        let exp = context["exp"].as_i64().expect("a number");
        assert!(
            (now + 7 * DAY - 5..=now + 7 * DAY + 5).contains(&exp),
            "{context}"
        );
        assert_eq!(context["sig"], signature(id, session, exp), "{context}");
        contexts.push(context.clone());
    }
    contexts
}

/// 버튼의 `context`로 대화상자를 열게 하고, 가짜 Mattermost가 받은 마지막 열기 요청을
/// 확인합니다. `nth`(0부터)는 이 시험에서 몇 번째로 열린 대화상자인지입니다.
async fn assert_dialog_opens(
    hub: &TestApp,
    mm: &FakeMattermost,
    nth: usize,
    trigger_id: &str,
    context: &Value,
) {
    press_button(hub, context, trigger_id).await.ok(&json!({}));
    let opened = mm.of(Endpoint::OpenDialog);
    assert_eq!(opened.len(), nth + 1, "{opened:?}");
    let request = &opened[nth];
    assert_eq!(request.method, Method::POST);
    assert_eq!(request.path, "/api/v4/actions/dialogs/open");
    assert_eq!(
        request.authorization.as_deref(),
        Some(format!("Bearer {BOT_TOKEN}").as_str())
    );
    assert_eq!(request.content_type.as_deref(), Some("application/json"));
    let (a, s) = (
        context["a"].as_str().expect("a"),
        context["s"].as_str().expect("s"),
    );
    let exp = context["exp"].as_i64().expect("a number");
    let introduction = format!(
        "mac-b · {} · `{}`\n이 세션을 {a}합니다. {INTRO}",
        store_column(hub, s, "project"),
        short_id(s)
    );
    assert_eq!(
        request.body,
        json!({
            "trigger_id": trigger_id,
            "url": format!("{HUB_URL}{DIALOG_PATH}"),
            "dialog": {
                "callback_id": "ccwatch-action",
                "title": format!("{a} 확인"),
                "submit_label": a,
                "introduction_text": introduction,
                "elements": [{
                    "display_name": "세션 id 앞 8자",
                    "name": "confirm",
                    "type": "text",
                    "min_length": 8,
                    "max_length": 8,
                    "placeholder": short_id(s),
                }],
                "state": format!("{a}.{s}.{exp}.{}", context["sig"].as_str().expect("sig")),
            },
        }),
        "{}",
        request.body
    );
    // 소개 글의 두 줄 사이에 개행이 그대로 있습니다(마크다운의 줄바꿈).
    assert!(
        request.body["dialog"]["introduction_text"]
            .as_str()
            .expect("text")
            .contains("\n이 세션을"),
        "{}",
        request.body
    );
}

/// 허용된 사용자가 버튼 `context`를 누릅니다(`trigger_id`가 함께 실립니다).
async fn press_button(hub: &TestApp, context: &Value, trigger_id: &str) -> Reply {
    post_json(
        &hub.app,
        ACTION_PATH,
        &button_body(Some(ALLOWED), Some(trigger_id), context.clone()),
    )
    .await
}

// ---- §6-3 `show` 응답의 버튼 ----

#[tokio::test]
async fn show_attaches_the_buttons_the_display_state_allows_and_signs_them() {
    let mm = FakeMattermost::spawn().await;
    // `idle` 상태를 짧은 시간에 만들기 위해 `idle_after`를 1초로 줄입니다.
    let hub = test_app(&mm, Buttons::On, time::Duration::seconds(1));
    seed(&hub.app).await;

    // 살아 있는 동안(승인 대기·작업 중·입력 대기·시작)은 `kill`입니다.
    for (session, prefix, state) in [
        (SESSION, "0b1d96c1", "working"),
        (APPROVAL, "bbbb2222", "needs_approval"),
        (STARTING, "ffff6666", "starting"),
        (WAITING, "aaaa7777", "waiting_input"),
    ] {
        check_show(&hub, session, prefix, state, &[("kill", "danger")]).await;
    }
    // 입력 대기가 `idle_after`를 넘기면 `idle`이 되고 버튼은 그대로입니다.
    tokio::time::sleep(Duration::from_millis(1_300)).await;
    check_show(&hub, WAITING, "aaaa7777", "idle", &[("kill", "danger")]).await;
    // 죽었거나 끝난 세션은 `resume`입니다.
    for (session, prefix, state) in [(ENDED, "cccc3333", "ended"), (DEAD, "dddd4444", "dead")] {
        check_show(&hub, session, prefix, state, &[("resume", "primary")]).await;
    }
    // 오류 세션은 살아 있는 동안 끝낼 수 있지만 다시 열 수는 없습니다. 허브가 resume을
    // 받는 세션은 `dead`·`ended`뿐이므로(명세 §3.1 바로잡음) `kill` 하나뿐입니다.
    check_show(&hub, ERRORED, "eeee5555", "errored", &[("kill", "danger")]).await;

    // `/ccw show`는 시각을 쓰기 전에 명령을 친 사용자의 시간대를 묻습니다(M5 4단계).
    // 봇 토큰으로 `allowed_user_ids`의 사용자에게만 묻습니다. 이 시험에서 `show`를
    // 여러 번 불렀지만 결과는 캐시되어 한 번만 나갑니다(느린 기기에서 1분(실패 캐시)이
    // 지나면 다시 물을 수 있어 "적어도 한 번"만 봅니다).
    assert!(
        mm.check_user_lookups() >= 1,
        "the user's time zone is asked for"
    );
    // 글과 버튼을 만드는 데는 그 밖의 API를 부르지 않습니다.
    assert!(
        mm.except_users().is_empty(),
        "show only asks the user's time zone; it calls no other API"
    );
}

#[tokio::test]
async fn a_session_with_a_pending_action_or_an_unknown_state_gets_no_button() {
    let mm = FakeMattermost::spawn().await;
    let hub = test_app(&mm, Buttons::On, time::Duration::seconds(1_800));
    seed(&hub.app).await;
    check_show(&hub, SESSION, "0b1d96c1", "working", &[("kill", "danger")]).await;

    // 진행 중인 원격 조작이 있으면 달지 않습니다(웹 화면으로 kill을 요청해 둡니다).
    let reply = send(
        &hub.app,
        Method::POST,
        &format!("/api/v1/sessions/{SESSION}/actions"),
        &[
            UI_HEADER,
            (header::CONTENT_TYPE.as_str(), "application/json"),
        ],
        Some(
            json!({"kind": "kill", "confirm": short_id(SESSION)})
                .to_string()
                .into_bytes(),
        ),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text);
    assert_eq!(action_count(&hub), 1);
    // 진행 중인 조작이 있는 동안에는 버튼을 달지 않습니다.
    check_show(&hub, SESSION, "0b1d96c1", "working", &[]).await;

    // 끝난 뒤에는 다시 달립니다.
    let action = take_one(&hub.app).await;
    report_rejected(&hub.app, action["action_id"].as_str().expect("an id")).await;
    check_show(&hub, SESSION, "0b1d96c1", "working", &[("kill", "danger")]).await;
}

#[tokio::test]
async fn an_unknown_session_or_no_actions_table_means_no_attachments() {
    let mm = FakeMattermost::spawn().await;
    // 하트비트가 없는 기기의 세션은 `unknown`입니다. 버튼을 달지 않습니다.
    let hub = test_app(&mm, Buttons::On, time::Duration::seconds(1_800));
    post_ingest(
        &hub.app,
        &[
            envelope(SESSION, "SessionStart", json!({"source": "startup"})),
            envelope(SESSION, "UserPromptSubmit", json!({})),
        ],
    )
    .await;
    check_show(&hub, SESSION, "0b1d96c1", "unknown", &[]).await;

    // 표가 없으면 상태가 허락해도 달지 않습니다. 응답은 예전과 같은 두 키뿐입니다.
    let plain = test_app(&mm, Buttons::Off, time::Duration::seconds(1_800));
    seed(&plain.app).await;
    for (session, prefix, state) in [
        (SESSION, "0b1d96c1", "working"),
        (DEAD, "dddd4444", "dead"),
        (ERRORED, "eeee5555", "errored"),
    ] {
        check_show(&plain, session, prefix, state, &[]).await;
    }
    // 시간대 조회만 나갑니다. 표가 없으니 서명·대화상자·글은 없습니다.
    assert!(mm.except_users().is_empty());
}

// ---- §6-5 버튼 끝점 ----

#[tokio::test]
async fn without_the_actions_table_both_button_endpoints_are_404() {
    let mm = FakeMattermost::spawn().await;
    let hub = test_app(&mm, Buttons::Off, time::Duration::seconds(1_800));
    for path in [ACTION_PATH, DIALOG_PATH] {
        let reply = send(
            &hub.app,
            Method::POST,
            path,
            &[],
            Some(br#"{"user_id":"x"}"#.to_vec()),
        )
        .await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{}", reply.text);
        // 본문은 보지 않습니다. 상한(8 KiB)을 넘는 본문도 같은 404입니다.
        let reply = send(
            &hub.app,
            Method::POST,
            path,
            &[],
            Some(vec![b'x'; 9 * 1024]),
        )
        .await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{}", reply.text);
    }
    // GET은 받지 않습니다. 슬래시 명령은 그대로 쓸 수 있습니다.
    let reply = send(&hub.app, Method::GET, ACTION_PATH, &[], None).await;
    assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        slash(&hub.app, "ls").await.markdown(),
        "진행 중인 세션이 없습니다."
    );
    assert!(mm.all().is_empty());
}

#[tokio::test]
async fn a_body_that_cannot_be_read_is_a_400_and_the_body_is_capped() {
    let mm = FakeMattermost::spawn().await;
    let hub = test_app(&mm, Buttons::On, time::Duration::seconds(1_800));
    for path in [ACTION_PATH, DIALOG_PATH] {
        for body in [
            &b""[..],
            b"not json",
            b"[",
            b"[]",
            b"null",
            br#"{"user_id":5}"#,
        ] {
            let reply = send(&hub.app, Method::POST, path, &[], Some(body.to_vec())).await;
            assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{path} {body:?}");
            assert_eq!(reply.error(), BODY_ERROR, "{path} {body:?}");
            // 오류 글에 본문을 되풀이하지 않습니다.
            assert!(!reply.text.contains("user_id"), "{}", reply.text);
        }
        // 본문은 8 KiB까지입니다.
        let big = format!(r#"{{"user_id":"{}"}}"#, "x".repeat(9 * 1024));
        let reply = send(&hub.app, Method::POST, path, &[], Some(big.into_bytes())).await;
        assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE, "{path}");
        let reply = send(&hub.app, Method::GET, path, &[], None).await;
        assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED, "{path}");
    }
    assert!(mm.all().is_empty());
}

#[tokio::test]
async fn a_button_opens_a_dialog_with_the_bot_token() {
    let mm = FakeMattermost::spawn().await;
    let hub = test_app(&mm, Buttons::On, time::Duration::seconds(1_800));
    seed(&hub.app).await;

    // 살아 있는 세션의 `kill` 버튼입니다. 열기 요청의 본문 전체를 확인합니다.
    let context = check_show(&hub, SESSION, "0b1d96c1", "working", &[("kill", "danger")])
        .await
        .pop()
        .expect("one button");
    assert_dialog_opens(&hub, &mm, 0, "tr-1", &context).await;

    // 죽은 세션의 `resume` 버튼도 같습니다. 제목·단추 글자·안내 문장이 `resume`입니다.
    let context = check_show(&hub, DEAD, "dddd4444", "dead", &[("resume", "primary")])
        .await
        .pop()
        .expect("one button");
    assert_dialog_opens(&hub, &mm, 1, "tr-2", &context).await;
    let opened = mm.of(Endpoint::OpenDialog);
    assert_eq!(opened[1].body["dialog"]["title"], "resume 확인");
    assert_eq!(opened[1].body["dialog"]["submit_label"], "resume");
    assert!(
        opened[1].body["dialog"]["introduction_text"]
            .as_str()
            .expect("text")
            .ends_with("이 세션을 resume합니다. 세션 id 앞 8자를 적으세요."),
        "{}",
        opened[1].body
    );

    // 오류 세션에는 `kill`만 있습니다(허브가 resume을 받지 않는 세션입니다). 그 버튼을
    // 누르면 `kill` 대화상자입니다.
    let contexts = check_show(&hub, ERRORED, "eeee5555", "errored", &[("kill", "danger")]).await;
    assert_dialog_opens(&hub, &mm, 2, "tr-3", &contexts[0]).await;
    assert_eq!(mm.of(Endpoint::OpenDialog)[2].body["trigger_id"], "tr-3");
    assert_eq!(
        mm.of(Endpoint::OpenDialog)[2].body["dialog"]["title"],
        "kill 확인"
    );

    // 대화상자를 열기만 했습니다. 아직 아무 조작도 만들어지지 않았습니다.
    assert_eq!(action_count(&hub), 0);
    assert!(mm.of(Endpoint::Create).is_empty(), "nothing is posted");
}

#[tokio::test]
async fn a_button_that_cannot_be_trusted_is_answered_with_a_polite_200() {
    let (logs, before) = log_mark();
    let mm = FakeMattermost::spawn().await;
    let hub = test_app(&mm, Buttons::On, time::Duration::seconds(1_800));
    seed(&hub.app).await;
    let context = check_show(&hub, SESSION, "0b1d96c1", "working", &[("kill", "danger")])
        .await
        .pop()
        .expect("one button");
    let now = Timestamp::now().unix_timestamp();

    // 권한이 없는 사용자(목록에 없음·없음·빈 값)입니다. 나머지가 모두 맞아도 글로
    // 답합니다. 검사는 사용자가 먼저입니다(틀린 `context`와 함께 와도 권한 없음 글).
    for user_id in [Some(STRANGER), None, Some("")] {
        let reply = post_json(
            &hub.app,
            ACTION_PATH,
            &button_body(user_id, Some("tr"), context.clone()),
        )
        .await;
        reply.ok(&json!({ "ephemeral_text": FORBIDDEN }));
    }
    post_json(
        &hub.app,
        ACTION_PATH,
        &button_body(Some(STRANGER), Some("tr"), json!({})),
    )
    .await
    .ok(&json!({ "ephemeral_text": FORBIDDEN }));

    // 서명·만료·모양: 하나라도 어긋나면 같은 거절 글입니다. 필드 하나만 바꿔도, 바르게
    // 서명했어도 만료됐어도, 값이 없어도 같습니다.
    let mut untrusted = Vec::new();
    for (field, value) in [
        ("a", json!("resume")),
        ("a", json!("")),
        ("s", json!(DEAD)),
        ("s", json!("")),
        ("exp", json!(now + DAY)),
        ("exp", json!(format!("{}", now + DAY))),
        ("sig", json!("0".repeat(64))),
        ("sig", json!("")),
    ] {
        let mut changed = context.clone();
        changed[field] = value;
        untrusted.push(changed);
    }
    untrusted.extend([
        // 만료된 값입니다. 서명은 바릅니다.
        signed_context("kill", SESSION, now - 1),
        // 없는 값·빈 값·모양이 다른 값입니다.
        Value::Null,
        json!({}),
        json!([]),
        json!(signed_state("kill", SESSION, now + 600)),
    ]);
    for wrong in &untrusted {
        let reply = post_json(
            &hub.app,
            ACTION_PATH,
            &button_body(Some(ALLOWED), Some("tr"), wrong.clone()),
        )
        .await;
        reply.ok(&json!({ "ephemeral_text": EXPIRED }));
    }
    assert!(mm.of(Endpoint::OpenDialog).is_empty(), "nothing was opened");

    // `trigger_id`가 없거나 빈 값이면 열 수 없습니다. `context` 검사가 먼저입니다.
    for trigger_id in [None, Some("")] {
        let reply = post_json(
            &hub.app,
            ACTION_PATH,
            &button_body(Some(ALLOWED), trigger_id, context.clone()),
        )
        .await;
        reply.ok(&json!({ "ephemeral_text": NO_TRIGGER }));
    }
    let reply = post_json(&hub.app, ACTION_PATH, &button_body(None, None, json!({}))).await;
    reply.ok(&json!({ "ephemeral_text": FORBIDDEN }));

    // 서명이 바른 값이라도 세션이 없으면(보관 기간이 지났으면) 그렇게 알립니다.
    let gone = signed_context("kill", "ffffffff-0000-4000-8000-0000000000ff", now + 600);
    let reply = post_json(
        &hub.app,
        ACTION_PATH,
        &button_body(Some(ALLOWED), Some("tr"), gone),
    )
    .await;
    reply.ok(&json!({ "ephemeral_text": NO_SESSION }));
    assert!(
        mm.of(Endpoint::OpenDialog).is_empty(),
        "still nothing was opened"
    );

    // 열기 실패입니다. 사용자에게는 종류만 적습니다.
    for (answer, kind) in [
        (Answer::Status(403), "HTTP 403"),
        (Answer::Status(500), "HTTP 500"),
        (Answer::Status(401), "HTTP 401"),
        // 리다이렉트는 따라가지 않습니다. 봇 토큰을 실은 채 다른 곳으로 가지 않습니다.
        (Answer::Redirect, "HTTP 302"),
    ] {
        mm.script(&[(Endpoint::OpenDialog, answer)]);
        let reply = press_button(&hub, &context, "tr").await;
        reply.ok(&json!({ "ephemeral_text": format!("대화상자를 열지 못했습니다({kind}).") }));
    }
    assert!(!mm.saw_path("/elsewhere"), "a redirect is not followed");
    assert_eq!(mm.of(Endpoint::OpenDialog).len(), 4);
    // 결정표를 다 쓰면 다시 엽니다.
    press_button(&hub, &context, "tr").await.ok(&json!({}));
    assert_eq!(mm.of(Endpoint::OpenDialog).len(), 5);

    // 로그에는 실패의 종류가 남고 토큰·키·주소는 없습니다.
    let fresh = logs_since(&logs, before);
    assert!(
        fresh.contains("cannot open a Mattermost dialog"),
        "the capture must see the hub's own warning; got: {fresh}"
    );
    assert!(fresh.contains("HTTP 403 Forbidden"), "{fresh}");
    for never in [BOT_TOKEN, ACTION_KEY, "SECRET", "/api/v4/"] {
        assert!(
            !fresh.contains(never),
            "{never:?} leaked into the logs:\n{fresh}"
        );
    }
}

// ---- §6-6 대화상자 끝점 ----

#[tokio::test]
async fn a_dialog_submission_creates_the_action_wakes_the_device_and_announces_it() {
    let mm = FakeMattermost::spawn().await;
    let hub = test_app(&mm, Buttons::On, time::Duration::seconds(1_800));
    seed(&hub.app).await;
    let id8 = short_id(SESSION);

    // 1. 버튼 → 대화상자 → 제출. 제출의 `state`는 열기 요청에 적어 보낸 것 그대로입니다.
    let context = check_show(&hub, SESSION, "0b1d96c1", "working", &[("kill", "danger")])
        .await
        .pop()
        .expect("one button");
    assert_dialog_opens(&hub, &mm, 0, "tr-1", &context).await;
    let opened_state = mm.of(Endpoint::OpenDialog)[0].body["dialog"]["state"]
        .as_str()
        .expect("a state")
        .to_owned();
    assert_eq!(
        opened_state,
        signed_state("kill", SESSION, context["exp"].as_i64().expect("a number"))
    );
    post_json(
        &hub.app,
        DIALOG_PATH,
        &dialog_body(Some(ALLOWED), Some(&opened_state), Some(id8)),
    )
    .await
    .ok(&json!({}));
    assert_eq!(stored(&hub, "kind"), ["kill"]);
    // 대화상자 제출에는 사용자 이름이 없어 정리한 `user_id`가 이름이 됩니다.
    assert_eq!(
        stored(&hub, "requested_by"),
        [format!("mattermost@{ALLOWED}")]
    );
    // 그 기기를 기다리던 long-poll이 깨어 바로 가져갑니다.
    let action = take_one(&hub.app).await;
    assert_eq!(action["kind"], "kill");
    assert_eq!(action["session_id"], SESSION);

    // 채널에는 봇 토큰으로 일반 글을 올립니다. 본문은 채널 id와 글뿐입니다.
    let posts = mm.posts_with_message("kill 요청:");
    assert_eq!(posts.len(), 1);
    assert_eq!(
        posts[0].method,
        Method::POST,
        "the announcement is a plain post, not pinned"
    );
    assert_eq!(posts[0].path, "/api/v4/posts");
    assert_eq!(
        posts[0].authorization.as_deref(),
        Some(format!("Bearer {BOT_TOKEN}").as_str())
    );
    assert_eq!(posts[0].content_type.as_deref(), Some("application/json"));
    assert_eq!(
        posts[0].body,
        json!({ "channel_id": CHANNEL, "message": format!("kill 요청: `{id8}` · mac-b · {ALLOWED}") })
    );
    assert_eq!(posts[0].body.as_object().map(serde_json::Map::len), Some(2));
    report_rejected(&hub.app, action["action_id"].as_str().expect("an id")).await;

    // 2. 사용자 이름이 오면 그 이름을 이력과 채널 글에 씁니다. 정리 규칙은 1단계와
    //    같습니다. `state`는 이 파일이 키로 따로 만든 것입니다.
    let now = Timestamp::now().unix_timestamp();
    let mut body = dialog_body(
        Some(ALLOWED),
        Some(&signed_state("kill", SESSION, now + 600)),
        Some(id8),
    );
    body["user_name"] = json!("Ops Admin@evil\r\nx");
    post_json(&hub.app, DIALOG_PATH, &body).await.ok(&json!({}));
    assert_eq!(
        stored(&hub, "requested_by").last().map(String::as_str),
        Some("mattermost@psdminevilx"),
        "{:?}",
        stored(&hub, "requested_by")
    );
    assert_eq!(
        mm.posts_with_message("kill 요청:")[1].body["message"],
        format!("kill 요청: `{id8}` · mac-b · psdminevilx")
    );
    let action = take_one(&hub.app).await;
    report_rejected(&hub.app, action["action_id"].as_str().expect("an id")).await;

    // 3. 죽은 세션의 `resume`입니다. 웹 화면과 같은 길을 탑니다.
    post_json(
        &hub.app,
        DIALOG_PATH,
        &dialog_body(
            Some(ALLOWED),
            Some(&signed_state("resume", DEAD, now + 600)),
            Some(short_id(DEAD)),
        ),
    )
    .await
    .ok(&json!({}));
    assert_eq!(stored(&hub, "kind"), ["kill", "kill", "resume"]);
    let action = take_one(&hub.app).await;
    assert_eq!(action["kind"], "resume");
    assert_eq!(action["session_id"], DEAD);
    assert_eq!(
        mm.posts_with_message("resume 요청:")[0].body["message"],
        format!("resume 요청: `{}` · mac-b · {ALLOWED}", short_id(DEAD))
    );

    // 취소·다른 종류의 요청에는 아무 일도 하지 않습니다.
    for body in [
        json!({ "type": "dialog_cancelled", "user_id": ALLOWED, "state": signed_state("kill", SESSION, now + 600), "cancelled": true }),
        {
            let mut cancelled = dialog_body(
                Some(ALLOWED),
                Some(&signed_state("kill", SESSION, now + 600)),
                Some(id8),
            );
            cancelled["type"] = json!("dialog_submission");
            cancelled["cancelled"] = json!(true);
            cancelled
        },
        json!({ "type": "something_else", "user_id": ALLOWED, "state": signed_state("kill", SESSION, now + 600) }),
        json!({}),
    ] {
        let reply = post_json(&hub.app, DIALOG_PATH, &body).await;
        reply.ok(&json!({}));
    }
    assert_eq!(action_count(&hub), 3, "a cancellation requests nothing");
}

#[tokio::test]
async fn a_dialog_submission_that_cannot_be_accepted_says_why() {
    let (logs, before) = log_mark();
    let mm = FakeMattermost::spawn().await;
    let hub = test_app(&mm, Buttons::On, time::Duration::seconds(1_800));
    seed(&hub.app).await;
    let id8 = short_id(SESSION);
    let now = Timestamp::now().unix_timestamp();
    let state = signed_state("kill", SESSION, now + 600);

    // 권한이 없는 사용자입니다(목록에 없음·없음·빈 값).
    for user_id in [Some(STRANGER), None, Some("")] {
        let reply = post_json(
            &hub.app,
            DIALOG_PATH,
            &dialog_body(user_id, Some(&state), Some(id8)),
        )
        .await;
        reply.ok(&json!({ "error": FORBIDDEN }));
    }

    // 서명·만료·모양: 하나라도 어긋나면 같은 거절 글입니다.
    let mut tampered = state.clone();
    tampered.replace_range(0..1, "r");
    for untrusted in [
        String::new(),
        "kill".to_owned(),
        format!("kill.{SESSION}.{now}"),
        tampered.clone(),
        // 바르게 서명했어도 만료됐으면 거절입니다.
        signed_state("kill", SESSION, now - 1),
        // 다른 세션을 가리키도록 `s`만 바꿉니다.
        format!(
            "kill.{DEAD}.{}.{}",
            now + 600,
            signature("kill", SESSION, now + 600)
        ),
    ] {
        let reply = post_json(
            &hub.app,
            DIALOG_PATH,
            &dialog_body(Some(ALLOWED), Some(&untrusted), Some(id8)),
        )
        .await;
        reply.ok(&json!({ "error": EXPIRED }));
    }
    let reply = post_json(
        &hub.app,
        DIALOG_PATH,
        &dialog_body(Some(ALLOWED), None, Some(id8)),
    )
    .await;
    reply.ok(&json!({ "error": EXPIRED }));

    // 확인 글이 세션 id 앞 8자와 다릅니다. 대화상자는 닫히지 않고 칸에 글이 보입니다.
    for confirm in [
        "caafa479",
        "",
        "0b1d96c",
        "0b1d96c11",
        "0B1D96C1",
        "0b1d96c1 ",
    ] {
        let reply = post_json(
            &hub.app,
            DIALOG_PATH,
            &dialog_body(Some(ALLOWED), Some(&state), Some(confirm)),
        )
        .await;
        reply.ok(&json!({ "errors": { "confirm": CONFIRM_ERROR } }));
    }
    // 글이 아닌 값·빈 칸도 틀린 것입니다(400이 아닙니다).
    for confirm in [json!(null), json!(12345678), json!(""), json!(["0b1d96c1"])] {
        let body = json!({ "type": "dialog_submission", "user_id": ALLOWED, "state": state, "submission": { "confirm": confirm } });
        let reply = post_json(&hub.app, DIALOG_PATH, &body).await;
        reply.ok(&json!({ "errors": { "confirm": CONFIRM_ERROR } }));
    }
    assert_eq!(action_count(&hub), 0, "nothing was requested");
    assert!(mm.of(Endpoint::Create).is_empty());

    // 받아들일 수 없는 요청입니다. 살아 있는 세션은 resume할 수 없습니다.
    let reply = post_json(
        &hub.app,
        DIALOG_PATH,
        &dialog_body(
            Some(ALLOWED),
            Some(&signed_state("resume", SESSION, now + 600)),
            Some(id8),
        ),
    )
    .await;
    reply.ok(&json!({ "error": "지금 상태(working)에서는 resume할 수 없습니다." }));

    // 없는 세션입니다.
    let gone = signed_state("kill", "ffffffff-0000-4000-8000-0000000000ff", now + 600);
    let reply = post_json(
        &hub.app,
        DIALOG_PATH,
        &dialog_body(Some(ALLOWED), Some(&gone), Some("ffffffff")),
    )
    .await;
    reply.ok(&json!({ "error": NO_SESSION }));
    assert_eq!(action_count(&hub), 0);

    // 첫 요청은 받아들여집니다. 채널 글을 올리지 못해도(500) 조작은 이미 만들어졌으므로
    // `{}`이고 경고만 남깁니다.
    mm.script(&[(Endpoint::Create, Answer::Status(500))]);
    let reply = post_json(
        &hub.app,
        DIALOG_PATH,
        &dialog_body(Some(ALLOWED), Some(&state), Some(id8)),
    )
    .await;
    reply.ok(&json!({}));
    assert_eq!(action_count(&hub), 1);
    assert!(
        mm.saw_path("/api/v4/posts"),
        "the announcement was attempted"
    );
    let action = take_one(&hub.app).await;
    report_rejected(&hub.app, action["action_id"].as_str().expect("an id")).await;

    // 진행 중인 조작이 있으면 바쁩니다. 같은 세션에 연달아 요청합니다.
    post_json(
        &hub.app,
        DIALOG_PATH,
        &dialog_body(Some(ALLOWED), Some(&state), Some(id8)),
    )
    .await
    .ok(&json!({}));
    assert_eq!(action_count(&hub), 2);
    // 창(1분에 10건)이 차면 묻지도 않고 속도 제한 글입니다. 지금까지 속도 제한을
    // 지난 요청은 넷입니다(resume 거절·없는 세션·만들어짐 둘). 여섯 번 더 바쁘면
    // 창이 차고, 그다음은 속도 제한입니다.
    for _ in 0..6 {
        let reply = post_json(
            &hub.app,
            DIALOG_PATH,
            &dialog_body(Some(ALLOWED), Some(&state), Some(id8)),
        )
        .await;
        reply.ok(&json!({ "error": BUSY }));
    }
    let reply = post_json(
        &hub.app,
        DIALOG_PATH,
        &dialog_body(Some(ALLOWED), Some(&state), Some(id8)),
    )
    .await;
    reply.ok(&json!({ "error": RATE_LIMITED }));
    assert_eq!(action_count(&hub), 2);

    let fresh = logs_since(&logs, before);
    assert!(
        fresh.contains("cannot announce a remote action request"),
        "the capture must see the hub's own warning; got: {fresh}"
    );
    for never in [BOT_TOKEN, ACTION_KEY, "SECRET", "/api/v4/"] {
        assert!(
            !fresh.contains(never),
            "{never:?} leaked into the logs:\n{fresh}"
        );
    }
}

#[tokio::test]
async fn an_offline_device_refuses_a_request_sent_from_a_dialog() {
    let mm = FakeMattermost::spawn().await;
    // 하트비트가 한 번도 없는 기기는 `offline`입니다.
    let hub = test_app(&mm, Buttons::On, time::Duration::seconds(1_800));
    post_ingest(
        &hub.app,
        &[envelope(SESSION, "UserPromptSubmit", json!({}))],
    )
    .await;
    let now = Timestamp::now().unix_timestamp();
    let reply = post_json(
        &hub.app,
        DIALOG_PATH,
        &dialog_body(
            Some(ALLOWED),
            Some(&signed_state("kill", SESSION, now + 600)),
            Some(short_id(SESSION)),
        ),
    )
    .await;
    reply.ok(&json!({ "error": OFFLINE }));
    assert_eq!(action_count(&hub), 0);
}

// ---- §6-7 비밀 ----

#[tokio::test]
async fn the_signing_key_and_the_bot_token_never_reach_the_replies_or_the_logs() {
    let (logs, before) = log_mark();
    let mm = FakeMattermost::spawn().await;
    let hub = test_app(&mm, Buttons::On, time::Duration::seconds(1_800));
    seed(&hub.app).await;
    let now = Timestamp::now().unix_timestamp();
    let id8 = short_id(SESSION);
    let context = check_show(&hub, SESSION, "0b1d96c1", "working", &[("kill", "danger")])
        .await
        .pop()
        .expect("one button");
    let state = signed_state("kill", SESSION, now + 600);

    // 두 끝점이 내는 응답의 모든 종류를 모읍니다.
    let mut replies = Vec::new();
    replies.push(show(&hub.app, "0b1d").await.text);
    replies.push(press_button(&hub, &context, "tr").await.text);
    mm.script(&[(Endpoint::OpenDialog, Answer::Status(403))]);
    replies.push(press_button(&hub, &context, "tr").await.text);
    replies.push(
        post_json(
            &hub.app,
            ACTION_PATH,
            &button_body(Some(STRANGER), Some("tr"), context.clone()),
        )
        .await
        .text,
    );
    replies.push(
        post_json(
            &hub.app,
            ACTION_PATH,
            &button_body(Some(ALLOWED), None, json!({})),
        )
        .await
        .text,
    );
    mm.script(&[(Endpoint::Create, Answer::Status(500))]);
    for body in [
        dialog_body(Some(ALLOWED), Some(&state), Some("caafa479")),
        dialog_body(Some(ALLOWED), Some(&state), Some(id8)),
        dialog_body(Some(ALLOWED), Some("not-a-state"), Some(id8)),
        dialog_body(Some(STRANGER), Some(&state), Some(id8)),
        dialog_body(
            Some(ALLOWED),
            Some(&signed_state("resume", SESSION, now + 600)),
            Some(id8),
        ),
    ] {
        replies.push(post_json(&hub.app, DIALOG_PATH, &body).await.text);
    }
    for path in [ACTION_PATH, DIALOG_PATH] {
        replies.push(
            send(&hub.app, Method::POST, path, &[], Some(b"{".to_vec()))
                .await
                .text,
        );
        replies.push(
            send(
                &hub.app,
                Method::POST,
                path,
                &[],
                Some(vec![b'x'; 9 * 1024]),
            )
            .await
            .text,
        );
    }

    for text in &replies {
        assert!(!text.is_empty());
        for never in [BOT_TOKEN, ACTION_KEY, "SECRET"] {
            assert!(
                !text.contains(never),
                "{never:?} leaked into a reply: {text}"
            );
        }
    }
    let fresh = logs_since(&logs, before);
    assert!(
        fresh.contains("/api/v1/mattermost/dialog"),
        "the capture must see the hub's own request logs; got: {fresh}"
    );
    for never in [BOT_TOKEN, ACTION_KEY, "SECRET", "/api/v4/"] {
        assert!(
            !fresh.contains(never),
            "{never:?} leaked into the logs:\n{fresh}"
        );
    }
}

// ---- 실제 허브(`serve`): 시작 검사와 webhook 알림 ----

/// 떠 있는 허브에 요청을 보내는 도구입니다.
struct HubClient {
    /// `http://127.0.0.1:<port>`입니다.
    base: String,
    client: reqwest::Client,
}

impl HubClient {
    fn new(hub: &ccwatch_hub::HubHandle) -> Self {
        Self {
            base: format!("http://{}", hub.local_addr),
            client: reqwest::Client::new(),
        }
    }

    /// 기기 토큰으로 JSON 본문을 보냅니다. (상태 코드, JSON 본문)을 돌려줍니다.
    async fn post(&self, path: &str, body: &Value) -> (u16, Value) {
        let response = self
            .client
            .post(format!("{}{path}", self.base))
            .header(MAC_B_AUTH.0, MAC_B_AUTH.1)
            .json(body)
            .send()
            .await
            .expect("the hub answers");
        let status = response.status().as_u16();
        let text = response.text().await.expect("a body");
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// 이벤트 묶음을 보냅니다. 저장되어야 합니다.
    async fn ingest(&self, events: &[Envelope]) {
        let (status, body) = self
            .post("/api/v1/ingest", &json!({"host": MAC_B, "events": events}))
            .await;
        assert_eq!(status, 200, "{body}");
    }

    /// 프로세스 목록이 비어 있는 하트비트를 보냅니다.
    async fn beat(&self) {
        let (status, body) = self
            .post("/api/v1/heartbeat", &heartbeat_body(json!([])))
            .await;
        assert_eq!(status, 200, "{body}");
    }

    /// Mattermost 서버처럼 인증 없이 JSON 본문을 보냅니다. (상태 코드, JSON 본문)입니다.
    async fn as_mattermost(&self, path: &str, body: &Value) -> (u16, Value) {
        let response = self
            .client
            .post(format!("{}{path}", self.base))
            .json(body)
            .send()
            .await
            .expect("the hub answers");
        let status = response.status().as_u16();
        let text = response.text().await.expect("a body");
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// 허용된 사용자가 `/ccw <text>`를 칩니다(폼). 응답 JSON을 돌려줍니다.
    async fn slash(&self, text: &str) -> Value {
        let response = self
            .client
            .post(format!("{}{COMMAND_PATH}", self.base))
            .form(&[
                ("token", COMMAND_TOKEN),
                ("user_id", ALLOWED),
                ("user_name", "ops.user_1"),
                ("text", text),
            ])
            .send()
            .await
            .expect("the hub answers");
        assert_eq!(response.status().as_u16(), 200);
        response.json().await.expect("json")
    }

    /// 기기가 long-poll로 조작을 하나 가져갑니다.
    async fn take(&self) -> Value {
        let response = self
            .client
            .get(format!("{}/api/v1/actions/next?wait=5", self.base))
            .header(MAC_B_AUTH.0, MAC_B_AUTH.1)
            .send()
            .await
            .expect("the hub answers");
        assert_eq!(response.status().as_u16(), 200);
        response.json().await.expect("json")
    }
}

/// `condition`이 참이 될 때까지 기다립니다. 상한을 넘기면 실패합니다.
async fn wait_for(what: &str, condition: impl Fn() -> bool) {
    let done = tokio::time::timeout(PATIENCE, async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;
    assert!(done.is_ok(), "timed out waiting for {what}");
}

/// `toml`로 허브를 띄웁니다.
async fn start(toml: &str) -> ccwatch_hub::HubHandle {
    let config = HubConfig::from_toml(toml).expect("a valid hub.toml");
    serve(loopback().await, config, options())
        .await
        .expect("the hub starts")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_loose_or_short_signing_key_stops_the_hub_and_the_start_log_has_no_key() {
    let (logs, before) = log_mark();
    let mm = FakeMattermost::spawn().await;
    let parts = Parts::new();
    let config = |parts: &Parts| {
        HubConfig::from_toml(&format!(
            "{}{}{}",
            parts.head(),
            parts.mattermost_tables(&mm.url),
            parts.actions_table()
        ))
        .expect("a valid hub.toml")
    };

    // `fs::write`는 없는 파일을 0644로 만듭니다. 이미 있는 파일을 덮어쓰면 권한이
    // 그대로 남으니 여기서는 권한까지 0644로 둡니다. 느슨한 권한으로는 시작하지
    // 않습니다. 오류에는 경로와 권한만 들어가고 키는 들어가지 않습니다.
    write_secret(&parts.action_secret, ACTION_KEY, 0o644);
    let err = serve(loopback().await, config(&parts), options())
        .await
        .err()
        .expect("0644 must stop the hub");
    let text = err.to_string();
    assert!(
        text.ends_with("action-secret has mode 0644; run `chmod 600` (or `chmod 640`) on it"),
        "{text}"
    );
    assert!(!text.contains("SECRET"), "{text}");
    assert!(!format!("{err:?}").contains("SECRET"), "{err:?}");
    assert!(
        !parts.db.exists(),
        "the database is opened only after every secret file is read"
    );

    // 32바이트 미만의 키로는 서명할 수 없으므로 시작하지 않습니다.
    write_secret(&parts.action_secret, SHORT_KEY, 0o600);
    let err = serve(loopback().await, config(&parts), options())
        .await
        .err()
        .expect("a short key must stop the hub");
    let text = err.to_string();
    assert!(
        text.contains("action-secret is too short to sign with: it must hold at least 32 bytes"),
        "{text}"
    );
    assert!(!text.contains("SECRET"), "{text}");
    assert!(!format!("{err:?}").contains("SECRET"), "{err:?}");
    assert!(!parts.db.exists());

    // 봇 토큰·주소·채널을 함께 쓰므로 `[mattermost.status]` 없이는 둘 수 없습니다.
    let without_status = format!(
        "{}[mattermost]\ncommand_token_file = '{}'\nallowed_user_ids = ['{ALLOWED}']\n{}",
        parts.head(),
        parts.command_token.display(),
        parts.actions_table()
    );
    let err = HubConfig::from_toml(&without_status).expect_err("the buttons need the status table");
    assert!(
        err.to_string()
            .contains("[mattermost.actions] needs the [mattermost.status] table"),
        "{err}"
    );

    // 0600이면 시작합니다. 시작 로그에는 경로와 시간만 남습니다.
    write_secret(&parts.action_secret, ACTION_KEY, 0o600);
    let hub = start(&format!(
        "{}{}{}",
        parts.head(),
        parts.mattermost_tables(&mm.url),
        parts.actions_table()
    ))
    .await;
    let client = HubClient::new(&hub);

    // 실제 HTTP로 버튼→대화상자→제출→기기가 가져감→채널 글을 한 번에 봅니다.
    let (status, _) = client
        .post("/api/v1/heartbeat", &heartbeat_body(living_processes()))
        .await;
    assert_eq!(status, 200);
    client
        .ingest(&[
            envelope(SESSION, "SessionStart", json!({"source": "startup"})),
            envelope(SESSION, "UserPromptSubmit", json!({})),
        ])
        .await;
    let shown = client.slash("show 0b1d96c1").await;
    assert_eq!(
        shown["attachments"][0]["actions"][0]["id"], "kill",
        "{shown}"
    );
    let context = shown["attachments"][0]["actions"][0]["integration"]["context"].clone();
    assert_eq!(
        context["sig"],
        signature("kill", SESSION, context["exp"].as_i64().expect("a number"))
    );

    let (status, body) = client
        .as_mattermost(
            ACTION_PATH,
            &button_body(Some(ALLOWED), Some("tr-http"), context.clone()),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({}));
    let opened = mm.of(Endpoint::OpenDialog);
    assert_eq!(opened.len(), 1, "{opened:?}");
    assert_eq!(opened[0].body["trigger_id"], "tr-http");
    assert_eq!(opened[0].body["url"], format!("{HUB_URL}{DIALOG_PATH}"));
    let state = opened[0].body["dialog"]["state"]
        .as_str()
        .expect("a state")
        .to_owned();

    let (status, body) = client
        .as_mattermost(
            DIALOG_PATH,
            &dialog_body(Some(ALLOWED), Some(&state), Some(short_id(SESSION))),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({}));
    let action = client.take().await;
    assert_eq!(action["kind"], "kill", "{action}");
    assert_eq!(action["session_id"], SESSION, "{action}");
    wait_for("the announcement on the channel", || {
        !mm.posts_with_message(&format!("kill 요청: `{}`", short_id(SESSION)))
            .is_empty()
    })
    .await;
    // 권한 없는 사용자의 버튼 누름도 실제 HTTP로 글로 답합니다.
    let (status, body) = client
        .as_mattermost(
            ACTION_PATH,
            &button_body(Some(STRANGER), Some("tr"), context),
        )
        .await;
    assert_eq!(status, 200);
    assert_eq!(body, json!({ "ephemeral_text": FORBIDDEN }));
    hub.stop().await.expect("a graceful stop");

    let fresh = logs_since(&logs, before);
    assert!(
        fresh.contains(
            "serving the Mattermost buttons at /api/v1/mattermost/action and /api/v1/mattermost/dialog"
        ),
        "the capture must see the hub's own start log; got: {fresh}"
    );
    assert!(
        fresh.contains("action-secret"),
        "the path is logged: {fresh}"
    );
    for never in [BOT_TOKEN, ACTION_KEY, "SECRET", "/api/v4/"] {
        assert!(
            !fresh.contains(never),
            "{never:?} leaked into the logs:\n{fresh}"
        );
    }
}

/// webhook 알림을 받는 가짜 sink입니다. 본문을 글 그대로 남깁니다.
struct FakeWebhook {
    bodies: Arc<Mutex<Vec<String>>>,
    /// `http://127.0.0.1:<port>`입니다.
    url: String,
    task: Option<JoinHandle<()>>,
}

/// 가짜 sink의 끝점입니다. 본문을 기록하고 200으로 답합니다.
async fn receive_webhook(State(bodies): State<Arc<Mutex<Vec<String>>>>, body: Bytes) -> StatusCode {
    bodies
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(String::from_utf8_lossy(&body).into_owned());
    StatusCode::OK
}

impl FakeWebhook {
    async fn spawn() -> Self {
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the loopback address");
        let addr = listener.local_addr().expect("an addr");
        let router = Router::new()
            .fallback(receive_webhook)
            .with_state(Arc::clone(&bodies));
        let task = tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, router).await {
                tracing::warn!(error = %err, "the fake webhook sink stopped");
            }
        });
        Self {
            bodies,
            url: format!("http://{addr}"),
            task: Some(task),
        }
    }

    /// 받은 본문들입니다(도착한 순서대로).
    fn bodies(&self) -> Vec<String> {
        self.bodies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for FakeWebhook {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// 알림에 버튼이 다는 세션 죽음을 일으키는 사건입니다. 그 세션만 프로세스를 압니다.
fn dead_events(session: &str) -> Vec<Envelope> {
    vec![
        envelope(session, "SessionStart", json!({"source": "startup"})),
        envelope(
            session,
            "UserPromptSubmit",
            json!({"prompt_excerpt": "이 글은 알림에 나오면 안 됩니다"}),
        ),
    ]
}

/// `toml`로 허브를 띄워 죽음 알림 하나를 일으키고, webhook이 받은 죽음 알림 본문을
/// 글 그대로 돌려줍니다. 허브는 멈춥니다.
async fn dead_alert(toml: &str, hook: &FakeWebhook, session: &str) -> String {
    let hub = start(toml).await;
    let client = HubClient::new(&hub);
    client.beat().await;
    client.ingest(&dead_events(session)).await;
    client.beat().await;
    client.beat().await;
    wait_for("the death alert", || {
        hook.bodies().iter().any(|body| body.contains("☠ 죽음 — "))
    })
    .await;
    hub.stop().await.expect("a graceful stop");
    hook.bodies()
        .into_iter()
        .find(|body| body.contains("☠ 죽음 — "))
        .expect("the death alert")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn webhook_notifications_carry_buttons_only_where_asked() {
    const S_ERR: &str = "aaaa1111-0000-4000-8000-0000000000e1";
    const S_APPROVAL: &str = "bbbb2222-0000-4000-8000-0000000000a1";
    const S_DEAD: &str = "cccc3333-0000-4000-8000-0000000000d1";
    let mm = FakeMattermost::spawn().await;

    // A: `mattermost_actions = true`이고 `[mattermost.actions]` 표가 있습니다.
    let hook = FakeWebhook::spawn().await;
    let parts = Parts::new();
    parts.set_webhook_url(&hook.url);
    let hub = start(&format!(
        "{}{}{}{}",
        parts.head(),
        parts.mattermost_tables(&mm.url),
        parts.actions_table(),
        parts.notify_table(true)
    ))
    .await;
    let client = HubClient::new(&hub);
    client.beat().await;
    // 오류·승인 대기 세션은 프로세스를 모르고, `S_DEAD`만 압니다. 하트비트가 비어
    // 있으니 두 번 뒤에 `S_DEAD`만 죽습니다.
    let mut events = vec![
        orphan_envelope(S_ERR, "StopFailure", json!({"error": "api_error"})),
        orphan_envelope(
            S_APPROVAL,
            "PermissionRequest",
            json!({"tool_name": "Bash"}),
        ),
    ];
    events.extend(dead_events(S_DEAD));
    client.ingest(&events).await;
    client.beat().await;
    client.beat().await;
    // 승인 대기 알림은 1초 뒤에야 나가고, 그동안 기기가 살아 있어야 합니다.
    let started = Instant::now();
    loop {
        let bodies = hook.bodies();
        let has = |head: &str| bodies.iter().any(|body| body.contains(head));
        if has("✖ 오류 — ") && has("☠ 죽음 — ") && has("⚠ 승인 대기 ") {
            break;
        }
        assert!(
            started.elapsed() < PATIENCE,
            "the session alerts did not arrive: {bodies:?}"
        );
        client.beat().await;
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    // 하트비트가 끊기면 기기 끊김 알림입니다. 세션과 묶여 있지 않은 알림입니다.
    wait_for("the offline alert", || {
        hook.bodies()
            .iter()
            .any(|body| body.contains("기기 끊김 — "))
    })
    .await;

    // 죽음 알림의 버튼은 실제 허브에서 대화상자를 엽니다. 기기가 지금은 끊겨 있으니
    // 하트비트를 한 번 더 보내 resume을 받을 수 있게 합니다.
    let dead = hook
        .bodies()
        .into_iter()
        .find(|body| body.contains("☠ 죽음 — "))
        .expect("the death alert");
    let dead: Value = serde_json::from_str(&dead).expect("JSON");
    let context = dead["attachments"][0]["actions"][0]["integration"]["context"].clone();
    let (status, body) = client
        .as_mattermost(
            ACTION_PATH,
            &button_body(Some(ALLOWED), Some("from-webhook"), context.clone()),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({}));
    let opened = mm.of(Endpoint::OpenDialog);
    assert_eq!(
        opened
            .last()
            .map(|request| request.body["trigger_id"].clone()),
        Some(json!("from-webhook"))
    );
    let state = opened.last().expect("opened").body["dialog"]["state"]
        .as_str()
        .expect("a state")
        .to_owned();
    client.beat().await;
    let (status, body) = client
        .as_mattermost(
            DIALOG_PATH,
            &dialog_body(Some(ALLOWED), Some(&state), Some(short_id(S_DEAD))),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({}));
    let action = client.take().await;
    assert_eq!(action["kind"], "resume", "{action}");
    assert_eq!(action["session_id"], S_DEAD, "{action}");
    hub.stop().await.expect("a graceful stop");

    // 알림마다 확인합니다. 기기가 다시 연결된 뒤에도 알림은 각 한 번씩입니다
    // (`recovery`는 꺼져 있습니다).
    let bodies = hook.bodies();
    let parsed: Vec<Value> = bodies
        .iter()
        .map(|body| serde_json::from_str::<Value>(body).expect("JSON"))
        .collect();
    let by_head = |head: &str| -> Value {
        parsed
            .iter()
            .find(|body| {
                body["text"]
                    .as_str()
                    .is_some_and(|text| text.starts_with(head))
            })
            .unwrap_or_else(|| panic!("no alert starting with {head:?}: {bodies:?}"))
            .clone()
    };
    let now = Timestamp::now().unix_timestamp();
    assert_eq!(parsed.len(), 4, "{bodies:?}");
    // 죽은 세션은 다시 열 수 있고, 오류 세션은 끝낼 수만 있습니다. 허브가 resume을
    // 받는 세션은 `dead`·`ended`뿐이라 오류 알림에는 `kill`이 붙습니다(명세 §3.2
    // 바로잡음).
    for (head, session, kind, style) in [
        ("✖ 오류 — ", S_ERR, "kill", "danger"),
        ("☠ 죽음 — ", S_DEAD, "resume", "primary"),
        ("⚠ 승인 대기 ", S_APPROVAL, "kill", "danger"),
    ] {
        let body = by_head(head);
        // 글은 그대로이고 `attachments`가 더해집니다.
        assert_eq!(
            body.as_object().map(serde_json::Map::len),
            Some(3),
            "{body}"
        );
        assert_eq!(body["username"], "ccwatch");
        assert!(
            !body["text"]
                .as_str()
                .expect("text")
                .contains("이 글은 알림에 나오면 안 됩니다")
        );
        let action = &body["attachments"][0]["actions"];
        assert_eq!(action.as_array().map(Vec::len), Some(1), "{action}");
        assert_eq!(action[0]["id"], kind);
        assert_eq!(action[0]["name"], kind);
        assert_eq!(action[0]["type"], "button");
        assert_eq!(action[0]["style"], style);
        assert_eq!(
            action[0]["integration"]["url"],
            format!("{HUB_URL}{ACTION_PATH}")
        );
        let context = &action[0]["integration"]["context"];
        assert_eq!(context["a"], kind);
        assert_eq!(context["s"], session);
        let exp = context["exp"].as_i64().expect("a number");
        assert!(
            (now + 7 * DAY - 5..=now + 7 * DAY + 5).contains(&exp),
            "{context}"
        );
        assert_eq!(context["sig"], signature(kind, session, exp));
    }
    // 기기 알림에는 버튼이 없습니다. 본문은 키 둘뿐입니다.
    assert_eq!(
        by_head("기기 끊김 — "),
        json!({ "text": "기기 끊김 — mac-b", "username": "ccwatch" })
    );
    let dead_text = by_head("☠ 죽음 — ")["text"].clone();

    // B: `mattermost_actions`를 적지 않았습니다(기본값 거짓). 표가 있어도 본문은
    //    버튼이 생기기 전과 글자까지 같습니다.
    let plain_hook = FakeWebhook::spawn().await;
    let plain_parts = Parts::new();
    plain_parts.set_webhook_url(&plain_hook.url);
    let plain = dead_alert(
        &format!(
            "{}{}{}{}",
            plain_parts.head(),
            plain_parts.mattermost_tables(&mm.url),
            plain_parts.actions_table(),
            plain_parts.notify_table(false)
        ),
        &plain_hook,
        S_DEAD,
    )
    .await;
    assert_eq!(
        plain,
        serde_json::to_string(&json!({ "text": dead_text, "username": "ccwatch" }))
            .expect("serializable"),
        "the body must be byte-for-byte what it was before buttons existed"
    );
    assert_eq!(
        plain_hook
            .bodies()
            .iter()
            .filter(|body| body.contains("☠ 죽음 — "))
            .count(),
        1,
        "the death is alerted once: {:?}",
        plain_hook.bodies()
    );

    // C: `mattermost_actions = true`인데 `[mattermost.actions]` 표가 없습니다. 버튼을
    //    달지 않고 두 버튼 끝점은 404입니다.
    let bare_hook = FakeWebhook::spawn().await;
    let bare_parts = Parts::new();
    bare_parts.set_webhook_url(&bare_hook.url);
    let bare = start(&format!(
        "{}{}{}",
        bare_parts.head(),
        bare_parts.mattermost_tables(&mm.url),
        bare_parts.notify_table(true)
    ))
    .await;
    let bare_client = HubClient::new(&bare);
    bare_client.beat().await;
    bare_client.ingest(&dead_events(S_DEAD)).await;
    bare_client.beat().await;
    bare_client.beat().await;
    wait_for("the death alert without buttons", || {
        bare_hook
            .bodies()
            .iter()
            .any(|body| body.contains("☠ 죽음 — "))
    })
    .await;
    let (status, _) = bare_client
        .as_mattermost(
            ACTION_PATH,
            &button_body(Some(ALLOWED), Some("tr"), json!({})),
        )
        .await;
    assert_eq!(status, 404);
    bare.stop().await.expect("a graceful stop");
    let dead_bodies: Vec<String> = bare_hook
        .bodies()
        .into_iter()
        .filter(|body| body.contains("☠ 죽음 — "))
        .collect();
    assert_eq!(
        dead_bodies,
        [plain],
        "no actions table means no attachments"
    );
}
