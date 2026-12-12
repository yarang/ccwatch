//! Mattermost 사용자 시간대 통합 테스트 (docs/tasks/m5-4.md §5-4·§5-5·§5-6).
//!
//! - `/ccw show`의 시작 시각과 원격 조작 시각이 명령을 친 사용자의 프로필 시간대로
//!   나옵니다(§5-4). 사용자마다 따로이고, 한 번 읽은 시간대는 다시 묻지 않습니다.
//! - 프로필을 읽을 수 없을 때(404·거절·오류·302·읽을 수 없는 본문·시간대 없음·모르는
//!   이름·틀린 봇 토큰) 대체 시간대로 답하고 글은 늘 200으로 나갑니다. 리다이렉트는
//!   따라가지 않습니다. 프로필 조회가 3초를 넘기면 기다리지 않고 대체 시간대입니다.
//! - 봇 토큰이 없으면(`[mattermost.status]` 표가 없으면) Mattermost를 부르지 않고 대체
//!   시간대입니다.
//! - 고정 상태 글의 "갱신" 시각은 `allowed_user_ids`의 첫 사용자의 시간대입니다(§5-5).
//!   읽지 못하면 대체 시간대이고, 그래도 갱신은 계속됩니다.
//! - 설정(§5-6): `timezone`의 기본값은 `UTC`입니다. 시스템 tzdb에 없는 이름이면 허브가
//!   시작하지 않습니다. 옛 `utc_offset`은 모르는 키입니다.
//!
//! 라우터에 `oneshot`으로 요청을 보내거나, 실제 허브(`serve`)와 `127.0.0.1:0`에 띄운 작은
//! axum 가짜 Mattermost를 실제 HTTP로 잇습니다. 프로필 조회의 경로·머리글(Bearer)을
//! 가짜가 받은 것으로 확인합니다. 데이터베이스는 임시 디렉터리에 있습니다.
//!
//! 시간대 규칙은 시스템 tzdb(`/usr/share/zoneinfo`)에서 읽습니다. 그래서 실제 시간대
//! 이름이 결과에 보여야 하는 시험은 tzdb가 있을 때만 돕니다. 없으면 그 사실을 적고
//! 건너뜁니다(명세 §5). 서울(`+09:00`)과 콜카타(`+05:30`)는 연중 오프셋이 같아 기대값을
//! 허브와 별개로 `time`의 고정 오프셋으로 계산할 수 있습니다. 여름 시간이 든 표기
//! (`EDT`·`EST`)와 약어가 숫자뿐인 시간대는 `format.rs`의 단위 시험이 봅니다.
//!
//! 비밀 파일의 권한을 검사하는 일은 POSIX 권한이 있는 플랫폼에서만 의미가 있어
//! 이 파일 전체가 유닉스 전용입니다.

#![cfg(unix)]

use std::collections::HashMap;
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
use time::UtcOffset;
use time::format_description::well_known::Rfc3339;
use time::macros::format_description;
use time::macros::offset;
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
/// 시험 세션의 작업 디렉터리입니다.
const CWD: &str = "/opt/repos/ccwatch";
/// 살아 있는 `working` 세션입니다.
const SESSION: &str = "0b1d96c1-2222-4333-8444-555566667777";

/// 슬래시 명령 토큰입니다. 로그·응답·오류 어디에도 새면 안 됩니다.
const COMMAND_TOKEN: &str = "mm-timezone-SECRET-command-token";
/// 봇 토큰입니다. 로그·응답·오류 어디에도 새면 안 됩니다.
const BOT_TOKEN: &str = "mm-timezone-SECRET-bot-token";
/// 자동 시간대를 쓰는 사용자입니다(명세 §1의 예시). `allowed_user_ids`의 첫 사용자입니다.
const ALLOWED: &str = "user01example0000000000001";
/// 수동 시간대를 쓰는 사용자입니다. `allowed_user_ids`의 둘째입니다.
const SECOND: &str = "zzyxwvu0987654321zyxwvuts";
/// 프로필을 읽을 수 없는 사용자들입니다. 시험마다 하나씩 씁니다(26자).
const U_REFUSED: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaa02";
const U_BROKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaa03";
const U_REDIRECT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaa04";
const U_UNREADABLE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaa05";
const U_UNKNOWN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaa01";
const U_EMPTY: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaa06";
const U_NO_AUTOMATIC: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaa07";
const U_UNKNOWN_ZONE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaa08";
const U_MALFORMED_ZONE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaa09";
const U_SLOW: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaa10";
const U_FALLBACK: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaa11";
/// 목록에 없는 사용자 id입니다.
const STRANGER: &str = "zzyxwvu0987654321zyxwvutrq";

/// 고정 글을 올리는 채널입니다(26자).
const CHANNEL: &str = "chan01example0000000000001";
const COMMAND_PATH: &str = "/api/v1/mattermost/command";
/// 화면이 보내는 머리글입니다. 슬래시 명령 끝점은 이것을 요구하지 않습니다.
const UI_HEADER: (&str, &str) = ("x-requested-with", "ccwatch");
/// 무엇을 기다리는 상한입니다. 시험이 여럿이 함께 돌므로 넉넉히 둡니다.
const PATIENCE: Duration = Duration::from_secs(20);
/// 서울의 오프셋입니다(연중 같습니다).
const SEOUL: UtcOffset = offset!(+9:00);
/// 콜카타의 오프셋입니다(연중 같습니다).
const KOLKATA: UtcOffset = offset!(+5:30);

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

/// 로그에 새면 안 되는 것들입니다. 두 토큰과 Mattermost API의 경로입니다.
const NEVER_LOGGED: [&str; 3] = [BOT_TOKEN, COMMAND_TOKEN, "/api/v4/"];

// ---- 가짜 Mattermost ----

/// Mattermost 끝점의 종류입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Endpoint {
    /// `GET /api/v4/users/{id}`: 사용자 프로필입니다. 허브가 시간대를 읽습니다(M5 4단계).
    User,
    /// `POST /api/v4/posts`: 새 글입니다(고정 상태 글).
    Create,
    /// `PUT /api/v4/posts/{id}/patch`: 글을 고칩니다.
    Patch,
    /// `POST /api/v4/posts/{id}/pin`: 글을 고정합니다.
    Pin,
    /// 그 밖의 요청입니다(리다이렉트를 따라갔다면 오는 `/elsewhere`).
    Other,
}

impl Endpoint {
    /// 메서드와 경로로 끝점을 가립니다.
    fn of(method: &Method, path: &str) -> Self {
        match (method, path) {
            (&Method::GET, path) if path.starts_with("/api/v4/users/") => Self::User,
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
    /// 정상입니다. 사용자 프로필은 [`FakeMattermost::set_timezone`]으로 정한 대로
    /// 답하고, 정해 두지 않은 사용자는 404입니다.
    Ok,
    /// 이 상태 코드로 답합니다.
    Status(u16),
    /// 302 `/elsewhere`입니다. 허브가 따라가면 `/elsewhere`로 요청이 옵니다.
    Redirect,
    /// 사용자 프로필 조회에 200과 JSON이 아닌 본문으로 답합니다.
    Unreadable,
    /// 사용자 프로필 조회를 30초 동안 붙잡았다가 답합니다(멈춘 서버).
    Slow,
}

/// 가짜 Mattermost가 받은 요청 하나입니다.
#[derive(Debug, Clone)]
struct Received {
    method: Method,
    path: String,
    /// `Authorization` 머리글 값입니다. 없으면 `None`입니다.
    authorization: Option<String>,
    /// JSON 본문입니다. 본문이 없거나 JSON이 아니면 `Null`입니다.
    body: Value,
}

/// 가짜 Mattermost의 상태입니다.
struct FakeState {
    /// 맞는 봇 토큰입니다. 다른 `Authorization` 머리글은 401로 답합니다.
    expected_token: String,
    received: Mutex<Vec<Received>>,
    /// 끝점별로 차례로 내는 답입니다. 그 끝점의 앞 항목을 하나씩 씁니다. 비면
    /// 정상입니다.
    script: Mutex<VecDeque<(Endpoint, Answer)>>,
    /// 사용자 id → 프로필의 `timezone` 객체입니다. 없는 사용자는 404입니다.
    timezones: Mutex<HashMap<String, Value>>,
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

/// 이 상태 코드로 답합니다.
fn status(code: u16) -> Response {
    StatusCode::from_u16(code)
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
        .into_response()
}

/// 302 `/elsewhere`로 답합니다.
fn redirect() -> Response {
    (
        StatusCode::FOUND,
        [("location", "/elsewhere")],
        String::new(),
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
            body: body.clone(),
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
    let user_id = path
        .trim_start_matches("/api/v4/users/")
        .trim_end_matches('/')
        .to_owned();
    let post_id = path
        .trim_start_matches("/api/v4/posts/")
        .trim_end_matches("/patch")
        .trim_end_matches("/pin")
        .to_owned();

    // 사용자 프로필 조회입니다. 시간대를 알려 주는 끝점이라 답의 종류가 많습니다.
    if endpoint == Endpoint::User {
        return match answer {
            Answer::Slow => {
                tokio::time::sleep(Duration::from_secs(30)).await;
                StatusCode::OK.into_response()
            }
            Answer::Unreadable => {
                (StatusCode::OK, String::from("<html>not json</html>")).into_response()
            }
            Answer::Ok => match state
                .timezones
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&user_id)
                .cloned()
            {
                // Mattermost가 돌려주는 사용자 객체 가운데 쓰는 부분입니다.
                Some(timezone) => (
                    StatusCode::OK,
                    Json(json!({
                        "id": user_id,
                        "create_at": 1_767_225_600_000_i64,
                        "update_at": 1_767_225_600_000_i64,
                        "delete_at": 0,
                        "username": "ops",
                        "roles": "system_user",
                        "timezone": timezone,
                    })),
                )
                    .into_response(),
                None => error(
                    StatusCode::NOT_FOUND,
                    "app.user.get.app_error",
                    "We could not find the user.",
                ),
            },
            Answer::Status(code) => status(code),
            Answer::Redirect => redirect(),
        };
    }

    // 고정 상태 글의 끝점들입니다.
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
        (Endpoint::Patch, Answer::Ok) => (
            StatusCode::OK,
            Json(json!({ "id": post_id, "message": body["message"], "is_pinned": true })),
        )
            .into_response(),
        (Endpoint::Pin, Answer::Ok) => {
            (StatusCode::OK, Json(json!({ "status": "OK" }))).into_response()
        }
        // 모르는 끝점입니다(위에서 돌려보낸 사용자 프로필 조회의 정상 답은 여기 오지
        // 않습니다).
        (_, Answer::Ok) => StatusCode::NOT_FOUND.into_response(),
        (_, Answer::Status(code)) => status(code),
        (_, Answer::Redirect) => redirect(),
        // 프로필 조회에만 쓰는 답이 다른 끝점에 왔습니다. 정상으로 답합니다.
        (_, Answer::Slow | Answer::Unreadable) => (StatusCode::OK, Json(json!({}))).into_response(),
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
            timezones: Mutex::new(HashMap::new()),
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

    /// 사용자 `user_id`의 프로필에 이 `timezone` 객체가 있게 합니다.
    fn set_timezone(&self, user_id: &str, timezone: Value) {
        self.state
            .timezones
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(user_id.to_owned(), timezone);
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

    /// 받은 요청 가운데 사용자 프로필 조회가 아닌 것들입니다.
    fn except_users(&self) -> Vec<Received> {
        self.all()
            .into_iter()
            .filter(|request| Endpoint::of(&request.method, &request.path) != Endpoint::User)
            .collect()
    }

    /// 프로필 조회를 물어본 사용자 id입니다(물어본 순서대로).
    fn asked(&self) -> Vec<String> {
        self.of(Endpoint::User)
            .iter()
            .map(|request| request.path.trim_start_matches("/api/v4/users/").to_owned())
            .collect()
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

/// 프로필 조회 하나가 올바른 모양인지 확인합니다. 봇 토큰으로 보낸 `GET`이고 본문이
/// 없습니다.
fn check_lookup(request: &Received) {
    assert_eq!(request.method, Method::GET, "{request:?}");
    assert!(request.path.starts_with("/api/v4/users/"), "{request:?}");
    assert_eq!(
        request.authorization.as_deref(),
        Some(format!("Bearer {BOT_TOKEN}").as_str()),
        "{request:?}"
    );
    assert_eq!(request.body, Value::Null, "{request:?}");
}

// ---- 도구: 설정·허브 ----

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

/// 시험 하나가 쓰는 임시 공간입니다: 데이터베이스와 비밀 파일 두 개(0600).
struct Parts {
    /// 임시 디렉터리입니다. 시험이 끝날 때까지 남습니다.
    _dir: tempfile::TempDir,
    db: PathBuf,
    command_token: PathBuf,
    bot_token: PathBuf,
}

impl Parts {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = |name: &str| dir.path().join(name);
        write_secret(&file("command-token"), COMMAND_TOKEN, 0o600);
        write_secret(&file("bot-token"), &format!("  {BOT_TOKEN}\n"), 0o600);
        Self {
            db: file("hub.db"),
            command_token: file("command-token"),
            bot_token: file("bot-token"),
            _dir: dir,
        }
    }

    /// `hub.toml`의 앞부분입니다: 데이터베이스, 묶는 주소, 기기 하나.
    fn head(&self) -> String {
        format!(
            "db = '{}'\nlisten = '127.0.0.1:9'\n[[hosts]]\nname = '{MAC_B}'\ntoken_sha256 = '{}'\n",
            self.db.display(),
            sha256_hex(TOKEN_MAC_B)
        )
    }

    /// `[mattermost]` 표입니다. `allowed`는 순서대로 `allowed_user_ids`에 들어갑니다.
    /// `timezone`은 대체 시간대이고 `None`이면 적지 않습니다(기본값 `UTC`).
    fn mattermost_table(&self, allowed: &[&str], timezone: Option<&str>) -> String {
        let ids = allowed
            .iter()
            .map(|id| format!("'{id}'"))
            .collect::<Vec<_>>()
            .join(", ");
        let timezone = timezone
            .map(|timezone| format!("timezone = '{timezone}'\n"))
            .unwrap_or_default();
        format!(
            "[mattermost]\ncommand_token_file = '{}'\nallowed_user_ids = [{ids}]\n{timezone}",
            self.command_token.display()
        )
    }

    /// `[mattermost.status]` 표입니다. 이 표가 있어야 봇 토큰이 생겨 사용자의 시간대를
    /// 조회할 수 있습니다. 고정 상태 글도 켜집니다.
    fn status_table(&self, mm_url: &str) -> String {
        format!(
            "[mattermost.status]\napi_url = '{mm_url}'\nbot_token_file = '{}'\n\
             channel_id = '{CHANNEL}'\ndebounce = '5s'\nrefresh = '1h'\n",
            self.bot_token.display()
        )
    }

    /// 데이터베이스를 따로 열어 저장소를 읽습니다. 떠 있는 허브와 같은 파일을 봅니다.
    fn store(&self) -> Store {
        Store::open(&self.db, time::Duration::seconds(1_800)).expect("open the database")
    }
}

/// 시험용 허브 선택 사항입니다. 보관 작업이 시험 도중에 돌지 않게 충분히 깁니다.
fn options() -> HubOptions {
    HubOptions {
        retention_interval: Duration::from_secs(3_600),
        ..HubOptions::default()
    }
}

/// `127.0.0.1:0`에 묶인 리스너입니다.
async fn loopback() -> TcpListener {
    TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the loopback address")
}

/// 라우터를 `oneshot`으로 부르는 시험이 쓰는 허브입니다.
struct TestApp {
    /// 임시 공간입니다. 시험이 끝날 때까지 붙들고 있습니다.
    _parts: Parts,
    app: Router,
    /// 라우터와 같은 상태입니다. `sessions_json`으로 저장소를 직접 읽을 때 씁니다.
    state: AppState,
}

/// `toml`로 라우터를 만듭니다.
fn router(parts: Parts, toml: &str) -> TestApp {
    let config = HubConfig::from_toml(toml).expect("a valid hub.toml");
    let store = Store::open(&config.db, time::Duration::seconds(1_800)).expect("open");
    let state = AppState::new(store, config.hosts.clone(), watch::channel(false).1)
        .with_mattermost(
            config
                .mattermost
                .as_ref()
                .map(|mattermost| mattermost.resolve(None).expect("the secrets are read")),
        );
    let app = app(state.clone());
    TestApp {
        _parts: parts,
        app,
        state,
    }
}

/// 봇 토큰이 있는(`[mattermost.status]`가 있는) 허브의 라우터입니다. 사용자의 시간대를
/// 가짜 Mattermost `mm`에서 읽습니다.
fn test_app(mm: &FakeMattermost, allowed: &[&str], timezone: Option<&str>) -> TestApp {
    let parts = Parts::new();
    let toml = format!(
        "{}{}{}",
        parts.head(),
        parts.mattermost_table(allowed, timezone),
        parts.status_table(&mm.url)
    );
    router(parts, &toml)
}

/// 봇 토큰이 없는(`[mattermost]` 표만 있는) 허브의 라우터입니다.
fn test_app_without_bot_token(allowed: &[&str]) -> TestApp {
    let parts = Parts::new();
    let toml = format!("{}{}", parts.head(), parts.mattermost_table(allowed, None));
    router(parts, &toml)
}

/// `toml`로 허브를 띄웁니다.
async fn start(toml: &str) -> ccwatch_hub::HubHandle {
    let config = HubConfig::from_toml(toml).expect("a valid hub.toml");
    serve(loopback().await, config, options())
        .await
        .expect("the hub starts")
}

// ---- 도구: 요청 ----

/// 끝점의 응답 하나입니다.
struct Reply {
    status: StatusCode,
    json: Option<Value>,
    text: String,
}

impl Reply {
    /// 200 응답의 `text` 필드입니다(Mattermost가 사용자에게 보여 주는 마크다운).
    fn markdown(&self) -> &str {
        self.json
            .as_ref()
            .and_then(|json| json["text"].as_str())
            .unwrap_or_default()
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
    let bytes = to_bytes(response.into_body(), 8 * 1024 * 1024)
        .await
        .expect("a body");
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let json = serde_json::from_str(&text).ok();
    Reply { status, json, text }
}

const JSON: (&str, &str) = ("content-type", "application/json");

/// 기기 토큰으로 JSON 본문을 보냅니다. 성공(200)이어야 합니다.
async fn post_json(app: &Router, path: &str, body: &Value) {
    let reply = send(
        app,
        Method::POST,
        path,
        &[MAC_B_AUTH, JSON],
        Some(body.to_string().into_bytes()),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
}

/// `user_id`가 `/ccw <text>`를 칩니다. `X-Requested-With` 머리글은 없습니다.
async fn slash(app: &Router, user_id: &str, text: &str) -> Reply {
    let form = serde_urlencoded::to_string([
        ("token", COMMAND_TOKEN),
        ("team_id", "t1"),
        ("user_id", user_id),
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

/// 목록에서 `key`로 시작하는 줄입니다.
fn detail_line(detail: &str, key: &str) -> String {
    detail
        .lines()
        .find(|line| line.starts_with(key))
        .unwrap_or_else(|| panic!("{key} is missing: {detail}"))
        .to_owned()
}

/// RFC 3339 시각을 고정 오프셋 시간대의 `YYYY-MM-DD HH:MM:SS`로 바꿉니다. 허브와 별개로
/// `time`으로 계산한 기대값입니다. 서울과 콜카타는 연중 오프셋이 같아 쓸 수 있습니다.
fn wall_clock(rfc3339: &str, offset: UtcOffset) -> String {
    let at = time::OffsetDateTime::parse(rfc3339, &Rfc3339)
        .expect("a time")
        .to_offset(offset);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    )
}

// ---- 도구: 세션 만들기 ----

/// 봉투의 일련 번호를 돌립니다. 같은 기기에서 같은 `seq`는 중복으로 버려지므로 봉투마다
/// 새 번호를 씁니다.
fn next_seq() -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    SEQ.fetch_add(1, Ordering::SeqCst)
}

/// 프로세스를 모르는 봉투입니다. 하트비트에 그 프로세스가 없어도 죽지 않습니다. 고정
/// 상태 글 시험이 씁니다(빈 하트비트를 보내도 세션이 살아 있어야 합니다). 이벤트 시각이
/// 3일 반 전이라 상태가 된 때는 시험 도중에 "지속"이 바뀌지 않습니다.
fn start_of(session: &str) -> Vec<Envelope> {
    let old = Timestamp::from_unix_secs(Timestamp::now().unix_timestamp() - 3 * 86_400 - 1_800)
        .expect("a time");
    let envelope = |event: &str, data: Value| Envelope {
        v: ENVELOPE_VERSION,
        provider: PROVIDER.to_owned(),
        host: MAC_B.to_owned(),
        seq: next_seq(),
        ts: old,
        claude_pid: Some(PID),
        proc_start: None,
        parent_claude_pid: None,
        parent_proc_start: None,
        entrypoint: None,
        event: event.to_owned(),
        session_id: session.to_owned(),
        cwd: CWD.to_owned(),
        data: data.as_object().cloned().unwrap_or_default(),
    };
    vec![
        envelope("SessionStart", json!({"source": "startup"})),
        envelope(
            "UserPromptSubmit",
            json!({"prompt_excerpt": "슬라이드에 Mattermost 지원을 추가해 줘"}),
        ),
    ]
}

/// 프로세스 `(PID, T0)`를 아는 봉투입니다. 이벤트 시각은 지금부터 몇 분 전부터 `seq`초
/// 간격입니다. 원격 조작을 받을 수 있는 살아 있는 세션이 됩니다.
fn live_events(session: &str) -> Vec<Envelope> {
    let now = Timestamp::now().unix_timestamp();
    let envelope = |event: &str, data: Value| {
        let seq = next_seq();
        Envelope {
            v: ENVELOPE_VERSION,
            provider: PROVIDER.to_owned(),
            host: MAC_B.to_owned(),
            seq,
            ts: Timestamp::from_unix_secs(now - 300 + i64::try_from(seq).expect("small"))
                .expect("a time"),
            claude_pid: Some(PID),
            proc_start: Some(Timestamp::from_unix_secs(1_733_070_242).expect("a time")),
            parent_claude_pid: None,
            parent_proc_start: None,
            entrypoint: None,
            event: event.to_owned(),
            session_id: session.to_owned(),
            cwd: CWD.to_owned(),
            data: data.as_object().cloned().unwrap_or_default(),
        }
    };
    vec![
        envelope("SessionStart", json!({"source": "startup"})),
        envelope(
            "UserPromptSubmit",
            json!({"prompt_excerpt": "슬라이드에 Mattermost 지원을 추가해 줘"}),
        ),
    ]
}

/// 모든 능력을 가진 하트비트 본문입니다. 살아 있는 기본 프로세스를 싣습니다.
fn heartbeat_body() -> Value {
    json!({
        "v": HEARTBEAT_VERSION,
        "host": MAC_B,
        "ts": "2024-12-01T16:25:00.000Z",
        "agent_version": "0.1.0",
        "capabilities": {"remote_actions": ["kill", "resume"], "tmux": true},
        "processes": [{
            "pid": PID,
            "proc_start": "2024-12-01T16:24:02Z",
            "exe": "claude",
        }],
    })
}

/// 기기를 `online`으로 두고(모든 능력) 마지막 프롬프트가 있는 살아 있는 세션을
/// 만듭니다.
async fn live(hub: &TestApp, session: &str) {
    post_json(&hub.app, "/api/v1/heartbeat", &heartbeat_body()).await;
    post_json(
        &hub.app,
        "/api/v1/ingest",
        &json!({"host": MAC_B, "events": live_events(session)}),
    )
    .await;
}

/// 저장소가 `session_id`인 행에 적은 `column`의 값입니다(글자로). 없으면 `-`입니다.
fn store_column(store: &Store, session_id: &str, column: &str) -> String {
    let rows = store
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

/// 저장소가 적은 세션의 시작 시각을 `- 시작 시각:` 줄의 값으로 씁니다.
fn started_line(store: &Store, offset: UtcOffset, label: &str) -> String {
    format!(
        "- 시작 시각: {} {label}",
        wall_clock(&store_column(store, SESSION, "started_at"), offset)
    )
}

/// 웹 화면으로 kill을 요청했다가 기기가 거절하게 합니다. 그 조작의 `requested_at`
/// (RFC 3339)를 돌려줍니다. `/ccw show`의 "최근 원격 조작"에 시각이 들어가게 하는
/// 용도입니다.
async fn rejected_kill(hub: &TestApp) -> String {
    let reply = send(
        &hub.app,
        Method::POST,
        &format!("/api/v1/sessions/{SESSION}/actions"),
        &[UI_HEADER, JSON],
        Some(
            json!({"kind": "kill", "confirm": short_id(SESSION)})
                .to_string()
                .into_bytes(),
        ),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text);
    let action = reply.json.expect("the created action");
    // 기기가 long-poll로 가져갑니다.
    let taken = send(
        &hub.app,
        Method::GET,
        "/api/v1/actions/next?wait=0",
        &[MAC_B_AUTH],
        None,
    )
    .await;
    assert_eq!(taken.status, StatusCode::OK, "{}", taken.text);
    assert_eq!(
        taken
            .json
            .as_ref()
            .map(|action| action["action_id"].clone()),
        Some(action["action_id"].clone()),
        "{}",
        taken.text
    );
    let reply = send(
        &hub.app,
        Method::POST,
        &format!(
            "/api/v1/actions/{}/result",
            action["action_id"].as_str().expect("an id")
        ),
        &[MAC_B_AUTH, JSON],
        Some(
            json!({"status": "rejected", "detail": "pid not running"})
                .to_string()
                .into_bytes(),
        ),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    action["requested_at"]
        .as_str()
        .expect("the time of the request")
        .to_owned()
}

/// 시스템 tzdb가 있으면 참입니다. 없는 환경에서는 실제 시간대 이름이 결과에 보여야 하는
/// 시험을 건너뜁니다(docs/tasks/m5-4.md §5).
fn has_tzdb() -> bool {
    std::path::Path::new("/usr/share/zoneinfo/Asia/Seoul").is_file()
        && std::path::Path::new("/usr/share/zoneinfo/Asia/Kolkata").is_file()
}

// ---- §5-4 `/ccw show`가 사용자 시간대로 나옴 ----

#[tokio::test]
async fn show_writes_the_times_in_the_time_zone_of_whoever_ran_the_command() {
    if !has_tzdb() {
        eprintln!("skipping: this system has no /usr/share/zoneinfo");
        return;
    }
    let (logs, before) = log_mark();
    let mm = FakeMattermost::spawn(BOT_TOKEN).await;
    // 첫 사용자는 자동 시간대를, 둘째 사용자는 수동 시간대를 씁니다.
    mm.set_timezone(
        ALLOWED,
        json!({
            "useAutomaticTimezone": "true",
            "automaticTimezone": "Asia/Seoul",
            "manualTimezone": "America/Los_Angeles",
        }),
    );
    mm.set_timezone(
        SECOND,
        json!({
            "useAutomaticTimezone": "false",
            "automaticTimezone": "America/Los_Angeles",
            "manualTimezone": "Asia/Kolkata",
        }),
    );
    let hub = test_app(&mm, &[ALLOWED, SECOND], None);
    live(&hub, SESSION).await;
    let requested_at = rejected_kill(&hub).await;
    assert!(mm.all().is_empty(), "nothing is asked before a command");

    for (user, offset, label) in [(ALLOWED, SEOUL, "KST"), (SECOND, KOLKATA, "IST")] {
        for prefix in ["0b1d", "0b1d96c1"] {
            let reply = slash(&hub.app, user, &format!("show {prefix}")).await;
            assert_eq!(reply.status, StatusCode::OK, "{user}: {}", reply.text);
            let detail = reply.markdown();
            // 시작 시각과 원격 조작 시각이 이 사용자의 시간대로 적힙니다. 기대값은
            // 저장소·API가 돌려준 시각을 허브와 별개로 `time`으로 옮긴 것입니다.
            assert_eq!(
                detail_line(detail, "- 시작 시각: "),
                started_line(hub.state.store(), offset, label),
                "{user}: {detail}"
            );
            assert_eq!(
                detail_line(detail, "- 최근 원격 조작: "),
                format!(
                    "- 최근 원격 조작: kill · 거절됨 · {} {label}",
                    wall_clock(&requested_at, offset)
                ),
                "{user}: {detail}"
            );
            // 지속 시간은 상대값이라 시간대와 무관합니다.
            assert!(detail.contains("\n- 상태 지속: "), "{detail}");
            // 시간대를 조회했다고 응답에 다른 키가 생기지 않습니다.
            assert_eq!(
                reply
                    .json
                    .as_ref()
                    .and_then(Value::as_object)
                    .map(serde_json::Map::len),
                Some(2),
                "{}",
                reply.text
            );
        }
    }
    // 사용자마다 한 번씩만 묻습니다. 결과는 캐시되어 다시 묻지 않습니다.
    assert_eq!(mm.asked(), [ALLOWED, SECOND], "each user is asked once");
    for request in &mm.of(Endpoint::User) {
        check_lookup(request);
    }

    // 시각이 없는 명령은 묻지 않습니다. 목록에 없는 사용자는 명령을 쓸 수 없으므로 그
    // 사용자의 프로필을 읽을 일이 없습니다.
    for (user, text) in [
        (ALLOWED, "ls"),
        (ALLOWED, "ls all"),
        (ALLOWED, "help"),
        (STRANGER, "show 0b1d"),
    ] {
        let reply = slash(&hub.app, user, text).await;
        assert_eq!(reply.status, StatusCode::OK, "{text}: {}", reply.text);
    }
    assert_eq!(mm.asked(), [ALLOWED, SECOND], "{:?}", mm.all());
    assert!(mm.except_users().is_empty(), "show reads nothing else");

    // 대체 시간대(`[mattermost] timezone`)를 적으면 프로필을 읽지 못한 사용자에게는 그
    // 시간대가 쓰입니다.
    let fallback = test_app(&mm, &[U_FALLBACK], Some("Asia/Seoul"));
    live(&fallback, SESSION).await;
    let reply = slash(&fallback.app, U_FALLBACK, "show 0b1d").await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    assert_eq!(
        detail_line(reply.markdown(), "- 시작 시각: "),
        started_line(fallback.state.store(), SEOUL, "KST"),
        "{}",
        reply.text
    );
    assert_eq!(mm.asked(), [ALLOWED, SECOND, U_FALLBACK]);

    let fresh = logs_since(&logs, before);
    for never in NEVER_LOGGED {
        assert!(
            !fresh.contains(never),
            "{never:?} leaked into the logs:\n{fresh}"
        );
    }
}

#[tokio::test]
async fn a_profile_that_cannot_be_read_means_the_fallback_time_zone() {
    let (logs, before) = log_mark();
    let mm = FakeMattermost::spawn(BOT_TOKEN).await;
    mm.set_timezone(
        U_EMPTY,
        json!({"useAutomaticTimezone": "false", "manualTimezone": ""}),
    );
    mm.set_timezone(
        U_NO_AUTOMATIC,
        json!({"useAutomaticTimezone": "true", "automaticTimezone": "", "manualTimezone": "Asia/Seoul"}),
    );
    mm.set_timezone(
        U_UNKNOWN_ZONE,
        json!({"useAutomaticTimezone": "false", "manualTimezone": "Mars/Olympus"}),
    );
    mm.set_timezone(
        U_MALFORMED_ZONE,
        json!({"useAutomaticTimezone": "false", "manualTimezone": "../../etc/passwd"}),
    );
    // 결정표는 끝점에 온 순서대로 소비되므로 아래 사용자 순서와 맞춥니다.
    mm.script(&[
        (Endpoint::User, Answer::Status(403)),
        (Endpoint::User, Answer::Status(500)),
        (Endpoint::User, Answer::Redirect),
        (Endpoint::User, Answer::Unreadable),
    ]);
    let users = [
        (U_REFUSED, "refused (403)"),
        (U_BROKEN, "server error (500)"),
        (U_REDIRECT, "a redirect that is not followed"),
        (U_UNREADABLE, "a body that is not JSON"),
        (U_UNKNOWN, "no such user (404)"),
        (U_EMPTY, "an empty time zone"),
        (U_NO_AUTOMATIC, "an automatic time zone that is not set"),
        (U_UNKNOWN_ZONE, "a name the system does not know"),
        (U_MALFORMED_ZONE, "a name that is not an IANA name"),
    ];
    let hub = test_app(
        &mm,
        &users.iter().map(|(user, _)| *user).collect::<Vec<_>>(),
        None,
    );
    live(&hub, SESSION).await;
    let started = started_line(hub.state.store(), UtcOffset::UTC, "UTC");
    for (user, label) in users {
        // 실패는 오류가 아니라 대체 시간대(기본값 `UTC`)입니다. 글은 늘 나갑니다.
        for _ in 0..2 {
            let reply = slash(&hub.app, user, "show 0b1d").await;
            assert_eq!(reply.status, StatusCode::OK, "{label}: {}", reply.text);
            assert_eq!(
                detail_line(reply.markdown(), "- 시작 시각: "),
                started,
                "{label}"
            );
        }
    }
    // 각 사용자에게 한 번만 묻습니다(실패는 1분, 없음·모르는 이름은 10분 캐시).
    let mut asked = mm.asked();
    let mut wanted: Vec<String> = users.iter().map(|(user, _)| user.to_string()).collect();
    asked.sort();
    wanted.sort();
    assert_eq!(asked, wanted, "each user is asked exactly once");
    for request in &mm.of(Endpoint::User) {
        check_lookup(request);
    }
    // 리다이렉트를 따라가지 않습니다. 봇 토큰을 실은 채 다른 곳으로 가지 않습니다.
    assert!(!mm.saw_path("/elsewhere"));
    assert!(mm.except_users().is_empty(), "show reads nothing else");

    // 읽지 못한 이유는 종류만 로그에 남습니다. 주소와 토큰은 없습니다.
    let fresh = logs_since(&logs, before);
    assert!(
        fresh.contains("cannot read the time zone of a Mattermost user"),
        "the capture must see the hub's own warning; got: {fresh}"
    );
    assert!(fresh.contains("HTTP 403"), "{fresh}");
    assert!(fresh.contains("unreadable response"), "{fresh}");
    for never in NEVER_LOGGED {
        assert!(
            !fresh.contains(never),
            "{never:?} leaked into the logs:\n{fresh}"
        );
    }

    // 봇 토큰이 틀리면(401) 역시 대체 시간대입니다.
    let wrong = FakeMattermost::spawn("the-token-the-server-knows").await;
    let hub = test_app(&wrong, &[ALLOWED], None);
    live(&hub, SESSION).await;
    let reply = slash(&hub.app, ALLOWED, "show 0b1d").await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    assert_eq!(
        detail_line(reply.markdown(), "- 시작 시각: "),
        started_line(hub.state.store(), UtcOffset::UTC, "UTC"),
        "{}",
        reply.text
    );
    assert_eq!(wrong.asked(), [ALLOWED]);
    assert_eq!(
        wrong.of(Endpoint::User)[0].authorization.as_deref(),
        Some(format!("Bearer {BOT_TOKEN}").as_str()),
        "the configured token is sent"
    );
}

#[tokio::test]
async fn without_a_bot_token_nothing_is_asked_and_the_fallback_time_zone_is_used() {
    // `[mattermost]` 표만 있으면 봇 토큰이 없습니다. 조회하지 않고 대체 시간대입니다.
    let mm = FakeMattermost::spawn(BOT_TOKEN).await;
    let hub = test_app_without_bot_token(&[ALLOWED]);
    live(&hub, SESSION).await;
    let reply = slash(&hub.app, ALLOWED, "show 0b1d").await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    assert_eq!(
        detail_line(reply.markdown(), "- 시작 시각: "),
        started_line(hub.state.store(), UtcOffset::UTC, "UTC"),
        "{}",
        reply.text
    );
    assert!(mm.all().is_empty(), "no bot token means no lookup at all");
}

#[tokio::test]
async fn a_profile_lookup_that_takes_too_long_gives_up_after_three_seconds() {
    // 프로필 조회가 3초를 넘기면 기다리지 않고 대체 시간대로 답합니다. 슬래시 명령의
    // 상한은 10초인데, 거기까지 기다렸다면 응답이 408입니다. 200으로 답했다는 것이 3초
    // 상한이 먼저 걸린 증거입니다. 이 시험은 실제 시간으로 잡니다. 바쁜 기기에서도 실패하지
    // 않도록 시간의 위쪽 한계는 10초 바로 아래까지 여유를 둡니다(가짜는 30초를 끕니다).
    let mm = FakeMattermost::spawn(BOT_TOKEN).await;
    mm.script(&[(Endpoint::User, Answer::Slow)]);
    let hub = test_app(&mm, &[U_SLOW], None);
    live(&hub, SESSION).await;

    let sent = Instant::now();
    let reply = slash(&hub.app, U_SLOW, "show 0b1d").await;
    let waited = sent.elapsed();
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    assert_eq!(
        detail_line(reply.markdown(), "- 시작 시각: "),
        started_line(hub.state.store(), UtcOffset::UTC, "UTC"),
        "{}",
        reply.text
    );
    assert!(
        waited >= Duration::from_millis(2_500),
        "the hub waits for the profile up to its cap: {waited:?}"
    );
    assert!(
        waited < Duration::from_secs(9),
        "the hub must give up after three seconds, long before the endpoint's ten: {waited:?}"
    );
    assert_eq!(mm.asked(), [U_SLOW]);
}

// ---- §5-5 고정 상태 글 (실제 허브 `serve`) ----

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

    /// 이벤트 묶음을 보냅니다. 저장되어야 합니다.
    async fn ingest(&self, events: &[Envelope]) {
        self.post("/api/v1/ingest", &json!({"host": MAC_B, "events": events}))
            .await;
    }

    /// 프로세스 목록이 비어 있는 하트비트입니다. 기기가 처음 보고되어 `online`이 됩니다.
    async fn beat(&self) {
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

    /// 기기에서 세션 하나를 알립니다. 저장소에 `session` 메시지가 납니다.
    async fn add_session(&self, session: &str) {
        self.ingest(&start_of(session)).await;
    }

    /// `user_id`가 `/ccw <text>`를 칩니다(폼). 응답 JSON을 돌려줍니다.
    async fn slash(&self, user_id: &str, text: &str) -> Value {
        let response = self
            .client
            .post(format!("{}{COMMAND_PATH}", self.base))
            .form(&[
                ("token", COMMAND_TOKEN),
                ("user_id", user_id),
                ("user_name", "ops.user_1"),
                ("text", text),
            ])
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

/// `endpoint`로 온 요청이 `n`개가 될 때까지 기다립니다.
async fn wait_count(mm: &FakeMattermost, what: &str, endpoint: Endpoint, n: usize) {
    wait_for(what, || mm.of(endpoint).len() >= n).await;
}

/// `YYYY-MM-DD HH:MM`을 분 단위 정수로 바꿉니다(시간대 없는 벽시계 그대로). 읽을 수
/// 없으면 `None`입니다.
fn minutes(stamp: &str) -> Option<i64> {
    const STAMP: &[time::format_description::FormatItem] =
        format_description!("[year]-[month]-[day] [hour]:[minute]");
    let wall_clock = time::PrimitiveDateTime::parse(stamp, STAMP).ok()?;
    Some(wall_clock.assume_utc().unix_timestamp() / 60)
}

/// 글의 첫 줄이 "갱신 <지금 `offset`의 벽시각> `label`"인지 확인합니다.
fn check_time_line(message: &str, offset: UtcOffset, label: &str) {
    let first = message.lines().next().expect("a first line");
    let rest = first
        .strip_prefix("#### 📋 현재 세션 — 갱신 ")
        .unwrap_or_else(|| panic!("unexpected first line: {first:?} in {message}"));
    let (stamp, written) = rest
        .rsplit_once(' ')
        .unwrap_or_else(|| panic!("unexpected first line: {first:?} in {message}"));
    assert_eq!(written, label, "{first:?}");
    // 분 단위로 적습니다. 허브가 쓴 때와 시험이 본 때 사이에 분이 바뀔 수 있습니다.
    let now = Timestamp::now()
        .as_offset_datetime()
        .to_offset(offset)
        .replace_offset(UtcOffset::UTC)
        .unix_timestamp()
        / 60;
    let at = minutes(stamp).unwrap_or_else(|| panic!("unreadable stamp: {stamp:?}"));
    assert!(
        (at - now).abs() <= 1,
        "the time line must be now in the label's time zone: {first:?} is {at} minutes, now is about {now} minutes past the epoch"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_pinned_post_follows_the_first_allowed_users_time_zone() {
    if !has_tzdb() {
        eprintln!("skipping: this system has no /usr/share/zoneinfo");
        return;
    }
    let mm = FakeMattermost::spawn(BOT_TOKEN).await;
    mm.set_timezone(
        ALLOWED,
        json!({"useAutomaticTimezone": "true", "automaticTimezone": "Asia/Seoul", "manualTimezone": ""}),
    );
    mm.set_timezone(
        SECOND,
        json!({"useAutomaticTimezone": "false", "manualTimezone": "Asia/Kolkata"}),
    );
    let parts = Parts::new();
    let hub = start(&format!(
        "{}{}{}",
        parts.head(),
        parts.mattermost_table(&[ALLOWED, SECOND], None),
        parts.status_table(&mm.url)
    ))
    .await;
    let client = HubClient::new(&hub);

    // 시작하자마자 올리는 글의 "갱신" 시각은 첫 사용자의 시간대입니다. 둘째 사용자의
    // 시간대를 쓰지 않고, 둘째 사용자의 프로필은 읽지도 않습니다.
    wait_count(&mm, "the post to be created", Endpoint::Create, 1).await;
    check_time_line(
        mm.of(Endpoint::Create)[0].body["message"]
            .as_str()
            .expect("the post"),
        SEOUL,
        "KST",
    );
    wait_count(&mm, "the post to be pinned", Endpoint::Pin, 1).await;
    assert_eq!(mm.asked(), [ALLOWED]);
    check_lookup(&mm.of(Endpoint::User)[0]);

    // 세션이 생기면 글을 고칩니다. 시간대는 그대로이고 다시 묻지 않습니다(10분 캐시).
    client.beat().await;
    client.add_session(SESSION).await;
    wait_count(&mm, "the patch", Endpoint::Patch, 1).await;
    let patch = &mm.of(Endpoint::Patch)[0];
    assert_eq!(
        (patch.method.as_str(), patch.path.as_str()),
        ("PUT", "/api/v4/posts/post1/patch"),
        "{patch:?}"
    );
    let message = patch.body["message"].as_str().expect("the post");
    check_time_line(message, SEOUL, "KST");
    assert!(message.contains("`0b1d96c1`"), "{message}");
    assert_eq!(mm.asked(), [ALLOWED], "the found time zone is cached");

    // 실제 HTTP로 친 `/ccw show`는 명령을 친 사용자의 시간대입니다. 고정 글과 같은
    // 캐시를 쓰므로 둘째 사용자의 프로필을 이제서야 읽습니다.
    let shown = client.slash(SECOND, "show 0b1d").await;
    assert_eq!(
        shown["text"]
            .as_str()
            .and_then(|text| text.lines().find(|line| line.starts_with("- 시작 시각: "))),
        Some(started_line(&parts.store(), KOLKATA, "IST").as_str()),
        "{shown}"
    );
    assert_eq!(mm.asked(), [ALLOWED, SECOND]);
    hub.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pinned_post_is_still_written_when_the_time_zone_cannot_be_read() {
    let (logs, before) = log_mark();
    let mm = FakeMattermost::spawn(BOT_TOKEN).await;
    // 첫 조회는 거절입니다. 그다음부터는 프로필이 없어 404입니다.
    mm.script(&[(Endpoint::User, Answer::Status(403))]);
    let parts = Parts::new();
    let hub = start(&format!(
        "{}{}{}",
        parts.head(),
        parts.mattermost_table(&[ALLOWED, SECOND], None),
        parts.status_table(&mm.url)
    ))
    .await;
    let client = HubClient::new(&hub);

    // 시간대를 읽지 못해도 글은 바로 올라가고 고정됩니다. 대체 시간대 `UTC`입니다.
    wait_count(&mm, "the post to be created", Endpoint::Create, 1).await;
    check_time_line(
        mm.of(Endpoint::Create)[0].body["message"]
            .as_str()
            .expect("the post"),
        UtcOffset::UTC,
        "UTC",
    );
    wait_count(&mm, "the post to be pinned", Endpoint::Pin, 1).await;
    assert_eq!(mm.asked(), [ALLOWED]);

    // 둘째 사용자의 시간대를 보지 않고 대체 시간대로 고칩니다. 갱신이 멈추지 않습니다.
    client.beat().await;
    client.add_session(SESSION).await;
    wait_count(&mm, "the patch", Endpoint::Patch, 1).await;
    let message = mm.of(Endpoint::Patch)[0].body["message"]
        .as_str()
        .expect("the post")
        .to_owned();
    check_time_line(&message, UtcOffset::UTC, "UTC");
    assert!(message.contains("`0b1d96c1`"), "{message}");
    // 실패는 1분 캐시입니다. 첫 조회로부터 1분이 지나기 전이라 다시 묻지 않습니다.
    assert_eq!(mm.asked(), [ALLOWED]);

    let fresh = logs_since(&logs, before);
    assert!(
        fresh.contains("cannot read the time zone of a Mattermost user"),
        "the capture must see the hub's own warning; got: {fresh}"
    );
    assert!(fresh.contains("HTTP 403"), "{fresh}");
    for never in NEVER_LOGGED {
        assert!(
            !fresh.contains(never),
            "{never:?} leaked into the logs:\n{fresh}"
        );
    }
    hub.stop().await.expect("a graceful stop");
}

// ---- §5-6 설정: 시작할 때의 검사 (실제 허브 `serve`) ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_fallback_time_zone_stops_the_hub_before_it_opens_its_database() {
    let mm = FakeMattermost::spawn(BOT_TOKEN).await;
    let parts = Parts::new();
    let config = |timezone: &str| {
        HubConfig::from_toml(&format!(
            "{}{}{}",
            parts.head(),
            parts.mattermost_table(&[ALLOWED], Some(timezone)),
            parts.status_table(&mm.url)
        ))
        .expect("a valid hub.toml")
    };

    // 시스템 tzdb에 없는 이름입니다. 글을 보낼 때가 아니라 시작할 때 알려야 합니다.
    // 데이터베이스도 열지 않고 Mattermost도 부르지 않습니다. 오류에 토큰은 없습니다.
    let err = serve(loopback().await, config("Mars/Olympus"), options())
        .await
        .err()
        .expect("an unknown time zone must stop the hub");
    let text = err.to_string();
    assert!(
        text.contains(
            "[mattermost] timezone \"Mars/Olympus\" is not in this system's time zone database"
        ),
        "{text}"
    );
    assert!(!text.contains("SECRET"), "{text}");
    assert!(!format!("{err:?}").contains("SECRET"), "{err:?}");
    assert!(!parts.db.exists(), "the database is not opened");
    assert!(mm.all().is_empty(), "nothing is asked of Mattermost");

    // 기본값(`UTC`)은 tzdb가 없어도 찾습니다. 시작 로그에 대체 시간대가 남습니다.
    let (logs, before) = log_mark();
    let hub = start(&format!(
        "{}{}",
        parts.head(),
        parts.mattermost_table(&[ALLOWED], None)
    ))
    .await;
    let client = HubClient::new(&hub);
    assert_eq!(
        client.slash(ALLOWED, "ls").await["text"],
        "진행 중인 세션이 없습니다."
    );
    hub.stop().await.expect("a graceful stop");
    let fresh = logs_since(&logs, before);
    assert!(
        fresh.contains("serving the Mattermost slash command"),
        "the capture must see the hub's own start log; got: {fresh}"
    );
    assert!(
        fresh.contains("fallback_time_zone=UTC"),
        "the fallback time zone is logged: {fresh}"
    );
    for never in NEVER_LOGGED {
        assert!(
            !fresh.contains(never),
            "{never:?} leaked into the logs:\n{fresh}"
        );
    }

    if !has_tzdb() {
        eprintln!("skipping the rest: this system has no /usr/share/zoneinfo");
        return;
    }
    // tzdb에 있는 이름은 받습니다.
    let (logs, before) = log_mark();
    let hub = start(&format!(
        "{}{}",
        parts.head(),
        parts.mattermost_table(&[ALLOWED], Some("Asia/Seoul"))
    ))
    .await;
    hub.stop().await.expect("a graceful stop");
    let fresh = logs_since(&logs, before);
    assert!(fresh.contains("fallback_time_zone=Asia/Seoul"), "{fresh}");
}

#[test]
fn the_timezone_key_is_an_optional_iana_name_and_utc_offset_is_gone() {
    // 설정 구조는 `src/mattermost/config.rs`의 단위 시험이 자세히 봅니다. 여기서는
    // 바깥에서 보이는 모양(TOML → 공개된 설정 구조)만 확인합니다.
    let table = "[mattermost]\ncommand_token_file = '/command'\nallowed_user_ids = ['u1']\n";
    let timezone = |extra: &str| {
        HubConfig::from_toml(&format!("db = 'x'\n{table}{extra}"))
            .expect("valid")
            .mattermost
            .expect("the slash command is on")
            .timezone
    };
    // 적지 않으면 `UTC`이고, 적으면 그대로입니다.
    assert_eq!(timezone(""), "UTC");
    assert_eq!(timezone("timezone = 'Asia/Seoul'\n"), "Asia/Seoul");
    assert_eq!(
        timezone("timezone = 'America/New_York'\n"),
        "America/New_York"
    );

    // 옛 고정 상태 글의 시간대 키는 없어졌습니다. 모르는 키 오류입니다.
    let err = HubConfig::from_toml(&format!(
        "db = 'x'\n{table}[mattermost.status]\napi_url = 'http://h'\nbot_token_file = '/bot'\n\
         channel_id = '{CHANNEL}'\nutc_offset = '+09:00'\n",
    ))
    .expect_err("utc_offset was removed in M5 4");
    assert!(err.to_string().contains("utc_offset"), "{err}");
}
