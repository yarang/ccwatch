//! 세션 사이 메시지 경로 HTTP 통합 테스트 (M9 1단계, docs/tasks/m9.md §1).
//!
//! 라우터에 `oneshot`으로 요청을 보내 `GET /api/v1/links`, `GET /api/v1/activity`, 그리고
//! SSE `activity` 스트림의 계약을 확인합니다.

use std::path::PathBuf;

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
use ccwatch_hub::AppState;
use ccwatch_hub::HostEntry;
use ccwatch_hub::Store;
use ccwatch_hub::app;
use ccwatch_hub::links::LINKS_MAX;
use ccwatch_hub::sha256_hex;
use rusqlite::Connection;
use serde_json::Value;
use serde_json::json;
use time::Duration;
use tokio::sync::watch;
use tower::ServiceExt;

const TOKEN_MAC_B: &str = "token-for-mac-b";
const TOKEN_MAC_C: &str = "token-for-mac-c";
const PID: u32 = 22_380;
const PROC_START: &str = "2024-12-01T16:24:02Z";
const DAY: i64 = 86_400;
const PROJECT_A: &str = "/Users/alice/working/apps/project-a";
const CCWATCH: &str = "/Users/alice/working/tools/ccwatch";

fn registered_hosts() -> Vec<HostEntry> {
    [("mac-b", TOKEN_MAC_B), ("mac-c", TOKEN_MAC_C)]
        .into_iter()
        .map(|(name, token)| HostEntry {
            name: name.to_owned(),
            token_sha256: sha256_hex(token),
        })
        .collect()
}

fn at(secs: i64) -> Timestamp {
    Timestamp::from_unix_secs(secs).expect("valid")
}

struct TestApp {
    _dir: tempfile::TempDir,
    db: PathBuf,
    app: Router,
    state: AppState,
}

fn test_app() -> TestApp {
    let dir = tempfile::tempdir().expect("temp dir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db, Duration::minutes(30)).expect("open");
    let (_tx, rx) = watch::channel(false);
    let state = AppState::new(store, registered_hosts(), rx);
    let router = app(state.clone());
    TestApp {
        _dir: dir,
        db,
        app: router,
        state,
    }
}

async fn get_json(app: &Router, uri: &str) -> (StatusCode, Value) {
    let response = app
        .clone()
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
    let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024)
        .await
        .expect("body");
    let json = serde_json::from_slice(&bytes).expect("json");
    (status, json)
}

async fn post_agent(app: &Router, uri: &str, token: &str, body: Value) -> StatusCode {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .expect("request"),
        )
        .await
        .expect("response");
    response.status()
}

fn envelope(
    host: &str,
    seq: u64,
    session: &str,
    event: &str,
    ts: Timestamp,
    data: Value,
    cwd: &str,
) -> Envelope {
    Envelope {
        v: ENVELOPE_VERSION,
        provider: PROVIDER.to_owned(),
        host: host.to_owned(),
        seq,
        ts,
        claude_pid: Some(PID),
        proc_start: Timestamp::parse(PROC_START).ok(),
        parent_claude_pid: None,
        parent_proc_start: None,
        entrypoint: None,
        event: event.to_owned(),
        session_id: session.to_owned(),
        cwd: cwd.to_owned(),
        data: data.as_object().cloned().unwrap_or_default(),
    }
}

async fn send_ingest(app: &Router, host: &str, token: &str, events: Vec<Envelope>) {
    let body = serde_json::to_value(IngestBody {
        host: host.to_owned(),
        events,
    })
    .expect("json");
    assert_eq!(
        post_agent(app, "/api/v1/ingest", token, body).await,
        StatusCode::OK
    );
}

async fn send_heartbeat(app: &Router, host: &str, token: &str, processes: Value) {
    let body = json!({
        "v": HEARTBEAT_VERSION,
        "host": host,
        "ts": Timestamp::now().to_string(),
        "agent_version": "0.1.0",
        "capabilities": {"remote_actions": [], "tmux": false},
        "processes": processes,
    });
    assert_eq!(
        post_agent(app, "/api/v1/heartbeat", token, body).await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn links_endpoint_supports_range_validation_session_filter_names_and_hosts() {
    let hub = test_app();
    let now = Timestamp::now().unix_timestamp();

    // 세션 두 개를 서로 다른 기기에 등록합니다.
    send_heartbeat(
        &hub.app,
        "mac-b",
        TOKEN_MAC_B,
        json!([{
            "pid": 1001,
            "proc_start": PROC_START,
            "exe": "claude",
            "session_id": "s-sender",
            "name": "보내는 세션",
            "registry_status": "working",
            "cwd": PROJECT_A,
            "entrypoint": "claude-desktop",
        }]),
    )
    .await;
    send_heartbeat(
        &hub.app,
        "mac-c",
        TOKEN_MAC_C,
        json!([{
            "pid": 2001,
            "proc_start": PROC_START,
            "exe": "claude",
            "session_id": "s-receiver",
            "name": "받는 세션",
            "registry_status": "working",
            "cwd": CCWATCH,
            "entrypoint": "claude-desktop",
        }]),
    )
    .await;

    // 1) 보낸 세션의 SendMessage (지금 - 60초) → 받는 세션의 UserPromptSubmit (지금 - 59초).
    send_ingest(
        &hub.app,
        "mac-b",
        TOKEN_MAC_B,
        vec![envelope(
            "mac-b",
            1,
            "s-sender",
            "PreToolUse",
            at(now - 60),
            json!({"tool_name": "SendMessage"}),
            PROJECT_A,
        )],
    )
    .await;
    send_ingest(
        &hub.app,
        "mac-c",
        TOKEN_MAC_C,
        vec![
            envelope(
                "mac-c",
                1,
                "s-receiver",
                "UserPromptSubmit",
                at(now - 59),
                json!({
                    "prompt_excerpt": "<cross-session-message from=\"local_1\" from-name=\"보내는 세션\">\nPRIVATE_BODY_NEVER_EMIT"
                }),
                CCWATCH,
            ),
            // 2) 외부 노드(bridge)에서 온 메시지 (지금 - 10초, 최신).
            envelope(
                "mac-c",
                2,
                "s-other",
                "UserPromptSubmit",
                at(now - 10),
                json!({
                    "prompt_excerpt": "<cross-session-message from=\"bridge:session_remote\" from-name=\"원격 세션\" from-mode=\"prompting\">\nPRIVATE_BODY_2"
                }),
                CCWATCH,
            ),
        ],
    )
    .await;

    // 기본 조회(최근 24시간): 최신순 2건, 본문 없음, 표시 이름·기기 이름 포함.
    let (status, body) = get_json(&hub.app, "/api/v1/links").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["truncated"], false);
    let links = body["links"].as_array().expect("links array");
    assert_eq!(links.len(), 2);

    // 최신 행(외부 노드): sender_session·sender_name·sender_host는 모두 null.
    assert_eq!(links[0]["receiver_session"], "s-other");
    assert_eq!(links[0]["receiver_name"], "ccwatch · s-other");
    assert_eq!(links[0]["receiver_host"], "mac-c");
    assert_eq!(links[0]["sender_session"], Value::Null);
    assert_eq!(links[0]["sender_name"], Value::Null);
    assert_eq!(links[0]["sender_host"], Value::Null);
    assert_eq!(links[0]["sender_label"], "원격 세션");
    assert_eq!(links[0]["sender_kind"], "bridge");
    assert_eq!(links[0]["matched_by"], "none");

    // 앞선 행(세션 간 매칭): 양쪽 표시 이름과 기기 이름 모두 채워짐.
    assert_eq!(links[1]["receiver_session"], "s-receiver");
    assert_eq!(links[1]["receiver_name"], "받는 세션");
    assert_eq!(links[1]["receiver_host"], "mac-c");
    assert_eq!(links[1]["sender_session"], "s-sender");
    assert_eq!(links[1]["sender_name"], "보내는 세션");
    assert_eq!(links[1]["sender_host"], "mac-b");
    assert_eq!(links[1]["sender_label"], "보내는 세션");
    assert_eq!(links[1]["sender_kind"], "session");
    assert_eq!(links[1]["matched_by"], "name+tool");

    // 개인정보: 본문 문자열이 응답 어디에도 없습니다.
    let text = body.to_string();
    assert!(!text.contains("PRIVATE_BODY_NEVER_EMIT"));
    assert!(!text.contains("PRIVATE_BODY_2"));

    // `session` 필터는 보낸 쪽·받는 쪽 양쪽 모두 일치합니다.
    let (s1, by_sender) = get_json(&hub.app, "/api/v1/links?session=s-sender").await;
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(by_sender["links"].as_array().expect("arr").len(), 1);
    assert_eq!(by_sender["links"][0]["receiver_session"], "s-receiver");

    let (s2, by_receiver) = get_json(&hub.app, "/api/v1/links?session=s-receiver").await;
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(by_receiver["links"].as_array().expect("arr").len(), 1);
    assert_eq!(by_receiver["links"][0]["sender_session"], "s-sender");

    // 7일 초과 → 400 `range_too_long`, 거꾸로 → 400 `inverted_range`, 잘못된 시각 → 400.
    let (s_long, err_long) = get_json(
        &hub.app,
        "/api/v1/links?from=2026-12-01T00:00:00Z&to=2026-12-08T00:00:01Z",
    )
    .await;
    assert_eq!(s_long, StatusCode::BAD_REQUEST);
    assert_eq!(err_long["error"], "range_too_long");

    let (s_exact, _) = get_json(
        &hub.app,
        "/api/v1/links?from=2026-12-01T00:00:00Z&to=2026-12-08T00:00:00Z",
    )
    .await;
    assert_eq!(s_exact, StatusCode::OK);

    let (s_inv, err_inv) = get_json(
        &hub.app,
        "/api/v1/links?from=2026-12-08T00:00:00Z&to=2026-12-01T00:00:00Z",
    )
    .await;
    assert_eq!(s_inv, StatusCode::BAD_REQUEST);
    assert_eq!(err_inv["error"], "inverted_range");

    let (s_bad, err_bad) = get_json(&hub.app, "/api/v1/links?from=not-a-time").await;
    assert_eq!(s_bad, StatusCode::BAD_REQUEST);
    assert_eq!(err_bad["error"], "invalid_from");
}

#[tokio::test]
async fn links_endpoint_caps_at_5000_rows_and_sets_truncated_flag() {
    let hub = test_app();
    // 5,001건을 SQL로 직접 넣어 상한(5,000)과 `truncated` 플래그를 확인합니다.
    let base = Timestamp::now().unix_timestamp() - 6_000;
    {
        let mut conn = Connection::open(&hub.db).expect("open db");
        let tx = conn.transaction().expect("tx");
        tx.execute("INSERT INTO hosts (host_id, name) VALUES (1, 'mac-b')", [])
            .expect("host");
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO session_links
                     (ts, receiver_session, sender_session, sender_label, sender_kind,
                      sender_ref, matched_by, receiver_host_id, receiver_event_seq)
                     VALUES (?1, 'rx', NULL, 'lbl', 'local', 'local_x', 'none', 1, ?2)",
                )
                .expect("prepare");
            for i in 0..=(LINKS_MAX as i64) {
                stmt.execute(rusqlite::params![at(base + i).to_string(), i + 1])
                    .expect("insert");
            }
        }
        tx.commit().expect("commit");
    }

    let uri = format!(
        "/api/v1/links?from={}&to={}",
        at(base - 10),
        at(base + (LINKS_MAX as i64) + 10)
    );
    let (status, body) = get_json(&hub.app, &uri).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["truncated"], true);
    let links = body["links"].as_array().expect("links");
    assert_eq!(links.len(), LINKS_MAX);
    // 최신순이므로 맨 앞이 마지막 행(base + 5000), 맨 뒤가 두 번째 행(base + 1)입니다.
    assert_eq!(links[0]["ts"], at(base + LINKS_MAX as i64).to_string());
    assert_eq!(links[LINKS_MAX - 1]["ts"], at(base + 1).to_string());
}

#[tokio::test]
async fn activity_endpoint_and_sse_emit_session_message_and_upgrade_with_same_link_id() {
    let hub = test_app();
    let now = Timestamp::now().unix_timestamp();
    let mut sse = hub.state.store().subscribe();

    send_heartbeat(
        &hub.app,
        "mac-b",
        TOKEN_MAC_B,
        json!([{
            "pid": 1001,
            "proc_start": PROC_START,
            "exe": "claude",
            "session_id": "rx-s",
            "name": "받는 세션",
            "registry_status": "working",
            "cwd": CCWATCH,
            "entrypoint": "claude-desktop",
        }]),
    )
    .await;

    // 1) 받는 쪽 먼저 도착 → SSE에 `user`와 `session_message(none)` 둘 다 발행.
    send_ingest(
        &hub.app,
        "mac-b",
        TOKEN_MAC_B,
        vec![envelope(
            "mac-b",
            1,
            "rx-s",
            "UserPromptSubmit",
            at(now - 20),
            json!({
                "prompt_excerpt": "<cross-session-message from=\"local_1\" from-name=\"늦은 보낸 세션\">\nSECRET_SSE_BODY"
            }),
            CCWATCH,
        )],
    )
    .await;

    let mut initial = Vec::new();
    while let Ok(msg) = sse.try_recv() {
        if msg.event == "activity" {
            initial.push(serde_json::from_str::<Value>(&msg.data).expect("json"));
        }
    }
    assert!(initial.iter().any(|v| v["kind"] == "user"));
    let first_link = initial
        .iter()
        .find(|v| v["kind"] == "session_message")
        .expect("initial session_message");
    let link_id = first_link["link_id"].as_i64().expect("link_id");
    assert_eq!(first_link["session_id"], "rx-s");
    assert_eq!(first_link["matched_by"], "none");
    assert!(!first_link.to_string().contains("SECRET_SSE_BODY"));

    // 2) 보낸 세션이 다른 기기에서 늦게 도착 → 같은 `link_id`로 새 `session_message` SSE 발행.
    send_heartbeat(
        &hub.app,
        "mac-c",
        TOKEN_MAC_C,
        json!([{
            "pid": 2001,
            "proc_start": PROC_START,
            "exe": "claude",
            "session_id": "tx-s",
            "name": "늦은 보낸 세션",
            "registry_status": "working",
            "cwd": PROJECT_A,
            "entrypoint": "claude-desktop",
        }]),
    )
    .await;
    send_ingest(
        &hub.app,
        "mac-c",
        TOKEN_MAC_C,
        vec![envelope(
            "mac-c",
            1,
            "tx-s",
            "PreToolUse",
            at(now - 21),
            json!({"tool_name": "SendMessage"}),
            PROJECT_A,
        )],
    )
    .await;

    let mut upgraded = Vec::new();
    while let Ok(msg) = sse.try_recv() {
        if msg.event == "activity" {
            upgraded.push(serde_json::from_str::<Value>(&msg.data).expect("json"));
        }
    }
    let second_link = upgraded
        .iter()
        .find(|v| v["kind"] == "session_message")
        .expect("upgraded session_message");
    assert_eq!(second_link["link_id"].as_i64(), Some(link_id));
    assert_eq!(second_link["session_id"], "rx-s");
    assert_eq!(second_link["sender_session"], "tx-s");
    assert_eq!(second_link["matched_by"], "name+tool");

    // 3) `GET /api/v1/activity?session=rx-s`에 기존 `user`와 격상된 `session_message`가 모두 들어 있습니다.
    let uri = format!(
        "/api/v1/activity?from={}&to={}&session=rx-s",
        at(now - DAY / 24),
        at(now + 10)
    );
    let (status, act) = get_json(&hub.app, &uri).await;
    assert_eq!(status, StatusCode::OK);
    let items = act["items"].as_array().expect("items");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["kind"], "user");
    assert_eq!(items[1]["kind"], "session_message");
    assert_eq!(items[1]["link_id"].as_i64(), Some(link_id));
    assert_eq!(items[1]["session_id"], "rx-s");
    assert_eq!(items[1]["receiver_session"], "rx-s");
    assert_eq!(items[1]["sender_session"], "tx-s");
    assert_eq!(items[1]["sender_label"], "늦은 보낸 세션");
    assert_eq!(items[1]["sender_kind"], "session");
    assert_eq!(items[1]["matched_by"], "name+tool");
    assert!(!items[1].to_string().contains("SECRET_SSE_BODY"));
}
