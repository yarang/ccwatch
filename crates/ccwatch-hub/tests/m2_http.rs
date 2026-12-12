//! M2 HTTP 계약 통합 테스트 (docs/tasks/m2.md §2, §3, §4, §5).
//!
//! - "확인함": 403(머리글 없음)·409(살아 있는 세션)·404(없는 세션)·413(본문 상한)·200
//! - 세션 상세와 이벤트 쪽 나누기, 허용 목록 밖의 `data` 키는 나가지 않음
//! - 목록 응답의 `projects`(프로젝트 필터)와 `acked`·`origin`·`last_event_at`
//! - 알림 기록 API에는 주소가 없음
//!
//! 서버를 띄우지 않고 라우터에 `oneshot`으로 요청을 보냅니다. 데이터베이스는 모두
//! 임시 디렉터리에 있습니다.

use std::path::PathBuf;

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
use ccwatch_hub::AppState;
use ccwatch_hub::HostEntry;
use ccwatch_hub::Store;
use ccwatch_hub::app;
use ccwatch_hub::sha256_hex;
use serde_json::Value;
use serde_json::json;
use tokio::sync::watch;
use tower::ServiceExt;

const TOKEN_MAC_B: &str = "token-for-mac-b";
const PID: u32 = 22_380;
/// 프로세스 시작 시각입니다: 2024-12-01T16:24:02Z.
const T0: i64 = 1_733_070_242;
const PROC_START: &str = "2024-12-01T16:24:02Z";
/// 화면이 "확인함" 요청에 싣는 머리글입니다.
const UI_HEADER: (&str, &str) = ("x-requested-with", "ccwatch");

fn registered_hosts() -> Vec<HostEntry> {
    [HostEntry {
        name: "mac-b".to_owned(),
        token_sha256: sha256_hex(TOKEN_MAC_B),
    }]
    .to_vec()
}

/// 이벤트 봉투입니다. 이벤트 시각은 지금으로부터 몇 분 전부터 `seq`초 간격입니다.
fn envelope(seq: u64, session: &str, event: &str, data: Value) -> Envelope {
    let now = Timestamp::now().unix_timestamp();
    Envelope {
        v: ENVELOPE_VERSION,
        provider: PROVIDER.to_owned(),
        host: "mac-b".to_owned(),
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

fn ingest_body(events: &[Envelope]) -> Value {
    json!({"host": "mac-b", "events": events})
}

fn heartbeat_body(processes: Value) -> Value {
    json!({
        "v": HEARTBEAT_VERSION,
        "host": "mac-b",
        "ts": "2024-12-01T16:25:00.000Z",
        "agent_version": "0.1.0",
        "capabilities": {"remote_actions": [], "tmux": false},
        "processes": processes,
    })
}

fn alive_process() -> Value {
    json!({"pid": PID, "proc_start": PROC_START, "exe": "claude"})
}

/// 임시 데이터베이스를 쓰는 라우터입니다.
struct TestApp {
    _dir: tempfile::TempDir,
    db: PathBuf,
    app: Router,
}

fn test_app() -> TestApp {
    let dir = tempfile::tempdir().expect("temp dir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db, time::Duration::seconds(1_800)).expect("open");
    let state = AppState::new(store, registered_hosts(), watch::channel(false).1);
    TestApp {
        _dir: dir,
        db,
        app: app(state),
    }
}

/// 요청 하나를 보내 (상태, JSON 본문, 본문 글자)를 돌려줍니다. `headers`는 머리글
/// 이름과 값의 목록입니다.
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

async fn get(app: &Router, uri: &str) -> (StatusCode, Option<Value>, String) {
    send(app, Method::GET, uri, &[], None).await
}

async fn post_ingest(app: &Router, events: &[Envelope]) {
    let (status, _, text) = send(
        app,
        Method::POST,
        "/api/v1/ingest",
        &[("authorization", &format!("Bearer {TOKEN_MAC_B}"))],
        Some(ingest_body(events).to_string().into_bytes()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
}

async fn heartbeat(app: &Router, processes: Value) {
    let (status, _, text) = send(
        app,
        Method::POST,
        "/api/v1/heartbeat",
        &[("authorization", &format!("Bearer {TOKEN_MAC_B}"))],
        Some(heartbeat_body(processes).to_string().into_bytes()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
}

async fn post_ack(
    app: &Router,
    session: &str,
    with_header: bool,
    body: &[u8],
) -> (StatusCode, Option<Value>) {
    let headers: Vec<(&str, &str)> = if with_header {
        vec![UI_HEADER]
    } else {
        Vec::new()
    };
    let (status, json, _) = send(
        app,
        Method::POST,
        &format!("/api/v1/sessions/{session}/ack"),
        &headers,
        Some(body.to_vec()),
    )
    .await;
    (status, json)
}

/// 목록에서 `session`의 행입니다.
async fn row_of(app: &Router, session: &str) -> Value {
    let (_, json, text) = get(app, "/api/v1/sessions?all=1").await;
    let json = json.unwrap_or_else(|| panic!("the list is JSON: {text}"));
    json["sessions"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|row| row["session_id"] == session)
        .cloned()
        .unwrap_or_else(|| panic!("{session} is not listed"))
}

fn error_message(json: &Option<Value>) -> String {
    json.as_ref()
        .and_then(|json| json["error"].as_str())
        .unwrap_or_default()
        .to_owned()
}

/// 기기를 `online`으로 두고 세션 둘을 만듭니다. `dead-1`은 프로세스가 사라져
/// 죽고, `live-1`은 프로세스를 몰라 하트비트로 죽지 않습니다.
async fn seed_live_and_dead(app: &Router) {
    heartbeat(app, json!([alive_process()])).await;
    let mut live = [
        envelope(1, "live-1", "SessionStart", json!({"source": "startup"})),
        envelope(
            2,
            "live-1",
            "UserPromptSubmit",
            json!({"prompt_excerpt": "빌드"}),
        ),
    ];
    for envelope in &mut live {
        envelope.claude_pid = None;
        envelope.proc_start = None;
    }
    post_ingest(app, &live).await;
    post_ingest(
        app,
        &[
            envelope(3, "dead-1", "SessionStart", json!({"source": "startup"})),
            envelope(
                4,
                "dead-1",
                "UserPromptSubmit",
                json!({"prompt_excerpt": "빌드"}),
            ),
        ],
    )
    .await;
    heartbeat(app, json!([])).await;
    heartbeat(app, json!([])).await;
    assert_eq!(row_of(app, "dead-1").await["display_state"], "dead");
    assert_eq!(row_of(app, "live-1").await["display_state"], "working");
}

// ---- §2 확인함 ----

#[tokio::test]
async fn ack_is_refused_without_the_ui_header_and_for_live_or_unknown_sessions() {
    let hub = test_app();
    seed_live_and_dead(&hub.app).await;

    // 머리글이 없으면 403. 다른 사이트의 폼으로는 누를 수 없습니다.
    let (status, json) = post_ack(&hub.app, "dead-1", false, b"").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        error_message(&json).contains("X-Requested-With"),
        "{json:?}"
    );
    // 머리글 값이 다른 것도 거절합니다.
    let (status, _, _) = send(
        &hub.app,
        Method::POST,
        "/api/v1/sessions/dead-1/ack",
        &[("x-requested-with", "XMLHttpRequest")],
        Some(Vec::new()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // 거절된 요청은 아무것도 바꾸지 않습니다.
    assert_eq!(row_of(&hub.app, "dead-1").await["acked"], false);

    // 살아 있는 세션은 409.
    let (status, json) = post_ack(&hub.app, "live-1", true, b"").await;
    assert_eq!(status, StatusCode::CONFLICT);
    let message = error_message(&json);
    assert!(
        message.contains("live-1") && message.contains("working"),
        "{message}"
    );
    assert_eq!(row_of(&hub.app, "live-1").await["acked"], false);

    // 없는 세션은 404.
    let (status, json) = post_ack(&hub.app, "nope", true, b"").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(error_message(&json).contains("nope"), "{json:?}");

    // 본문은 1 KiB까지입니다.
    let (status, json) = post_ack(&hub.app, "dead-1", true, &vec![b'x'; 1025]).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{json:?}");
    assert_eq!(row_of(&hub.app, "dead-1").await["acked"], false);

    // 확인합니다. 본문의 내용은 보지 않습니다.
    let (status, json) = post_ack(&hub.app, "dead-1", true, br#"{"anything": "ignored"}"#).await;
    assert_eq!(status, StatusCode::OK, "{json:?}");
    let acked = json.expect("the session JSON");
    assert_eq!(acked["session_id"], "dead-1");
    assert_eq!(acked["acked"], true);
    assert!(acked["acked_at"].is_string());
    assert_eq!(acked["display_state"], "dead");
    let row = row_of(&hub.app, "dead-1").await;
    assert_eq!(row["acked"], true);
    assert_eq!(row["acked_at"], acked["acked_at"]);

    // 정확히 1 KiB는 받습니다(다시 확인해도 200).
    let (status, _) = post_ack(&hub.app, "dead-1", true, &vec![b'x'; 1024]).await;
    assert_eq!(status, StatusCode::OK);

    // 확인한 죽음은 입력 대기 뒤에 정렬됩니다.
    let (_, json, _) = get(&hub.app, "/api/v1/sessions").await;
    let json = json.expect("json");
    let ids: Vec<String> = json["sessions"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| row["session_id"].as_str().expect("id").to_owned())
        .collect();
    assert_eq!(
        ids,
        ["live-1", "dead-1"],
        "working comes before a confirmed death"
    );

    // GET은 받지 않습니다.
    let (status, _, _) = get(&hub.app, "/api/v1/sessions/dead-1/ack").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn a_new_event_clears_the_ack_over_http() {
    let hub = test_app();
    seed_live_and_dead(&hub.app).await;
    let (status, _) = post_ack(&hub.app, "dead-1", true, b"").await;
    assert_eq!(status, StatusCode::OK);
    // 밀린 spool에서 이 세션의 새 이벤트가 도착했습니다.
    post_ingest(
        &hub.app,
        &[envelope(
            5,
            "dead-1",
            "UserPromptSubmit",
            json!({"prompt_excerpt": "이어서"}),
        )],
    )
    .await;
    let row = row_of(&hub.app, "dead-1").await;
    assert_eq!(row["display_state"], "working");
    assert_eq!(row["acked"], false);
    assert_eq!(row["acked_at"], Value::Null);
    // 이제 다시 확인할 수 없습니다.
    let (status, _) = post_ack(&hub.app, "dead-1", true, b"").await;
    assert_eq!(status, StatusCode::CONFLICT);
}

// ---- §3 세션 상세 ----

#[tokio::test]
async fn session_detail_has_the_lineage_the_host_and_the_resume_command() {
    let hub = test_app();
    post_ingest(
        &hub.app,
        &[
            envelope(
                1,
                "old",
                "SessionStart",
                json!({"source": "startup", "session_title": "옛 세션"}),
            ),
            envelope(
                2,
                "old",
                "UserPromptSubmit",
                json!({"prompt_excerpt": "앞부분"}),
            ),
        ],
    )
    .await;
    let mut clear = envelope(3, "new", "SessionStart", json!({"source": "clear"}));
    clear.data = json!({"source": "clear"})
        .as_object()
        .cloned()
        .unwrap_or_default();
    post_ingest(&hub.app, &[clear]).await;

    let (status, json, text) = get(&hub.app, "/api/v1/sessions/new").await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let detail = json.expect("json");
    // 목록의 한 행과 같은 모양입니다.
    let listed = row_of(&hub.app, "new").await;
    for (key, value) in listed.as_object().expect("an object") {
        assert_eq!(&detail[key], value, "{key}");
    }
    assert_eq!(detail["parent_session_id"], "old");
    let lineage = detail["lineage"].as_array().expect("an array");
    assert_eq!(lineage.len(), 2);
    assert_eq!(lineage[0]["session_id"], "old", "the ancestor comes first");
    assert_eq!(lineage[0]["name"], "옛 세션");
    assert_eq!(lineage[0]["state"], "ended");
    assert_eq!(
        lineage[1],
        json!({
            "session_id": "new",
            "name": Value::Null,
            "state": "starting",
            "lineage_kind": "clear",
            "started_at": listed["started_at"],
            "ended_at": Value::Null,
        })
    );
    assert_eq!(detail["host"], "mac-b");
    assert_eq!(detail["host_info"]["name"], "mac-b");
    assert_eq!(detail["host_info"]["status"], "offline");
    assert_eq!(detail["host_info"]["live_sessions"], 1);
    assert_eq!(detail["resume_command"], "ssh mac-b 'claude --resume new'");
    // 세션 JSON에는 `acked`·`origin`이 있습니다.
    assert_eq!(detail["acked"], false);
    assert_eq!(detail["origin"], "events");

    let (status, json, _) = get(&hub.app, "/api/v1/sessions/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(error_message(&json).contains("nope"));
}

#[tokio::test]
async fn events_are_newest_first_paged_and_limited_to_the_whitelisted_fields() {
    let hub = test_app();
    post_ingest(
        &hub.app,
        &[
            envelope(
                1,
                "s1",
                "SessionStart",
                json!({"source": "startup", "model": "claude-sonnet-5-5"}),
            ),
            envelope(
                2,
                "s1",
                "UserPromptSubmit",
                json!({"prompt_excerpt": "앞부분", "prompt_id": "p-1", "permission_mode": "default"}),
            ),
            envelope(
                3,
                "s1",
                "PreToolUse",
                json!({"tool_name": "Bash", "tool_input": {"command": "SECRET-COMMAND"}}),
            ),
            envelope(
                4,
                "s1",
                "Notification",
                json!({"notification_type": "permission_prompt", "message": "알림 글"}),
            ),
            envelope(5, "s1", "StopFailure", json!({"error": "model_not_found"})),
            // 다른 세션의 이벤트는 섞이지 않습니다.
            envelope(6, "other", "Stop", json!({})),
        ],
    )
    .await;

    let (status, json, text) = get(&hub.app, "/api/v1/sessions/s1/events").await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let page = json.expect("json");
    assert_eq!(page["session_id"], "s1");
    assert_eq!(
        page["next_before_seq"],
        Value::Null,
        "everything fits one page"
    );
    let events = page["events"].as_array().expect("an array");
    assert_eq!(
        events
            .iter()
            .map(|e| e["seq"].as_u64().expect("seq"))
            .collect::<Vec<_>>(),
        [5, 4, 3, 2, 1],
        "newest first"
    );
    // 허용 목록의 필드만 나갑니다. `data`에 있지만 목록에 없는 키는 어디에도
    // 나오지 않습니다.
    let body = text;
    for never in [
        "SECRET-COMMAND",
        "tool_input",
        "prompt_id",
        "permission_mode",
        "알림 글",
    ] {
        assert!(!body.contains(never), "{never} leaked: {body}");
    }
    assert!(
        !body.contains("\"model\""),
        "model is not on the list: {body}"
    );
    let event = |seq: u64| {
        events
            .iter()
            .find(|e| e["seq"] == seq)
            .cloned()
            .unwrap_or_else(|| panic!("{seq} is missing"))
    };
    let notification = event(4);
    let mut keys: Vec<String> = notification
        .as_object()
        .expect("an object")
        .keys()
        .cloned()
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "agent_type",
            "error",
            "event",
            "notification_type",
            "prompt_excerpt",
            "prompt_kind",
            "reason",
            "received_at",
            "seq",
            "source",
            "tool_name",
            "ts",
        ]
    );
    assert_eq!(event(4)["notification_type"], "permission_prompt");
    assert_eq!(event(4)["tool_name"], Value::Null);
    assert_eq!(event(5)["error"], "model_not_found");
    assert_eq!(event(3)["tool_name"], "Bash");
    assert_eq!(event(2)["prompt_excerpt"], "앞부분");
    assert_eq!(event(1)["source"], "startup");
    assert!(Timestamp::parse(event(1)["received_at"].as_str().expect("a time")).is_ok());

    // 쪽 나누기: 2건씩.
    let (_, json, _) = get(&hub.app, "/api/v1/sessions/s1/events?limit=2").await;
    let page = json.expect("json");
    let seqs = |page: &Value| -> Vec<u64> {
        page["events"]
            .as_array()
            .expect("an array")
            .iter()
            .map(|e| e["seq"].as_u64().expect("seq"))
            .collect()
    };
    assert_eq!(seqs(&page), [5, 4]);
    assert_eq!(page["next_before_seq"], 4);
    let (_, json, _) = get(&hub.app, "/api/v1/sessions/s1/events?limit=2&before_seq=4").await;
    let page = json.expect("json");
    assert_eq!(seqs(&page), [3, 2]);
    assert_eq!(page["next_before_seq"], 2);
    let (_, json, _) = get(&hub.app, "/api/v1/sessions/s1/events?limit=2&before_seq=2").await;
    let page = json.expect("json");
    assert_eq!(seqs(&page), [1]);
    assert_eq!(page["next_before_seq"], Value::Null);

    // 상한과 잘못된 값입니다.
    let (_, json, _) = get(&hub.app, "/api/v1/sessions/s1/events?limit=5000").await;
    assert_eq!(
        json.expect("json")["events"]
            .as_array()
            .expect("rows")
            .len(),
        5
    );
    for (query, needle) in [
        ("limit=0", "at least 1"),
        ("limit=abc", "whole number"),
        ("before_seq=soon", "whole number"),
        ("limit=1&limit=2", "more than once"),
    ] {
        let (status, json, _) = get(&hub.app, &format!("/api/v1/sessions/s1/events?{query}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        assert!(error_message(&json).contains(needle), "{query} -> {json:?}");
    }
    // 없는 세션입니다.
    let (status, _, _) = get(&hub.app, "/api/v1/sessions/nope/events").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// ---- §4 목록 ----

#[tokio::test]
async fn the_sessions_response_lists_projects_and_the_new_row_fields() {
    let hub = test_app();
    heartbeat(
        &hub.app,
        json!([{
            "pid": PID, "proc_start": PROC_START, "exe": "claude", "session_id": "found",
            "registry_status": "idle", "name": "발견된 세션", "entrypoint": "claude-desktop",
            "cwd": "/Users/alice/working/apps/project-a",
        }]),
    )
    .await;
    post_ingest(
        &hub.app,
        &[envelope(
            1,
            "done",
            "SessionEnd",
            json!({"reason": "other"}),
        )],
    )
    .await;
    let mut elsewhere = envelope(2, "docs", "SessionEnd", json!({"reason": "other"}));
    elsewhere.session_id = "docs".to_owned();
    elsewhere.seq = 2;
    elsewhere.cwd = "/Users/alice/Documents/Reports/2026".to_owned();
    post_ingest(&hub.app, &[elsewhere]).await;

    let (status, json, _) = get(&hub.app, "/api/v1/sessions").await;
    assert_eq!(status, StatusCode::OK);
    let json = json.expect("json");
    let found = &json["sessions"][0];
    assert_eq!(found["session_id"], "found");
    assert_eq!(found["origin"], "heartbeat");
    assert_eq!(found["last_event_at"], Value::Null);
    assert_eq!(found["acked"], false);
    assert_eq!(found["display_state"], "waiting_input");
    // 끝난 세션은 목록에 없지만 프로젝트 선택지에는 있습니다.
    assert_eq!(json["sessions"].as_array().expect("rows").len(), 1);
    let mut projects: Vec<String> = json["projects"]
        .as_array()
        .expect("projects")
        .iter()
        .map(|p| p.as_str().expect("a project").to_owned())
        .collect();
    projects.sort();
    assert_eq!(
        projects,
        ["~/Documents/Reports", "~/working/apps/project-a"]
    );
}

// ---- §5 알림 기록 ----

#[tokio::test]
async fn the_notifications_history_is_empty_when_notifications_are_off() {
    let hub = test_app();
    let (status, json, _) = get(&hub.app, "/api/v1/notifications").await;
    assert_eq!(status, StatusCode::OK);
    let json = json.expect("json");
    assert_eq!(json["notifications"], json!([]));
    assert!(Timestamp::parse(json["server_time"].as_str().expect("a time")).is_ok());
}

#[tokio::test]
async fn the_notifications_history_never_shows_a_url() {
    let hub = test_app();
    // 행을 직접 넣습니다. 보내는 작업자가 실제로 행을 넣는 시험은 `tests/notify.rs`에
    // 있습니다. 여기서는 읽는 쪽이 주소를 걸러는지만 봅니다.
    {
        let conn = rusqlite::Connection::open(&hub.db).expect("open the database");
        conn.execute("INSERT INTO hosts (host_id, name) VALUES (1, 'mac-b')", [])
            .expect("host");
        for (episode, kind, status, error) in [
            ("dead:s1:t", "dead", "sent", None),
            (
                "dead:s2:t",
                "dead",
                "failed",
                Some("HTTP 500 Internal Server Error"),
            ),
            (
                "offline:mac-b:t",
                "offline",
                "failed",
                Some("request failed for http://127.0.0.1:1/hooks/SECRET-PATH"),
            ),
            ("summary:0", "summary", "suppressed", None),
        ] {
            let error: Option<&str> = error;
            conn.execute(
                "INSERT INTO notifications (episode, kind, session_id, host_id, created_at, status, attempts, last_error, sent_at)
                 VALUES (?1, ?2, ?3, 1, '2026-12-05T00:00:00.000Z', ?4, 4, ?5,
                         CASE WHEN ?4 = 'sent' THEN '2026-12-05T00:00:05.000Z' END)",
                rusqlite::params![episode, kind, if kind.starts_with("dead") { Some("s1") } else { None::<&str> }, status, error],
            )
            .expect("a row");
        }
    }
    let (status, json, text) = get(&hub.app, "/api/v1/notifications").await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let json = json.expect("json");
    let rows = json["notifications"].as_array().expect("rows");
    assert_eq!(rows.len(), 4, "newest first");
    assert_eq!(rows[0]["kind"], "summary");
    assert_eq!(rows[0]["status"], "suppressed");
    assert_eq!(rows[1]["kind"], "offline");
    assert_eq!(rows[1]["host"], "mac-b");
    // 주소가 들어 있던 오류는 걸러집니다.
    assert_eq!(rows[1]["last_error"], "request failed for [url]");
    assert_eq!(
        rows[2]["last_error"], "HTTP 500 Internal Server Error",
        "상태 코드는 그대로 보입니다"
    );
    assert_eq!(rows[2]["attempts"], 4);
    assert_eq!(rows[2]["sent_at"], Value::Null);
    assert_eq!(rows[3]["status"], "sent");
    assert!(rows[3]["sent_at"].is_string());
    assert_eq!(rows[3]["session_id"], "s1");
    assert_eq!(rows[3]["last_error"], Value::Null);
    assert!(!text.contains("SECRET-PATH"), "{text}");
    assert!(!text.contains("://"), "{text}");

    // 건수를 정할 수 있습니다.
    let (_, json, _) = get(&hub.app, "/api/v1/notifications?limit=2").await;
    assert_eq!(
        json.expect("json")["notifications"]
            .as_array()
            .expect("rows")
            .len(),
        2
    );
    let (status, json, _) = get(&hub.app, "/api/v1/notifications?limit=0").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(error_message(&json).contains("limit"));
}

#[tokio::test]
async fn a_hub_with_notify_configured_serves_the_same_endpoints() {
    // `serve`가 `[notify]` 표를 읽고(비밀 파일 권한까지) 뜨는지 봅니다. sink가 없어도
    // 알림 기록은 쌓입니다.
    let dir = tempfile::tempdir().expect("temp dir");
    let db = dir.path().join("hub.db");
    let config = ccwatch_hub::HubConfig::from_toml(&format!(
        "db = '{}'\n[notify]\napproval_after = '1s'\n[[hosts]]\nname = 'mac-b'\ntoken_sha256 = '{}'\n",
        db.display(),
        sha256_hex(TOKEN_MAC_B)
    ))
    .expect("a valid config");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the loopback address");
    let options = ccwatch_hub::HubOptions {
        approval_interval: std::time::Duration::from_millis(50),
        ..ccwatch_hub::HubOptions::default()
    };
    let handle = ccwatch_hub::serve(listener, config, options)
        .await
        .expect("the hub starts");
    let base = format!("http://{}", handle.local_addr);
    let client = reqwest::Client::new();

    // 세션을 승인 대기로 둡니다. 1초 뒤 알림 행이 생깁니다(sink가 없어 바로 sent).
    let events = [envelope(
        1,
        "s1",
        "PermissionRequest",
        json!({"tool_name": "Bash"}),
    )];
    let response = client
        .post(format!("{base}/api/v1/ingest"))
        .bearer_auth(TOKEN_MAC_B)
        .json(&ingest_body(&events))
        .send()
        .await
        .expect("the hub answers");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let response = client
        .post(format!("{base}/api/v1/heartbeat"))
        .bearer_auth(TOKEN_MAC_B)
        .json(&heartbeat_body(json!([])))
        .send()
        .await
        .expect("the hub answers");
    assert_eq!(response.status(), reqwest::StatusCode::OK);

    let mut rows = Vec::new();
    for _ in 0..100 {
        let history: Value = client
            .get(format!("{base}/api/v1/notifications"))
            .send()
            .await
            .expect("the history")
            .json()
            .await
            .expect("json");
        rows = history["notifications"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        // 행은 승인 대기 티커가 `pending`으로 넣고, 보내는 작업자가 이어서 `sent`로
        // 바꿉니다. 둘 사이의 찰나에 읽으면 아직 `pending`입니다. 끝 상태까지
        // 기다립니다.
        if rows.first().is_some_and(|row| row["status"] != "pending") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["kind"], "approval");
    assert_eq!(rows[0]["status"], "sent", "no sinks means nothing to send");
    handle.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hub_refuses_to_start_when_a_secret_file_is_too_open() {
    let dir = tempfile::tempdir().expect("temp dir");
    let db = dir.path().join("hub.db");
    let secret = dir.path().join("webhook-url");
    // `fs::write`는 0644로 만듭니다.
    std::fs::write(&secret, "http://127.0.0.1:1/hooks/SECRET-PATH").expect("the secret");
    let config = ccwatch_hub::HubConfig::from_toml(&format!(
        "db = '{}'\n[notify]\n[[notify.sinks]]\nkind = 'webhook'\nurl_file = '{}'\n[[hosts]]\nname = 'mac-b'\ntoken_sha256 = '{}'\n",
        db.display(),
        secret.display(),
        sha256_hex(TOKEN_MAC_B)
    ))
    .expect("the config parses");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the loopback address");
    let started = ccwatch_hub::serve(listener, config, ccwatch_hub::HubOptions::default()).await;
    let err = match started {
        // 잘못 떠버렸다면 깔끔히 멈춘 뒤 실패로 알립니다.
        Ok(handle) => {
            let _ = handle.stop().await;
            panic!("a loose secret file must stop the hub");
        }
        Err(err) => err,
    };
    let text = err.to_string();
    assert!(
        text.contains("0644") && text.contains("chmod 600"),
        "{text}"
    );
    assert!(!text.contains("SECRET"), "{text}");
    // 데이터베이스 파일도 만들지 않습니다(비밀을 먼저 읽습니다).
    assert!(
        !db.exists(),
        "nothing is opened before the secrets are checked"
    );
}
