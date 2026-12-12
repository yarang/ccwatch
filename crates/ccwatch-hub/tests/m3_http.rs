//! M3 HTTP 계약 통합 테스트 (docs/tasks/m3.md §2·§3·§4·§9).
//!
//! - 운영자 요청: 400(confirm)·403(머리글 없음)·404·409(이유별)·429(11번째)·201.
//! - 기기 long-poll: 204(`wait=1`)·200과 `delivered`·다른 기기의 조작은 주지 않음·
//!   기다리는 동안 요청이 들어오면 1초 안에 깨어남.
//! - 결과 보고: 404(다른 기기)·409(전달되지 않음)·200(받음, 같은 보고의 되풀이)·
//!   400(tmux 세션 이름).
//! - nonce는 운영자 쪽 어느 응답·SSE 메시지에도 없습니다.
//! - 실패·거절·만료는 `action_failed` 알림을 만들고, 성공은 만들지 않습니다.
//! - 실제 서버에서 보낸 곳은 `ui@<피어 주소>`입니다.
//!
//! 서버를 띄우지 않고 라우터에 `oneshot`으로 요청을 보냅니다. long-poll처럼 두
//! 요청이 겹치는 시험은 라우터의 복제본을 다른 작업에서 보냅니다. 같은 상태를 봅니다.
//! 데이터베이스는 모두 임시 디렉터리에 있습니다.

use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;

use axum::Router;
use axum::body::Body;
use axum::body::to_bytes;
use axum::http::Method;
use axum::http::Request;
use axum::http::StatusCode;
use ccwatch_core::envelope::ENVELOPE_VERSION;
use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::PROVIDER;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::HEARTBEAT_VERSION;
use ccwatch_core::wire::short_id;
use ccwatch_hub::AppState;
use ccwatch_hub::HostEntry;
use ccwatch_hub::Store;
use ccwatch_hub::app;
use ccwatch_hub::sha256_hex;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::sync::watch;
use tower::ServiceExt;

const TOKEN_MAC_B: &str = "token-for-mac-b";
const TOKEN_MAC_C: &str = "token-for-mac-c";
const MAC_B: &str = "mac-b";
const MAC_C: &str = "mac-c";
const PID: u32 = 22_380;
/// 프로세스 시작 시각입니다: 2024-12-01T16:24:02Z.
const T0: i64 = 1_733_070_242;
const PROC_START: &str = "2024-12-01T16:24:02Z";
const CWD: &str = "/Users/alice/working/apps/project-a";
const SESSION: &str = "caafa479-2eb5-46ea-a355-7cb7625fe2e2";
const OTHER: &str = "bbbfb000-1111-4222-8333-444444444444";
/// 화면이 보내야 하는 머리글입니다.
const UI_HEADER: (&str, &str) = ("x-requested-with", "ccwatch");
/// 기기 토큰을 싣는 머리글입니다.
const MAC_B_AUTH: (&str, &str) = ("authorization", "Bearer token-for-mac-b");
const MAC_C_AUTH: (&str, &str) = ("authorization", "Bearer token-for-mac-c");

fn registered_hosts() -> Vec<HostEntry> {
    [
        HostEntry {
            name: MAC_B.to_owned(),
            token_sha256: sha256_hex(TOKEN_MAC_B),
        },
        HostEntry {
            name: MAC_C.to_owned(),
            token_sha256: sha256_hex(TOKEN_MAC_C),
        },
    ]
    .to_vec()
}

/// 봉투의 일련 번호를 돌립니다. 같은 기기에서 같은 `seq`는 중복으로 버려지므로 봉투마다
/// 새 번호를 씁니다.
fn next_seq() -> u64 {
    use std::sync::atomic::Ordering;
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    SEQ.fetch_add(1, Ordering::SeqCst)
}

/// 기본 프로세스 `(PID, T0)`의 봉투입니다.
fn envelope(session: &str, event: &str, data: Value) -> Envelope {
    envelope_of(PID, session, event, data)
}

/// `pid` 프로세스(시작 시각은 `T0`)의 봉투입니다. 이벤트 시각은 지금부터 몇 분
/// 전부터 `seq`초 간격입니다.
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

/// `oneshot` 요청에 싣는 피어 주소입니다. 실제 서버에서는 연결에서 나옵니다.
const PEER: &str = "100.64.0.11:4242";
/// `PEER`의 호스트 부분입니다. `requested_by`에 들어가는 글자입니다.
const PEER_IP: &str = "100.64.0.11";

fn ingest_body(events: &[Envelope]) -> Value {
    json!({"host": MAC_B, "events": events})
}

fn alive_process() -> Value {
    json!({"pid": PID, "proc_start": PROC_START, "exe": "claude"})
}

fn heartbeat_body(processes: Value, caps: Value) -> Value {
    json!({
        "v": HEARTBEAT_VERSION,
        "host": MAC_B,
        "ts": "2024-12-01T16:25:00.000Z",
        "agent_version": "0.1.0",
        "capabilities": caps,
        "processes": processes,
    })
}

fn everything() -> Value {
    json!({"remote_actions": ["kill", "resume"], "tmux": true})
}

/// 임시 데이터베이스를 쓰는 라우터입니다.
struct TestApp {
    _dir: tempfile::TempDir,
    db: PathBuf,
    app: Router,
    /// 라우터와 같은 상태입니다. SSE 채널을 읽을 때 씁니다.
    state: AppState,
}

fn test_app() -> TestApp {
    test_app_with(false)
}

fn test_app_with(alerts: bool) -> TestApp {
    let dir = tempfile::tempdir().expect("temp dir");
    let db = dir.path().join("hub.db");
    let idle_after = time::Duration::seconds(1_800);
    let alert_options = alerts.then(|| ccwatch_hub::AlertOptions {
        recovery: false,
        ui_base_url: Some("http://hub.test".to_owned()),
        approval_after: time::Duration::seconds(300),
        headless: false,
        wake: mpsc::channel(16).0,
    });
    let store = Store::open_with_alerts(&db, idle_after, alert_options).expect("open");
    let state = AppState::new(store, registered_hosts(), watch::channel(false).1);
    // 실제 서버는 연결에서 얻은 피어 주소를 `ConnectInfo`로 요청에 싣습니다. `oneshot`
    // 요청에는 연결이 없으므로 같은 형태로 직접 넣어 줍니다.
    let peer: std::net::SocketAddr = PEER.parse().expect("a peer address");
    let app = app(state.clone()).layer(axum::Extension(axum::extract::ConnectInfo(peer)));
    TestApp {
        _dir: dir,
        db,
        app,
        state,
    }
}

/// 요청 하나를 보내 (상태, JSON 본문, 본문 글자)를 돌려줍니다.
async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Vec<u8>>,
) -> (StatusCode, Option<Value>, String) {
    let mut request = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let body = match body {
        Some(bytes) => Body::from(bytes),
        None => Body::empty(),
    };
    let request = request.body(body).expect("a valid request");
    let response = app.clone().oneshot(request).await.expect("a response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 8 * 1024 * 1024)
        .await
        .expect("a body");
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let json = serde_json::from_str(&text).ok();
    (status, json, text)
}

async fn get(
    app: &Router,
    uri: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, Option<Value>, String) {
    send(app, Method::GET, uri, headers, None).await
}

/// 운영자의 원격 조작 요청입니다. 머리글을 싣습니다.
async fn request_action(
    app: &Router,
    session: &str,
    kind: &str,
    confirm: &str,
) -> (StatusCode, Option<Value>, String) {
    send(
        app,
        Method::POST,
        &format!("/api/v1/sessions/{session}/actions"),
        &[UI_HEADER],
        Some(
            json!({"kind": kind, "confirm": confirm})
                .to_string()
                .into_bytes(),
        ),
    )
    .await
}

async fn ok_request(app: &Router, session: &str, kind: &str) -> Value {
    let (status, json, text) = request_action(app, session, kind, short_id(session)).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    json.expect("json")
}

/// 기기가 long-poll로 조작을 하나 가져갑니다(없으면 실패).
async fn take(app: &Router, host: &str) -> (StatusCode, Option<Value>, String) {
    let auth = match host {
        MAC_B => MAC_B_AUTH,
        MAC_C => MAC_C_AUTH,
        _ => panic!("no such host"),
    };
    send(
        app,
        Method::GET,
        "/api/v1/actions/next?wait=0",
        &[auth],
        None,
    )
    .await
}

async fn take_one(app: &Router, host: &str) -> Value {
    let (status, json, text) = take(app, host).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    json.expect("json")
}

/// 기기가 결과를 보고합니다.
async fn report(
    app: &Router,
    host: &str,
    action_id: &str,
    body: &Value,
) -> (StatusCode, Option<Value>, String) {
    let auth = match host {
        MAC_B => MAC_B_AUTH,
        MAC_C => MAC_C_AUTH,
        _ => panic!("no such host"),
    };
    send(
        app,
        Method::POST,
        &format!("/api/v1/actions/{action_id}/result"),
        &[auth],
        Some(body.to_string().into_bytes()),
    )
    .await
}

async fn post_heartbeat(app: &Router, processes: Value, caps: Value) {
    let (status, _, text) = send(
        app,
        Method::POST,
        "/api/v1/heartbeat",
        &[MAC_B_AUTH],
        Some(heartbeat_body(processes, caps).to_string().into_bytes()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
}

async fn post_ingest(app: &Router, events: &[Envelope]) {
    let (status, _, text) = send(
        app,
        Method::POST,
        "/api/v1/ingest",
        &[MAC_B_AUTH],
        Some(ingest_body(events).to_string().into_bytes()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
}

/// 기기를 `online`으로 두고(kill·resume 가능) 살아 있는 세션을 만듭니다.
async fn live(app: &Router, session: &str) {
    post_heartbeat(app, json!([alive_process()]), everything()).await;
    post_ingest(
        app,
        &[
            envelope(session, "SessionStart", json!({"source": "startup"})),
            envelope(session, "UserPromptSubmit", json!({})),
        ],
    )
    .await;
}

/// 하트비트만 보내 기기를 `online`으로 둡니다. 살아 있는 기본 프로세스를 싣습니다.
/// 능력을 바꾸는 하트비트마다 프로세스 목록을 비우면 그 프로세스의 세션이 죽은
/// 것으로 세어집니다.
async fn online(app: &Router, caps: Value) {
    post_heartbeat(app, json!([alive_process()]), caps).await;
}

/// 죽은 세션을 만듭니다. 그 세션만 자기 프로세스(`PID + 1`)를 쓰고, 하트비트에 그
/// 프로세스가 2회 연속 없습니다. 기본 프로세스 `(PID, T0)`는 하트비트에 계속 보이므로
/// 그 프로세스의 세션은 살아 있습니다.
async fn dead_session(app: &Router, session: &str) {
    post_heartbeat(app, json!([alive_process()]), everything()).await;
    post_ingest(
        app,
        &[
            envelope_of(
                PID + 1,
                session,
                "SessionStart",
                json!({"source": "startup"}),
            ),
            envelope_of(PID + 1, session, "UserPromptSubmit", json!({})),
        ],
    )
    .await;
    post_heartbeat(app, json!([alive_process()]), everything()).await;
    post_heartbeat(app, json!([alive_process()]), everything()).await;
    let (_, json, _) = get(app, &format!("/api/v1/sessions/{session}"), &[]).await;
    assert_eq!(json.expect("json")["state"], "dead");
}

/// 죽은 세션(`dead_session` 이 쓴 `PID + 1` 프로세스)이 다시 살아난 모양입니다.
/// 사용자나 원격 resume이 `claude --resume` 을 실행했습니다.
fn revived_process() -> Value {
    json!({"pid": PID + 1, "proc_start": PROC_START, "exe": "claude"})
}

/// 죽은 세션을 이어 갑니다. 그 프로세스의 `SessionStart` 와 프롬프트 이벤트가
/// 오고, 그 프로세스가 살아 있다는 하트비트가 따릅니다.
async fn revive_session(app: &Router, session: &str) {
    post_heartbeat(
        app,
        json!([alive_process(), revived_process()]),
        everything(),
    )
    .await;
    post_ingest(
        app,
        &[
            envelope_of(
                PID + 1,
                session,
                "SessionStart",
                json!({"source": "resume"}),
            ),
            envelope_of(PID + 1, session, "UserPromptSubmit", json!({})),
        ],
    )
    .await;
}

fn error(json: &Option<Value>) -> String {
    json.as_ref()
        .and_then(|json| json["error"].as_str())
        .unwrap_or_default()
        .to_owned()
}

fn message(json: &Option<Value>) -> String {
    json.as_ref()
        .and_then(|json| json["message"].as_str())
        .unwrap_or_default()
        .to_owned()
}

/// 데이터베이스의 `actions` 행 수입니다.
fn action_count(hub: &TestApp) -> i64 {
    let conn = rusqlite::Connection::open(&hub.db).expect("open the database");
    conn.query_row("SELECT COUNT(*) FROM actions", [], |row| row.get(0))
        .expect("a number")
}

/// 데이터베이스의 `actions` 행에서 `column`의 값입니다(글자로). 값이 `NULL`이거나 없는
/// 행이면 `None`입니다.
fn stored(hub: &TestApp, action_id: &str, column: &str) -> Option<String> {
    let conn = rusqlite::Connection::open(&hub.db).expect("open the database");
    let value = conn.query_row(
        &format!("SELECT {column} FROM actions WHERE action_id = ?1"),
        [action_id],
        |row| row.get::<_, rusqlite::types::Value>(0),
    );
    match value {
        Ok(rusqlite::types::Value::Null) => None,
        Ok(rusqlite::types::Value::Integer(number)) => Some(number.to_string()),
        Ok(rusqlite::types::Value::Real(number)) => Some(number.to_string()),
        Ok(rusqlite::types::Value::Text(text)) => Some(text),
        Ok(rusqlite::types::Value::Blob(bytes)) => {
            Some(String::from_utf8_lossy(&bytes).into_owned())
        }
        Err(_) => None,
    }
}

// ---- §2 운영자 요청 ----

#[tokio::test]
async fn confirm_mismatch_is_400_and_a_missing_header_is_403() {
    let hub = test_app();
    live(&hub.app, SESSION).await;

    // 머리글이 없으면 403. 다른 사이트의 폼으로는 누를 수 없습니다.
    let (status, json, _) = send(
        &hub.app,
        Method::POST,
        &format!("/api/v1/sessions/{SESSION}/actions"),
        &[],
        Some(
            json!({"kind": "kill", "confirm": short_id(SESSION)})
                .to_string()
                .into_bytes(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(error(&json).contains("X-Requested-With"), "{json:?}");
    // 머리글 값이 다른 것도 거절합니다.
    let (status, _, _) = send(
        &hub.app,
        Method::POST,
        &format!("/api/v1/sessions/{SESSION}/actions"),
        &[("x-requested-with", "XMLHttpRequest")],
        Some(Vec::new()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // `confirm`은 세션 id의 앞 8자와 글자 하나까지 같아야 합니다.
    for (label, confirm) in [
        ("short", "caafa47"),
        ("long", &SESSION[..9]),
        ("empty", ""),
        ("wrong", "caafa478"),
        ("upper", "CAafa479"),
        ("padded", " caafa479"),
        ("whole id", SESSION),
    ] {
        let (status, json, text) = request_action(&hub.app, SESSION, "kill", confirm).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{label}: {text}");
        assert_eq!(error(&json), "confirm", "{label}");
        assert!(
            !message(&json).is_empty(),
            "{label}: the UI shows the message"
        );
    }
    // 거절된 요청은 아무것도 만들지 않습니다.
    assert_eq!(action_count(&hub), 0);

    // 없는 세션은 404입니다.
    let (status, json, _) = request_action(&hub.app, "nope-0000-xxxx", "kill", "nope-000").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(error(&json).contains("nope"), "{json:?}");

    // 본문 모양이 틀리면 400입니다(모르는 종류, JSON 아님).
    let (status, json, _) = request_action(&hub.app, SESSION, "restart", short_id(SESSION)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json:?}");
    let (status, _, _) = send(
        &hub.app,
        Method::POST,
        &format!("/api/v1/sessions/{SESSION}/actions"),
        &[UI_HEADER],
        Some(b"not json".to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 본문은 1 KiB까지입니다.
    let big = json!({"kind": "kill", "confirm": short_id(SESSION), "pad": "x".repeat(1_100)});
    let (status, _, _) = send(
        &hub.app,
        Method::POST,
        &format!("/api/v1/sessions/{SESSION}/actions"),
        &[UI_HEADER],
        Some(big.to_string().into_bytes()),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(action_count(&hub), 0);

    // GET은 받지 않습니다.
    let (status, _, _) = get(
        &hub.app,
        &format!("/api/v1/sessions/{SESSION}/actions"),
        &[UI_HEADER],
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn each_reason_a_request_cannot_be_accepted_is_a_409_with_a_code_and_a_message() {
    let hub = test_app();
    // 하트비트가 없는 기기는 `offline`입니다.
    post_ingest(
        &hub.app,
        &[envelope(SESSION, "UserPromptSubmit", json!({}))],
    )
    .await;
    let (status, json, text) = request_action(&hub.app, SESSION, "kill", short_id(SESSION)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert_eq!(error(&json), "host_offline");
    assert_eq!(message(&json), "기기가 연결돼 있지 않습니다.");

    // 능력이 비어 있습니다.
    online(&hub.app, json!({"remote_actions": [], "tmux": false})).await;
    let (status, json, _) = request_action(&hub.app, SESSION, "kill", short_id(SESSION)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error(&json), "not_allowed");
    assert!(message(&json).contains("kill"), "{}", message(&json));
    assert!(!message(&json).is_empty());

    // kill만 가능합니다. resume은 목록에 없습니다.
    online(&hub.app, json!({"remote_actions": ["kill"], "tmux": false})).await;
    let (status, json, _) = request_action(&hub.app, SESSION, "resume", short_id(SESSION)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error(&json), "not_allowed");
    assert!(message(&json).contains("resume"), "{}", message(&json));

    // resume은 목록에 있지만 tmux이 없습니다.
    dead_session(&hub.app, OTHER).await;
    online(
        &hub.app,
        json!({"remote_actions": ["kill", "resume"], "tmux": false}),
    )
    .await;
    let (status, json, _) = request_action(&hub.app, OTHER, "resume", short_id(OTHER)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error(&json), "no_tmux");
    assert!(message(&json).contains("tmux"), "{}", message(&json));

    // 상태가 맞지 않습니다. 죽은 세션은 kill할 수 없고, 살아 있는 세션은 resume할 수
    // 없습니다. 상태는 409의 앞서 검사들 뒤입니다.
    online(&hub.app, everything()).await;
    let (status, json, _) = request_action(&hub.app, OTHER, "kill", short_id(OTHER)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error(&json), "bad_state");
    assert_eq!(message(&json), "지금 상태(dead)에서는 kill할 수 없습니다.");
    let (status, json, _) = request_action(&hub.app, SESSION, "resume", short_id(SESSION)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error(&json), "bad_state");
    assert_eq!(
        message(&json),
        "지금 상태(working)에서는 resume할 수 없습니다."
    );

    // 진행 중인 조작이 있습니다.
    let first = ok_request(&hub.app, SESSION, "kill").await;
    let (status, json, _) = request_action(&hub.app, SESSION, "kill", short_id(SESSION)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error(&json), "busy");
    assert!(!message(&json).is_empty());
    assert_eq!(
        action_count(&hub),
        1,
        "only the accepted request made a row"
    );

    // 끝난 뒤에는 같은 세션에 다시 요청할 수 있습니다.
    let handed = take_one(&hub.app, MAC_B).await;
    assert_eq!(handed["action_id"], first["action_id"]);
    let (status, _, text) = report(
        &hub.app,
        MAC_B,
        first["action_id"].as_str().expect("an id"),
        &json!({"status": "rejected", "detail": "pid not running"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, _, _) = request_action(&hub.app, SESSION, "kill", short_id(SESSION)).await;
    assert_eq!(status, StatusCode::CREATED);
}

#[tokio::test]
async fn the_eleventh_request_in_a_minute_is_429() {
    let hub = test_app();
    live(&hub.app, SESSION).await;
    // 같은 세션에 연달아 누릅니다. 첫 요청만 받아들여지고 나머지는 `busy`지만, 속도
    // 제한은 검사에 도달한 요청을 모두 셉니다.
    let (status, _, _) = request_action(&hub.app, SESSION, "kill", short_id(SESSION)).await;
    assert_eq!(status, StatusCode::CREATED);
    for _ in 0..9 {
        let (status, json, _) = request_action(&hub.app, SESSION, "kill", short_id(SESSION)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{json:?}");
        assert_eq!(error(&json), "busy");
    }
    // 열한 번째는 묻지도 않고 429입니다.
    let (status, json, text) = request_action(&hub.app, SESSION, "kill", short_id(SESSION)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{text}");
    assert_eq!(error(&json), "rate_limited");
    assert!(!message(&json).is_empty());
    // 창은 허브 전체를 묶습니다. 다른 세션도 같은 창입니다.
    live(&hub.app, OTHER).await;
    let (status, json, _) = request_action(&hub.app, OTHER, "kill", short_id(OTHER)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{json:?}");
    // 머리글이 없는 요청은 속도 제한 검사 앞에서 거절됩니다(403).
    let (status, _, _) = send(
        &hub.app,
        Method::POST,
        &format!("/api/v1/sessions/{OTHER}/actions"),
        &[],
        Some(
            json!({"kind": "kill", "confirm": short_id(OTHER)})
                .to_string()
                .into_bytes(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(action_count(&hub), 1);
}

#[tokio::test]
async fn a_created_action_copies_the_process_and_the_nonce_stays_out_of_operator_json() {
    let hub = test_app();
    let mut sse = hub.state.store().subscribe();
    live(&hub.app, SESSION).await;
    let before = Timestamp::now().unix_timestamp();
    let action = ok_request(&hub.app, SESSION, "kill").await;
    let after = Timestamp::now().unix_timestamp();
    let action_id = action["action_id"].as_str().expect("an id").to_owned();

    // 201의 본문은 화면용 JSON입니다. nonce 키는 없습니다.
    let text = action.to_string();
    assert!(!text.contains("nonce"), "{text}");
    assert_eq!(action["session_id"], SESSION);
    assert_eq!(action["host"], MAC_B);
    assert_eq!(action["kind"], "kill");
    assert_eq!(action["status"], "pending");
    assert_eq!(
        action["requested_by"],
        format!("ui@{PEER_IP}"),
        "the peer address of the connection"
    );
    assert_eq!(action["completed_at"], Value::Null);
    assert_eq!(action["result_detail"], Value::Null);
    assert_eq!(action["tmux_session"], Value::Null);
    let requested = Timestamp::parse(action["requested_at"].as_str().expect("a time"))
        .expect("a valid time")
        .unix_timestamp();
    assert!(requested >= before && requested <= after);
    assert_eq!(
        Timestamp::parse(action["expires_at"].as_str().expect("a time"))
            .expect("a valid time")
            .unix_timestamp()
            - requested,
        60,
        "the action is valid for 60 s"
    );

    // 행은 요청 시점의 세션 값(`pid`·`proc_start`·`cwd`)을 베껴 적었고 nonce는
    // 데이터베이스에만 있습니다.
    assert_eq!(stored(&hub, &action_id, "pid").as_deref(), Some("22380"));
    assert_eq!(
        stored(&hub, &action_id, "proc_start").as_deref(),
        Some(PROC_START)
    );
    assert_eq!(stored(&hub, &action_id, "cwd").as_deref(), Some(CWD));
    let nonce = stored(&hub, &action_id, "nonce").expect("a nonce");
    assert_eq!(nonce.len(), 32);

    // SSE `action` 메시지에도 nonce가 없습니다.
    let mut events = Vec::new();
    while let Ok(message) = sse.try_recv() {
        if message.event == "action" {
            assert!(!message.data.contains(&nonce), "{}", message.data);
            assert!(!message.data.contains("nonce"), "{}", message.data);
            events.push(serde_json::from_str::<Value>(&message.data).expect("json"));
        }
    }
    assert_eq!(events, vec![action.clone()]);

    // 기기용 JSON에만 nonce가 있고, pid·proc_start·cwd는 행의 값입니다.
    let handed = take_one(&hub.app, MAC_B).await;
    assert_eq!(handed["action_id"], action_id);
    assert_eq!(handed["nonce"], nonce);
    assert_eq!(handed["pid"], 22380);
    assert_eq!(handed["proc_start"], PROC_START);
    assert_eq!(handed["cwd"], CWD);
    assert_eq!(handed["issued_at"], action["requested_at"]);
    assert_eq!(handed["expires_at"], action["expires_at"]);
    assert_eq!(handed["kind"], "kill");
    assert_eq!(handed["session_id"], SESSION);
    assert_eq!(handed.as_object().expect("an object").len(), 9);

    // 세션 상세의 이력에도 nonce는 없습니다.
    let (_, detail, text) = get(&hub.app, &format!("/api/v1/sessions/{SESSION}"), &[]).await;
    let detail = detail.expect("json");
    assert!(!text.contains(&nonce), "{text}");
    assert_eq!(detail["actions"][0]["action_id"], action_id);
    assert_eq!(detail["actions"][0]["status"], "delivered");
    assert_eq!(detail["pending_action"]["status"], "delivered");
}

// ---- §3 기기 쪽 long-poll ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_poll_without_actions_returns_204_after_the_wait() {
    let hub = test_app();
    online(&hub.app, everything()).await;
    let started = Instant::now();
    let (status, json, text) = send(
        &hub.app,
        Method::GET,
        "/api/v1/actions/next?wait=1",
        &[MAC_B_AUTH],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{text}");
    assert!(json.is_none(), "204 has no body");
    assert!(text.is_empty(), "204 has no body: {text:?}");
    // `wait`초를 기다렸습니다. 여유(요청 상한 `wait + 5`초) 안에 끝났습니다.
    assert!(
        started.elapsed() >= Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    // `wait=0`은 바로 돌아옵니다.
    let (status, _, _) = send(
        &hub.app,
        Method::GET,
        "/api/v1/actions/next?wait=0",
        &[MAC_B_AUTH],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // 매개변수가 없으면 기본값 25초입니다. 그 요청이 즉시 끝나지 않는지는 아래
    // 시험(깨우기)이 봅니다.
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_poll_hands_over_the_action_and_marks_it_delivered() {
    let hub = test_app();
    live(&hub.app, SESSION).await;
    let action = ok_request(&hub.app, SESSION, "kill").await;
    let action_id = action["action_id"].as_str().expect("an id").to_owned();
    let before = Timestamp::now().unix_timestamp();
    let (status, handed, text) = send(
        &hub.app,
        Method::GET,
        "/api/v1/actions/next?wait=5",
        &[MAC_B_AUTH],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let handed = handed.expect("json");
    assert_eq!(handed["action_id"], action_id);
    assert_eq!(handed["kind"], "kill");
    assert!(
        !text.contains("nonce\")") && handed["nonce"].is_string(),
        "{text}"
    );
    let delivered_at = Timestamp::parse(
        stored(&hub, &action_id, "delivered_at")
            .as_deref()
            .expect("delivered_at is set"),
    )
    .expect("a valid time")
    .unix_timestamp();
    assert!(delivered_at >= before);
    assert_eq!(
        stored(&hub, &action_id, "status").as_deref(),
        Some("delivered")
    );
    // 같은 조작을 두 번 건네지 않습니다.
    let (status, _, _) = take(&hub.app, MAC_B).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // 전달된 조작은 결과가 올 때까지 진행 중입니다(409 busy).
    let (status, json, _) = request_action(&hub.app, SESSION, "kill", short_id(SESSION)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{json:?}");
    assert_eq!(error(&json), "busy");
    // 결과가 오면 같은 세션에 다시 요청할 수 있습니다.
    let (status, _, text) = report(
        &hub.app,
        MAC_B,
        &action_id,
        &json!({"status": "rejected", "detail": "pid not running"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, _, _) = request_action(&hub.app, SESSION, "kill", short_id(SESSION)).await;
    assert_eq!(status, StatusCode::CREATED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_never_receives_another_hosts_action() {
    let hub = test_app();
    live(&hub.app, SESSION).await;
    let action = ok_request(&hub.app, SESSION, "kill").await;
    // mac-c는 자기 조작이 없으므로 기다리지 않고 204입니다. mac-b의 조작은 그대로
    // `pending`입니다.
    let (status, json, text) = send(
        &hub.app,
        Method::GET,
        "/api/v1/actions/next?wait=1",
        &[MAC_C_AUTH],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{text}");
    assert!(json.is_none());
    assert_eq!(
        stored(&hub, action["action_id"].as_str().expect("an id"), "status").as_deref(),
        Some("pending")
    );
    // mac-b가 가져갑니다.
    let handed = take_one(&hub.app, MAC_B).await;
    assert_eq!(handed["action_id"], action["action_id"]);
    // 모르는 토큰은 401입니다. 본문은 보지 않습니다.
    let (status, _, _) = send(
        &hub.app,
        Method::GET,
        "/api/v1/actions/next?wait=0",
        &[("authorization", "Bearer nope")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // 토큰이 없어도 401입니다.
    let (status, _, _) = get(&hub.app, "/api/v1/actions/next?wait=0", &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_poll_wakes_within_a_second_when_an_action_arrives() {
    let hub = test_app();
    live(&hub.app, SESSION).await;
    // 기본 대기(25초)로 기다립니다. 요청이 없으면 25초를 다 기다립니다.
    let app = hub.app.clone();
    let started = Instant::now();
    let poll = tokio::spawn(async move {
        send(
            &app,
            Method::GET,
            "/api/v1/actions/next",
            &[MAC_B_AUTH],
            None,
        )
        .await
    });
    // long-poll이 자리를 잡을 때까지 잠시 둡니다.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let action = ok_request(&hub.app, SESSION, "kill").await;
    let (status, handed, text) = poll.await.expect("the poll task joins");
    let elapsed = started.elapsed();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(
        handed.expect("json")["action_id"],
        action["action_id"],
        "the waiting poll receives the action that arrived"
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "woken within a second of the request, took {elapsed:?}"
    );
    assert!(
        elapsed >= Duration::from_millis(300),
        "the poll was really waiting: {elapsed:?}"
    );
}

#[tokio::test]
async fn the_wait_parameter_is_bounded() {
    let hub = test_app();
    for (query, needle) in [
        ("wait=26", "at most 25"),
        ("wait=600", "at most 25"),
        ("wait=-1", "whole number"),
        ("wait=soon", "whole number"),
        ("wait=1&wait=2", "more than once"),
    ] {
        let (status, json, _) = send(
            &hub.app,
            Method::GET,
            &format!("/api/v1/actions/next?{query}"),
            &[MAC_B_AUTH],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        assert!(error(&json).contains(needle), "{query} -> {json:?}");
    }
}

// ---- §3 결과 보고 ----

#[tokio::test]
async fn results_are_404_for_other_hosts_409_before_delivery_and_200_after() {
    let hub = test_app();
    live(&hub.app, SESSION).await;
    let action = ok_request(&hub.app, SESSION, "kill").await;
    let action_id = action["action_id"].as_str().expect("an id");
    let result = json!({"status": "rejected", "detail": "pid not running"});

    // 없는 조작과 다른 기기의 조작은 404입니다.
    let (status, _, _) = report(
        &hub.app,
        MAC_B,
        "0f0f0f0f-1111-4222-8333-444444444444",
        &result,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, text) = report(&hub.app, MAC_C, action_id, &result).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{text}");
    // 전달되지 않은 조작에는 결과가 없습니다(409).
    let (status, json, _) = report(&hub.app, MAC_B, action_id, &result).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(error(&json).contains("pending"), "{json:?}");
    assert_eq!(
        stored(&hub, action_id, "status").as_deref(),
        Some("pending")
    );

    // 전달한 뒤에 보고합니다.
    let handed = take_one(&hub.app, MAC_B).await;
    assert_eq!(handed["action_id"], action_id);
    let before = Timestamp::now().unix_timestamp();
    let (status, json, text) = report(&hub.app, MAC_B, action_id, &result).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let recorded = json.expect("json");
    assert_eq!(recorded["status"], "rejected");
    assert_eq!(recorded["result_detail"], "pid not running");
    assert!(recorded.get("nonce").is_none());
    let completed = Timestamp::parse(recorded["completed_at"].as_str().expect("a time"))
        .expect("a valid time")
        .unix_timestamp();
    assert!(completed >= before);
    assert_eq!(
        stored(&hub, action_id, "status").as_deref(),
        Some("rejected")
    );

    // 같은 보고가 다시 오면(네트워크가 되풀이) 받은 것으로 봅니다. 행은 그대로입니다.
    let (status, json, _) = report(&hub.app, MAC_B, action_id, &result).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json.expect("json"),
        recorded,
        "the idempotent repeat returns the same row"
    );
    // 다른 끝 상태는 409입니다.
    let (status, _, _) = report(
        &hub.app,
        MAC_B,
        action_id,
        &json!({"status": "succeeded", "detail": "terminated by SIGTERM"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        stored(&hub, action_id, "result_detail").as_deref(),
        Some("pid not running"),
        "the first result stays"
    );
}

#[tokio::test]
async fn a_tmux_session_is_accepted_only_for_a_succeeded_resume() {
    let hub = test_app();
    dead_session(&hub.app, SESSION).await;
    online(&hub.app, everything()).await;

    // 모양이 어긋난 이름은 400입니다. 데이터베이스를 묻기 전에 거절합니다.
    let action = ok_request(&hub.app, SESSION, "resume").await;
    let action_id = action["action_id"].as_str().expect("an id").to_owned();
    take_one(&hub.app, MAC_B).await;
    for bad in [
        "main",
        "ccw-0A1B2C3D",
        "ccw-0a1b2c3",
        "ccw-0a1b2c3dd",
        "ccw-0a1b2c3g",
        "ccw-0a1b2c3d; rm -rf /",
        "ccw-0a1b2c3d\n",
        "",
    ] {
        let (status, json, text) = report(
            &hub.app,
            MAC_B,
            &action_id,
            &json!({"status": "succeeded", "detail": "x", "tmux_session": bad}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad:?}: {text}");
        assert!(error(&json).contains("tmux_session"), "{bad:?}: {json:?}");
    }
    // 거절된 결과에는 tmux 세션이 있을 수 없습니다.
    let (status, json, _) = report(
        &hub.app,
        MAC_B,
        &action_id,
        &json!({"status": "rejected", "detail": "no transcript", "tmux_session": "ccw-0a1b2c3d"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json:?}");
    // 보고가 끝나지 않은 상태(`pending`)로 오면 본문 모양이 틀렸습니다.
    let (status, _, _) = report(&hub.app, MAC_B, &action_id, &json!({"status": "pending"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // 성공한 resume의 올바른 이름은 받습니다.
    let (status, json, text) = report(
        &hub.app,
        MAC_B,
        &action_id,
        &json!({
            "status": "succeeded",
            "detail": "tmux -L ccwatch attach -t ccw-0a1b2c3d",
            "tmux_session": "ccw-0a1b2c3d",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let recorded = json.expect("json");
    assert_eq!(recorded["status"], "succeeded");
    assert_eq!(recorded["tmux_session"], "ccw-0a1b2c3d");

    // kill에는 tmux 세션이 없습니다. 성공해도 400입니다.
    live(&hub.app, OTHER).await;
    let kill = ok_request(&hub.app, OTHER, "kill").await;
    let kill_id = kill["action_id"].as_str().expect("an id").to_owned();
    take_one(&hub.app, MAC_B).await;
    let (status, _, _) = report(
        &hub.app,
        MAC_B,
        &kill_id,
        &json!({"status": "succeeded", "detail": "terminated by SIGTERM", "tmux_session": "ccw-0a1b2c3d"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        stored(&hub, &kill_id, "status").as_deref(),
        Some("delivered"),
        "a refused report changes nothing"
    );
}

#[tokio::test]
async fn a_long_detail_is_cut_to_500_characters_and_the_body_is_capped() {
    let hub = test_app();
    live(&hub.app, SESSION).await;
    let action = ok_request(&hub.app, SESSION, "kill").await;
    let action_id = action["action_id"].as_str().expect("an id").to_owned();
    take_one(&hub.app, MAC_B).await;
    let long = "x".repeat(900);
    let (status, json, text) = report(
        &hub.app,
        MAC_B,
        &action_id,
        &json!({"status": "failed", "detail": long}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let detail = json.expect("json")["result_detail"]
        .as_str()
        .expect("a detail")
        .to_owned();
    assert_eq!(detail.chars().count(), 500);

    // 본문은 4 KiB까지입니다.
    let other = ok_request(&hub.app, SESSION, "kill").await;
    take_one(&hub.app, MAC_B).await;
    let big = json!({"status": "failed", "detail": "y".repeat(4_100)});
    let (status, _, _) = report(
        &hub.app,
        MAC_B,
        other["action_id"].as_str().expect("an id"),
        &big,
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        stored(&hub, other["action_id"].as_str().expect("an id"), "status").as_deref(),
        Some("delivered")
    );
    // 본문 모양이 틀리면 400입니다.
    let (status, _, _) = report(
        &hub.app,
        MAC_B,
        other["action_id"].as_str().expect("an id"),
        &json!({"detail": "no status"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

// ---- §4 알림·읽기 ----

#[tokio::test]
async fn failed_rejected_and_expired_actions_notify_and_a_succeeded_one_does_not() {
    let hub = test_app_with(true);
    live(&hub.app, SESSION).await;
    live(&hub.app, OTHER).await;
    let first = ok_request(&hub.app, SESSION, "kill").await;
    take_one(&hub.app, MAC_B).await;
    let (status, _, text) = report(
        &hub.app,
        MAC_B,
        first["action_id"].as_str().expect("an id"),
        &json!({"status": "succeeded", "detail": "terminated by SIGTERM"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (_, history, _) = get(&hub.app, "/api/v1/notifications", &[]).await;
    assert!(
        history.expect("json")["notifications"]
            .as_array()
            .expect("rows")
            .is_empty(),
        "a succeeded action does not notify"
    );

    let second = ok_request(&hub.app, SESSION, "kill").await;
    take_one(&hub.app, MAC_B).await;
    report(
        &hub.app,
        MAC_B,
        second["action_id"].as_str().expect("an id"),
        &json!({"status": "rejected", "detail": "pid not running"}),
    )
    .await;
    // 만료된 요청도 알립니다. 주기 작업이 `expire_actions`로 거둡니다. 시험이 시계를
    // 2분 뒤로 옮겨 직접 불러 만료를 재현합니다.
    let third = ok_request(&hub.app, OTHER, "kill").await;
    let later =
        Timestamp::from_unix_secs(Timestamp::now().unix_timestamp() + 120).expect("a valid time");
    assert_eq!(
        hub.state.store().expire_actions(later).expect("expired"),
        1,
        "the third request is still pending and past its 60 s"
    );
    let (_, history, _) = get(&hub.app, "/api/v1/notifications", &[]).await;
    let rows = history.expect("json")["notifications"]
        .as_array()
        .cloned()
        .expect("rows");
    let mut kinds: Vec<String> = rows
        .iter()
        .map(|row| row["kind"].as_str().expect("a kind").to_owned())
        .collect();
    kinds.sort();
    assert_eq!(kinds, ["action_failed", "action_failed"], "{rows:?}");
    for row in &rows {
        assert!(
            row["episode"]
                .as_str()
                .expect("an episode")
                .starts_with("action_failed:")
        );
    }
    // 하나는 거절된 조작, 하나는 만료된 조작입니다.
    let third_id = third["action_id"].as_str().expect("an id");
    assert!(
        rows.iter().any(|row| row["episode"]
            .as_str()
            .is_some_and(|episode| episode.contains(third_id))),
        "{rows:?}"
    );
    let (_, detail, _) = get(&hub.app, &format!("/api/v1/sessions/{OTHER}"), &[]).await;
    let history = detail.expect("json")["actions"]
        .as_array()
        .cloned()
        .expect("rows");
    assert_eq!(
        history
            .iter()
            .map(|action| action["status"].as_str().expect("a status"))
            .collect::<Vec<_>>(),
        ["expired"],
        "the expired request is in the operator history"
    );
    // 죽은 세션 알림과 섞이지 않습니다. 여기에는 조작 실패만 두 개 있습니다.
    let pending = hub
        .state
        .store()
        .pending_alerts(50, Timestamp::now())
        .expect("pending");
    let titles: Vec<String> = pending
        .iter()
        .filter(|alert| alert.kind == Some(ccwatch_hub::AlertKind::ActionFailed))
        .map(|alert| alert.message.title.clone())
        .collect();
    assert!(
        titles
            .iter()
            .any(|title| title.contains("rejected: pid not running")),
        "{titles:?}"
    );
}

/// 목록에서 [`SESSION`]의 행입니다.
async fn listed_row(hub: &TestApp) -> Value {
    let (_, list, _) = get(&hub.app, "/api/v1/sessions?all=1", &[]).await;
    list.expect("json")["sessions"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|row| row["session_id"] == SESSION)
        .cloned()
        .expect("the session is listed")
}

#[tokio::test]
async fn list_rows_show_the_pending_action_and_the_detail_gains_an_attach_command() {
    let hub = test_app();
    dead_session(&hub.app, SESSION).await;
    online(&hub.app, everything()).await;
    assert_eq!(listed_row(&hub).await["pending_action"], Value::Null);
    let (_, detail, _) = get(&hub.app, &format!("/api/v1/sessions/{SESSION}"), &[]).await;
    let detail = detail.expect("json");
    assert_eq!(detail["actions"], json!([]));
    assert!(
        detail.get("attach_command").is_none(),
        "no key without a resumed session"
    );
    assert_eq!(
        detail["resume_command"],
        format!("ssh mac-b 'claude --resume {SESSION}'")
    );

    let action = ok_request(&hub.app, SESSION, "resume").await;
    let action_id = action["action_id"].as_str().expect("an id").to_owned();
    assert_eq!(
        listed_row(&hub).await["pending_action"],
        json!({"action_id": action_id, "kind": "resume", "status": "pending"})
    );
    let handed = take_one(&hub.app, MAC_B).await;
    assert_eq!(handed["action_id"], action_id);
    assert_eq!(handed["kind"], "resume");
    assert_eq!(
        listed_row(&hub).await["pending_action"]["status"],
        "delivered"
    );

    let (status, _, text) = report(
        &hub.app,
        MAC_B,
        &action_id,
        &json!({
            "status": "succeeded",
            "detail": "tmux -L ccwatch attach -t ccw-0a1b2c3d",
            "tmux_session": "ccw-0a1b2c3d",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(listed_row(&hub).await["pending_action"], Value::Null);

    let (_, detail, text) = get(&hub.app, &format!("/api/v1/sessions/{SESSION}"), &[]).await;
    let detail = detail.expect("json");
    assert!(
        detail.get("attach_command").is_none(),
        "the session is still dead right after the report: {detail}"
    );
    assert_eq!(detail["actions"][0]["status"], "succeeded");
    assert_eq!(detail["actions"][0]["tmux_session"], "ccw-0a1b2c3d");
    assert!(!text.contains("nonce"), "{text}");

    // M4 §5: 이어 간 세션이 살아납니다. 그제야 붙기 명령이 생깁니다.
    revive_session(&hub.app, SESSION).await;
    let (_, detail, text) = get(&hub.app, &format!("/api/v1/sessions/{SESSION}"), &[]).await;
    let detail = detail.expect("json");
    assert_eq!(detail["state"], "working");
    assert_eq!(
        detail["attach_command"],
        "ssh mac-b -t tmux -L ccwatch attach -t ccw-0a1b2c3d"
    );
    assert!(!text.contains("nonce"), "{text}");

    // 이어 간 세션이 다시 죽으면(M3 화면에서 명령이 남아 있던 경우) 사라집니다.
    // 조작 기록은 감사 기록이라 그대로 남습니다.
    post_heartbeat(&hub.app, json!([alive_process()]), everything()).await;
    post_heartbeat(&hub.app, json!([alive_process()]), everything()).await;
    let (_, detail, _) = get(&hub.app, &format!("/api/v1/sessions/{SESSION}"), &[]).await;
    let detail = detail.expect("json");
    assert_eq!(detail["state"], "dead");
    assert!(
        detail.get("attach_command").is_none(),
        "a dead session has nothing to attach to: {detail}"
    );
    assert_eq!(detail["actions"][0]["status"], "succeeded");
    assert_eq!(detail["actions"][0]["tmux_session"], "ccw-0a1b2c3d");
}

/// 실제 서버에서 `GET /api/v1/sessions/{SESSION}`의 이력에서 `action_id`의 항목입니다.
async fn history_entry(client: &reqwest::Client, base: &str, action_id: &str) -> Option<Value> {
    let detail: Value = client
        .get(format!("{base}/api/v1/sessions/{SESSION}"))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    detail["actions"]
        .as_array()?
        .iter()
        .find(|action| action["action_id"] == action_id)
        .cloned()
}

/// 그 항목이 끝 상태가 될 때까지 기다립니다.
async fn wait_until_ended(client: &reqwest::Client, base: &str, action_id: &str) -> Value {
    for _ in 0..200 {
        if let Some(action) = history_entry(client, base, action_id).await
            && !matches!(
                action["status"].as_str(),
                Some("pending") | Some("delivered") | None
            )
        {
            return action;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {action_id} to end");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_periodic_sweeper_ends_expired_and_unreported_actions() {
    // 주기 작업이 만료와 보고 유예를 거두는지 봅니다. 60초·120초를 기다리지 않고
    // 데이터베이스의 시각을 과거로 돌려 놓습니다. 실제 서버를 띄우므로 연결 정보(피어
    // 주소)도 함께 봅니다.
    let dir = tempfile::tempdir().expect("temp dir");
    let db = dir.path().join("hub.db");
    let config = ccwatch_hub::HubConfig::from_toml(&format!(
        "db = '{}'\n[[hosts]]\nname = 'mac-b'\ntoken_sha256 = '{}'\n",
        db.display(),
        sha256_hex(TOKEN_MAC_B)
    ))
    .expect("a valid config");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the loopback address");
    let options = ccwatch_hub::HubOptions {
        sweep_interval: Duration::from_millis(50),
        ..ccwatch_hub::HubOptions::default()
    };
    let handle = ccwatch_hub::serve(listener, config, options)
        .await
        .expect("the hub starts");
    let base = format!("http://{}", handle.local_addr);
    let client = reqwest::Client::new();
    let post = {
        let client = client.clone();
        let base = base.clone();
        move |path: String, body: Value, auth: bool, ui: bool| {
            let client = client.clone();
            let base = base.clone();
            async move {
                let mut request = client.post(format!("{base}{path}")).json(&body);
                if auth {
                    request = request.bearer_auth(TOKEN_MAC_B);
                }
                if ui {
                    request = request.header(UI_HEADER.0, UI_HEADER.1);
                }
                request.send().await.expect("the hub answers")
            }
        }
    };

    let response = post(
        "/api/v1/heartbeat".to_owned(),
        heartbeat_body(json!([alive_process()]), everything()),
        true,
        false,
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let response = post(
        "/api/v1/ingest".to_owned(),
        ingest_body(&[
            envelope(SESSION, "SessionStart", json!({"source": "startup"})),
            envelope(SESSION, "UserPromptSubmit", json!({})),
        ]),
        true,
        false,
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);

    // 1) 아무도 가져가지 않은 요청은 만료됩니다. 연결 정보가 있으므로 보낸 곳은
    //    피어 주소입니다.
    let response = post(
        format!("/api/v1/sessions/{SESSION}/actions"),
        json!({"kind": "kill", "confirm": short_id(SESSION)}),
        false,
        true,
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::CREATED);
    let expired: Value = response.json().await.expect("json");
    assert_eq!(expired["requested_by"], "ui@127.0.0.1");
    let expired_id = expired["action_id"].as_str().expect("an id").to_owned();
    {
        let conn = rusqlite::Connection::open(&db).expect("open the database");
        conn.execute(
            "UPDATE actions SET requested_at = ?2, expires_at = ?3 WHERE action_id = ?1",
            rusqlite::params![
                expired_id,
                "2024-12-01T00:00:00.000Z",
                "2024-12-01T00:01:00.000Z"
            ],
        )
        .expect("backdate");
    }
    let ended = wait_until_ended(&client, &base, &expired_id).await;
    assert_eq!(ended["status"], "expired");
    assert_eq!(ended["result_detail"], Value::Null);
    assert!(ended["completed_at"].is_string());

    // 2) 기기가 가져갔지만 결과를 보고하지 않은 요청은 실패입니다.
    let response = post(
        format!("/api/v1/sessions/{SESSION}/actions"),
        json!({"kind": "kill", "confirm": short_id(SESSION)}),
        false,
        true,
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::CREATED);
    let unreported: Value = response.json().await.expect("json");
    let unreported_id = unreported["action_id"].as_str().expect("an id").to_owned();
    {
        let conn = rusqlite::Connection::open(&db).expect("open the database");
        conn.execute(
            "UPDATE actions SET requested_at = ?2, expires_at = ?3, status = 'delivered',
                                delivered_at = ?2
             WHERE action_id = ?1",
            rusqlite::params![
                unreported_id,
                "2024-12-01T00:00:00.000Z",
                "2024-12-01T00:01:00.000Z"
            ],
        )
        .expect("backdate");
    }
    let ended = wait_until_ended(&client, &base, &unreported_id).await;
    assert_eq!(ended["status"], "failed");
    assert_eq!(ended["result_detail"], "agent did not report a result");

    // 두 조작 다 끝났으니 세션은 다시 조작할 수 있습니다.
    let (_, list, _) = get_real(&client, &base, "/api/v1/sessions?all=1").await;
    let row = list.expect("json")["sessions"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|row| row["session_id"] == SESSION)
        .cloned()
        .expect("listed");
    assert_eq!(row["pending_action"], Value::Null);
    handle.stop().await.expect("a graceful stop");
}

/// 실제 서버에 보내는 GET입니다.
async fn get_real(
    client: &reqwest::Client,
    base: &str,
    path: &str,
) -> (reqwest::StatusCode, Option<Value>, String) {
    let response = client
        .get(format!("{base}{path}"))
        .send()
        .await
        .expect("the hub answers");
    let status = response.status();
    let text = response.text().await.expect("a body");
    let json = serde_json::from_str(&text).ok();
    (status, json, text)
}
