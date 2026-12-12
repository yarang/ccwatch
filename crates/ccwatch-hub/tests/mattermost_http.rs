//! Mattermost 슬래시 명령 통합 테스트 (docs/tasks/m5.md §6).
//!
//! - `[mattermost]` 없음 → 404. 토큰 틀림 → 401. 허용되지 않은 사용자 → 200과 권한 없음 글.
//! - `ls`·`ls all`·`show`가 실제 저장소를 읽어 표와 상세를 만듭니다. 표의 순서는
//!   `needs_approval` → `working` → `starting` → 나머지(`sessions_json` 순서)이고 30행에서
//!   멈춥니다.
//! - 프롬프트에 `|`·개행·`@channel`·`[x](http://…)`가 있어도 표가 깨지지 않고
//!   멘션·링크가 되지 않습니다.
//! - `kill`·`resume`은 웹 화면과 같은 길을 탑니다. `requested_by`는 `mattermost@…`,
//!   기기 꺼짐은 거절 글, 열한 번째는 속도 제한 글입니다.
//! - `map`(M6 4단계)은 `GET /api/v1/map`과 같은 구조를 기기별 상태 개수로 적습니다.
//!   끊긴 기기에는 표시를 달고, 끝난 세션과 24시간 넘게 죽은 세션은 세지 않습니다.
//!   링크의 기본 주소는 `[mattermost.actions] hub_url`, 없으면 `[dist] public_url`이고
//!   둘 다 없으면 링크를 빼고 그 사실을 적습니다. 권한은 다른 하위 명령과 같습니다.
//! - 임시 실행(M9 2단계)은 `ls`와 `map`에서 자기 줄을 갖지 않습니다. 띄운 세션의 줄에
//!   ` +N`으로 세고, 띄운 세션을 모르면 `백그라운드 실행 N개` 한 줄로 셉니다.
//! - 설정: 키 빠짐·빈 목록·모르는 키는 오류이고, 토큰 파일 권한이 느슨하면 허브가
//!   시작하지 않습니다. 토큰은 응답·로그·`Debug` 어디에도 새지 않습니다.
//!
//! 서버를 띄우지 않고 라우터에 `oneshot`으로 요청을 보냅니다. 시작 검사·로그·실제
//! 서버 경로만 `127.0.0.1:0`에서 `serve`로 직접 봅니다. 데이터베이스는 모두 임시
//! 디렉터리에 있습니다.
//!
//! 비밀 파일의 권한을 검사하는 일은 POSIX 권한이 있는 플랫폼에서만 의미가 있어
//! 이 파일 전체가 유닉스 전용입니다.

#![cfg(unix)]

use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::Once;
use std::sync::OnceLock;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use axum::Router;
use axum::body::Body;
use axum::body::to_bytes;
use axum::http::Method;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use ccwatch_core::envelope::ENVELOPE_VERSION;
use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::PROVIDER;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::HEARTBEAT_VERSION;
use ccwatch_core::wire::short_id;
use ccwatch_hub::AppState;
use ccwatch_hub::DistConfig;
use ccwatch_hub::HostEntry;
use ccwatch_hub::HubConfig;
use ccwatch_hub::HubOptions;
use ccwatch_hub::Mattermost;
use ccwatch_hub::MattermostActionsConfig;
use ccwatch_hub::MattermostConfig;
use ccwatch_hub::MattermostStatusConfig;
use ccwatch_hub::Store;
use ccwatch_hub::app;
use ccwatch_hub::serve;
use ccwatch_hub::sha256_hex;
use serde_json::Value;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tower::ServiceExt;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

const TOKEN_MAC_B: &str = "token-for-mac-b";
const MAC_B: &str = "mac-b";
/// 둘째 기기 `mac-c`의 토큰입니다. `/ccw map` 시험에서 `mac-b`와 함께 등록합니다.
const TOKEN_MAC_C: &str = "token-for-mac-c";
const MAC_C: &str = "mac-c";
const PID: u32 = 22_380;
/// 프로세스 시작 시각입니다: 2024-12-01T16:24:02Z.
const T0: i64 = 1_733_070_242;
const PROC_START: &str = "2024-12-01T16:24:02Z";
/// 시험 세션의 작업 디렉터리입니다. 홈 아래가 아니어서 프로젝트 이름이
/// `opt/repos`로 정해집니다(마크다운 이스케이프 글자가 없어 응답에 그대로 보입니다).
const CWD: &str = "/opt/repos/ccwatch";
const SESSION: &str = "0b1d96c1-2222-4333-8444-555566667777";
const OTHER: &str = "bbbb2222-2222-4333-8444-555566667777";
const ENDED: &str = "cccc3333-2222-4333-8444-555566667777";

const COMMAND_PATH: &str = "/api/v1/mattermost/command";
/// 슬래시 명령 토큰입니다. 로그·응답·오류 어디에도 새면 안 됩니다.
const COMMAND_TOKEN: &str = "mm-integration-SECRET-command-token";
/// 명령을 쓸 수 있는 Mattermost 사용자 id입니다(명세 §1의 예시).
const ALLOWED: &str = "user01example0000000000001";
/// 목록에 없는 사용자 id입니다.
const STRANGER: &str = "zzyxwvu0987654321";
/// 화면이 보내는 머리글입니다. 이 끝점은 이것을 요구하지 않습니다.
const UI_HEADER: (&str, &str) = ("x-requested-with", "ccwatch");
/// 기기 토큰을 싣는 머리글입니다.
const MAC_B_AUTH: (&str, &str) = ("authorization", "Bearer token-for-mac-b");
/// 봇 토큰입니다(가짜 값). `[mattermost.actions]`는 `[mattermost.status]`가 있어야 하므로
/// 버튼을 켠 시험에서 함께 둡니다. 응답에 새면 안 됩니다.
const BOT_TOKEN: &str = "mm-integration-SECRET-bot-token";
/// 버튼 서명 키입니다(가짜 값, 32바이트 이상). 응답에 새면 안 됩니다.
const ACTION_KEY: &str = "mm-integration-SECRET-action-key-0123456789abcdef";
/// 고정 글을 올리는 채널의 id입니다(명세 예시, 26자).
const CHANNEL: &str = "chan01example0000000000001";

const FORBIDDEN: &str = "이 명령을 쓸 권한이 없습니다.";
const NO_SESSION: &str = "그런 세션이 없습니다.";
const RATE_LIMITED: &str = "원격 조작 요청이 너무 잦습니다. 1분 뒤 다시 시도해 주세요.";
const BUSY: &str = "이 세션에는 아직 끝나지 않은 원격 조작이 있습니다. 결과를 기다려 주세요.";
const OFFLINE: &str = "기기가 연결돼 있지 않습니다.";
const USAGE: &str = "**사용법** (`/ccw …`)\n\
- `ls` — 끝나지 않은 세션 목록\n\
- `ls all` — 끝난 세션까지 모두\n\
- `show <접두사>` — 세션 상세 (id 앞 4자 이상)\n\
- `map` — 기기별 상태 개수와 웹 화면의 구조 맵·타임라인 링크\n\
- `kill <id8>` — 살아 있는 세션의 `claude` 프로세스를 끝냅니다 (id 앞 8자)\n\
- `resume <id8>` — 죽었거나 끝난 세션을 다시 엽니다 (id 앞 8자)";
/// `/ccw map` 머리 줄에 적히는 범위입니다(`GET /api/v1/map`의 기본 포함 규칙).
const MAP_SCOPE: &str = "끝난 세션과 24시간 넘게 죽은 세션 제외";
/// `/ccw map`이 건 링크의 기본 주소가 없을 때의 한 줄입니다.
const MAP_NO_LINKS: &str = "웹 화면 주소(`[mattermost.actions] hub_url` 또는 \
    `[dist] public_url`)가 설정되지 않아 링크를 걸지 않습니다.";

// ---- 로그 잡기 ----

/// 잡은 로그입니다. 모든 수준(DEBUG·TRACE 포함)을 담습니다.
static LOGS: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
static INSTALL_LOGS: Once = Once::new();
static LOGS_ARE_OURS: AtomicBool = AtomicBool::new(false);

/// 전역 구독자를 한 번만 설치하고 잡은 로그의 버퍼를 돌려줍니다.
///
/// 운영(`ccwatch hub`)은 `tracing_subscriber::fmt`으로 stderr에 씁니다. 여기서는 같은
/// 계층을 버퍼에 연결해 "운영이 로그에 적었을 글"을 그대로 잡습니다(`tests/notify.rs`와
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

// ---- 도구: 설정·상태 ----

fn registered_hosts() -> Vec<HostEntry> {
    [HostEntry {
        name: MAC_B.to_owned(),
        token_sha256: sha256_hex(TOKEN_MAC_B),
    }]
    .to_vec()
}

/// `/ccw map` 시험이 쓰는 기기 둘입니다: `mac-b`와 `mac-c`.
fn map_hosts() -> Vec<HostEntry> {
    [(MAC_B, TOKEN_MAC_B), (MAC_C, TOKEN_MAC_C)]
        .into_iter()
        .map(|(name, token)| HostEntry {
            name: name.to_owned(),
            token_sha256: sha256_hex(token),
        })
        .collect()
}

/// 앞 차례가 쓰기 권한을 걷었을 수 있으니 파일을 새로 만듭니다.
fn write_secret(path: &Path, text: &str, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => panic!("remove the old secret: {err}"),
    }
    std::fs::write(path, text).expect("write the token");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
}

/// `hub.toml`의 `[mattermost]` 표를 그대로 옮긴 설정입니다. 아직 토큰은 읽지 않았습니다.
/// 고정 상태 글(`[mattermost.status]`)과 글의 버튼(`[mattermost.actions]`)은 꺼져
/// 있습니다. 그것은 `tests/mattermost_status.rs`·`tests/mattermost_actions.rs`가 봅니다.
/// 봇 토큰이 없어 사용자의 시간대는 조회하지 않고 대체 시간대(`UTC`)로 씁니다
/// (`tests/mattermost_timezone.rs`).
fn mattermost_config(token_file: &Path) -> MattermostConfig {
    MattermostConfig {
        command_token_file: token_file.to_path_buf(),
        allowed_user_ids: vec![ALLOWED.to_owned()],
        timezone: "UTC".to_owned(),
        status: None,
        actions: None,
    }
}

/// 임시 토큰 파일(0600)까지 읽어 바로 쓸 수 있는 설정입니다.
fn mattermost(ui_base_url: Option<&str>) -> Mattermost {
    let dir = tempfile::tempdir().expect("temp dir");
    let token_file = dir.path().join("mattermost-command-token");
    write_secret(&token_file, COMMAND_TOKEN, 0o600);
    mattermost_config(&token_file)
        .resolve(ui_base_url.map(str::to_owned))
        .expect("the token is read")
}

/// 글의 버튼(`[mattermost.actions]`, `hub_url`)이 켜진 설정입니다. 버튼은
/// `[mattermost.status]`의 봇 토큰을 함께 쓰므로 그 표도 있습니다. 비밀 파일은 임시
/// 디렉터리에 두며, 이 함수가 끝날 때 함께 지워집니다(허브는 시작할 때 한 번만
/// 읽습니다). `/ccw map`은 이 표의 `hub_url`을 웹 UI 링크의 기본 주소로 씁니다.
fn mattermost_with_buttons(hub_url: &str) -> Mattermost {
    let dir = tempfile::tempdir().expect("temp dir");
    let file = |name: &str| dir.path().join(name);
    let command_token = file("mattermost-command-token");
    let bot_token = file("mattermost-bot-token");
    let action_secret = file("mattermost-action-secret");
    write_secret(&command_token, COMMAND_TOKEN, 0o600);
    write_secret(&bot_token, BOT_TOKEN, 0o600);
    write_secret(&action_secret, ACTION_KEY, 0o600);
    let mut config = mattermost_config(&command_token);
    config.status = Some(MattermostStatusConfig {
        api_url: "http://127.0.0.1:8065".to_owned(),
        bot_token_file: bot_token,
        channel_id: CHANNEL.to_owned(),
        debounce: time::Duration::seconds(30),
        refresh: time::Duration::seconds(300),
    });
    config.actions = Some(MattermostActionsConfig {
        hub_url: hub_url.to_owned(),
        secret_file: action_secret,
        expires: time::Duration::days(7),
    });
    config.resolve(None).expect("the secrets are read")
}

/// 시험용 허브 설정입니다. 슬래시 명령은 꺼져 있습니다.
fn hub_config(dir: &tempfile::TempDir) -> HubConfig {
    HubConfig {
        listen: "127.0.0.1:9".parse().expect("addr"),
        db: dir.path().join("hub.db"),
        idle_after: time::Duration::seconds(1_800),
        hosts: Vec::new(),
        notify: None,
        dist: None,
        mattermost: None,
        usage: ccwatch_hub::UsageConfig::default(),
    }
}

/// `127.0.0.1:0`에 묶인 리스너입니다.
async fn loopback() -> TcpListener {
    TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the loopback address")
}

/// 임시 데이터베이스를 쓰는 라우터입니다.
struct TestApp {
    _dir: tempfile::TempDir,
    db: PathBuf,
    app: Router,
    /// 라우터와 같은 상태입니다. `sessions_json`으로 저장소를 직접 읽을 때 씁니다.
    state: AppState,
}

/// 슬래시 명령이 켜진(또는 `None`이면 꺼진) 허브의 라우터입니다.
fn test_app(mattermost: Option<Mattermost>) -> TestApp {
    build_app(mattermost, None, registered_hosts())
}

/// `/ccw map` 시험용 허브입니다. 기기는 `mac-b`·`mac-c` 둘이고 `public_url`이 있으면
/// `[dist]` 표가 있는 것으로 둡니다(`/ccw map`이 링크의 기본 주소로 씁니다).
fn map_app(mattermost: Option<Mattermost>, public_url: Option<&str>) -> TestApp {
    build_app(mattermost, public_url, map_hosts())
}

/// 임시 데이터베이스를 쓰는 라우터입니다. `public_url`이 있으면 `[dist]` 표가 있습니다.
fn build_app(
    mattermost: Option<Mattermost>,
    public_url: Option<&str>,
    hosts: Vec<HostEntry>,
) -> TestApp {
    let dir = tempfile::tempdir().expect("temp dir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db, time::Duration::seconds(1_800)).expect("open");
    let state = AppState::new(store, hosts, watch::channel(false).1)
        .with_dist(public_url.map(|public_url| DistConfig {
            dir: dir.path().join("dist"),
            public_url: public_url.to_owned(),
        }))
        .with_mattermost(mattermost);
    let app = app(state.clone());
    TestApp {
        _dir: dir,
        db,
        app,
        state,
    }
}

// ---- 도구: 요청 ----

/// Mattermost가 슬래시 명령으로 보내는 폼 본문입니다. 쓰지 않는 필드도 함께 실어
/// 실제 모양을 만듭니다. `None`인 필드는 빼습니다.
fn form_body(
    token: Option<&str>,
    user_id: Option<&str>,
    user_name: Option<&str>,
    text: Option<&str>,
) -> Vec<u8> {
    let mut fields: Vec<(&str, &str)> = vec![
        ("team_id", "ops-team"),
        ("team_domain", "ops"),
        ("channel_id", "c1"),
        ("channel_name", "town-square"),
        ("command", "/ccw"),
        ("response_url", "http://mattermost.test/hooks/xyz"),
    ];
    for (key, value) in [
        ("token", token),
        ("user_id", user_id),
        ("user_name", user_name),
        ("text", text),
    ] {
        if let Some(value) = value {
            fields.push((key, value));
        }
    }
    serde_urlencoded::to_string(fields)
        .expect("encodable")
        .into_bytes()
}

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
            .unwrap_or_else(|| panic!("no text in the reply: {}", self.text))
    }

    /// 200이고 `application/json`으로 온 본인에게만 보이는 글인지 확인하고, 그 글이
    /// `expected`인지 봅니다.
    fn ephemeral(self, expected: &str) {
        assert_eq!(self.status, StatusCode::OK, "{}", self.text);
        assert_eq!(
            self.content_type.as_deref(),
            Some("application/json"),
            "{}",
            self.text
        );
        let json = self.json.as_ref().expect("json");
        assert_eq!(json["response_type"], "ephemeral", "{json}");
        assert_eq!(json["text"], expected, "{json}");
        // 응답 본문에는 명세의 두 키만 있습니다.
        assert_eq!(
            json.as_object().map(serde_json::Map::len),
            Some(2),
            "{json}"
        );
    }

    /// 오류 응답(`{"error": "…"}`)의 `error` 글자입니다.
    fn error(&self) -> String {
        self.json
            .as_ref()
            .and_then(|json| json["error"].as_str())
            .unwrap_or_default()
            .to_owned()
    }
}

/// 폼 본문 하나를 `oneshot`으로 보냅니다.
async fn post_form(app: &Router, body: Vec<u8>) -> Reply {
    let request = Request::builder()
        .method(Method::POST)
        .uri(COMMAND_PATH)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .expect("a valid request");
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

/// 허용된 사용자가 `/ccw <text>`를 칩니다. `X-Requested-With` 머리글은 없습니다.
async fn slash(app: &Router, text: &str) -> Reply {
    post_form(
        app,
        form_body(
            Some(COMMAND_TOKEN),
            Some(ALLOWED),
            Some("ops.user_1"),
            Some(text),
        ),
    )
    .await
}

/// `json`을 본문으로 하는 요청을 보내 응답 본문의 글자를 돌려줍니다.
async fn send_json(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> (StatusCode, String) {
    let mut request = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let body = body
        .map(|body| Body::from(body.to_string()))
        .unwrap_or_else(Body::empty);
    let request = request.body(body).expect("a valid request");
    let response = app.clone().oneshot(request).await.expect("a response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 8 * 1024 * 1024)
        .await
        .expect("a body");
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

// ---- 도구: 세션 만들기 ----

/// 봉투의 일련 번호를 돌립니다. 같은 기기에서 같은 `seq`는 중복으로 버려지므로 봉투마다
/// 새 번호를 씁니다.
fn next_seq() -> u64 {
    use std::sync::atomic::Ordering;
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    SEQ.fetch_add(1, Ordering::SeqCst)
}

/// 기본 프로세스 `(PID, T0)`의 봉투입니다. 이벤트 시각은 지금부터 몇 분 전부터
/// `seq`초 간격입니다.
fn envelope(session: &str, event: &str, data: Value) -> Envelope {
    let seq = next_seq();
    let now = Timestamp::now().unix_timestamp();
    Envelope {
        v: ENVELOPE_VERSION,
        provider: PROVIDER.to_owned(),
        host: MAC_B.to_owned(),
        seq,
        ts: Timestamp::from_unix_secs(now - 300 + i64::try_from(seq).expect("small"))
            .expect("valid"),
        claude_pid: Some(PID),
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

/// 모든 능력을 가진 하트비트 본문입니다. 살아 있는 기본 프로세스를 싣습니다.
fn heartbeat_body(caps: Value) -> Value {
    json!({
        "v": HEARTBEAT_VERSION,
        "host": MAC_B,
        "ts": "2024-12-01T16:25:00.000Z",
        "agent_version": "0.1.0",
        "capabilities": caps,
        "processes": [alive_process()],
    })
}

/// 모든 능력입니다.
fn everything() -> Value {
    json!({"remote_actions": ["kill", "resume"], "tmux": true})
}

async fn post_heartbeat(app: &Router, caps: Value) {
    let (status, text) = send_json(
        app,
        Method::POST,
        "/api/v1/heartbeat",
        &[MAC_B_AUTH],
        Some(&heartbeat_body(caps)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
}

async fn post_ingest(app: &Router, events: &[Envelope]) {
    let body = json!({"host": MAC_B, "events": events});
    let (status, text) = send_json(
        app,
        Method::POST,
        "/api/v1/ingest",
        &[MAC_B_AUTH],
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
}

/// 기기를 `online`으로 두고(kill·resume 가능) 마지막 프롬프트가 있는 살아 있는
/// 세션을 만듭니다.
async fn live_with_prompt(app: &Router, session: &str, prompt: &str) {
    post_heartbeat(app, everything()).await;
    post_ingest(
        app,
        &[
            envelope(session, "SessionStart", json!({"source": "startup"})),
            envelope(
                session,
                "UserPromptSubmit",
                json!({"prompt_excerpt": prompt}),
            ),
        ],
    )
    .await;
}

async fn live(app: &Router, session: &str) {
    live_with_prompt(app, session, "슬라이드에 Mattermost 지원을 추가해 줘").await;
}

/// 정상 종료한 세션을 만듭니다.
async fn ended(app: &Router, session: &str) {
    post_ingest(
        app,
        &[
            envelope(session, "SessionStart", json!({"source": "startup"})),
            envelope(session, "SessionEnd", json!({"reason": "exit"})),
        ],
    )
    .await;
}

/// 죽은 세션을 만듭니다. 그 세션만 자기 프로세스(`PID + 1`)를 쓰고, 하트비트에 그
/// 프로세스가 2회 연속 없습니다.
async fn dead_session(app: &Router, session: &str) {
    let mut start = envelope(session, "SessionStart", json!({"source": "startup"}));
    start.claude_pid = Some(PID + 1);
    let mut prompt = envelope(session, "UserPromptSubmit", json!({}));
    prompt.claude_pid = Some(PID + 1);
    post_heartbeat(app, everything()).await;
    post_ingest(app, &[start, prompt]).await;
    post_heartbeat(app, everything()).await;
    post_heartbeat(app, everything()).await;
}

/// 나흘 전에 죽은 세션을 만듭니다(`tests/map_http.rs`와 같은 방법). 그 세션만 자기
/// 프로세스(`PID + 2`)를 쓰고 마지막 이벤트가 나흘 전이라, 죽은 시각도 그때입니다.
/// `mac-b`는 이미 하트비트를 보낸 상태여야 합니다(기본 프로세스는 살아 있습니다).
async fn dead_for_days(app: &Router, session: &str) {
    let mut stale = envelope(session, "UserPromptSubmit", json!({}));
    stale.ts = Timestamp::now()
        .checked_sub(time::Duration::days(4))
        .expect("valid");
    stale.claude_pid = Some(PID + 2);
    post_ingest(app, &[stale]).await;
    post_heartbeat(app, everything()).await;
    post_heartbeat(app, everything()).await;
}

/// `host`의 이벤트를 그 기기의 토큰으로 보냅니다. 봉투의 기기 이름을 `host`로
/// 바꿉니다(토큰이 가리키는 이름과 같아야 합니다).
async fn post_ingest_from(app: &Router, host: &str, token: &str, events: &[Envelope]) {
    let mut events = events.to_vec();
    for event in &mut events {
        event.host = host.to_owned();
    }
    let body = json!({"host": host, "events": events});
    let auth = format!("Bearer {token}");
    let (status, text) = send_json(
        app,
        Method::POST,
        "/api/v1/ingest",
        &[("authorization", auth.as_str())],
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
}

// ---- 도구: 응답 글과 저장소 읽기 ----

/// 표의 데이터 행들입니다(열 이름 줄과 구분 줄은 뺍니다).
fn table_rows(markdown: &str) -> Vec<&str> {
    markdown
        .lines()
        .filter(|line| {
            line.starts_with('|') && !line.starts_with("| 상태 |") && !line.starts_with("|---")
        })
        .collect()
}

/// 표 행의 셀들입니다. 이스케이프된 `\|`는 글자 `|`이고 구분자가 아닙니다.
fn cells(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut rest = line.trim_start_matches('|').trim_end_matches('|');
    while let Some(at) = rest.find('|') {
        if rest[..at].ends_with('\\') {
            current.push_str(&rest[..at - 1]);
            current.push('|');
            rest = &rest[at + 1..];
            continue;
        }
        current.push_str(&rest[..at]);
        cells.push(std::mem::take(&mut current));
        rest = &rest[at + 1..];
    }
    current.push_str(rest);
    cells.push(current);
    cells
        .into_iter()
        .map(|cell| cell.trim().to_owned())
        .collect()
}

/// 표 데이터 행들의 id 칸(인라인 코드 안의 앞 8자)입니다.
fn table_ids(markdown: &str) -> Vec<String> {
    table_rows(markdown)
        .into_iter()
        .map(|line| {
            let cells = cells(line);
            assert_eq!(cells.len(), 6, "{line}");
            cells[3].trim_matches('`').to_owned()
        })
        .collect()
}

/// 저장소가 주는 세션 행들입니다. 끝점이 표에 싣는 것과 비교합니다.
fn store_rows(hub: &TestApp, all: bool) -> Vec<Value> {
    hub.state
        .store()
        .sessions_json(Timestamp::now(), all)
        .expect("sessions")
}

fn store_ids(hub: &TestApp, all: bool) -> Vec<String> {
    store_rows(hub, all)
        .iter()
        .map(|row| short_id(row["session_id"].as_str().expect("an id")).to_owned())
        .collect()
}

/// 저장소가 `session_id`인 행에 적은 `column`의 값입니다(글자로). 없으면 `-`입니다.
fn store_column(hub: &TestApp, session_id: &str, column: &str) -> String {
    let rows = store_rows(hub, true);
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
    let conn = rusqlite::Connection::open(&hub.db).expect("open the database");
    conn.query_row("SELECT COUNT(*) FROM actions", [], |row| row.get(0))
        .expect("a number")
}

/// 데이터베이스의 `actions` 행에서 `column`의 값들입니다(오래된 것부터, 글자로).
fn stored(hub: &TestApp, column: &str) -> Vec<String> {
    let conn = rusqlite::Connection::open(&hub.db).expect("open the database");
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
    let (status, text) = send_json(
        app,
        Method::GET,
        "/api/v1/actions/next?wait=0",
        &[MAC_B_AUTH],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    serde_json::from_str(&text).expect("json")
}

/// 기기가 조작을 거절했다고 보고합니다.
async fn report_rejected(app: &Router, action_id: &str) {
    let (status, text) = send_json(
        app,
        Method::POST,
        &format!("/api/v1/actions/{action_id}/result"),
        &[MAC_B_AUTH],
        Some(&json!({"status": "rejected", "detail": "pid not running"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
}

// ---- §6-1 `[mattermost]` 없음 ----

#[tokio::test]
async fn without_the_table_the_endpoint_is_404() {
    let hub = test_app(None);
    let reply = post_form(
        &hub.app,
        form_body(
            Some(COMMAND_TOKEN),
            Some(ALLOWED),
            Some("ops.user_1"),
            Some("ls"),
        ),
    )
    .await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND, "{}", reply.text);
    assert!(!reply.text.contains(COMMAND_TOKEN));

    // 본문을 읽지 않습니다. 상한(8 KiB)을 넘는 본문도 같은 404입니다.
    let mut big = form_body(None, None, None, None);
    big.extend(std::iter::repeat_n(b'x', 9 * 1024));
    let reply = post_form(&hub.app, big).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND, "{}", reply.text);

    // 표가 있어도 GET은 받지 않습니다.
    let hub = test_app(Some(mattermost(None)));
    let (status, _) = send_json(&hub.app, Method::GET, COMMAND_PATH, &[], None).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
}

// ---- §6-2 토큰 ----

#[tokio::test]
async fn a_wrong_token_is_401_and_the_token_never_appears_in_the_reply_or_the_logs() {
    let logs = capture_logs();
    assert!(
        LOGS_ARE_OURS.load(Ordering::SeqCst),
        "our capture must be the global subscriber, or this test proves nothing"
    );
    let before = logs.lock().unwrap_or_else(PoisonError::into_inner).len();

    let hub = test_app(Some(mattermost(None)));
    live(&hub.app, SESSION).await;
    let padded = format!(" {COMMAND_TOKEN} ");
    for (label, token) in [
        ("missing", None),
        ("empty", Some("")),
        ("wrong", Some("not-the-token")),
        ("padded", Some(padded.as_str())),
    ] {
        // 토큰이 틀리면 사용자·명령이 맞아도 401입니다. 본문은 짧은 영문입니다.
        let reply = post_form(
            &hub.app,
            form_body(token, Some(ALLOWED), Some("ops.user_1"), Some("ls")),
        )
        .await;
        assert_eq!(
            reply.status,
            StatusCode::UNAUTHORIZED,
            "{label}: {}",
            reply.text
        );
        assert_eq!(reply.error(), "unknown token", "{label}");
        assert!(
            !reply.text.contains(COMMAND_TOKEN),
            "{label}: {}",
            reply.text
        );
    }
    // 틀린 토큰으로는 아무 조작도 만들어지지 않습니다.
    let reply = post_form(
        &hub.app,
        form_body(
            Some("not-the-token"),
            Some(ALLOWED),
            Some("ops.user_1"),
            Some(&format!("kill {}", short_id(SESSION))),
        ),
    )
    .await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert_eq!(action_count(&hub), 0);

    // 로그: 이 시험이 돈 동안 남은 로그 전부입니다. 잡기가 돌아가는지 먼저
    // 확인합니다(안 그러면 아무것도 못 잡은 채 통과할 수 있습니다).
    let fresh = logs_since(&logs, before);
    assert!(
        fresh.contains("/api/v1/ingest"),
        "the capture must see the hub's own request logs; got: {fresh}"
    );
    assert!(
        !fresh.contains(COMMAND_TOKEN),
        "the token leaked into the logs:\n{fresh}"
    );
}

// ---- §6-3 허용되지 않은 사용자 ----

#[tokio::test]
async fn a_user_who_is_not_allowed_gets_a_polite_200() {
    let hub = test_app(Some(mattermost(None)));
    live(&hub.app, SESSION).await;
    let id8 = short_id(SESSION);
    // 목록에 없는 사용자, 사용자 id가 없는 요청, 빈 사용자 id입니다.
    for (label, user_id, text) in [
        ("stranger", Some(STRANGER), "ls"),
        ("missing", None, "ls"),
        ("empty", Some(""), "ls"),
        ("stranger kill", Some(STRANGER), &format!("kill {id8}")),
    ] {
        let reply = post_form(
            &hub.app,
            form_body(Some(COMMAND_TOKEN), user_id, Some("someone"), Some(text)),
        )
        .await;
        assert_eq!(reply.status, StatusCode::OK, "{label}: {}", reply.text);
        assert_eq!(reply.markdown(), FORBIDDEN, "{label}: {}", reply.text);
        assert_eq!(
            reply.json.as_ref().expect("json")["response_type"],
            "ephemeral",
            "{label}"
        );
    }
    // 권한 없는 사용자의 `kill`은 조작을 만들지 않습니다.
    assert_eq!(action_count(&hub), 0);
    // 사용자 id는 목록에 적힌 그 글자 그대로여야 합니다.
    let upper = ALLOWED.to_uppercase();
    let reply = post_form(
        &hub.app,
        form_body(
            Some(COMMAND_TOKEN),
            Some(&upper),
            Some("someone"),
            Some("ls"),
        ),
    )
    .await;
    assert_eq!(reply.markdown(), FORBIDDEN, "{}", reply.text);
    // 목록에 적힌 사용자는 쓸 수 있습니다.
    let reply = slash(&hub.app, "ls").await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    assert_eq!(
        reply.json.as_ref().expect("json")["response_type"],
        "ephemeral",
        "{}",
        reply.text
    );
    assert!(
        reply.markdown().contains(&format!("`{id8}`")),
        "{}",
        reply.text
    );
}

// ---- §6-4 `ls` ----

#[tokio::test]
async fn ls_leaves_out_ended_sessions_and_ls_all_keeps_them() {
    let hub = test_app(Some(mattermost(None)));
    // 0개입니다.
    assert_eq!(
        slash(&hub.app, "ls").await.markdown(),
        "진행 중인 세션이 없습니다."
    );
    assert_eq!(
        slash(&hub.app, "ls all").await.markdown(),
        "세션이 없습니다."
    );

    live(&hub.app, SESSION).await;
    // 저장소에서는 승인을 기다리는 세션이 작업 중인 세션보다 앞에 옵니다.
    post_ingest(
        &hub.app,
        &[envelope(
            OTHER,
            "PermissionRequest",
            json!({"tool_name": "Bash"}),
        )],
    )
    .await;
    ended(&hub.app, ENDED).await;

    for (text, all, scope) in [
        ("ls", false, "끝난 세션 제외"),
        ("ls all", true, "끝난 세션 포함"),
    ] {
        let markdown = slash(&hub.app, text).await.markdown().to_owned();
        let total = if all { 3 } else { 2 };
        assert!(
            markdown.starts_with(&format!("**세션 {total}개** ({scope})\n")),
            "{text}: {markdown}"
        );
        assert_eq!(
            markdown.lines().nth(1),
            Some("| 상태 | 기기 | 프로젝트 | id | 마지막 프롬프트 | 지속 |"),
            "{text}"
        );
        // 저장소 순서는 승인 대기 → 작업 중(→ 종료)입니다.
        assert_eq!(
            store_ids(&hub, all)[..2],
            [short_id(OTHER), short_id(SESSION)],
            "{text}"
        );
        // 표에서도 승인 대기가 작업 중보다 먼저입니다. 끝난 세션은 `all`일 때만
        // 있습니다.
        let mut expected = vec![short_id(OTHER), short_id(SESSION)];
        if all {
            expected.push(short_id(ENDED));
        }
        assert_eq!(table_ids(&markdown), expected, "{text}");
    }
    // 표의 한 행입니다. 칸은 저장소가 적은 값입니다.
    let markdown = slash(&hub.app, "ls").await.markdown().to_owned();
    let line = table_rows(&markdown)
        .into_iter()
        .find(|line| line.contains(&format!("`{}`", short_id(SESSION))))
        .expect("the session's row")
        .to_owned();
    let session_cells = cells(&line);
    assert_eq!(session_cells[0], "🔵 작업 중");
    assert_eq!(session_cells[1], MAC_B);
    assert_eq!(
        session_cells[2],
        store_column(&hub, SESSION, "project"),
        "project: {}",
        session_cells[2]
    );
    assert_eq!(session_cells[3], format!("`{}`", short_id(SESSION)));
    assert_eq!(session_cells[4], "슬라이드에 Mattermost 지원을 추가해 줘");
    // 지속은 상태가 된 때부터 지금까지입니다. 단위가 초·분·시간·일 가운데로
    // 끝납니다(경계값은 `elapsed`의 단위 시험이 봅니다).
    assert!(
        matches!(
            session_cells[5].chars().last(),
            Some('초' | '분' | '간' | '일')
        ),
        "{}",
        session_cells[5]
    );
    // 승인 대기 세션입니다.
    let line = table_rows(&markdown)
        .into_iter()
        .find(|line| line.contains(&format!("`{}`", short_id(OTHER))))
        .expect("the other session's row")
        .to_owned();
    assert_eq!(cells(&line)[0], "⏳ 승인 대기");
}

#[tokio::test]
async fn the_table_stops_at_30_rows_and_says_how_many_are_left() {
    let hub = test_app(Some(mattermost(Some("http://hub.test"))));
    post_heartbeat(&hub.app, everything()).await;
    let mut events = Vec::new();
    for n in 0..35_u32 {
        let session = format!("{n:08x}-0000-4000-8000-000000000001");
        events.push(envelope(
            &session,
            "SessionStart",
            json!({"source": "startup"}),
        ));
        events.push(envelope(&session, "UserPromptSubmit", json!({})));
    }
    post_ingest(&hub.app, &events).await;

    let markdown = slash(&hub.app, "ls").await.markdown().to_owned();
    assert!(
        markdown.starts_with("**세션 35개** (끝난 세션 제외)\n"),
        "{markdown}"
    );
    // 30행만 보입니다. 모두 같은 상태라 순서는 저장소와 같습니다.
    let ids = table_ids(&markdown);
    assert_eq!(ids.len(), 30, "{markdown}");
    assert_eq!(ids, store_ids(&hub, false)[..30]);
    // 남은 개수와 화면 주소는 표 아래에 적습니다.
    assert!(
        markdown.ends_with("…외 5개 (웹 화면: http://hub.test)"),
        "{markdown}"
    );
    assert_eq!(markdown.lines().count(), 3 + 30 + 1);

    // 화면 주소가 없으면 개수만 적습니다. 정확히 30행이면 아무것도 덧붙이지 않습니다.
    let plain = test_app(Some(mattermost(None)));
    post_heartbeat(&plain.app, everything()).await;
    let mut events = Vec::new();
    for n in 0..30_u32 {
        let session = format!("{n:08x}-0000-4000-8000-000000000002");
        events.push(envelope(
            &session,
            "SessionStart",
            json!({"source": "startup"}),
        ));
    }
    post_ingest(&plain.app, &events).await;
    let markdown = slash(&plain.app, "ls").await.markdown().to_owned();
    assert_eq!(markdown.lines().count(), 3 + 30, "{markdown}");
    assert!(!markdown.contains("외 "), "{markdown}");
    post_ingest(
        &plain.app,
        &[envelope(
            "ffffffff-0000-4000-8000-000000000002",
            "SessionStart",
            json!({"source": "startup"}),
        )],
    )
    .await;
    let markdown = slash(&plain.app, "ls").await.markdown().to_owned();
    assert!(markdown.ends_with("…외 1개"), "{markdown}");
    assert!(!markdown.contains("웹 화면"), "{markdown}");
}

// ---- M9 2단계 하위 실행 접기 (docs/tasks/m9.md §2) ----

/// 세션 `SESSION`이 띄운 하위 실행의 세션 id입니다(앞 8자 `dddd4444`).
const CHILD: &str = "dddd4444-2222-4333-8444-555566667777";
/// 부모를 모르는 하위 실행의 세션 id입니다(앞 8자 `eeee5555`).
const ORPHAN: &str = "eeee5555-2222-4333-8444-555566667777";
/// 부모를 모르는 임시 실행을 세는 맨 뒤 줄입니다.
const BACKGROUND_ONE: &str = "백그라운드 실행 1개";

/// 봉투에 프로세스 `(pid, start)`와 봉투가 가리키는 부모 프로세스를 적습니다.
fn in_process(
    mut envelope: Envelope,
    pid: u32,
    start: i64,
    parent: Option<(u32, i64)>,
) -> Envelope {
    envelope.claude_pid = Some(pid);
    envelope.proc_start = Timestamp::from_unix_secs(start);
    envelope.parent_claude_pid = parent.map(|(pid, _)| pid);
    envelope.parent_proc_start = parent.and_then(|(_, start)| Timestamp::from_unix_secs(start));
    envelope
}

#[tokio::test]
async fn ls_and_map_fold_headless_runs_under_their_parents() {
    let hub = test_app(Some(mattermost(None)));
    let child_start = T0 + 60;
    let (child, orphan) = (PID + 3, PID + 4);
    post_heartbeat(&hub.app, everything()).await;
    live(&hub.app, SESSION).await;
    // `SESSION`의 Bash 도구가 `claude -p`를 띄웠습니다. 봉투는 그 프로세스와 그 위의
    // 부모 프로세스(`SESSION`의 프로세스)를 적습니다. `ORPHAN`은 부모를 모릅니다.
    post_ingest(
        &hub.app,
        &[
            in_process(
                envelope(CHILD, "SessionStart", json!({"source": "startup"})),
                child,
                child_start,
                Some((PID, T0)),
            ),
            in_process(
                envelope(ORPHAN, "SessionStart", json!({"source": "startup"})),
                orphan,
                child_start,
                None,
            ),
        ],
    )
    .await;
    // 하트비트가 진입점을 알려 줍니다. 둘 다 `claude -p`(`sdk-cli`)입니다.
    let child_proc_start = Timestamp::from_unix_secs(child_start)
        .expect("valid")
        .to_string();
    let process = |pid: u32, start: &str, session: &str, entrypoint: &str| {
        json!({
            "pid": pid, "proc_start": start, "exe": "claude",
            "session_id": session, "entrypoint": entrypoint,
        })
    };
    let beat = json!({
        "v": HEARTBEAT_VERSION,
        "host": MAC_B,
        "ts": "2024-12-01T16:25:00.000Z",
        "agent_version": "0.1.0",
        "capabilities": everything(),
        "processes": [
            process(PID, PROC_START, SESSION, "cli"),
            process(child, &child_proc_start, CHILD, "sdk-cli"),
            process(orphan, &child_proc_start, ORPHAN, "sdk-cli"),
        ],
    });
    let (status, text) = send_json(
        &hub.app,
        Method::POST,
        "/api/v1/heartbeat",
        &[MAC_B_AUTH],
        Some(&beat),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");

    // 저장소가 잇습니다. 세션 JSON에 `kind`·`parent_session_id`·`children`가 있습니다.
    let rows = store_rows(&hub, false);
    let row = |session: &str| {
        rows.iter()
            .find(|row| row["session_id"] == session)
            .unwrap_or_else(|| panic!("{session} is listed"))
            .clone()
    };
    assert_eq!(row(CHILD)["kind"], "headless");
    assert_eq!(row(CHILD)["parent_session_id"], SESSION);
    assert_eq!(row(CHILD)["lineage_kind"], "spawned");
    assert_eq!(row(ORPHAN)["kind"], "headless");
    assert_eq!(row(ORPHAN)["parent_session_id"], Value::Null);
    let parent = row(SESSION);
    assert_eq!(parent["kind"], "interactive");
    assert_eq!(parent["parent_session_id"], Value::Null);
    assert_eq!(parent["children"], json!({"total": 1, "live": 1}));
    assert!(row(CHILD).get("children").is_none());

    // `/ccw ls`: 하위 실행은 자기 줄이 없고 부모 줄의 ` +1`로만 셉니다. 부모를 모르는
    // 것은 맨 뒤 한 줄입니다. 머리줄의 세션 수는 그대로입니다.
    let markdown = slash(&hub.app, "ls").await.markdown().to_owned();
    assert!(
        markdown.starts_with("**세션 3개** (끝난 세션 제외)\n"),
        "{markdown}"
    );
    assert_eq!(table_ids(&markdown), [short_id(SESSION)], "{markdown}");
    assert_eq!(cells(table_rows(&markdown)[0])[0], "🔵 작업 중 +1");
    assert_eq!(markdown.lines().last(), Some(BACKGROUND_ONE), "{markdown}");
    // `/ccw map`: 임시 실행은 기기 줄의 ` · +N`과 맨 뒤 한 줄로만 셉니다.
    assert_eq!(
        slash(&hub.app, "map").await.markdown(),
        format!(
            "**세션 3개** ({MAP_SCOPE})\n- mac-b: 🔵 작업 중 1 · +1\n- {BACKGROUND_ONE}\n\n{MAP_NO_LINKS}"
        )
    );

    // 하위 실행이 끝나면 ` +N`에서 빠집니다. 끝난 세션을 뺜 목록에는 부모 줄만 남고,
    // 부모를 모르는 하위 실행은 여전히 맨 뒤 줄에 있습니다.
    post_ingest(
        &hub.app,
        &[in_process(
            envelope(CHILD, "SessionEnd", json!({"reason": "exit"})),
            child,
            child_start,
            Some((PID, T0)),
        )],
    )
    .await;
    let markdown = slash(&hub.app, "ls").await.markdown().to_owned();
    assert_eq!(table_ids(&markdown), [short_id(SESSION)], "{markdown}");
    assert_eq!(cells(table_rows(&markdown)[0])[0], "🔵 작업 중");
    assert_eq!(markdown.lines().last(), Some(BACKGROUND_ONE), "{markdown}");
    // `ls all`에서도 끝난 하위 실행은 부모 줄에 접혀 있습니다.
    let markdown = slash(&hub.app, "ls all").await.markdown().to_owned();
    assert!(
        markdown.starts_with("**세션 3개** (끝난 세션 포함)\n"),
        "{markdown}"
    );
    assert_eq!(table_ids(&markdown), [short_id(SESSION)], "{markdown}");
    // 접는 것은 목록 글뿐입니다. `show`는 하위 실행을 그대로 찾습니다.
    let shown = slash(&hub.app, "show dddd4444").await.markdown().to_owned();
    assert!(!shown.contains(NO_SESSION), "{shown}");
    assert!(shown.contains("⚪ 종료"), "{shown}");
}

#[tokio::test]
async fn spawned_run_with_inherited_desktop_entrypoint_folds_without_heartbeat() {
    let hub = test_app(Some(mattermost(None)));
    let child_start = T0 + 60;
    let child = PID + 3;
    post_heartbeat(&hub.app, everything()).await;
    live(&hub.app, SESSION).await;

    // 하트비트 없이 봉투에 부모 프로세스와 물려받은 `entrypoint = "claude-desktop"`만
    // 실려 와도, 부모 연결(`lineage_kind = "spawned"`)로 `kind = "headless"`가 되어
    // `/ccw ls`·`/ccw map`에서 부모 줄에 바로 접힙니다.
    let mut spawned = in_process(
        envelope(CHILD, "SessionStart", json!({"source": "startup"})),
        child,
        child_start,
        Some((PID, T0)),
    );
    spawned.entrypoint = Some("claude-desktop".to_owned());
    post_ingest(&hub.app, &[spawned]).await;

    let rows = store_rows(&hub, false);
    let child_row = rows
        .iter()
        .find(|row| row["session_id"] == CHILD)
        .expect("child listed");
    assert_eq!(child_row["entrypoint"], "claude-desktop");
    assert_eq!(child_row["lineage_kind"], "spawned");
    assert_eq!(child_row["kind"], "headless");

    let markdown = slash(&hub.app, "ls").await.markdown().to_owned();
    assert_eq!(table_ids(&markdown), [short_id(SESSION)], "{markdown}");
    assert_eq!(cells(table_rows(&markdown)[0])[0], "🔵 작업 중 +1");
    assert!(!markdown.contains("백그라운드 실행"), "{markdown}");
    assert_eq!(
        slash(&hub.app, "map").await.markdown(),
        format!("**세션 2개** ({MAP_SCOPE})\n- mac-b: 🔵 작업 중 1 · +1\n\n{MAP_NO_LINKS}")
    );
}

// ---- M6 4단계 `/ccw map` (docs/tasks/m6.md §4) ----

/// `/ccw map`이 기본 주소 `base`로 건 링크 줄입니다.
fn map_links(base: &str) -> String {
    format!("웹 화면: [구조 맵]({base}/#/map) · [타임라인]({base}/#/timeline)")
}

/// 기기 줄에 적힌 상태별 개수의 합입니다(`- mac-b: ⏳ 승인 대기 1 · 🔵 작업 중 2` → 3).
fn counted(line: &str) -> usize {
    line.split(" · ")
        .filter_map(|part| part.rsplit(' ').next()?.parse::<usize>().ok())
        .sum()
}

#[tokio::test]
async fn map_answers_one_line_per_host_with_the_counts_of_the_map_api() {
    const DEAD: &str = "dddd4444-2222-4333-8444-555566667777";
    const STALE: &str = "eeee5555-2222-4333-8444-555566667777";
    const ON_MAC_C: &str = "ffff6666-2222-4333-8444-555566667777";
    let hub = map_app(Some(mattermost(None)), Some("http://100.64.0.10:7878"));

    // `mac-b`(연결됨): 작업 중·승인 대기·방금 죽은 세션. 그 밖에 끝난 세션과 나흘
    // 전에 죽은 세션이 있습니다. `mac-c`(하트비트가 한 번도 없어 끊김): 세션 하나.
    live(&hub.app, SESSION).await;
    post_ingest(
        &hub.app,
        &[envelope(
            OTHER,
            "PermissionRequest",
            json!({"tool_name": "Bash"}),
        )],
    )
    .await;
    dead_session(&hub.app, DEAD).await;
    ended(&hub.app, ENDED).await;
    dead_for_days(&hub.app, STALE).await;
    post_ingest_from(
        &hub.app,
        MAC_C,
        TOKEN_MAC_C,
        &[envelope(
            ON_MAC_C,
            "SessionStart",
            json!({"source": "startup"}),
        )],
    )
    .await;
    // `ls`는 죽은 세션을 오래된 것까지 보입니다(끝난 세션 제외 5개, 모두 6개).
    assert_eq!(
        store_ids(&hub, false).len(),
        5,
        "{:?}",
        store_ids(&hub, false)
    );
    assert_eq!(
        store_ids(&hub, true).len(),
        6,
        "{:?}",
        store_ids(&hub, true)
    );

    // `/ccw map`은 `GET /api/v1/map`과 같은 구조입니다. 기기는 이름순으로 한 줄씩이고
    // 상태는 `/ccw ls`와 같은 표기로 0이 아닌 것만 셉니다. 끝난 세션과 나흘 전에 죽은
    // 세션은 세지 않고 끊긴 기기에는 표시를 답니다. 응답은 본인에게만 보이는 글
    // 두 키뿐입니다(그림을 붙이지 않습니다).
    let markdown = format!(
        "**세션 4개** ({MAP_SCOPE})\n\
         - mac-b: ⏳ 승인 대기 1 · 💀 죽음 1 · 🔵 작업 중 1\n\
         - mac-c (오프라인): ❔ 모름 1\n\
         \n\
         {}",
        map_links("http://100.64.0.10:7878")
    );
    slash(&hub.app, "map").await.ephemeral(&markdown);

    // 기기의 차례·접속 상태·기기별 세션 수가 `GET /api/v1/map`과 글자까지 같습니다.
    let (status, text) = send_json(&hub.app, Method::GET, "/api/v1/map", &[], None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let map: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(map["live"], true, "{text}");
    let hosts = map["hosts"].as_array().expect("hosts");
    let lines: Vec<&str> = markdown.lines().collect();
    // 머리 줄, 기기마다 한 줄, 빈 줄, 링크 줄입니다.
    assert_eq!(lines.len(), 1 + hosts.len() + 2, "{markdown}");
    for (index, host) in hosts.iter().enumerate() {
        let line = lines[1 + index];
        let name = host["host"].as_str().expect("a host name");
        assert!(line.starts_with(&format!("- {name}")), "{line}");
        let offline = line.contains(" (오프라인): ");
        assert_eq!(
            host["status"],
            if offline { "offline" } else { "online" },
            "{line}"
        );
        let sessions: Vec<&Value> = host["projects"]
            .as_array()
            .expect("projects")
            .iter()
            .flat_map(|project| project["sessions"].as_array().expect("sessions"))
            .collect();
        assert_eq!(counted(line), sessions.len(), "{line}");
    }
    assert_eq!(
        hosts
            .iter()
            .map(|host| host["host"].as_str().expect("a name"))
            .collect::<Vec<_>>(),
        ["mac-b", "mac-c"],
        "hosts are in the map's order"
    );
}

#[tokio::test]
async fn map_links_follow_hub_url_then_public_url_and_are_omitted_without_either() {
    // 기본 주소가 하나도 없으면 링크를 빼고 그 사실을 한 줄로 적습니다.
    let plain = map_app(Some(mattermost(None)), None);
    slash(&plain.app, "map")
        .await
        .ephemeral(&format!("표시할 세션이 없습니다.\n\n{MAP_NO_LINKS}"));

    // `[dist] public_url`이 있으면 그 주소로 `#/map`·`#/timeline`에 겁니다.
    let dist = map_app(Some(mattermost(None)), Some("http://100.64.0.10:7878"));
    live(&dist.app, SESSION).await;
    let on_mac_b = |base: &str| {
        format!(
            "**세션 1개** ({MAP_SCOPE})\n- mac-b: 🔵 작업 중 1\n\n{}",
            map_links(base)
        )
    };
    slash(&dist.app, "map")
        .await
        .ephemeral(&on_mac_b("http://100.64.0.10:7878"));

    // `[mattermost.actions] hub_url`이 있으면 그것이 앞섭니다. `[dist]`가 함께 있어도,
    // 혼자 있어도 같습니다.
    for public_url in [Some("http://100.64.0.10:7878"), None] {
        let buttons = map_app(
            Some(mattermost_with_buttons("http://100.64.0.11:7878")),
            public_url,
        );
        live(&buttons.app, SESSION).await;
        slash(&buttons.app, "map")
            .await
            .ephemeral(&on_mac_b("http://100.64.0.11:7878"));
        // 인자는 받지 않습니다. 인자가 있으면 사용법입니다.
        for text in ["map all", "map x"] {
            slash(&buttons.app, text).await.ephemeral(USAGE);
        }
    }
}

#[tokio::test]
async fn map_needs_the_command_token_and_an_allowed_user_like_every_other_subcommand() {
    // `[mattermost]` 표가 없으면 다른 하위 명령과 같이 404입니다.
    let off = test_app(None);
    let reply = post_form(
        &off.app,
        form_body(
            Some(COMMAND_TOKEN),
            Some(ALLOWED),
            Some("ops.user_1"),
            Some("map"),
        ),
    )
    .await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND, "{}", reply.text);

    let hub = map_app(Some(mattermost(None)), Some("http://100.64.0.10:7878"));
    live(&hub.app, SESSION).await;
    let markdown = format!(
        "**세션 1개** ({MAP_SCOPE})\n- mac-b: 🔵 작업 중 1\n\n{}",
        map_links("http://100.64.0.10:7878")
    );
    // 토큰이 없거나 틀리면 사용자·명령이 맞아도 401입니다. 본문에 토큰이 없습니다.
    for (label, token) in [("missing", None), ("wrong", Some("not-the-token"))] {
        let reply = post_form(
            &hub.app,
            form_body(token, Some(ALLOWED), Some("ops.user_1"), Some("map")),
        )
        .await;
        assert_eq!(
            reply.status,
            StatusCode::UNAUTHORIZED,
            "{label}: {}",
            reply.text
        );
        assert!(!reply.text.contains(COMMAND_TOKEN), "{label}");
    }
    // 목록에 없는 사용자, 사용자 id가 없는 요청, 빈 사용자 id는 200과 권한 없음 글입니다.
    // 구조(기기 이름·개수·링크)는 보이지 않습니다.
    for (label, user_id) in [
        ("stranger", Some(STRANGER)),
        ("missing", None),
        ("empty", Some("")),
    ] {
        let reply = post_form(
            &hub.app,
            form_body(Some(COMMAND_TOKEN), user_id, Some("someone"), Some("map")),
        )
        .await;
        assert_eq!(reply.status, StatusCode::OK, "{label}: {}", reply.text);
        assert_eq!(reply.markdown(), FORBIDDEN, "{label}: {}", reply.text);
    }
    // 목록에 적힌 사용자에게만 구조가 보입니다.
    slash(&hub.app, "map").await.ephemeral(&markdown);
}

// ---- §6-5 표가 깨지지 않음 ----

#[tokio::test]
async fn a_hostile_prompt_stays_inside_its_cell_and_cannot_mention_or_link() {
    let hub = test_app(Some(mattermost(None)));
    let hostile = "전체 @channel 확인 |\n둘째 줄 [x](http://evil.example) ~취소~ ```코드```";
    live_with_prompt(&hub.app, SESSION, hostile).await;
    // 저장소는 받은 글을 그대로 둡니다. 깨지지 않게 하는 일은 응답 쪽의 몫입니다.
    let stored_prompt = store_column(&hub, SESSION, "last_prompt_excerpt");
    assert!(
        stored_prompt.contains(" @channel ") && stored_prompt.contains("|\n"),
        "{stored_prompt}"
    );

    let markdown = slash(&hub.app, "ls").await.markdown().to_owned();
    let rows = table_rows(&markdown);
    assert_eq!(rows.len(), 1, "{markdown}");
    let cells = cells(rows[0]);
    assert_eq!(cells.len(), 6, "{markdown}");
    assert_eq!(cells[0], "🔵 작업 중");
    // 표의 프롬프트는 30글자에서 자립니다. 멘션·표·링크는 이스케이프되어 있고
    // 개행은 한 칸 공백입니다. (`cells`는 이스케이프된 `\|`를 글자 `|`로 되돌려
    // 놓습니다.)
    assert_eq!(
        cells[4], "전체 \\@channel 확인 | 둘째 줄 \\[x\\](…",
        "{}",
        cells[4]
    );
    // 상세에서는 100글자까지 보입니다.
    let detail = slash(&hub.app, "show 0b1d").await.markdown().to_owned();
    assert!(
        detail.contains(
            "\n- 마지막 프롬프트: 전체 \\@channel 확인 \\| 둘째 줄 \\[x\\](http://evil.example) \\~취소\\~ '''코드'''\n"
        ),
        "{detail}"
    );
    // 프롬프트 원문의 모양 그대로(멘션·셀 구분자·링크)는 표와 상세 어디에도
    // 없습니다. 대신 이스케이프된 모양이 있습니다.
    for (never, escaped, label) in [
        (" @channel", " \\@channel", "mention"),
        ("확인 | 둘째", "확인 \\| 둘째", "cell separator"),
        ("[x](", "\\[x\\](", "link"),
    ] {
        for text in [&markdown, &detail] {
            assert!(!text.contains(never), "{label} was not escaped: {text}");
            assert!(
                text.contains(escaped),
                "{label} is not escaped text: {text}"
            );
        }
    }
    // 표에서 30글자에 잘린 뒷부분(취소선·코드 울타리)은 상세에서만 보입니다.
    for (never, escaped, label) in [
        (" ~취소~", " \\~취소\\~", "strikethrough"),
        ("```", "'''", "code fence"),
    ] {
        assert!(!detail.contains(never), "{label} was not escaped: {detail}");
        assert!(
            detail.contains(escaped),
            "{label} is not escaped text: {detail}"
        );
    }
    // 데이터 행 안에 개행이 없습니다.
    assert!(!rows[0].contains('\n'));
}

// ---- §6-6 `show` ----

#[tokio::test]
async fn show_returns_the_detail_of_exactly_one_session() {
    let hub = test_app(Some(mattermost(None)));
    live(&hub.app, SESSION).await;
    ended(&hub.app, ENDED).await;
    let project = store_column(&hub, SESSION, "project");

    // 유일한 접두사입니다. 앞 4자, 앞 8자, id 전체가 같은 세션을 가리킵니다.
    for prefix in ["0b1d", "0b1d96c1", SESSION] {
        let detail = slash(&hub.app, &format!("show {prefix}"))
            .await
            .markdown()
            .to_owned();
        let head =
            format!("- 상태: 🔵 작업 중\n- 기기: mac-b\n- 프로젝트: {project}\n- cwd: {CWD}\n");
        assert!(detail.starts_with(&head), "{prefix}: {detail}");
        assert_eq!(
            detail.lines().count(),
            13,
            "the spec lists thirteen keys: {detail}"
        );
        assert!(
            detail.lines().all(|line| line.starts_with("- ")),
            "{detail}"
        );
        // 목록은 열세 줄이고 표가 아닙니다. 열쇠는 모두 있습니다.
        for key in [
            "- 모델: ",
            "- 권한 모드: ",
            "- 마지막 도구: ",
            "- 마지막 프롬프트: ",
            "- 시작 시각: ",
            "- 상태 지속: ",
            "- 서브에이전트: ",
            "- 진행 중인 조작: ",
            "- 최근 원격 조작: ",
        ] {
            assert!(
                detail.contains(&format!("\n{key}")),
                "{key} is missing: {detail}"
            );
        }
        assert!(
            detail.contains("\n- 마지막 프롬프트: 슬라이드에 Mattermost 지원을 추가해 줘\n"),
            "{detail}"
        );
        assert!(
            detail.ends_with("- 진행 중인 조작: 없음\n- 최근 원격 조작: 없음"),
            "{detail}"
        );
        // 시작 시각과 상태 지속은 UTC 시각과 지난 시간입니다.
        assert!(detail.contains("- 시작 시각: "), "{detail}");
        assert!(detail.contains("- 상태 지속: "), "{detail}");
    }
    assert!(detail_line(&detail_of(&hub, "show 0b1d").await, "- 시작 시각: ").ends_with(" UTC"));
    assert!(detail_line(&detail_of(&hub, "show 0b1d").await, "- 상태 지속: ").contains("분"));

    // 끝난 세션도 찾습니다.
    let detail = detail_of(&hub, "show cccc3333").await;
    assert!(detail.starts_with("- 상태: ⚪ 종료\n"), "{detail}");

    // 겹치는 접두사입니다. 후보를 보이고 더 길게 적으라고 합니다. 목록은
    // `sessions_json`의 순서(최근 것부터)이므로 나중에 알게 된 세션이 앞에 옵니다.
    post_ingest(
        &hub.app,
        &[
            envelope(
                "aaaa2222-0000-4000-8000-000000000002",
                "SessionStart",
                json!({"source": "startup"}),
            ),
            envelope(
                "aaaa1111-0000-4000-8000-000000000001",
                "SessionStart",
                json!({"source": "startup"}),
            ),
        ],
    )
    .await;
    let candidates: Vec<String> = store_rows(&hub, true)
        .iter()
        .filter(|row| {
            row["session_id"]
                .as_str()
                .is_some_and(|id| id.starts_with("aaaa"))
        })
        .map(|row| format!("`{}`", short_id(row["session_id"].as_str().expect("an id"))))
        .collect();
    assert_eq!(candidates, ["`aaaa1111`", "`aaaa2222`"]);
    slash(&hub.app, "show aaaa").await.ephemeral(&format!(
        "여러 세션이 맞습니다: {} … 더 길게 적어 주세요.",
        candidates.join(", ")
    ));
    let detail = detail_of(&hub, "show aaaa2222").await;
    assert!(detail.contains(&format!("- cwd: {CWD}")), "{detail}");

    // 짧거나 쓸 수 없는 접두사입니다.
    for prefix in ["abc", "ABCD", "0b1d_", "한글한글"] {
        let reply = slash(&hub.app, &format!("show {prefix}")).await;
        assert_eq!(
            reply.markdown(),
            "세션 id 앞부분(4자 이상)을 적어 주세요.",
            "{prefix}"
        );
    }
    // 없는 세션입니다.
    slash(&hub.app, "show ffffffff").await.ephemeral(NO_SESSION);
    // 인자가 없거나 여럿이면 사용법입니다.
    for text in ["show", "show ab cd"] {
        slash(&hub.app, text).await.ephemeral(USAGE);
    }
}

/// `/ccw show <prefix>`의 응답 글입니다.
async fn detail_of(hub: &TestApp, text: &str) -> String {
    slash(&hub.app, text).await.markdown().to_owned()
}

/// 목록에서 `key`로 시작하는 줄입니다.
fn detail_line(detail: &str, key: &str) -> String {
    detail
        .lines()
        .find(|line| line.starts_with(key))
        .unwrap_or_else(|| panic!("{key} is missing: {detail}"))
        .to_owned()
}

#[tokio::test]
async fn the_detail_lists_the_recent_remote_actions_and_the_pending_one() {
    let hub = test_app(Some(mattermost(None)));
    live(&hub.app, SESSION).await;
    let id8 = short_id(SESSION);
    // 웹 화면으로 kill을 요청하고 기기가 거절했습니다.
    let (status, text) = send_json(
        &hub.app,
        Method::POST,
        &format!("/api/v1/sessions/{SESSION}/actions"),
        &[UI_HEADER],
        Some(&json!({"kind": "kill", "confirm": id8})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let action = take_one(&hub.app).await;
    report_rejected(&hub.app, action["action_id"].as_str().expect("an id")).await;

    let detail = detail_of(&hub, "show 0b1d").await;
    assert!(
        detail.contains("\n- 최근 원격 조작: kill · 거절됨 · "),
        "{detail}"
    );
    assert!(detail.ends_with(" UTC"), "{detail}");

    // 진행 중인 조작은 상태 칸과 목록에 보입니다.
    slash(&hub.app, &format!("kill {id8}"))
        .await
        .ephemeral(&format!(
            "kill 요청을 보냈습니다: `{id8}` (mac-b). 결과는 채널 알림이나 `/ccw show {id8}`로 확인하세요."
        ));
    let detail = detail_of(&hub, "show 0b1d").await;
    assert!(
        detail.starts_with("- 상태: 🔵 작업 중 · kill 중\n"),
        "{detail}"
    );
    assert!(
        detail.contains("\n- 진행 중인 조작: kill (대기)\n"),
        "{detail}"
    );
    // 새 것이 앞에 옵니다. 대기 중인 kill이 거절된 kill보다 앞입니다.
    let recent = detail_line(&detail, "- 최근 원격 조작: ");
    assert!(
        recent.contains("kill · 대기 · ") && recent.contains(" / kill · 거절됨 · "),
        "{recent}"
    );
    let markdown = slash(&hub.app, "ls").await.markdown().to_owned();
    let line = table_rows(&markdown).into_iter().next().expect("a row");
    assert!(line.starts_with("| 🔵 작업 중 · kill 중 |"), "{line}");
}

#[tokio::test]
async fn kill_and_resume_create_actions_in_the_name_of_the_mattermost_user() {
    let hub = test_app(Some(mattermost(None)));
    live(&hub.app, SESSION).await;
    let id8 = short_id(SESSION);

    slash(&hub.app, &format!("kill {id8}"))
        .await
        .ephemeral(&format!(
            "kill 요청을 보냈습니다: `{id8}` (mac-b). 결과는 채널 알림이나 `/ccw show {id8}`로 확인하세요."
        ));
    assert_eq!(action_count(&hub), 1);
    assert_eq!(stored(&hub, "requested_by"), ["mattermost@ops.user_1"]);
    assert_eq!(stored(&hub, "kind"), ["kill"]);
    // 그 기기를 기다리는 long-poll이 깨어 바로 가져갑니다.
    let action = take_one(&hub.app).await;
    assert_eq!(action["kind"], "kill");
    assert_eq!(action["session_id"], SESSION);
    report_rejected(&hub.app, action["action_id"].as_str().expect("an id")).await;

    // 사용자 이름은 쓸 수 있는 글자만 남기고 32글자로 자릅니다. 이름이 없으면
    // `unknown`입니다. 매번 앞의 조작을 끝낸 뒤에 같은 세션에 다시 요청합니다.
    for (user_name, expected) in [
        (Some("Ops Admin@evil\r\nx"), "mattermost@psdminevilx"),
        (
            Some("<script>alert(1)</script>"),
            "mattermost@scriptalert1script",
        ),
        (Some("한글"), "mattermost@unknown"),
        (None, "mattermost@unknown"),
    ] {
        let reply = post_form(
            &hub.app,
            form_body(
                Some(COMMAND_TOKEN),
                Some(ALLOWED),
                user_name,
                Some(&format!("kill {id8}")),
            ),
        )
        .await;
        assert!(
            reply.markdown().starts_with("kill 요청을 보냈습니다"),
            "{user_name:?}: {}",
            reply.markdown()
        );
        assert_eq!(
            stored(&hub, "requested_by").last().map(String::as_str),
            Some(expected),
            "{user_name:?}"
        );
        // 다음 반복을 위해 이 조작을 끝냅니다.
        let taken = take_one(&hub.app).await;
        report_rejected(&hub.app, taken["action_id"].as_str().expect("an id")).await;
    }

    // 죽은 세션은 resume할 수 있습니다.
    dead_session(&hub.app, OTHER).await;
    let other = short_id(OTHER);
    slash(&hub.app, &format!("resume {other}"))
        .await
        .ephemeral(&format!(
            "resume 요청을 보냈습니다: `{other}` (mac-b). 결과는 채널 알림이나 `/ccw show {other}`로 확인하세요."
        ));
    assert_eq!(
        stored(&hub, "kind").last().map(String::as_str),
        Some("resume")
    );
    assert_eq!(action_count(&hub), 6);
}

// ---- 그 밖의 거절과 속도 제한 ----

#[tokio::test]
async fn a_request_that_cannot_be_accepted_is_a_polite_200() {
    let hub = test_app(Some(mattermost(None)));
    let id8 = short_id(SESSION);
    // 하트비트가 없는 기기는 `offline`입니다.
    post_ingest(
        &hub.app,
        &[envelope(SESSION, "UserPromptSubmit", json!({}))],
    )
    .await;
    slash(&hub.app, &format!("kill {id8}"))
        .await
        .ephemeral(OFFLINE);
    assert_eq!(action_count(&hub), 0);

    // 능력에 없는 조작입니다.
    post_heartbeat(&hub.app, json!({"remote_actions": [], "tmux": false})).await;
    slash(&hub.app, &format!("kill {id8}"))
        .await
        .ephemeral("이 기기는 kill 원격 조작을 허용하지 않습니다.");
    assert_eq!(action_count(&hub), 0);

    // 상태가 맞지 않습니다. 살아 있는 세션은 resume할 수 없습니다.
    post_heartbeat(&hub.app, everything()).await;
    slash(&hub.app, &format!("resume {id8}"))
        .await
        .ephemeral("지금 상태(working)에서는 resume할 수 없습니다.");
    assert_eq!(action_count(&hub), 0);

    // 없는 id, 모양이 맞지 않는 인자입니다.
    slash(&hub.app, "kill deadbeef").await.ephemeral(NO_SESSION);
    slash(&hub.app, "resume deadbeef")
        .await
        .ephemeral(NO_SESSION);
    for text in [
        "kill",
        "resume",
        "kill 0b1d96c",
        "kill 0b1d96c12",
        "kill 0b1d96c1 extra",
    ] {
        slash(&hub.app, text).await.ephemeral(USAGE);
    }
    assert_eq!(action_count(&hub), 0);
    assert_eq!(slash(&hub.app, "ls").await.markdown().lines().count(), 4);
}

#[tokio::test]
async fn the_eleventh_request_in_a_minute_is_rate_limited() {
    let hub = test_app(Some(mattermost(None)));
    live(&hub.app, SESSION).await;
    // 같은 세션에 연달아 요청합니다. 첫 요청만 받아들여지고 나머지는 `busy`지만,
    // 속도 제한은 검사에 도달한 요청을 모두 셉니다.
    let id8 = short_id(SESSION);
    assert!(
        slash(&hub.app, &format!("kill {id8}"))
            .await
            .markdown()
            .starts_with("kill 요청을 보냈습니다")
    );
    for _ in 0..9 {
        slash(&hub.app, &format!("kill {id8}"))
            .await
            .ephemeral(BUSY);
    }
    // 열한 번째는 묻지도 않고 속도 제한 글입니다.
    slash(&hub.app, &format!("kill {id8}"))
        .await
        .ephemeral(RATE_LIMITED);
    assert_eq!(action_count(&hub), 1);
    // 읽기는 속도 제한 밖입니다.
    assert!(
        slash(&hub.app, "ls")
            .await
            .markdown()
            .contains(&format!("`{id8}`"))
    );
    assert!(detail_of(&hub, "show 0b1d").await.starts_with("- 상태: "));
    // 창은 허브 전체를 묶습니다. 웹 화면의 요청도 같은 창입니다(429).
    let (status, _) = send_json(
        &hub.app,
        Method::POST,
        &format!("/api/v1/sessions/{SESSION}/actions"),
        &[UI_HEADER],
        Some(&json!({"kind": "kill", "confirm": id8})),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
}

// ---- 그 밖의 명령과 요청 모양 ----

#[tokio::test]
async fn help_and_unknown_commands_answer_with_the_usage() {
    let hub = test_app(Some(mattermost(None)));
    slash(&hub.app, "help").await.ephemeral(USAGE);
    // 빈 값도 사용법입니다. `text`가 없어도 같습니다.
    slash(&hub.app, "").await.ephemeral(USAGE);
    post_form(
        &hub.app,
        form_body(Some(COMMAND_TOKEN), Some(ALLOWED), Some("ops.user_1"), None),
    )
    .await
    .ephemeral(USAGE);
    // 적은 낱말은 이스케이프해서 되돌려 쓰고 사용법을 따릅니다.
    slash(&hub.app, "lst")
        .await
        .ephemeral(&format!("모르는 명령입니다: lst\n\n{USAGE}"));
    let mention = slash(&hub.app, "@channel").await.markdown().to_owned();
    assert!(
        mention.starts_with("모르는 명령입니다: \\@channel\n"),
        "{mention}"
    );
    assert!(!mention.contains(": @channel"), "{mention}");
}

#[tokio::test]
async fn a_request_that_is_not_a_form_is_400_and_the_body_is_capped() {
    let hub = test_app(Some(mattermost(None)));
    // 같은 필드가 두 번 있습니다. 오류 글에 본문(토큰)을 되풀이하지 않습니다.
    let reply = post_form(
        &hub.app,
        format!("token={COMMAND_TOKEN}&token={COMMAND_TOKEN}&user_id=x").into_bytes(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text);
    assert_eq!(
        reply.error(),
        "the request body is not an application/x-www-form-urlencoded form"
    );
    assert!(!reply.text.contains(COMMAND_TOKEN));
    // 본문은 8 KiB까지입니다. 넘으면 거절하고 본문을 되풀이하지 않습니다.
    let big = form_body(
        Some(COMMAND_TOKEN),
        Some(ALLOWED),
        Some("ops.user_1"),
        Some(&"x".repeat(9 * 1024)),
    );
    let reply = post_form(&hub.app, big).await;
    assert_eq!(
        reply.status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "{}",
        reply.text
    );
    assert!(!reply.text.contains(COMMAND_TOKEN));
}

#[tokio::test]
async fn the_content_type_header_is_not_required() {
    let hub = test_app(Some(mattermost(None)));
    // 콘텐츠 유형 머리글은 보지 않습니다. Mattermost가 보내는 모양이면 충분합니다.
    let request = Request::builder()
        .method(Method::POST)
        .uri(COMMAND_PATH)
        .body(Body::from(form_body(
            Some(COMMAND_TOKEN),
            Some(ALLOWED),
            Some("ops.user_1"),
            Some("ls"),
        )))
        .expect("a valid request");
    let response = hub.app.clone().oneshot(request).await.expect("a response");
    assert_eq!(response.status(), StatusCode::OK);
}

// ---- §6-8 설정 ----

#[test]
fn the_table_needs_both_keys_a_non_empty_list_and_nothing_else() {
    let base = "db = 'x'\n";
    for (src, needle) in [
        (
            "[mattermost]\ncommand_token_file = '/t'\n",
            "allowed_user_ids",
        ),
        (
            "[mattermost]\nallowed_user_ids = ['u1']\n",
            "command_token_file",
        ),
        (
            "[mattermost]\ncommand_token_file = '/t'\nallowed_user_ids = []\n",
            "at least one",
        ),
        (
            "[mattermost]\ncommand_token_file = ''\nallowed_user_ids = ['u1']\n",
            "must not be empty",
        ),
        (
            "[mattermost]\ncommand_token_file = '/t'\nallowed_user_ids = ['u1']\nextra = 1\n",
            "extra",
        ),
        (
            "[mattermost]\ncommand_token_file = '/t'\nallowed_user_ids = ['u1', '']\n",
            "entry 1",
        ),
    ] {
        let err = HubConfig::from_toml(&format!("{base}{src}")).expect_err("must be rejected");
        assert!(err.to_string().contains(needle), "{src:?} -> {err}");
    }
    let config = HubConfig::from_toml(&format!(
        "{base}[mattermost]\ncommand_token_file = '/t'\nallowed_user_ids = ['u1']\n"
    ))
    .expect("valid");
    let table = config.mattermost.as_ref().expect("the table is present");
    assert_eq!(table.command_token_file, PathBuf::from("/t"));
    assert_eq!(table.allowed_user_ids, ["u1"]);
    // `Debug` 출력에는 경로만 보입니다. 토큰은 아직 읽지 않았으므로 들어 있지
    // 않습니다.
    let shown = format!("{config:?}");
    assert!(shown.contains("/t"), "{shown}");
    assert!(!shown.contains(COMMAND_TOKEN), "{shown}");
    // 표가 없으면 꺼져 있습니다.
    assert!(
        HubConfig::from_toml(base)
            .expect("valid")
            .mattermost
            .is_none()
    );
}

#[tokio::test]
async fn a_loose_token_file_stops_the_hub_from_starting_and_the_start_log_has_no_token() {
    let logs = capture_logs();
    assert!(
        LOGS_ARE_OURS.load(Ordering::SeqCst),
        "our capture must be the global subscriber, or this test proves nothing"
    );
    let dir = tempfile::tempdir().expect("temp dir");
    let token_file = dir.path().join("mattermost-command-token");
    let db = dir.path().join("hub.db");
    let with_token = |token_file: &Path| HubConfig {
        mattermost: Some(mattermost_config(token_file)),
        ..hub_config(&dir)
    };

    // `fs::write`는 0644로 만듭니다. 느슨한 권한으로는 시작하지 않습니다. 오류에는
    // 경로와 권한만 들어가고 토큰은 들어가지 않습니다.
    std::fs::write(&token_file, COMMAND_TOKEN).expect("token");
    let err = serve(
        loopback().await,
        with_token(&token_file),
        HubOptions::default(),
    )
    .await
    .err()
    .expect("0644 must stop the hub");
    let text = err.to_string();
    assert!(
        text.contains("mattermost-command-token has mode 0644"),
        "{text}"
    );
    assert!(!text.contains(COMMAND_TOKEN), "{text}");
    assert!(!format!("{err:?}").contains(COMMAND_TOKEN), "{err:?}");
    assert!(
        !db.exists(),
        "the database is opened only after the token is read"
    );

    // 비어 있는 파일도 시작하지 못하게 합니다.
    write_secret(&token_file, "   \n", 0o600);
    let err = serve(
        loopback().await,
        with_token(&token_file),
        HubOptions::default(),
    )
    .await
    .err()
    .expect("an empty file must stop the hub");
    assert!(err.to_string().contains("is empty"), "{err}");
    assert!(!db.exists());

    // 0600이면 시작합니다. 시작 로그에는 경로와 사용자 수만 남습니다.
    let before = logs.lock().unwrap_or_else(PoisonError::into_inner).len();
    write_secret(&token_file, &format!("{COMMAND_TOKEN}\n"), 0o600);
    let handle = serve(
        loopback().await,
        with_token(&token_file),
        HubOptions::default(),
    )
    .await
    .expect("the hub starts");
    let base = format!("http://{}", handle.local_addr);
    let client = reqwest::Client::new();
    let ok = client
        .post(format!("{base}{COMMAND_PATH}"))
        .form(&[
            ("token", COMMAND_TOKEN),
            ("user_id", ALLOWED),
            ("user_name", "ops.user_1"),
            ("text", "ls"),
        ])
        .send()
        .await
        .expect("sent");
    assert_eq!(ok.status(), reqwest::StatusCode::OK);
    let body: Value = ok.json().await.expect("json");
    assert_eq!(body["response_type"], "ephemeral");
    assert_eq!(body["text"], "진행 중인 세션이 없습니다.");
    let denied = client
        .post(format!("{base}{COMMAND_PATH}"))
        .form(&[
            ("token", "not-the-token"),
            ("user_id", ALLOWED),
            ("text", "ls"),
        ])
        .send()
        .await
        .expect("sent");
    assert_eq!(denied.status(), reqwest::StatusCode::UNAUTHORIZED);
    let shown = denied.text().await.expect("a body");
    assert!(!shown.contains(COMMAND_TOKEN), "{shown}");
    handle.stop().await.expect("stopped");

    let fresh = logs_since(&logs, before);
    assert!(
        fresh.contains("serving the Mattermost slash command"),
        "the capture must see the hub's own start log; got: {fresh}"
    );
    assert!(
        fresh.contains("mattermost-command-token"),
        "the path is logged: {fresh}"
    );
    assert!(
        !fresh.contains(COMMAND_TOKEN),
        "the token leaked into the logs:\n{fresh}"
    );
    assert!(
        !logs_since(&logs, 0).contains(COMMAND_TOKEN),
        "the token leaked into the logs"
    );
}

#[tokio::test]
async fn a_real_hub_passes_a_mattermost_kill_to_the_agent() {
    let dir = tempfile::tempdir().expect("temp dir");
    let token_file = dir.path().join("mattermost-command-token");
    write_secret(&token_file, COMMAND_TOKEN, 0o600);
    let config = HubConfig {
        hosts: registered_hosts(),
        mattermost: Some(mattermost_config(&token_file)),
        ..hub_config(&dir)
    };
    let hub = serve(loopback().await, config, HubOptions::default())
        .await
        .expect("the hub starts");
    let base = format!("http://{}", hub.local_addr);
    let client = reqwest::Client::new();
    let id8 = short_id(SESSION);

    // 기기가 하트비트를 보내고 살아 있는 세션 하나를 알려 줍니다.
    let sent = client
        .post(format!("{base}/api/v1/heartbeat"))
        .header(MAC_B_AUTH.0, MAC_B_AUTH.1)
        .json(&heartbeat_body(everything()))
        .send()
        .await
        .expect("sent");
    assert_eq!(sent.status(), reqwest::StatusCode::OK);
    let ingest = json!({
        "host": MAC_B,
        "events": [
            envelope(SESSION, "SessionStart", json!({"source": "startup"})),
            envelope(SESSION, "UserPromptSubmit", json!({})),
        ],
    });
    let sent = client
        .post(format!("{base}/api/v1/ingest"))
        .header(MAC_B_AUTH.0, MAC_B_AUTH.1)
        .json(&ingest)
        .send()
        .await
        .expect("sent");
    let status = sent.status();
    let text = sent.text().await.expect("a body");
    assert_eq!(status, reqwest::StatusCode::OK, "{text}");

    // Mattermost가 보내는 모양 그대로입니다.
    let reply = client
        .post(format!("{base}{COMMAND_PATH}"))
        .form(&[
            ("token", COMMAND_TOKEN),
            ("team_id", "ops-team"),
            ("user_id", ALLOWED),
            ("user_name", "ops.user_1"),
            ("command", "/ccw"),
            ("text", &format!("kill {id8}")),
            ("response_url", "http://mattermost.test/hooks/xyz"),
        ])
        .send()
        .await
        .expect("sent");
    assert_eq!(reply.status(), reqwest::StatusCode::OK);
    let body: Value = reply.json().await.expect("json");
    assert_eq!(body["response_type"], "ephemeral");
    assert_eq!(
        body["text"],
        format!(
            "kill 요청을 보냈습니다: `{id8}` (mac-b). 결과는 채널 알림이나 `/ccw show {id8}`로 확인하세요."
        )
    );

    // 기기가 long-poll로 가져갑니다. 요청이 들어오면 깨어나므로 금방입니다.
    let action = client
        .get(format!("{base}/api/v1/actions/next?wait=5"))
        .header(MAC_B_AUTH.0, MAC_B_AUTH.1)
        .send()
        .await
        .expect("sent");
    assert_eq!(action.status(), reqwest::StatusCode::OK);
    let action: Value = action.json().await.expect("json");
    assert_eq!(action["kind"], "kill");
    assert_eq!(action["session_id"], SESSION);

    // 이력에는 Mattermost 사용자 이름이 남습니다.
    let detail = client
        .get(format!("{base}/api/v1/sessions/{SESSION}"))
        .send()
        .await
        .expect("sent")
        .json::<Value>()
        .await
        .expect("json");
    assert_eq!(
        detail["actions"][0]["requested_by"],
        "mattermost@ops.user_1"
    );
    hub.stop().await.expect("stopped");
}
