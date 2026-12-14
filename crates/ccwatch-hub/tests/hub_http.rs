//! 허브 HTTP 계약 통합 테스트 (M1 명세 "Tests").
//!
//! - 프로토콜(401·403·중복·400·413)은 서버를 띄우지 않고 라우터에 `oneshot`으로
//!   요청을 보냅니다.
//! - 허브를 거친 감소기(계보·죽음·늦은 SessionEnd·오프라인)도 HTTP로 한 번 더
//!   확인합니다. 저장소 단위 테스트가 같은 규칙을 따로 검증합니다.
//! - SSE와 수명주기(재시작·우아한 종료)는 `127.0.0.1:0`에 실제 서버를 띄워 봅니다.
//!
//! 데이터베이스는 모두 임시 디렉터리에 있습니다.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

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
use ccwatch_core::wire::IngestBody;
use ccwatch_core::wire::MAX_INGEST_BYTES;
use ccwatch_core::wire::MAX_INGEST_EVENTS;
use ccwatch_hub::AppState;
use ccwatch_hub::HostEntry;
use ccwatch_hub::HubConfig;
use ccwatch_hub::HubHandle;
use ccwatch_hub::HubOptions;
use ccwatch_hub::Store;
use ccwatch_hub::app;
use ccwatch_hub::serve;
use ccwatch_hub::sha256_hex;
use serde_json::Value;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tower::ServiceExt;

const TOKEN_MAC_B: &str = "token-for-mac-b";
const TOKEN_MAC_C: &str = "token-for-mac-c";
const PID: u32 = 22_380;
/// 프로세스 시작 시각입니다: 2024-12-01T16:24:02Z. 봉투와 하트비트가 같은 순간을
/// 가리켜야 같은 프로세스로 판정합니다([`PROC_START`]과 같은 시각).
const T0: i64 = 1_733_070_242;
/// [`T0`]을 하트비트에 쓰는 문자열입니다.
const PROC_START: &str = "2024-12-01T16:24:02Z";

#[test]
fn the_process_start_constant_matches_its_wire_string() {
    assert_eq!(
        Timestamp::from_unix_secs(T0),
        Timestamp::parse(PROC_START).ok()
    );
}

fn registered_hosts() -> Vec<HostEntry> {
    [("mac-b", TOKEN_MAC_B), ("mac-c", TOKEN_MAC_C)]
        .into_iter()
        .map(|(name, token)| HostEntry::new(name, sha256_hex(token)))
        .collect()
}

/// 이벤트 봉투입니다. 이벤트 시각은 지금으로부터 몇 분 전부터 `seq`초 간격입니다.
///
/// 허브는 읽을 때 현재 시각으로 `idle`을 정하므로, 옛 시각을 쓰면 입력 대기가
/// 모두 `idle`로 보입니다.
fn envelope(seq: u64, session: &str, event: &str, host: &str) -> Envelope {
    let data = match event {
        "SessionStart" => json!({"source": "startup"}),
        "SessionEnd" => json!({"reason": "exit"}),
        "PermissionRequest" => json!({"tool_name": "Bash"}),
        other => json!({"event": other}),
    };
    let now = Timestamp::now().unix_timestamp();
    Envelope {
        v: ENVELOPE_VERSION,
        provider: PROVIDER.to_owned(),
        host: host.to_owned(),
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
        cwd: "/Users/alice/working/apps/project-a".to_owned(),
        data: data.as_object().cloned().unwrap_or_default(),
    }
}

fn ingest_body(host: &str, events: &[Envelope]) -> Value {
    serde_json::to_value(IngestBody {
        host: host.to_owned(),
        events: events.to_vec(),
    })
    .expect("serializable")
}

fn heartbeat_body(host: &str, processes: Value) -> Value {
    json!({
        "v": HEARTBEAT_VERSION,
        "host": host,
        "ts": "2024-12-01T16:25:00.000Z",
        "agent_version": "0.1.0",
        "capabilities": {"remote_actions": [], "tmux": false},
        "processes": processes,
    })
}

fn alive_process() -> Value {
    json!({"pid": PID, "proc_start": PROC_START, "exe": "claude"})
}

// ---- `oneshot`으로 라우터를 부르는 도구 ----

/// 임시 데이터베이스를 쓰는 라우터입니다.
struct TestApp {
    _dir: tempfile::TempDir,
    db: PathBuf,
    app: Router,
}

fn test_app(idle_after_secs: i64) -> TestApp {
    let dir = tempfile::tempdir().expect("temp dir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db, time::Duration::seconds(idle_after_secs)).expect("open");
    let state = AppState::new(store, registered_hosts(), watch::channel(false).1);
    TestApp {
        _dir: dir,
        db,
        app: app(state),
    }
}

/// 요청 하나를 보내 (상태, JSON 본문, 본문 글자)를 돌려줍니다.
async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Option<Value>, String) {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let body = match body {
        Some(value) => Body::from(value.to_string()),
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

async fn get(app: &Router, uri: &str) -> (StatusCode, Option<Value>, String) {
    call(app, Method::GET, uri, None, None).await
}

async fn post_ingest(app: &Router, token: &str, body: Value) -> (StatusCode, Option<Value>) {
    let (status, json, _) =
        call(app, Method::POST, "/api/v1/ingest", Some(token), Some(body)).await;
    (status, json)
}

/// 데이터베이스 파일에서 `events`의 `seq`를 정렬해서 읽습니다.
fn stored_seqs(db: &std::path::Path) -> Vec<i64> {
    let conn = rusqlite::Connection::open(db).expect("open the database");
    let mut stmt = conn
        .prepare("SELECT seq FROM events ORDER BY seq")
        .expect("prepare");
    stmt.query_map([], |row| row.get(0))
        .expect("query")
        .map(|row| row.expect("row"))
        .collect()
}

fn error_message(json: &Option<Value>) -> String {
    json.as_ref()
        .and_then(|json| json["error"].as_str())
        .unwrap_or_default()
        .to_owned()
}

// ---- 읽기 엔드포인트 ----

#[tokio::test]
async fn read_endpoints_need_no_token_and_answer_ok() {
    let hub = test_app(1_800);
    let (status, _, text) = get(&hub.app, "/healthz").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(text, "ok", "the body is exactly `ok`");

    let (status, _, text) = get(&hub.app, "/readyz").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(text, "ok");

    let (status, _, html) = get(&hub.app, "/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        html.starts_with("<!doctype html>"),
        "the embedded UI is served"
    );
    assert!(html.contains("lang=\"ko\""));

    let (status, json, _) = get(&hub.app, "/api/v1/hosts").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json.as_ref().map(|j| j["hosts"].clone()), Some(json!([])));
    assert!(
        Timestamp::parse(
            json.as_ref().expect("json")["server_time"]
                .as_str()
                .expect("a time")
        )
        .is_ok()
    );

    let (status, json, _) = get(&hub.app, "/api/v1/sessions").await;
    assert_eq!(status, StatusCode::OK);
    let json = json.expect("json");
    assert_eq!(json["idle_after_secs"], 1_800);
    assert_eq!(json["sessions"], json!([]));
}

#[tokio::test]
async fn the_ui_is_served_with_its_content_security_policy_header() {
    let hub = test_app(1_800);
    let request = Request::builder()
        .method(Method::GET)
        .uri("/")
        .body(Body::empty())
        .expect("a valid request");
    let response = hub.app.clone().oneshot(request).await.expect("a response");
    assert_eq!(response.status(), StatusCode::OK);

    // CSP는 헤더로 보냅니다. `<meta http-equiv>`로 주면 `frame-ancestors`를 브라우저가
    // 무시하므로, 프레임 삽입을 막으려면 응답 헤더여야 합니다.
    let headers = response.headers();
    assert_eq!(
        headers
            .get(header::CONTENT_SECURITY_POLICY)
            .and_then(|value| value.to_str().ok()),
        Some(
            "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; \
             connect-src 'self'; img-src 'self' data:; manifest-src 'self'; \
             base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
        ),
        "{headers:?}"
    );
    // 헤더가 여럿이면 정책이 겹쳐져 더 엄격해지므로 하나여야 합니다.
    assert_eq!(
        headers
            .get_all(header::CONTENT_SECURITY_POLICY)
            .iter()
            .count(),
        1,
        "{headers:?}"
    );
    assert_eq!(
        headers
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|value| value.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/html; charset=utf-8")
    );

    // 본문은 여전히 내장 UI이고, CSP `<meta>`는 없습니다.
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("a body");
    let html = String::from_utf8_lossy(&bytes);
    assert!(html.starts_with("<!doctype html>"));
    assert!(html.contains("lang=\"ko\""));
    assert!(!html.contains("Content-Security-Policy"), "{html}");
    assert!(!html.contains("http-equiv"), "{html}");
}

#[tokio::test]
async fn unknown_paths_are_not_found() {
    let hub = test_app(1_800);
    let (status, _, _) = get(&hub.app, "/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = get(&hub.app, "/api/v1/ingest").await;
    assert_eq!(
        status,
        StatusCode::METHOD_NOT_ALLOWED,
        "ingest is POST only"
    );
}

// ---- 인증과 기기 이름(명세: 401·403) ----

#[tokio::test]
async fn a_wrong_token_is_401() {
    let hub = test_app(1_800);
    let body = ingest_body("mac-b", &[envelope(1, "s1", "SessionStart", "mac-b")]);

    // 헤더가 없습니다.
    let (status, json, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/ingest",
        None,
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(error_message(&json).contains("Bearer"), "{json:?}");

    // 모르는 토큰입니다. 등록된 토큰과 한 글자만 달라도 같은 401입니다.
    for bad in ["wrong-token", "token-for-mac-", "TOKEN-FOR-MAC-B"] {
        let (status, json, _) = call(
            &hub.app,
            Method::POST,
            "/api/v1/ingest",
            Some(bad),
            Some(body.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{bad:?}");
        assert_eq!(error_message(&json), "unknown token", "{bad:?}");
    }
    // 토큰이 빈 `Bearer `도 인증이 아닙니다.
    let (status, _, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/ingest",
        Some(""),
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // `Bearer` 스킴이어야 합니다.
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/ingest")
        .header(header::AUTHORIZATION, format!("Token {TOKEN_MAC_B}"))
        .body(Body::from(body.to_string()))
        .expect("a valid request");
    let response = hub.app.clone().oneshot(request).await.expect("a response");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    // 어떤 것도 저장되지 않았습니다.
    assert!(stored_seqs(&hub.db).is_empty());
    // 하트비트도 같습니다.
    let (status, _, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/heartbeat",
        Some("nope"),
        Some(heartbeat_body("mac-b", json!([]))),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_bearer_scheme_is_case_insensitive() {
    let hub = test_app(1_800);
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/ingest")
        .header(header::AUTHORIZATION, format!("bearer {TOKEN_MAC_B}"))
        .body(Body::from(ingest_body("mac-b", &[]).to_string()))
        .expect("a valid request");
    let response = hub.app.clone().oneshot(request).await.expect("a response");
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "RFC 9110: the scheme is case-insensitive"
    );
}

#[tokio::test]
async fn a_token_cannot_post_another_hosts_events() {
    let hub = test_app(1_800);

    // `mac-c`의 토큰으로 본문 `host`가 `mac-b`인 묶음을 보냅니다.
    let (status, json, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/ingest",
        Some(TOKEN_MAC_C),
        Some(ingest_body(
            "mac-b",
            &[envelope(1, "s1", "SessionStart", "mac-b")],
        )),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(error_message(&json).contains("mac-b"), "{json:?}");

    // 본문은 `mac-c`인데 봉투 하나가 `mac-b`를 주장합니다. 묶음 전체가 거절됩니다.
    let mixed = ingest_body(
        "mac-c",
        &[
            envelope(1, "m1", "SessionStart", "mac-c"),
            envelope(2, "x1", "SessionStart", "mac-b"),
            envelope(3, "m1", "Stop", "mac-c"),
        ],
    );
    let (status, json, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/ingest",
        Some(TOKEN_MAC_C),
        Some(mixed),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(error_message(&json).contains("mac-b"), "{json:?}");

    // 하트비트도 같습니다.
    let (status, _, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/heartbeat",
        Some(TOKEN_MAC_C),
        Some(heartbeat_body("mac-b", json!([]))),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 아무것도 저장되지 않았고 기기도 등록되지 않았습니다.
    assert!(stored_seqs(&hub.db).is_empty());
    let (_, hosts, _) = get(&hub.app, "/api/v1/hosts").await;
    assert_eq!(hosts.expect("json")["hosts"], json!([]));

    // 자기 이름으로 보내면 받습니다.
    let (status, json) = post_ingest(
        &hub.app,
        TOKEN_MAC_C,
        ingest_body("mac-c", &[envelope(1, "m1", "SessionStart", "mac-c")]),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, Some(json!({"inserted": 1, "duplicates": 0})));
    assert_eq!(stored_seqs(&hub.db), [1]);
}

// ---- 중복과 원자성(명세: duplicate batch) ----

#[tokio::test]
async fn a_duplicate_batch_answers_all_duplicates_and_changes_nothing() {
    let hub = test_app(1_800);
    // 기기를 `online`으로 둡니다. 하트비트가 없는 기기의 세션은 `unknown`으로
    // 보여 상태를 비교할 수 없습니다.
    heartbeat(&hub, TOKEN_MAC_B, "mac-b", json!([alive_process()])).await;
    let events = [
        envelope(1, "s1", "SessionStart", "mac-b"),
        envelope(2, "s1", "PermissionRequest", "mac-b"),
        envelope(3, "s1", "PostToolUse", "mac-b"),
    ];
    let (status, json) = post_ingest(&hub.app, TOKEN_MAC_B, ingest_body("mac-b", &events)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, Some(json!({"inserted": 3, "duplicates": 0})));
    let before = get(&hub.app, "/api/v1/sessions?all=1")
        .await
        .1
        .expect("json");
    assert_eq!(before["sessions"][0]["display_state"], "working");

    // 같은 묶음을 도착 순서만 바꿔 다시 보냅니다.
    let reordered = [events[2].clone(), events[0].clone(), events[1].clone()];
    let (status, json) = post_ingest(&hub.app, TOKEN_MAC_B, ingest_body("mac-b", &reordered)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json,
        Some(json!({"inserted": 0, "duplicates": 3})),
        "all duplicates"
    );

    // 상태는 처음과 같습니다.
    let after = get(&hub.app, "/api/v1/sessions?all=1")
        .await
        .1
        .expect("json");
    assert_eq!(after["sessions"], before["sessions"]);
    assert_eq!(stored_seqs(&hub.db), [1, 2, 3]);

    // 같은 묶음에 새 것 하나를 섞으면 그것만 저장됩니다.
    let mut mixed = vec![events[0].clone(), events[1].clone()];
    mixed.push(envelope(4, "s1", "Stop", "mac-b"));
    let (status, json) = post_ingest(&hub.app, TOKEN_MAC_B, ingest_body("mac-b", &mixed)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, Some(json!({"inserted": 1, "duplicates": 2})));
    assert_eq!(stored_seqs(&hub.db), [1, 2, 3, 4]);
    let after = get(&hub.app, "/api/v1/sessions?all=1")
        .await
        .1
        .expect("json");
    assert_eq!(after["sessions"][0]["display_state"], "waiting_input");
}

#[tokio::test]
async fn bad_requests_are_rejected_without_storing() {
    let hub = test_app(1_800);
    let good = ingest_body("mac-b", &[envelope(1, "s1", "SessionStart", "mac-b")]);

    // JSON이 아닙니다.
    let (status, json, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/ingest",
        Some(TOKEN_MAC_B),
        Some(json!("not a body")),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!error_message(&json).is_empty());

    // 모양이 다릅니다(`events`가 없습니다).
    let (status, _, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/ingest",
        Some(TOKEN_MAC_B),
        Some(json!({"host": "mac-b"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 다른 버전의 봉투가 하나 섞여 있습니다. 묶음 전체가 거절됩니다.
    let mut wrong_version = good.clone();
    wrong_version["events"][0]["v"] = json!(2);
    let (status, json, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/ingest",
        Some(TOKEN_MAC_B),
        Some(wrong_version),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(error_message(&json).contains("version"), "{json:?}");

    // 이벤트 수 상한(500)을 넘습니다.
    let many: Vec<Envelope> = (1..=501)
        .map(|seq| envelope(seq, "s1", "Stop", "mac-b"))
        .collect();
    let (status, json, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/ingest",
        Some(TOKEN_MAC_B),
        Some(ingest_body("mac-b", &many)),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(error_message(&json).contains("501"), "{json:?}");

    // 본문 크기 상한(1 MiB)을 넘습니다.
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/ingest")
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN_MAC_B}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(vec![b' '; MAX_INGEST_BYTES + 1]))
        .expect("a valid request");
    let response = hub.app.clone().oneshot(request).await.expect("a response");
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // 정확히 상한까지의 묶음은 받습니다.
    let edge: Vec<Envelope> = (1..=500)
        .map(|seq| envelope(seq, "s1", "Stop", "mac-b"))
        .collect();
    assert_eq!(edge.len(), MAX_INGEST_EVENTS);
    let (status, json) = post_ingest(&hub.app, TOKEN_MAC_B, ingest_body("mac-b", &edge)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, Some(json!({"inserted": 500, "duplicates": 0})));

    // 거절된 것들은 하나도 저장되지 않았습니다.
    assert_eq!(stored_seqs(&hub.db).len(), 500);
    assert_eq!(stored_seqs(&hub.db)[0], 1);

    // 하트비트도 버전을 검사합니다.
    let mut wrong = heartbeat_body("mac-b", json!([]));
    wrong["v"] = json!(99);
    let (status, _, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/heartbeat",
        Some(TOKEN_MAC_B),
        Some(wrong),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

// ---- 허브를 거친 감소기 ----

async fn ingest_one(hub: &TestApp, seq: u64, session: &str, event: &str) {
    let (status, json) = post_ingest(
        &hub.app,
        TOKEN_MAC_B,
        ingest_body("mac-b", &[envelope(seq, session, event, "mac-b")]),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json:?}");
}

async fn display_state(hub: &TestApp, session: &str) -> String {
    let (_, json, _) = get(&hub.app, "/api/v1/sessions?all=1").await;
    let json = json.expect("json");
    json["sessions"]
        .as_array()
        .expect("an array")
        .iter()
        .find(|row| row["session_id"] == session)
        .unwrap_or_else(|| panic!("{session} is not listed"))["display_state"]
        .as_str()
        .expect("a state")
        .to_owned()
}

async fn heartbeat(hub: &TestApp, token: &str, host: &str, processes: Value) {
    let (status, _, text) = call(
        &hub.app,
        Method::POST,
        "/api/v1/heartbeat",
        Some(token),
        Some(heartbeat_body(host, processes)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
}

#[tokio::test]
async fn lineage_links_sessions_through_http() {
    let hub = test_app(1_800);
    ingest_one(&hub, 1, "old", "SessionStart").await;
    heartbeat(&hub, TOKEN_MAC_B, "mac-b", json!([alive_process()])).await;
    let mut clear = envelope(2, "new", "SessionStart", "mac-b");
    clear.data = json!({"source": "clear"})
        .as_object()
        .cloned()
        .unwrap_or_default();
    let (status, _) = post_ingest(&hub.app, TOKEN_MAC_B, ingest_body("mac-b", &[clear])).await;
    assert_eq!(status, StatusCode::OK);

    let (_, json, _) = get(&hub.app, "/api/v1/sessions?all=1").await;
    let rows = json.expect("json")["sessions"]
        .as_array()
        .expect("rows")
        .clone();
    let row_of = |session: &str| {
        rows.iter()
            .find(|row| row["session_id"] == session)
            .expect("listed")
    };
    assert_eq!(row_of("new")["parent_session_id"], "old");
    assert_eq!(row_of("new")["lineage_kind"], "clear");
    assert_eq!(row_of("old")["display_state"], "ended");
    assert_eq!(row_of("old")["end_reason"], "clear");
}

#[tokio::test]
async fn dead_after_two_missing_heartbeats_not_one_and_late_end_corrects() {
    let hub = test_app(1_800);
    ingest_one(&hub, 1, "s1", "SessionStart").await;
    ingest_one(&hub, 2, "s1", "UserPromptSubmit").await;

    heartbeat(&hub, TOKEN_MAC_B, "mac-b", json!([])).await;
    assert_eq!(
        display_state(&hub, "s1").await,
        "working",
        "one missing beat is not death"
    );

    heartbeat(&hub, TOKEN_MAC_B, "mac-b", json!([])).await;
    assert_eq!(
        display_state(&hub, "s1").await,
        "dead",
        "two in a row is death"
    );

    // 밀린 spool에서 SessionEnd가 늦게 도착합니다.
    ingest_one(&hub, 3, "s1", "SessionEnd").await;
    assert_eq!(display_state(&hub, "s1").await, "ended");
}

#[tokio::test]
async fn an_offline_host_makes_sessions_unknown_not_dead() {
    let hub = test_app(1_800);
    ingest_one(&hub, 1, "s1", "SessionStart").await;
    heartbeat(&hub, TOKEN_MAC_B, "mac-b", json!([alive_process()])).await;
    assert_eq!(display_state(&hub, "s1").await, "starting");

    // 기기를 `offline`으로 되돌립니다(감시 작업자는 `oneshot` 앱에 없습니다). 마지막
    // 하트비트가 방금 전이므로, 기준 시각을 조금 뒤로 하고 유예 시간을 0으로 둡니다.
    tokio::time::sleep(Duration::from_millis(20)).await;
    let store = Store::open(&hub.db, time::Duration::seconds(1_800)).expect("reopen");
    let changed = store
        .mark_offline_hosts(Timestamp::now(), Duration::ZERO)
        .expect("sweep");
    assert_eq!(changed, 1);

    // 다시 연 뒤 상태를 읽습니다. `oneshot` 앱이 보는 기기 상태도 데이터베이스에서
    // 읽습니다.
    assert_eq!(display_state(&hub, "s1").await, "unknown");
    let (_, hosts, _) = get(&hub.app, "/api/v1/hosts").await;
    assert_eq!(hosts.expect("json")["hosts"][0]["status"], "offline");

    // 하트비트가 돌아오면 다시 살아 있는 것으로 보입니다.
    heartbeat(&hub, TOKEN_MAC_B, "mac-b", json!([alive_process()])).await;
    assert_eq!(display_state(&hub, "s1").await, "starting");
}

#[tokio::test]
async fn the_sessions_list_hides_ended_unless_asked() {
    let hub = test_app(1_800);
    ingest_one(&hub, 1, "live", "SessionStart").await;
    ingest_one(&hub, 2, "done", "SessionEnd").await;

    async fn listed_ids(hub: &TestApp, uri: &str) -> Vec<String> {
        let (_, json, _) = get(&hub.app, uri).await;
        json.expect("json")["sessions"]
            .as_array()
            .expect("rows")
            .iter()
            .map(|row| row["session_id"].as_str().expect("id").to_owned())
            .collect()
    }
    assert_eq!(listed_ids(&hub, "/api/v1/sessions").await, ["live"]);
    assert_eq!(listed_ids(&hub, "/api/v1/sessions?all=0").await, ["live"]);
    let mut all = listed_ids(&hub, "/api/v1/sessions?all=1").await;
    all.sort();
    assert_eq!(all, ["done", "live"]);

    let (status, json, _) = get(&hub.app, "/api/v1/sessions?all=2").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(error_message(&json).contains("all"));
}

// ---- 실제 서버: SSE와 수명주기 ----

/// `127.0.0.1:0`에 띄운 허브입니다.
struct RunningHub {
    handle: HubHandle,
    base: String,
    db: PathBuf,
    hosts: Vec<HostEntry>,
    _dir: tempfile::TempDir,
}

impl RunningHub {
    async fn start(options: HubOptions) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = dir.path().join("hub.db");
        let hosts = registered_hosts();
        let handle = serve_on(
            "127.0.0.1:0".parse().expect("addr"),
            db.clone(),
            hosts.clone(),
            options,
        )
        .await;
        let base = format!("http://{}", handle.local_addr);
        Self {
            handle,
            base,
            db,
            hosts,
            _dir: dir,
        }
    }

    /// 같은 데이터베이스로 다시 시작합니다(허브 재시작).
    async fn restart(self, options: HubOptions) -> Self {
        let Self {
            handle,
            base,
            db,
            hosts,
            _dir,
        } = self;
        handle.stop().await.expect("a graceful stop");
        let addr: SocketAddr = base.trim_start_matches("http://").parse().expect("an addr");
        let handle = serve_on(addr, db.clone(), hosts.clone(), options).await;
        Self {
            handle,
            base,
            db,
            hosts,
            _dir,
        }
    }

    async fn ingest(&self, events: &[Envelope]) {
        let client = reqwest::Client::new();
        let response = client
            .post(format!("{}/api/v1/ingest", self.base))
            .bearer_auth(TOKEN_MAC_B)
            .json(&ingest_body("mac-b", events))
            .send()
            .await
            .expect("the hub answers");
        assert_eq!(response.status(), StatusCode::OK);
    }
}

async fn serve_on(
    addr: SocketAddr,
    db: PathBuf,
    hosts: Vec<HostEntry>,
    options: HubOptions,
) -> HubHandle {
    let listener = TcpListener::bind(addr)
        .await
        .expect("bind the loopback address");
    let config = HubConfig {
        listen: addr,
        db,
        idle_after: time::Duration::seconds(1_800),
        hosts,
        notify: None,
        dist: None,
        mattermost: None,
        usage: ccwatch_hub::UsageConfig::default(),
    };
    serve(listener, config, options)
        .await
        .expect("the hub starts")
}

/// SSE 응답을 한 이벤트씩 읽습니다. 주석(`: keep-alive`)은 건너뜁니다.
struct SseReader {
    response: reqwest::Response,
    buffer: String,
}

impl SseReader {
    fn new(response: reqwest::Response) -> Self {
        Self {
            response,
            buffer: String::new(),
        }
    }

    /// 다음 (이벤트 이름, data)입니다. 연결이 끊기면 `None`입니다.
    async fn next_event(&mut self) -> Option<(String, String)> {
        loop {
            if let Some((frame, rest)) = self.buffer.clone().split_once("\n\n") {
                self.buffer = rest.to_owned();
                let mut event = String::new();
                let mut data = String::new();
                for line in frame.lines() {
                    if let Some(name) = line.strip_prefix("event:") {
                        event = name.trim_start().to_owned();
                    } else if let Some(text) = line.strip_prefix("data:") {
                        if !data.is_empty() {
                            data.push('\n');
                        }
                        data.push_str(text.strip_prefix(' ').unwrap_or(text));
                    }
                }
                if !event.is_empty() {
                    return Some((event, data));
                }
                continue;
            }
            match self.response.chunk().await {
                Ok(Some(chunk)) => self.buffer.push_str(&String::from_utf8_lossy(&chunk)),
                Ok(None) => return None,
                Err(err) => panic!("the SSE stream failed: {err}"),
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_stream_sends_ready_then_each_change() {
    let hub = RunningHub::start(HubOptions::default()).await;
    let client = reqwest::Client::new();
    // 먼저 하트비트를 보내 기기를 `online`으로 둡니다. 하트비트가 없는 기기의
    // 세션은 `unknown`으로 보입니다.
    let response = client
        .post(format!("{}/api/v1/heartbeat", hub.base))
        .bearer_auth(TOKEN_MAC_B)
        .json(&heartbeat_body("mac-b", json!([alive_process()])))
        .send()
        .await
        .expect("the hub answers");
    assert_eq!(response.status(), StatusCode::OK);
    let response = client
        .get(format!("{}/api/v1/stream", hub.base))
        .send()
        .await
        .expect("connect");
    assert_eq!(response.status(), StatusCode::OK);
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    assert!(
        content_type.starts_with("text/event-stream"),
        "{content_type}"
    );
    let mut reader = SseReader::new(response);

    // 접속하면 `ready`가 먼저 옵니다.
    let (event, data) = reader.next_event().await.expect("ready");
    assert_eq!(event, "ready");
    let ready: Value = serde_json::from_str(&data).expect("json");
    assert!(Timestamp::parse(ready["server_time"].as_str().expect("a time")).is_ok());

    // 이벤트가 오면 바로 `session` 이벤트가 옵니다.
    hub.ingest(&[
        envelope(1, "s1", "SessionStart", "mac-b"),
        envelope(2, "s1", "PermissionRequest", "mac-b"),
    ])
    .await;
    let (event, data) = reader.next_event().await.expect("a session event");
    assert_eq!(event, "session");
    let row: Value = serde_json::from_str(&data).expect("json");
    assert_eq!(row["session_id"], "s1");
    assert_eq!(row["display_state"], "needs_approval");

    // SSE의 data는 목록 엔드포인트의 한 행과 같습니다.
    let listed: Value = client
        .get(format!("{}/api/v1/sessions", hub.base))
        .send()
        .await
        .expect("the list")
        .json()
        .await
        .expect("json");
    assert_eq!(listed["sessions"][0], row);

    // 목록의 기기 행도 같은 사실을 말합니다.
    let hosts: Value = client
        .get(format!("{}/api/v1/hosts", hub.base))
        .send()
        .await
        .expect("the list")
        .json()
        .await
        .expect("json");
    assert_eq!(hosts["hosts"][0]["name"], "mac-b");
    assert_eq!(hosts["hosts"][0]["status"], "online");
    assert_eq!(hosts["hosts"][0]["live_sessions"], 1);

    // 세션 메시지 뒤에 흐름 보기의 항목(M7 §1.2)이 저장한 차례(`seq`)대로 옵니다.
    // 본문은 항목과 그 세션의 현재 제목·프로젝트입니다.
    let mut activities = Vec::new();
    for _ in 0..2 {
        let (event, data) = reader.next_event().await.expect("an activity event");
        assert_eq!(event, "activity", "{data}");
        activities.push(serde_json::from_str::<Value>(&data).expect("json"));
    }
    assert_eq!(activities[0]["seq"], 1);
    assert_eq!(activities[0]["kind"], "session_start");
    assert_eq!(activities[0]["source"], "startup");
    assert_eq!(activities[1]["seq"], 2);
    assert_eq!(activities[1]["kind"], "approval");
    assert_eq!(activities[1]["tool"], "Bash");
    for item in &activities {
        assert_eq!(item["session_id"], "s1");
        assert_eq!(item["host"], "mac-b");
        assert_eq!(item["title"], "project-a · s1");
        assert_eq!(item["project"], "~/working/apps/project-a");
    }
    // 스트림의 항목은 활동 데이터 끝점으로 다시 읽은 항목과 같습니다.
    let served: Value = client
        .get(format!("{}/api/v1/activity", hub.base))
        .send()
        .await
        .expect("the activity")
        .json()
        .await
        .expect("json");
    assert_eq!(served["truncated"], false);
    let again = served["items"].as_array().expect("items");
    assert_eq!(again.len(), 2);
    for (sent, again) in activities.iter().zip(again) {
        let mut sent = sent.clone();
        let fields = sent.as_object_mut().expect("an object");
        fields.remove("title");
        fields.remove("project");
        assert_eq!(sent, *again);
    }
    hub.handle.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hub_restart_keeps_its_data() {
    let hub = RunningHub::start(HubOptions::default()).await;
    hub.ingest(&[
        envelope(1, "s1", "SessionStart", "mac-b"),
        envelope(2, "s1", "UserPromptSubmit", "mac-b"),
        envelope(3, "s1", "Stop", "mac-b"),
    ])
    .await;
    let base = hub.base.clone();
    let restarted = hub.restart(HubOptions::default()).await;
    assert_eq!(restarted.base, base, "the same address is used again");

    // 다시 시작한 뒤에도 하트비트를 받습니다. 그래야 세션이 `unknown`이 아닌
    // 저장된 상태로 보입니다.
    let client = reqwest::Client::new();
    let response = client
        .post(format!("{base}/api/v1/heartbeat"))
        .bearer_auth(TOKEN_MAC_B)
        .json(&heartbeat_body("mac-b", json!([alive_process()])))
        .send()
        .await
        .expect("the hub answers");
    assert_eq!(response.status(), StatusCode::OK);

    // 같은 묶음을 다시 보내면 전부 중복입니다. 저장된 상태도 그대로입니다.
    let response = client
        .post(format!("{base}/api/v1/ingest"))
        .bearer_auth(TOKEN_MAC_B)
        .json(&ingest_body(
            "mac-b",
            &[
                envelope(3, "s1", "Stop", "mac-b"),
                envelope(1, "s1", "SessionStart", "mac-b"),
            ],
        ))
        .send()
        .await
        .expect("the hub answers");
    let body: Value = response.json().await.expect("json");
    assert_eq!(body, json!({"inserted": 0, "duplicates": 2}));
    assert_eq!(stored_seqs(&restarted.db), [1, 2, 3]);
    let sessions: Value = client
        .get(format!("{base}/api/v1/sessions"))
        .send()
        .await
        .expect("the list")
        .json()
        .await
        .expect("json");
    assert_eq!(sessions["sessions"][0]["display_state"], "waiting_input");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_hub_stops_at_once_and_frees_its_port() {
    let dir = tempfile::tempdir().expect("temp dir");
    let db = dir.path().join("hub.db");
    let first = serve_on(
        "127.0.0.1:0".parse().expect("addr"),
        db.clone(),
        registered_hosts(),
        HubOptions::default(),
    )
    .await;
    let addr = first.local_addr;
    first.abort();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !first.is_finished() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the aborted server stops");

    // 같은 포트를 다시 묶을 수 있습니다(끊긴 동안 쌓인 것을 이어 보내는 시험의 전제).
    let listener = TcpListener::bind(addr)
        .await
        .expect("the port is free again");
    let config = HubConfig {
        listen: addr,
        db,
        idle_after: time::Duration::seconds(1_800),
        hosts: registered_hosts(),
        notify: None,
        dist: None,
        mattermost: None,
        usage: ccwatch_hub::UsageConfig::default(),
    };
    let second = serve(listener, config, HubOptions::default())
        .await
        .expect("the hub restarts");
    assert_eq!(second.local_addr, addr);
    second.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_graceful_stop_closes_open_streams_and_finishes() {
    let options = HubOptions {
        shutdown_grace: Duration::from_secs(5),
        ..HubOptions::default()
    };
    let hub = RunningHub::start(options).await;
    let client = reqwest::Client::new();
    let response = client
        .get(format!("{}/api/v1/stream", hub.base))
        .send()
        .await
        .expect("connect");
    let mut reader = SseReader::new(response);
    assert_eq!(
        reader.next_event().await.map(|(e, _)| e),
        Some("ready".to_owned())
    );

    let stopped = tokio::time::timeout(Duration::from_secs(20), hub.handle.stop()).await;
    assert!(
        stopped.is_ok(),
        "the stop must not hang on an open SSE connection"
    );
    stopped.expect("in time").expect("a clean stop");

    // 열려 있던 스트림은 끝납니다.
    assert_eq!(reader.next_event().await, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sweeper_takes_hosts_offline_after_the_interval() {
    let options = HubOptions {
        offline_after: Duration::from_millis(600),
        sweep_interval: Duration::from_millis(100),
        ..HubOptions::default()
    };
    let hub = RunningHub::start(options).await;
    let client = reqwest::Client::new();
    let base = hub.base.clone();

    let response = client
        .post(format!("{base}/api/v1/heartbeat"))
        .bearer_auth(TOKEN_MAC_C)
        .json(&heartbeat_body("mac-c", json!([])))
        .send()
        .await
        .expect("the hub answers");
    assert_eq!(response.status(), StatusCode::OK);
    // 하트비트의 응답은 `{"server_time": …}`입니다.
    let heartbeat: Value = response.json().await.expect("json");
    assert!(
        Timestamp::parse(heartbeat["server_time"].as_str().expect("a time")).is_ok(),
        "{heartbeat}"
    );
    assert_eq!(heartbeat.as_object().map(|o| o.len()), Some(1));

    async fn status_of(client: &reqwest::Client, base: &str) -> String {
        let hosts: Value = client
            .get(format!("{base}/api/v1/hosts"))
            .send()
            .await
            .expect("the list")
            .json()
            .await
            .expect("json");
        hosts["hosts"]
            .as_array()
            .and_then(|list| list.iter().find(|row| row["name"] == "mac-c"))
            .and_then(|row| row["status"].as_str())
            .unwrap_or_default()
            .to_owned()
    }
    assert_eq!(status_of(&client, &base).await, "online");

    // 하트비트가 멈추면 설정한 시간 뒤에 `offline`이 됩니다.
    let offline = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if status_of(&client, &base).await == "offline" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(offline.is_ok(), "the sweeper must mark the host offline");
    hub.handle.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_status_change_is_published_on_the_stream() {
    let options = HubOptions {
        offline_after: Duration::from_millis(400),
        sweep_interval: Duration::from_millis(50),
        ..HubOptions::default()
    };
    let hub = RunningHub::start(options).await;
    let client = reqwest::Client::new();

    // 스트림을 먼저 엽니다. 첫 하트비트와 감시 작업자의 `offline` 전환 둘 다
    // `host` 이벤트로 와야 합니다.
    let response = client
        .get(format!("{}/api/v1/stream", hub.base))
        .send()
        .await
        .expect("connect");
    let mut reader = SseReader::new(response);
    assert_eq!(
        reader.next_event().await.map(|(e, _)| e),
        Some("ready".to_owned())
    );

    let response = client
        .post(format!("{}/api/v1/heartbeat", hub.base))
        .bearer_auth(TOKEN_MAC_C)
        .json(&heartbeat_body("mac-c", json!([])))
        .send()
        .await
        .expect("the hub answers");
    assert_eq!(response.status(), StatusCode::OK);

    let online = tokio::time::timeout(Duration::from_secs(5), reader.next_event())
        .await
        .expect("the first heartbeat is published")
        .expect("the stream stays open");
    assert_eq!(online.0, "host", "{}", online.1);
    let host: Value = serde_json::from_str(&online.1).expect("json");
    assert_eq!(host["name"], "mac-c");
    assert_eq!(host["status"], "online");

    let offline = tokio::time::timeout(Duration::from_secs(10), reader.next_event())
        .await
        .expect("the offline transition is published")
        .expect("the stream stays open");
    assert_eq!(offline.0, "host", "{}", offline.1);
    let host: Value = serde_json::from_str(&offline.1).expect("json");
    assert_eq!(host["name"], "mac-c");
    assert_eq!(host["status"], "offline");
    hub.handle.stop().await.expect("a graceful stop");
}

#[tokio::test]
async fn sessions_endpoint_filters_by_parent_query_parameter() {
    let hub = test_app(1_800);
    let p_start = Timestamp::from_unix_secs(T0);
    let c1_start = Timestamp::from_unix_secs(T0 + 10);

    let mut parent = envelope(1, "p-root", "SessionStart", "mac-b");
    parent.claude_pid = Some(100);
    parent.proc_start = p_start;

    let mut c1 = envelope(2, "c-live", "SessionStart", "mac-b");
    c1.claude_pid = Some(201);
    c1.proc_start = c1_start;
    c1.parent_claude_pid = Some(100);
    c1.parent_proc_start = p_start;
    c1.entrypoint = Some("sdk-cli".to_owned());

    let mut c2 = envelope(3, "c-done", "SessionStart", "mac-b");
    c2.claude_pid = Some(202);
    c2.proc_start = Timestamp::from_unix_secs(T0 + 20);
    c2.parent_claude_pid = Some(100);
    c2.parent_proc_start = p_start;
    c2.entrypoint = Some("sdk-cli".to_owned());

    let mut c2_end = envelope(4, "c-done", "SessionEnd", "mac-b");
    c2_end.claude_pid = Some(202);
    c2_end.proc_start = Timestamp::from_unix_secs(T0 + 20);

    // 손자는 `c-live`의 자식이라 `parent=p-root` 결과에는 들어가지 않습니다.
    let mut grand = envelope(5, "c-grand", "SessionStart", "mac-b");
    grand.claude_pid = Some(301);
    grand.proc_start = Timestamp::from_unix_secs(T0 + 30);
    grand.parent_claude_pid = Some(201);
    grand.parent_proc_start = c1_start;
    grand.entrypoint = Some("sdk-cli".to_owned());

    let response = hub
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/ingest")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN_MAC_B}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    ingest_body("mac-b", &[parent, c1, c2, c2_end, grand]).to_string(),
                ))
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);

    let read = |uri: &'static str| {
        let app = hub.app.clone();
        async move {
            let response = app
                .oneshot(
                    Request::builder()
                        .method(Method::GET)
                        .uri(uri)
                        .body(Body::empty())
                        .expect("request"),
                )
                .await
                .expect("response");
            let status = response.status();
            let body = to_bytes(response.into_body(), 1024 * 1024)
                .await
                .expect("body");
            let json: Value = serde_json::from_slice(&body).expect("json");
            (status, json)
        }
    };

    // 기본(all=0): 살아 있는 직접 자식(`c-live`)만 반환.
    let (status, json) = read("/api/v1/sessions?parent=p-root").await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = json["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .map(|s| s["session_id"].as_str().expect("id"))
        .collect();
    assert_eq!(ids, ["c-live"]);

    // all=1: 끝난 직접 자식(`c-done`)까지 반환(손자 `c-grand`는 제외).
    let (status, json) = read("/api/v1/sessions?all=1&parent=p-root").await;
    assert_eq!(status, StatusCode::OK);
    let mut ids: Vec<&str> = json["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .map(|s| s["session_id"].as_str().expect("id"))
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, ["c-done", "c-live"]);

    // 없는 부모 id면 빈 배열.
    let (status, json) = read("/api/v1/sessions?parent=no-such-parent").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["sessions"], json!([]));

    // 중복 `parent` 매개변수는 400.
    let (status, _) = read("/api/v1/sessions?parent=a&parent=b").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hosts_endpoint_exposes_m11_metadata_filters_and_removed_host_history() {
    let dir = tempfile::tempdir().expect("temp dir");
    let db = dir.path().join("hub.db");
    let token_a = "token-for-mac-a";
    let token_b = "token-for-linux-a";
    let token_c = "token-for-linux-b";
    let initial_hosts = vec![
        HostEntry {
            name: "mac-a".to_owned(),
            token_sha256: sha256_hex(token_a),
            group: Some("mac".to_owned()),
            display_name: Some("맥 에이".to_owned()),
            note: Some("ARM 빌드 기기".to_owned()),
        },
        HostEntry {
            name: "linux-a".to_owned(),
            token_sha256: sha256_hex(token_b),
            group: Some("cloud".to_owned()),
            display_name: None,
            note: Some("Ubuntu 서버".to_owned()),
        },
        HostEntry::new("linux-b", sha256_hex(token_c)),
    ];
    let handle = serve_on(
        "127.0.0.1:0".parse().expect("addr"),
        db.clone(),
        initial_hosts,
        HubOptions::default(),
    )
    .await;
    let base = format!("http://{}", handle.local_addr);
    let client = reqwest::Client::new();

    // 1) 시작 직후: `hub.toml`에 적힌 3대가 모두 `presence: "never"`로 보입니다.
    let initial: Value = client
        .get(format!("{base}/api/v1/hosts"))
        .send()
        .await
        .expect("get")
        .json()
        .await
        .expect("json");
    assert_eq!(initial["hub_version"], ccwatch_hub::HUB_VERSION);
    let list = initial["hosts"].as_array().expect("hosts array");
    assert_eq!(list.len(), 3);
    for row in list {
        assert_eq!(row["configured"], true);
        assert_eq!(row["status"], "offline");
        assert_eq!(row["presence"], "never");
        assert_eq!(row["outdated"], Value::Null);
        assert_eq!(row["first_seen_at"], Value::Null);
        assert_eq!(row["sessions_24h"], 0);
    }

    // 2) `mac-a`: 새 에이전트(arch + 현재 허브와 같은 버전) 하트비트
    let new_beat = json!({
        "v": HEARTBEAT_VERSION,
        "host": "mac-a",
        "ts": Timestamp::now().to_string(),
        "agent_version": ccwatch_hub::HUB_VERSION,
        "os": "macos",
        "arch": "aarch64",
        "capabilities": {"remote_actions": [], "tmux": false},
        "processes": [],
    });
    let resp = client
        .post(format!("{base}/api/v1/heartbeat"))
        .bearer_auth(token_a)
        .json(&new_beat)
        .send()
        .await
        .expect("post");
    assert_eq!(resp.status(), StatusCode::OK);

    // 3) `linux-a`: 옛 에이전트(arch 필드 없음 + 구버전) 하트비트
    let old_beat = json!({
        "v": HEARTBEAT_VERSION,
        "host": "linux-a",
        "ts": Timestamp::now().to_string(),
        "agent_version": "0.1.0+old0000",
        "os": "linux",
        "capabilities": {"remote_actions": [], "tmux": false},
        "processes": [],
    });
    let resp = client
        .post(format!("{base}/api/v1/heartbeat"))
        .bearer_auth(token_b)
        .json(&old_beat)
        .send()
        .await
        .expect("post");
    assert_eq!(resp.status(), StatusCode::OK);

    let all: Value = client
        .get(format!("{base}/api/v1/hosts"))
        .send()
        .await
        .expect("get")
        .json()
        .await
        .expect("json");
    let hosts = all["hosts"].as_array().expect("hosts");
    let find = |name: &str| {
        hosts
            .iter()
            .find(|h| h["name"] == name)
            .expect("host present")
    };
    let ma = find("mac-a");
    assert_eq!(ma["display_name"], "맥 에이");
    assert_eq!(ma["group"], "mac");
    assert_eq!(ma["note"], "ARM 빌드 기기");
    assert_eq!(ma["arch"], "aarch64");
    assert_eq!(ma["outdated"], false);
    assert_eq!(ma["presence"], "online");
    assert_eq!(ma["status"], "online");
    assert!(ma["first_seen_at"].is_string());

    let la = find("linux-a");
    assert_eq!(la["display_name"], "linux-a");
    assert_eq!(la["group"], "cloud");
    assert_eq!(la["arch"], Value::Null);
    assert_eq!(la["outdated"], true);
    assert_eq!(la["presence"], "online");

    let lb = find("linux-b");
    assert_eq!(lb["group"], Value::Null);
    assert_eq!(lb["note"], Value::Null);
    assert_eq!(lb["presence"], "never");
    assert_eq!(lb["outdated"], Value::Null);

    // 4) 쿼리 필터 검증
    let names_for = |query: &str| {
        let client = client.clone();
        let url = format!("{base}/api/v1/hosts?{query}");
        async move {
            let resp = client.get(url).send().await.expect("get");
            assert_eq!(resp.status(), StatusCode::OK);
            let json: Value = resp.json().await.expect("json");
            json["hosts"]
                .as_array()
                .expect("hosts")
                .iter()
                .map(|row| row["name"].as_str().expect("name").to_owned())
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(names_for("group=mac").await, ["mac-a"]);
    assert_eq!(names_for("presence=never").await, ["linux-b"]);
    assert_eq!(names_for("presence=online").await, ["linux-a", "mac-a"]);
    assert_eq!(names_for("status=offline").await, ["linux-b"]);
    assert_eq!(names_for("arch=aarch64").await, ["mac-a"]);
    assert_eq!(names_for("outdated=1").await, ["linux-a"]);
    assert_eq!(
        names_for("outdated=0").await,
        ["linux-a", "linux-b", "mac-a"]
    );
    assert_eq!(names_for("q=arm").await, ["mac-a"]);
    assert_eq!(names_for("q=%EB%A7%A5").await, ["mac-a"]);
    assert_eq!(names_for("q=UBUNTU").await, ["linux-a"]);
    assert_eq!(names_for("group=cloud&outdated=1").await, ["linux-a"]);

    // 잘못된 필터 값은 400과 분명한 오류 메시지
    for bad in [
        "presence=bogus",
        "status=never",
        "status=stale",
        "outdated=2",
        "outdated=yes",
        "presence=online&presence=never",
        "q=%ZZ",
    ] {
        let resp = client
            .get(format!("{base}/api/v1/hosts?{bad}"))
            .send()
            .await
            .expect("get");
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{bad}");
        let body: Value = resp.json().await.expect("error json");
        assert!(
            body["error"].as_str().is_some_and(|s| !s.is_empty()),
            "{bad} -> {body}"
        );
    }

    handle.stop().await.expect("stop");

    // 5) `mac-a`를 `hub.toml`에서 제거하고 재시작: 행은 유지되고 `configured: false`
    let restarted = serve_on(
        "127.0.0.1:0".parse().expect("addr"),
        db,
        vec![HostEntry::new("linux-a", sha256_hex(token_b))],
        HubOptions::default(),
    )
    .await;
    let base2 = format!("http://{}", restarted.local_addr);
    let after: Value = client
        .get(format!("{base2}/api/v1/hosts"))
        .send()
        .await
        .expect("get")
        .json()
        .await
        .expect("json");
    let rows = after["hosts"].as_array().expect("hosts");
    assert_eq!(rows.len(), 3);
    let ma_after = rows.iter().find(|h| h["name"] == "mac-a").expect("mac-a");
    assert_eq!(ma_after["configured"], false);
    assert_eq!(ma_after["group"], Value::Null);
    assert_eq!(ma_after["note"], Value::Null);
    assert_eq!(ma_after["display_name"], "mac-a");
    assert_eq!(ma_after["arch"], "aarch64");
    let la_after = rows
        .iter()
        .find(|h| h["name"] == "linux-a")
        .expect("linux-a");
    assert_eq!(la_after["configured"], true);
    restarted.stop().await.expect("stop");
}
