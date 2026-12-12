//! 알림 통합 테스트 (docs/tasks/m2.md §5).
//!
//! 가짜 sink(axum 서버, `127.0.0.1:0`)와 **실제 허브**를 띄워 알림이 네트워크로
//! 실제로 나가는지를 봅니다. 알림 행이 상태 변화와 같은 트랜잭션 안에서 한 번만
//! 들어가는지는 `src/store/m2_tests.rs`가 따로 봅니다.
//!
//! - 모든 종류의 알림이 각 sink에 정확히 한 번씩 나갑니다(글·ntfy 머리글·webhook 본문).
//! - 허브가 다시 시작해도 보낸 알림은 반복되지 않고, 못 보낸 행은 이어서 보냅니다.
//! - 한 시간 넘게 오래된 상태(밀린 spool)는 알리지 않습니다. 허브가 스스로 정한 죽음은
//!   알립니다.
//! - 승인 대기 알림은 임계값을 넘은 뒤에만, 그동안 상태가 그대로였을 때만 나갑니다.
//! - 속도 제한을 넘으면 생략하고, 창이 비면 요약 한 건을 보냅니다.
//! - 500을 돌려주는 sink는 다시 보내다가 끝내 `failed`입니다. 실패한 sink만 다시 보냅니다.
//! - webhook 주소와 토큰은 로그와 알림 기록 API 어디에도 나오지 않습니다.
//! - sink가 느려도 이벤트·하트비트 처리는 네트워크를 기다리지 않습니다.
//! - 임시 실행(`entrypoint == "sdk-cli"`)의 죽음·오류·승인 대기는 `[notify] headless`를
//!   켜야만 어느 sink로도 나갑니다(M9 2단계).
//!
//! 비밀 파일의 권한을 검사하는 일은 POSIX 권한이 있는 플랫폼에서만 의미가 있어
//! 이 파일 전체가 유닉스 전용입니다.

#![cfg(unix)]

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::Once;
use std::sync::OnceLock;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU16;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::http::Uri;
use base64::Engine as _;
use ccwatch_core::envelope::ENVELOPE_VERSION;
use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::PROVIDER;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::envelope::format_proc_start_seconds;
use ccwatch_core::wire::HEARTBEAT_VERSION;
use ccwatch_hub::HubConfig;
use ccwatch_hub::HubHandle;
use ccwatch_hub::HubOptions;
use ccwatch_hub::SendOptions;
use ccwatch_hub::serve;
use ccwatch_hub::sha256_hex;
use serde_json::Value;
use serde_json::json;
use tokio::task::JoinHandle;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

/// 시험용 허브에 등록된 기기 토큰입니다.
const TOKEN: &str = "notify-integration-token";
const HOST: &str = "mac-b";
const PID: u32 = 22_380;
/// 프로세스 시작 시각입니다: 2024-12-01T16:24:02Z.
const T0: i64 = 1_733_070_242;
/// ntfy 토큰 파일에 든 비밀입니다. 로그·API·오류 어디에도 새면 안 됩니다.
const NTFY_TOKEN: &str = "tk_SECRET-BEARER-TOKEN";
/// webhook 주소의 비밀 경로입니다. 로그·API·오류 어디에도 새면 안 됩니다.
const WEBHOOK_SECRET: &str = "SECRET-PATH-TOKEN";
/// 무엇을 기다리는 상한입니다. 시험이 여럿이 함께 돌므로 넉넉히 둡니다.
const PATIENCE: Duration = Duration::from_secs(20);
/// 기기 상태를 살피지 않아도 되는 시험의 `offline_after`입니다.
const OFFLINE_AFTER_LONG: Duration = Duration::from_secs(3_600);
/// 허브의 응답이 이보다 빨라야 "네트워크를 기다리지 않는다"고 볼 수 있는 시간입니다.
const FAST_ENOUGH: Duration = Duration::from_millis(1_500);

// ---- 로그 잡기 ----

/// 잡은 로그입니다. 모든 수준(DEBUG·TRACE 포함)을 담습니다.
static LOGS: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
static INSTALL_LOGS: Once = Once::new();
static LOGS_ARE_OURS: AtomicBool = AtomicBool::new(false);

/// 전역 구독자를 한 번만 설치하고 잡은 로그의 버퍼를 돌려줍니다.
///
/// 운영(`ccwatch hub`)은 `tracing_subscriber::fmt`으로 stderr에 씁니다. 여기서는 같은
/// 계층을 버퍼에 연결해 "운영이 로그에 적었을 글"을 그대로 잡습니다. 필터를 두지
/// 않아 `RUST_LOG=trace`로 돌릴 때보다 많이 잡습니다.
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

// ---- 가짜 sink ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SinkKind {
    Ntfy,
    Webhook,
}

impl SinkKind {
    const ALL: [SinkKind; 2] = [SinkKind::Ntfy, SinkKind::Webhook];

    fn name(self) -> &'static str {
        match self {
            Self::Ntfy => "ntfy",
            Self::Webhook => "webhook",
        }
    }

    /// 가짜 sink의 경로로 종류를 가립니다. webhook 경로에는 비밀이 듭니다.
    fn from_path(path: &str) -> Option<Self> {
        if path == "/ntfy" {
            Some(Self::Ntfy)
        } else if path.starts_with("/hooks/") {
            Some(Self::Webhook)
        } else {
            None
        }
    }
}

/// 가짜 sink가 받은 요청 하나입니다.
#[derive(Debug, Clone)]
struct Received {
    kind: SinkKind,
    /// 도착한 시각입니다.
    at: Instant,
    /// 소문자 머리글 이름 → 값입니다.
    headers: HashMap<String, String>,
    body: String,
}

impl Received {
    /// 머리글 값입니다.
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }

    /// 알림 글입니다. ntfy는 본문 그대로이고 webhook은 JSON 본문의 `text`입니다.
    fn text(&self) -> String {
        if self.kind == SinkKind::Ntfy {
            return self.body.clone();
        }
        serde_json::from_str::<Value>(&self.body)
            .expect("the webhook body is JSON")
            .get("text")
            .and_then(Value::as_str)
            .expect("the webhook body has `text`")
            .to_owned()
    }

    /// 글의 첫 줄(제목)입니다.
    fn title(&self) -> String {
        self.text().lines().next().unwrap_or_default().to_owned()
    }
}

struct SinkState {
    received: Mutex<Vec<Received>>,
    /// 종류별로 돌려주는 상태 코드입니다.
    status: [AtomicU16; 2],
    /// 응답을 미루는 시간(밀리초)입니다. 느린 sink를 만듭니다.
    delay_ms: AtomicU64,
}

/// 가짝 sink의 끝점입니다. 요청을 기록한 뒤 정해진 상태 코드로 답합니다.
async fn receive(
    State(state): State<Arc<SinkState>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    let Some(kind) = SinkKind::from_path(uri.path()) else {
        return StatusCode::NOT_FOUND;
    };
    let recorded = Received {
        kind,
        at: Instant::now(),
        headers: headers
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_owned(),
                    String::from_utf8_lossy(value.as_bytes()).into_owned(),
                )
            })
            .collect(),
        body: String::from_utf8_lossy(&body).into_owned(),
    };
    state
        .received
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(recorded);
    let delay = state.delay_ms.load(Ordering::SeqCst);
    if delay > 0 {
        tokio::time::sleep(Duration::from_millis(delay)).await;
    }
    let status = state.status[kind as usize].load(Ordering::SeqCst);
    StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

/// `127.0.0.1:0`의 가짜 sink입니다. ntfy는 `/ntfy`, webhook은 `/hooks/<비밀>`을
/// 받습니다. 버리면 서버를 멈춥니다.
struct FakeSink {
    state: Arc<SinkState>,
    /// `http://127.0.0.1:<port>`입니다.
    url: String,
    task: Option<JoinHandle<()>>,
}

impl FakeSink {
    async fn spawn() -> Self {
        let state = Arc::new(SinkState {
            received: Mutex::new(Vec::new()),
            status: [AtomicU16::new(200), AtomicU16::new(200)],
            delay_ms: AtomicU64::new(0),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the loopback address");
        let addr = listener.local_addr().expect("an addr");
        let app = Router::new()
            .fallback(receive)
            .with_state(Arc::clone(&state));
        let task = tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app).await {
                tracing::warn!(error = %err, "the fake notification sink stopped");
            }
        });
        Self {
            state,
            url: format!("http://{addr}"),
            task: Some(task),
        }
    }

    /// 앞으로 `kind`로 오는 요청에 이 상태 코드로 답합니다.
    fn set_status(&self, kind: SinkKind, status: u16) {
        self.state.status[kind as usize].store(status, Ordering::SeqCst);
    }

    /// 앞으로 오는 요청을 이 시간만큼 미루고 답합니다.
    fn set_delay(&self, delay: Duration) {
        let millis = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX);
        self.state.delay_ms.store(millis, Ordering::SeqCst);
    }

    /// `kind`로 받은 요청들입니다.
    fn of(&self, kind: SinkKind) -> Vec<Received> {
        self.state
            .received
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|request| request.kind == kind)
            .cloned()
            .collect()
    }

    /// 받은 요청 수입니다(두 sink를 합칩니다).
    fn received(&self) -> usize {
        self.state
            .received
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// `kind`로 받은 글입니다.
    fn texts(&self, kind: SinkKind) -> Vec<String> {
        self.of(kind).iter().map(Received::text).collect()
    }

    /// `kind`로 받은 글 가운데 `matches`에 걸리는 것의 수입니다.
    fn count_text(&self, kind: SinkKind, matches: impl Fn(&str) -> bool) -> usize {
        self.texts(kind).iter().filter(|text| matches(text)).count()
    }

    /// `kind`로 받은 글 가운데 `matches`에 걸리는 첫 요청입니다.
    fn find_text(&self, kind: SinkKind, matches: impl Fn(&str) -> bool) -> Received {
        self.of(kind)
            .into_iter()
            .find(|request| matches(&request.text()))
            .unwrap_or_else(|| {
                panic!(
                    "nothing matching on {}: {:?}",
                    kind.name(),
                    self.texts(kind)
                )
            })
    }

    /// `kind`로 받은 첫 줄이 `title`인 첫 요청입니다.
    fn find_title(&self, kind: SinkKind, title: &str) -> Received {
        let found = self.find_text(kind, |text| text.lines().next() == Some(title));
        assert_eq!(
            self.count_text(kind, |text| text.lines().next() == Some(title)),
            1,
            "{title:?} is delivered exactly once to {}",
            kind.name()
        );
        found
    }
}

impl Drop for FakeSink {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// ntfy의 `Title` 머리글을 풉니다. 한글 제목은 RFC 2047 encoded-word입니다.
fn decode_title(header: &str) -> String {
    let Some(body) = header
        .strip_prefix("=?UTF-8?B?")
        .and_then(|rest| rest.strip_suffix("?="))
    else {
        return header.to_owned();
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(body)
        .expect("base64 in the Title header");
    String::from_utf8(bytes).expect("UTF-8 in the Title header")
}

/// ntfy로 온 요청 하나의 머리글과 본문이 명세대로인지 봅니다.
fn check_ntfy(request: &Received, priority: &str, tags: &str, click: Option<&str>) {
    assert_eq!(request.kind, SinkKind::Ntfy);
    let text = request.text();
    let title = text.lines().next().unwrap_or_default();
    assert_eq!(
        decode_title(request.header("title").expect("a Title header")),
        title,
        "Title is the first line"
    );
    assert_eq!(request.header("priority"), Some(priority));
    assert_eq!(request.header("tags"), Some(tags));
    assert_eq!(request.header("click"), click, "Click is the detail link");
    assert_eq!(
        request.header("authorization"),
        Some("Bearer tk_SECRET-BEARER-TOKEN")
    );
    assert_eq!(
        request.header("content-type"),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(request.body, text, "the body is the text as it is");
}

/// `⚠ 승인 대기 N초 — mac-b` 제목인지 알려 줍니다.
fn is_approval(text: &str) -> bool {
    let Some(title) = text.lines().next() else {
        return false;
    };
    title.starts_with("⚠ 승인 대기 ") && title.ends_with(" — mac-b")
}

/// `⚠ 승인 대기 6분 — mac-b`에서 기다린 시간(초)을 읽습니다.
fn waited_secs(title: &str) -> i64 {
    let middle = title
        .strip_prefix("⚠ 승인 대기 ")
        .and_then(|rest| rest.strip_suffix(" — mac-b"))
        .unwrap_or_else(|| panic!("unexpected title {title:?}"));
    let digits: String = middle.chars().take_while(char::is_ascii_digit).collect();
    let count: i64 = digits.parse().expect("a number");
    match &middle[digits.len()..] {
        "초" => count,
        "분" => count * 60,
        other => panic!("unexpected unit {other:?} in {title:?}"),
    }
}

// ---- 허브와 보내는 도구 ----

/// 비밀 파일을 권한 `0600`으로 만듭니다. 느슨하면 허브가 시작하지 않습니다.
fn write_secret(path: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt as _;

    std::fs::write(path, text).expect("write the secret");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).expect("chmod 600");
}

/// 봉투가 프로세스 `(PID, T0)`에서 왔다고 표시합니다. 그 프로세스가 하트비트에 두 번
/// 연속 없으면 세션은 `dead`가 됩니다.
fn with_process(mut envelope: Envelope) -> Envelope {
    envelope.claude_pid = Some(PID);
    envelope.proc_start = Timestamp::from_unix_secs(T0);
    envelope
}

/// 시험 하나가 쓰는 임시 공간입니다: 데이터베이스, 비밀 파일, 가짜 sink.
struct Harness {
    /// 임시 디렉터리입니다. 시험이 끝날 때까지 남습니다.
    _dir: tempfile::TempDir,
    sink: FakeSink,
    config: HubConfig,
    /// 다음 봉투의 `seq`입니다.
    seq: AtomicU64,
}

impl Harness {
    /// webhook 주소를 가짜 sink의 비밀 경로로 둡니다. `notify_table`은 `[notify]` 표의
    /// 내용입니다(줄로 끝나야 합니다).
    async fn new(notify_table: &str) -> Self {
        let sink = FakeSink::spawn().await;
        let webhook_url = format!("{}/hooks/{WEBHOOK_SECRET}", sink.url);
        Self::with_sink(sink, notify_table, &webhook_url).await
    }

    async fn with_sink(sink: FakeSink, notify_table: &str, webhook_url: &str) -> Self {
        capture_logs();
        let dir = tempfile::tempdir().expect("temp dir");
        let token_file = dir.path().join("ntfy-token");
        let url_file = dir.path().join("webhook-url");
        write_secret(&token_file, &format!("{NTFY_TOKEN}\n"));
        write_secret(&url_file, webhook_url);
        let db = dir.path().join("hub.db");
        let config = HubConfig::from_toml(&format!(
            "db = '{}'\n\
             [[hosts]]\nname = '{HOST}'\ntoken_sha256 = '{}'\n\
             [notify]\n{notify_table}\
             [[notify.sinks]]\nkind = 'ntfy'\nurl = '{}/ntfy'\ntoken_file = '{}'\n\
             [[notify.sinks]]\nkind = 'webhook'\nurl_file = '{}'\n",
            db.display(),
            sha256_hex(TOKEN),
            sink.url,
            token_file.display(),
            url_file.display(),
        ))
        .expect("a valid hub.toml");
        Self {
            _dir: dir,
            sink,
            config,
            seq: AtomicU64::new(0),
        }
    }

    /// 허브를 `127.0.0.1:0`에 띄웁니다. 같은 `Harness`에서 여러 번 부르면 같은
    /// 데이터베이스로 다시 시작하는 것입니다.
    async fn start(&self, options: HubOptions) -> Hub {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the loopback address");
        let handle = serve(listener, self.config.clone(), options)
            .await
            .expect("the hub starts");
        let base = format!("http://{}", handle.local_addr);
        Hub {
            handle,
            base,
            client: reqwest::Client::new(),
        }
    }

    /// 지금 시각의 봉투입니다. 프로세스를 모르는 봉투라 빈 하트비트로 죽지 않습니다.
    /// 죽여야 하는 세션은 [`with_process`]로 프로세스를 적습니다.
    fn envelope(&self, session: &str, event: &str, data: Value) -> Envelope {
        self.envelope_at(session, event, data, Timestamp::now())
    }

    /// 시각 `ts`의 봉투입니다. 프로세스를 모릅니다.
    fn envelope_at(&self, session: &str, event: &str, data: Value, ts: Timestamp) -> Envelope {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        Envelope {
            v: ENVELOPE_VERSION,
            provider: PROVIDER.to_owned(),
            host: HOST.to_owned(),
            seq,
            ts,
            claude_pid: None,
            proc_start: None,
            parent_claude_pid: None,
            parent_proc_start: None,
            entrypoint: None,
            event: event.to_owned(),
            session_id: session.to_owned(),
            cwd: "/Users/alice/working/apps/project-a".to_owned(),
            data: data.as_object().cloned().unwrap_or_default(),
        }
    }

    /// 세션이 오류로 끝난 봉투입니다.
    fn errored(&self, session: &str) -> Envelope {
        self.envelope(session, "StopFailure", json!({"error": "api_error"}))
    }
}

/// 떠 있는 허브입니다. 버리면 멈춥니다.
struct Hub {
    handle: HubHandle,
    base: String,
    client: reqwest::Client,
}

impl Hub {
    /// `POST path`를 보내고 (상태 코드, 걸린 시간)을 돌려줍니다.
    async fn post(&self, path: &str, body: &Value) -> (u16, Duration) {
        let started = Instant::now();
        let response = self
            .client
            .post(format!("{}{path}", self.base))
            .bearer_auth(TOKEN)
            .json(body)
            .send()
            .await
            .expect("the hub answers");
        (response.status().as_u16(), started.elapsed())
    }

    /// 이벤트 묶음을 보냅니다. 허브가 답하기까지 걸린 시간을 돌려줍니다.
    async fn ingest(&self, events: &[Envelope]) -> Duration {
        let (status, took) = self
            .post("/api/v1/ingest", &json!({"host": HOST, "events": events}))
            .await;
        assert_eq!(status, 200, "the batch is stored");
        took
    }

    /// 하트비트를 보냅니다. 허브가 답하기까지 걸린 시간을 돌려줍니다.
    async fn heartbeat(&self, processes: Value) -> Duration {
        let body = json!({
            "v": HEARTBEAT_VERSION,
            "host": HOST,
            "ts": Timestamp::now(),
            "agent_version": "0.1.0",
            "capabilities": {"remote_actions": [], "tmux": false},
            "processes": processes,
        });
        let (status, took) = self.post("/api/v1/heartbeat", &body).await;
        assert_eq!(status, 200, "the heartbeat is accepted");
        took
    }

    /// 기기의 상태입니다(`online` 또는 `offline`).
    async fn host_status(&self) -> String {
        let hosts: Value = self
            .client
            .get(format!("{}/api/v1/hosts", self.base))
            .send()
            .await
            .expect("the hosts")
            .json()
            .await
            .expect("json");
        hosts["hosts"][0]["status"]
            .as_str()
            .unwrap_or("?")
            .to_owned()
    }

    /// 알림 기록입니다.
    async fn notifications(&self) -> Vec<Value> {
        let history: Value = self
            .client
            .get(format!("{}/api/v1/notifications?limit=200", self.base))
            .send()
            .await
            .expect("the history")
            .json()
            .await
            .expect("json");
        history["notifications"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    /// 종류와 세션으로 알림 행을 찾습니다.
    async fn alert(&self, kind: &str, session: &str) -> Value {
        self.notifications()
            .await
            .into_iter()
            .find(|row| row["kind"] == kind && row["session_id"] == session)
            .unwrap_or_else(|| panic!("no {kind} alert for {session}"))
    }

    /// 우아하게 멈춥니다.
    async fn stop(self) {
        self.handle.stop().await.expect("a graceful stop");
    }
}

/// 시험용 시간들입니다. `offline_after`만 시험마다 다릅니다.
fn options(offline_after: Duration) -> HubOptions {
    HubOptions {
        offline_after,
        sweep_interval: Duration::from_millis(50),
        // 보관 작업이 시험 도중에 돌지 않게 충분히 길게 둡니다.
        retention_interval: Duration::from_secs(3_600),
        approval_interval: Duration::from_millis(100),
        notify: SendOptions::default(),
        ..HubOptions::default()
    }
}

/// `condition`이 참이 될 때까지 기다립니다. 상한을 넘기면 실패합니다.
async fn wait_for<F, Fut>(what: &str, mut condition: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let done = tokio::time::timeout(PATIENCE, async {
        while !condition().await {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;
    assert!(done.is_ok(), "timed out waiting for {what}");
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

/// 아무도 듣지 않는 루프백 포트입니다. 연결이 거절됩니다.
fn closed_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.local_addr().expect("an addr").port()
}

/// 두 sink가 똑같은 수의 요청을 받았는지입니다.
fn sink_counts(sink: &FakeSink) -> [usize; 2] {
    [
        sink.of(SinkKind::Ntfy).len(),
        sink.of(SinkKind::Webhook).len(),
    ]
}

// ---- 시험 ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_alert_kind_is_delivered_once_to_every_sink() {
    let harness =
        Harness::new("ui_base_url = 'http://hub.test'\napproval_after = '1s'\nrecovery = true\n")
            .await;
    let hub = harness.start(options(Duration::from_millis(600))).await;

    hub.heartbeat(json!([])).await;
    hub.ingest(&[
        harness.envelope("s-err", "StopFailure", json!({"error": "model_not_found"})),
        harness.envelope(
            "s-approval",
            "PermissionRequest",
            json!({"tool_name": "Bash"}),
        ),
        // `s-dead`만 프로세스를 압니다. 그 프로세스가 하트비트에서 두 번 연속 없습니다.
        with_process(harness.envelope("s-dead", "SessionStart", json!({"source": "startup"}))),
        with_process(harness.envelope(
            "s-dead",
            "UserPromptSubmit",
            json!({"prompt_excerpt": "이 글은 알림에 나오면 안 됩니다"}),
        )),
    ])
    .await;
    hub.heartbeat(json!([])).await;
    hub.heartbeat(json!([])).await;

    // 승인 대기 알림은 1초 뒤에야 나가고, 그동안 기기가 살아 있어야 하므로 하트비트를
    // 계속 보냅니다. 세 종류가 두 sink에 각각 한 번씩 도착합니다.
    let delivered = |sink: &FakeSink| {
        SinkKind::ALL.iter().all(|&kind| {
            sink.count_text(kind, |t| t.starts_with("✖ 오류 — ")) == 1
                && sink.count_text(kind, |t| t.starts_with("☠ 죽음 — ")) == 1
                && sink.count_text(kind, is_approval) == 1
        })
    };
    let started = Instant::now();
    while !delivered(&harness.sink) {
        assert!(
            started.elapsed() < PATIENCE,
            "the session alerts did not arrive: {:?}",
            harness.sink.texts(SinkKind::Ntfy)
        );
        hub.heartbeat(json!([])).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    // 글: 첫 줄이 제목, 그 아래 이름(없으면 프로젝트), 알고 있다면 도구, 상세 링크.
    // 프롬프트 앞부분은 없습니다. 두 sink가 같은 글을 받습니다.
    let link = |session: &str| format!("http://hub.test/#/s/{session}");
    for kind in SinkKind::ALL {
        let texts = harness.sink.texts(kind);
        for text in [
            format!(
                "✖ 오류 — mac-b\n~/working/apps/project-a\n{}",
                link("s-err")
            ),
            format!(
                "☠ 죽음 — mac-b\n~/working/apps/project-a\n{}",
                link("s-dead")
            ),
        ] {
            assert!(
                texts.contains(&text),
                "{} is missing {text:?}: {texts:?}",
                kind.name()
            );
        }
        let approval = texts
            .iter()
            .find(|text| is_approval(text))
            .unwrap_or_else(|| panic!("{} got no approval alert: {texts:?}", kind.name()));
        assert!(
            approval.ends_with(&format!(
                "\n~/working/apps/project-a\nBash\n{}",
                link("s-approval")
            )),
            "{approval:?}"
        );
        assert!(
            texts
                .iter()
                .all(|text| !text.contains("이 글은 알림에 나오면 안 됩니다")),
            "no prompt excerpt: {texts:?}"
        );
    }
    assert_eq!(
        harness.sink.texts(SinkKind::Ntfy),
        harness.sink.texts(SinkKind::Webhook),
        "every sink gets the same alerts"
    );

    // ntfy 머리글: Title(첫 줄)·Priority·Tags·Click·Bearer.
    check_ntfy(
        &harness
            .sink
            .find_text(SinkKind::Ntfy, |t| t.starts_with("✖ 오류 — ")),
        "high",
        "x",
        Some(&link("s-err")),
    );
    check_ntfy(
        &harness
            .sink
            .find_text(SinkKind::Ntfy, |t| t.starts_with("☠ 죽음 — ")),
        "high",
        "skull",
        Some(&link("s-dead")),
    );
    let approval = harness.sink.find_text(SinkKind::Ntfy, is_approval);
    check_ntfy(&approval, "high", "warning", Some(&link("s-approval")));
    // 제목의 시간은 임계값(1초)을 넘습니다.
    assert!(
        waited_secs(&approval.title()) >= 1,
        "{:?}",
        approval.title()
    );
    // webhook 본문은 `{"text": "…", "username": "…"}`뿐입니다. 이 설정에는 `username`이
    // 없어서 기본값으로 나갑니다.
    for request in harness.sink.of(SinkKind::Webhook) {
        let body: Value = serde_json::from_str(&request.body).expect("JSON");
        assert_eq!(body.as_object().map(serde_json::Map::len), Some(2));
        assert_eq!(body["text"], request.text());
        assert_eq!(body["username"], "ccwatch");
        assert_eq!(request.header("content-type"), Some("application/json"));
    }

    // 하트비트가 끊기면 기기 끊김. 다시 연결되면(끊김을 알린 뒤에만) 기기 다시 연결됨.
    wait_for("the host to go offline", || async {
        hub.host_status().await == "offline"
    })
    .await;
    wait_for("the offline alert on both sinks", || async {
        SinkKind::ALL
            .iter()
            .all(|&kind| harness.sink.count_text(kind, |t| t == "기기 끊김 — mac-b") == 1)
    })
    .await;
    hub.heartbeat(json!([])).await;
    wait_for("the recovery alert on both sinks", || async {
        SinkKind::ALL.iter().all(|&kind| {
            harness
                .sink
                .count_text(kind, |t| t == "기기 다시 연결됨 — mac-b")
                == 1
        })
    })
    .await;
    for (title, priority, tags) in [
        ("기기 끊김 — mac-b", "default", "electric_plug"),
        ("기기 다시 연결됨 — mac-b", "low", "white_check_mark"),
    ] {
        check_ntfy(
            &harness.sink.find_title(SinkKind::Ntfy, title),
            priority,
            tags,
            None,
        );
    }

    // 승인 대기를 계속 보고, 기기를 살아 있게 둡니다. 그래도 각 알림은 한 번씩뿐입니다.
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(2_500) {
        hub.heartbeat(json!([])).await;
        assert_eq!(sink_counts(&harness.sink), [5, 5], "no alert is repeated");
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    let rows = hub.notifications().await;
    assert_eq!(rows.len(), 5, "{rows:?}");
    for kind in ["approval", "errored", "dead", "offline", "online"] {
        let row = rows
            .iter()
            .find(|row| row["kind"] == kind)
            .unwrap_or_else(|| panic!("no {kind} row: {rows:?}"));
        assert_eq!(row["status"], "sent", "{kind}");
        assert!(row["sent_at"].is_string(), "{kind}");
        assert_eq!(row["last_error"], Value::Null, "{kind}");
        assert_eq!(row["attempts"], 1, "{kind} went out on the first try");
    }
    hub.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_repeats_no_sent_alert_and_finishes_the_pending_ones() {
    let harness = Harness::new("ui_base_url = 'http://hub.test'\n").await;
    let mut options = options(OFFLINE_AFTER_LONG);
    // 첫 실행이 죽는 동안 행은 `pending`으로 남습니다.
    options.notify.backoff = [Duration::from_secs(5); 3];
    let first = harness.start(options).await;
    first.heartbeat(json!([])).await;

    // `s-sent`는 첫 실행에서 보냅니다.
    first.ingest(&[harness.errored("s-sent")]).await;
    wait_for("s-sent to be delivered", || async {
        SinkKind::ALL.iter().all(|&kind| {
            harness
                .sink
                .count_text(kind, |text| text.contains("/#/s/s-sent"))
                == 1
        })
    })
    .await;

    // `s-pending`은 sink가 실패해 다시 보내기를 기다리다가 첫 실행이 죽습니다.
    harness.sink.set_status(SinkKind::Ntfy, 500);
    harness.sink.set_status(SinkKind::Webhook, 500);
    first.ingest(&[harness.errored("s-pending")]).await;
    wait_for("the failed attempt to be recorded", || async {
        first.notifications().await.iter().any(|row| {
            row["session_id"] == "s-pending" && row["status"] == "pending" && row["attempts"] == 1
        })
    })
    .await;
    first.handle.abort();

    // 다시 시작하면 남은 `pending` 행을 줍습니다. 이미 보낸 행은 다시 가지 않습니다.
    harness.sink.set_status(SinkKind::Ntfy, 200);
    harness.sink.set_status(SinkKind::Webhook, 200);
    let second = harness.start(options).await;
    wait_for(
        "the pending alert to be delivered after the restart",
        || async {
            second
                .notifications()
                .await
                .iter()
                .any(|row| row["session_id"] == "s-pending" && row["status"] == "sent")
        },
    )
    .await;
    let pending = second.alert("errored", "s-pending").await;
    assert_eq!(pending["attempts"], 2, "one failed try, then one success");
    assert_eq!(
        pending["last_error"],
        Value::Null,
        "a success clears the error"
    );
    assert!(pending["sent_at"].is_string());
    let sent = second.alert("errored", "s-sent").await;
    assert_eq!(sent["status"], "sent");
    assert_eq!(sent["attempts"], 1, "it went out on the first try");
    for kind in SinkKind::ALL {
        assert_eq!(
            harness
                .sink
                .count_text(kind, |text| text.contains("/#/s/s-sent")),
            1,
            "{}: a sent alert is never sent again",
            kind.name()
        );
        assert_eq!(
            harness
                .sink
                .count_text(kind, |text| text.contains("/#/s/s-pending")),
            2,
            "{}: one failed try, then one success",
            kind.name()
        );
    }

    // 한 번 더 재시작해도(이번엔 우아하게) 새로 나가는 것은 없습니다. 죽은 세션과 오류
    // 세션은 이미 알렸고, 하트비트를 다시 보내도 상태는 바뀌지 않습니다.
    second.stop().await;
    let third = harness.start(options).await;
    third.heartbeat(json!([])).await;
    let total = harness.sink.received();
    assert_stays(
        "nothing more after another restart",
        Duration::from_millis(1_500),
        || harness.sink.received() == total,
    )
    .await;
    third.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_backlog_older_than_an_hour_is_not_alerted_but_a_death_now_is() {
    let harness = Harness::new("approval_after = '1s'\n").await;
    let hub = harness.start(options(OFFLINE_AFTER_LONG)).await;
    hub.heartbeat(json!([])).await;

    // 두 시간 전의 이벤트가 밀린 spool로 한꺼번에 들어옵니다. `old-live`만 프로세스를
    // 알아, 빈 하트비트로 죽일 수 있습니다.
    let two_hours_ago =
        Timestamp::from_unix_secs(Timestamp::now().unix_timestamp() - 7_200).expect("a time");
    hub.ingest(&[
        harness.envelope_at(
            "old-err",
            "StopFailure",
            json!({"error": "api_error"}),
            two_hours_ago,
        ),
        harness.envelope_at(
            "old-approval",
            "PermissionRequest",
            json!({"tool_name": "Bash"}),
            two_hours_ago,
        ),
        with_process(harness.envelope_at("old-live", "UserPromptSubmit", json!({}), two_hours_ago)),
    ])
    .await;
    // 승인 대기 티커가 여러 번 돌아도(100밀리초마다) 옛 상태는 알리지 않습니다.
    assert!(
        hub.notifications().await.is_empty(),
        "no row is queued for a backlog"
    );
    assert_stays(
        "silence for a backlog",
        Duration::from_millis(1_200),
        || harness.sink.received() == 0,
    )
    .await;

    // 허브가 스스로 정한 죽음은 "지금" 일어난 일이라 알립니다.
    hub.heartbeat(json!([])).await;
    hub.heartbeat(json!([])).await;
    wait_for("the death of an old session to be alerted", || async {
        SinkKind::ALL.iter().all(|&kind| {
            harness
                .sink
                .count_text(kind, |t| t.starts_with("☠ 죽음 — "))
                == 1
        })
    })
    .await;
    // 지금 생긴 오류도 알립니다.
    hub.ingest(&[harness.errored("new-err")]).await;
    wait_for("the fresh error to be alerted", || async {
        SinkKind::ALL.iter().all(|&kind| {
            harness
                .sink
                .count_text(kind, |t| t.starts_with("✖ 오류 — "))
                == 1
        })
    })
    .await;
    let rows = hub.notifications().await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(
        rows.iter()
            .all(|row| row["session_id"] != "old-err" && row["session_id"] != "old-approval"),
        "{rows:?}"
    );

    // 허브를 다시 시작해도 이미 있던 행만으로는 알리지 않습니다.
    hub.stop().await;
    let again = harness.start(options(OFFLINE_AFTER_LONG)).await;
    let total = harness.sink.received();
    assert_stays(
        "silence after a restart",
        Duration::from_millis(1_500),
        || harness.sink.received() == total,
    )
    .await;
    again.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn alerts_of_a_headless_run_are_muted_unless_notify_headless_is_on() {
    // M9 2단계: `entrypoint == "sdk-cli"`인 세션의 죽음·오류·승인 대기는 `[notify]
    // headless`가 켜져 있을 때만 나갑니다. 진입점은 하트비트로 오므로 먼저 보냅니다.
    let start =
        format_proc_start_seconds(Timestamp::from_unix_secs(T0).expect("a time")).expect("a start");
    let headless_pid = PID + 1;
    for (table, on) in [
        ("approval_after = '1s'\n", false),
        ("approval_after = '1s'\nheadless = true\n", true),
    ] {
        let harness = Harness::new(table).await;
        let hub = harness.start(options(OFFLINE_AFTER_LONG)).await;
        let process = |pid: u32, session: &str, entrypoint: &str| {
            json!({
                "pid": pid, "proc_start": start, "exe": "claude",
                "session_id": session, "entrypoint": entrypoint,
            })
        };
        let alive = json!([
            process(PID, "interactive", "cli"),
            process(headless_pid, "headless", "sdk-cli"),
        ]);
        hub.heartbeat(alive.clone()).await;

        // 두 세션이 같은 일을 겪습니다. `headless`만 프로세스가 다릅니다.
        let both = |event: &str, data: Value| {
            let mut headless = with_process(harness.envelope("headless", event, data.clone()));
            headless.claude_pid = Some(headless_pid);
            vec![
                with_process(harness.envelope("interactive", event, data)),
                headless,
            ]
        };
        hub.ingest(&both("StopFailure", json!({"error": "api_error"})))
            .await;
        hub.ingest(&both("PermissionRequest", json!({"tool_name": "Bash"})))
            .await;

        // 종류마다 대화형 세션의 알림 한 건씩만, 켜 두면 임시 실행의 것도 나갑니다.
        let per_kind = if on { 2 } else { 1 };
        let count = |kind: SinkKind, prefix: &str| {
            harness
                .sink
                .count_text(kind, |text| text.starts_with(prefix))
        };
        let delivered = |kind: SinkKind| {
            count(kind, "✖ 오류 — ") == per_kind
                && count(kind, "☠ 죽음 — ") == per_kind
                && harness.sink.count_text(kind, is_approval) == per_kind
        };
        // 승인 대기 알림은 1초 뒤에야 나가고, 그동안 프로세스가 살아 있어야 하므로
        // 하트비트를 계속 보냅니다.
        let started = Instant::now();
        while !SinkKind::ALL
            .iter()
            .all(|&kind| harness.sink.count_text(kind, is_approval) == per_kind)
        {
            assert!(
                started.elapsed() < PATIENCE,
                "the approval alerts did not arrive: {:?}",
                harness.sink.texts(SinkKind::Ntfy)
            );
            hub.heartbeat(alive.clone()).await;
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        // 두 프로세스가 모두 사라집니다.
        hub.heartbeat(json!([])).await;
        hub.heartbeat(json!([])).await;
        wait_for("the death alerts on both sinks", || async {
            SinkKind::ALL
                .iter()
                .all(|&kind| count(kind, "☠ 죽음 — ") == per_kind)
        })
        .await;
        // 가려진 알림은 늦게도 오지 않습니다. 알림 기록에도 남지 않습니다.
        assert_stays(
            "exactly the expected alerts",
            Duration::from_millis(1_500),
            || {
                SinkKind::ALL
                    .iter()
                    .all(|&kind| delivered(kind) && harness.sink.of(kind).len() == 3 * per_kind)
            },
        )
        .await;
        let rows = hub.notifications().await;
        assert_eq!(rows.len(), 3 * per_kind, "{rows:?}");
        assert!(
            rows.iter()
                .all(|row| on || row["session_id"] == "interactive"),
            "{rows:?}"
        );
        hub.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_alert_fires_only_after_the_threshold_and_only_if_the_wait_continued() {
    let harness = Harness::new("approval_after = '2s'\n").await;
    let hub = harness.start(options(OFFLINE_AFTER_LONG)).await;
    hub.heartbeat(json!([])).await;

    // `s-wait`는 계속 승인을 기다리고, `s-brief`는 0.3초 만에 풀립니다.
    hub.ingest(&[
        harness.envelope("s-wait", "PermissionRequest", json!({"tool_name": "Bash"})),
        harness.envelope("s-brief", "PermissionRequest", json!({"tool_name": "Edit"})),
    ])
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    hub.ingest(&[harness.envelope("s-brief", "PostToolUse", json!({"tool_name": "Edit"}))])
        .await;

    // 임계값(2초) 전에는 아무것도 나가지 않고 행도 생기지 않습니다.
    assert_stays(
        "silence before approval_after",
        Duration::from_millis(1_100),
        || harness.sink.received() == 0,
    )
    .await;
    assert!(
        hub.notifications().await.is_empty(),
        "no row before approval_after"
    );
    wait_for("the approval alert on both sinks", || async {
        SinkKind::ALL
            .iter()
            .all(|&kind| harness.sink.count_text(kind, is_approval) == 1)
    })
    .await;
    let approval = harness.sink.find_text(SinkKind::Ntfy, is_approval);
    assert!(
        waited_secs(&approval.title()) >= 2,
        "the title counts from the state change: {:?}",
        approval.title()
    );
    assert!(
        harness
            .sink
            .texts(SinkKind::Webhook)
            .iter()
            .all(|text| !text.contains("\nEdit\n")),
        "`s-brief` is never alerted: {:?}",
        harness.sink.texts(SinkKind::Webhook)
    );

    // 그 뒤로도 한 번뿐입니다.
    assert_stays("one approval alert", Duration::from_millis(2_000), || {
        sink_counts(&harness.sink) == [1, 1]
    })
    .await;
    let rows = hub.notifications().await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["session_id"], "s-wait");
    assert_eq!(rows[0]["status"], "sent");
    hub.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn beyond_the_rate_limit_alerts_are_suppressed_and_one_summary_follows() {
    let harness = Harness::new("ui_base_url = 'http://hub.test'\nmax_per_10m = 3\n").await;
    let mut options = options(OFFLINE_AFTER_LONG);
    // 창은 3초입니다. 그동안 새 알림이 들어와도 창은 그대로 차 있습니다.
    options.notify.rate_window = Duration::from_millis(3_000);
    let hub = harness.start(options).await;
    hub.heartbeat(json!([])).await;

    // 한 묶음으로 네 세션이 오류가 됩니다. 모든 sink를 합쳐 보내기 3건까지입니다.
    // A는 두 sink 모두에 가고, B는 ntfy에만 간 뒤 창이 차서 webhook을 기다립니다.
    // C·D는 한 번도 보내지 못했으므로 생략입니다.
    let burst: Vec<Envelope> = ["s-a", "s-b", "s-c", "s-d"]
        .iter()
        .map(|session| harness.errored(session))
        .collect();
    hub.ingest(&burst).await;
    wait_for("the window to fill", || async {
        sink_counts(&harness.sink) == [2, 1]
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        sink_counts(&harness.sink),
        [2, 1],
        "nothing more goes out while the window is full"
    );

    // 아직 창이 차 있는데 새 알림이 하나 더 옵니다. B는 일부 sink에 이미 갔으므로
    // 생략되지 않고, E는 생략됩니다.
    hub.ingest(&[harness.errored("s-e")]).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        sink_counts(&harness.sink),
        [2, 1],
        "the window is still full"
    );

    // 창이 비면 B의 나머지 sink로 보내고, 요약 한 건이 뒤따릅니다.
    wait_for("B to finish and the summary to arrive", || async {
        sink_counts(&harness.sink) == [3, 3]
            && SinkKind::ALL.iter().all(|&kind| {
                harness
                    .sink
                    .count_text(kind, |t| t == "알림 3건을 생략했습니다")
                    == 1
            })
    })
    .await;
    for kind in SinkKind::ALL {
        let texts = harness.sink.texts(kind);
        assert_eq!(texts.len(), 3, "{}: {texts:?}", kind.name());
        assert_eq!(
            texts
                .iter()
                .filter(|text| text.contains("/#/s/s-a"))
                .count(),
            1
        );
        assert_eq!(
            texts
                .iter()
                .filter(|text| text.contains("/#/s/s-b"))
                .count(),
            1,
            "{}: a partly sent alert is finished, not suppressed",
            kind.name()
        );
        for skipped in ["s-c", "s-d", "s-e"] {
            assert!(
                texts.iter().all(|text| !text.contains(skipped)),
                "{skipped} must not be delivered: {texts:?}"
            );
        }
    }
    let rows = hub.notifications().await;
    assert_eq!(rows.len(), 6, "{rows:?}");
    for (session, status) in [
        ("s-a", "sent"),
        ("s-b", "sent"),
        ("s-c", "suppressed"),
        ("s-d", "suppressed"),
        ("s-e", "suppressed"),
    ] {
        let row = hub.alert("errored", session).await;
        assert_eq!(row["status"], status, "{session}: {row:?}");
        if status == "suppressed" {
            assert_eq!(row["sent_at"], Value::Null, "{session}");
        }
    }
    let summary = rows
        .iter()
        .find(|row| row["kind"] == "summary")
        .expect("a summary row");
    assert_eq!(summary["status"], "sent");
    assert_eq!(summary["suppressed"], 3);

    // 요약은 한 번뿐입니다.
    assert_stays("one summary", Duration::from_millis(2_500), || {
        sink_counts(&harness.sink) == [3, 3]
    })
    .await;
    hub.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sink_that_keeps_failing_is_retried_with_backoff_and_then_fails() {
    let harness = Harness::new("").await;
    harness.sink.set_status(SinkKind::Ntfy, 500);
    harness.sink.set_status(SinkKind::Webhook, 500);
    let mut options = options(OFFLINE_AFTER_LONG);
    options.notify.backoff = [Duration::from_millis(400); 3];
    let hub = harness.start(options).await;
    hub.heartbeat(json!([])).await;
    hub.ingest(&[harness.envelope("s-err", "StopFailure", json!({"error": "model_not_found"}))])
        .await;

    wait_for("the alert to be given up", || async {
        hub.alert("errored", "s-err").await["status"] == "failed"
    })
    .await;
    let row = hub.alert("errored", "s-err").await;
    assert_eq!(row["attempts"], 4, "the first try and three retries");
    assert_eq!(row["sent_at"], Value::Null);
    assert_eq!(
        row["last_error"],
        "sink 1 (ntfy): HTTP 500 Internal Server Error; sink 2 (webhook): HTTP 500 Internal Server Error"
    );
    // 시도는 네 번이고, 그 사이는 대기 시간(400밀리초) 이상입니다.
    for kind in SinkKind::ALL {
        let requests = harness.sink.of(kind);
        assert_eq!(requests.len(), 4, "{}", kind.name());
        for pair in requests.windows(2) {
            assert!(
                pair[1].at.duration_since(pair[0].at) >= Duration::from_millis(350),
                "{}: a retry waits for the backoff",
                kind.name()
            );
        }
    }
    // `failed`가 된 뒤에는 더 보내지 않습니다.
    assert_stays(
        "no more tries after `failed`",
        Duration::from_millis(1_200),
        || harness.sink.received() == 8,
    )
    .await;
    hub.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_sink_that_failed_is_retried() {
    let harness = Harness::new("").await;
    harness.sink.set_status(SinkKind::Webhook, 500);
    let mut options = options(OFFLINE_AFTER_LONG);
    options.notify.backoff = [Duration::from_millis(300); 3];
    let hub = harness.start(options).await;
    hub.heartbeat(json!([])).await;
    hub.ingest(&[harness.errored("s-err")]).await;

    wait_for("the webhook to be retried", || async {
        harness.sink.of(SinkKind::Webhook).len() >= 2
    })
    .await;
    assert_eq!(
        harness.sink.of(SinkKind::Ntfy).len(),
        1,
        "the sink that accepted is not asked again"
    );
    let row = hub.alert("errored", "s-err").await;
    assert_eq!(row["status"], "pending");
    assert_eq!(
        row["attempts"],
        i64::try_from(harness.sink.of(SinkKind::Webhook).len()).expect("small"),
        "each failed pass counts once"
    );
    assert!(
        row["last_error"]
            .as_str()
            .is_some_and(|error| error == "sink 2 (webhook): HTTP 500 Internal Server Error"),
        "{row:?}"
    );

    // webhook이 받기 시작하면 webhook에만 다시 가고 끝내 `sent`입니다.
    harness.sink.set_status(SinkKind::Webhook, 200);
    wait_for("the alert to be sent", || async {
        hub.alert("errored", "s-err").await["status"] == "sent"
    })
    .await;
    let row = hub.alert("errored", "s-err").await;
    assert!(row["attempts"].as_i64().unwrap_or(0) >= 2, "{row:?}");
    assert_eq!(row["last_error"], Value::Null, "a success clears the error");
    assert!(row["sent_at"].is_string());
    let webhook_tries = harness.sink.of(SinkKind::Webhook).len();
    assert_stays(
        "nothing more once sent",
        Duration::from_millis(1_200),
        || {
            harness.sink.of(SinkKind::Ntfy).len() == 1
                && harness.sink.of(SinkKind::Webhook).len() == webhook_tries
        },
    )
    .await;
    hub.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_webhook_url_never_reaches_the_logs_or_the_history() {
    let logs = capture_logs();
    assert!(
        LOGS_ARE_OURS.load(Ordering::SeqCst),
        "our capture must be the global subscriber, or this test proves nothing"
    );
    let before = logs.lock().unwrap_or_else(PoisonError::into_inner).len();

    // webhook은 아무도 듣지 않는 포트입니다. 연결이 거절되고, 주소의 경로가 비밀입니다.
    // ntfy는 정상적인 가짜 sink입니다(토큰 파일도 비밀입니다).
    let secret = "SECRET-NOT-LISTENING";
    let webhook_url = format!("http://127.0.0.1:{}/hooks/{secret}", closed_port());
    let harness = Harness::with_sink(FakeSink::spawn().await, "", &webhook_url).await;
    let mut options = options(OFFLINE_AFTER_LONG);
    options.notify.backoff = [Duration::from_millis(150); 3];
    let hub = harness.start(options).await;
    hub.heartbeat(json!([])).await;
    hub.ingest(&[harness.errored("s-err")]).await;
    wait_for("the alert to fail", || async {
        hub.alert("errored", "s-err").await["status"] == "failed"
    })
    .await;

    // 1) 알림 기록 API: 실패의 종류만 보이고 주소는 보이지 않습니다.
    let history = hub.notifications().await;
    let text = serde_json::to_string(&history).expect("serializable");
    assert!(
        !text.contains(secret),
        "the history leaked the path: {text}"
    );
    assert!(!text.contains("://"), "the history leaked a URL: {text}");
    assert!(
        !text.contains(NTFY_TOKEN),
        "the history leaked a token: {text}"
    );
    assert_eq!(
        hub.alert("errored", "s-err").await["last_error"],
        "sink 2 (webhook): connection failed"
    );

    // 2) 로그: 이 시험이 돈 동안 남은 로그 전부입니다. 잡기가 돌아가는지 먼저
    //    확인합니다(안 그러면 아무것도 못 잡은 채 통과할 수 있습니다).
    let captured = logs.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let fresh = String::from_utf8_lossy(&captured[before..]).into_owned();
    assert!(
        fresh.contains("giving up on a notification"),
        "the capture must see the hub's own logs; got: {fresh}"
    );
    for never in [secret, "/hooks/", NTFY_TOKEN] {
        assert!(
            !fresh.contains(never),
            "{never:?} leaked into the logs. Logs:\n{fresh}"
        );
    }
    // 다른 시험이 돌며 남긴 로그도 함께 봅니다.
    let all = String::from_utf8_lossy(&captured).into_owned();
    for never in [secret, WEBHOOK_SECRET, NTFY_TOKEN] {
        assert!(!all.contains(never), "{never:?} leaked into the logs");
    }
    hub.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_sink_never_delays_ingest_or_heartbeats() {
    let harness = Harness::new("").await;
    // sink가 3초 동안 답하지 않습니다. 보내기의 시간 제한(10초) 안입니다.
    harness.sink.set_delay(Duration::from_secs(3));
    let hub = harness.start(options(OFFLINE_AFTER_LONG)).await;
    assert!(hub.heartbeat(json!([])).await < FAST_ENOUGH);
    hub.ingest(&[harness.errored("s-err")]).await;

    // 보내는 작업자가 지금 느린 sink를 기다리고 있습니다.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        sink_counts(&harness.sink),
        [1, 0],
        "the sender is blocked on the ntfy sink"
    );
    let waited = hub.heartbeat(json!([])).await;
    assert!(
        waited < FAST_ENOUGH,
        "a heartbeat waits {waited:?} for the network"
    );
    let waited = hub.ingest(&[harness.errored("s-err-2")]).await;
    assert!(
        waited < FAST_ENOUGH,
        "ingest waits {waited:?} for the network"
    );

    // 느리게라도 끝내 모두 나갑니다.
    wait_for("every alert despite the slow sink", || async {
        SinkKind::ALL.iter().all(|&kind| {
            harness
                .sink
                .count_text(kind, |t| t.starts_with("✖ 오류 — "))
                == 2
        })
    })
    .await;
    hub.stop().await;
}
