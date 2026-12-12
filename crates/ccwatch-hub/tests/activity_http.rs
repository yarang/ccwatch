//! 활동 데이터 HTTP 계약 통합 테스트 (docs/tasks/m7.md §1.3–§1.4).
//!
//! 라우터에 `oneshot`으로 요청을 보냅니다. 데이터베이스는 임시 디렉터리에
//! 있습니다. 순수 함수의 규칙은 `activity` 모듈이, DB에서 읽은 행의 이어짐은
//! `store::m7_tests`가 따로 검증합니다. 여기서는 끝점의 모양(응답의 키와 차례),
//! 창의 경계, 걸러내기, 오류 코드, 상한을 봅니다. SSE `activity` 이벤트가 실제
//! 스트림에 나가는지는 `tests/hub_http.rs`가 봅니다.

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
use ccwatch_hub::sha256_hex;
use serde_json::Value;
use serde_json::json;
use tokio::sync::watch;
use tower::ServiceExt;

const TOKEN_MAC_B: &str = "token-for-mac-b";
const TOKEN_MAC_C: &str = "token-for-mac-c";
const PID: u32 = 22_380;
/// 프로세스 시작 시각입니다: 2024-12-01T16:24:02Z.
const T0: i64 = 1_733_070_242;
const PROC_START: &str = "2024-12-01T16:24:02Z";
/// 첫 이벤트가 지금으로부터 몇 초 전인지입니다. 기본 기간(10분) 안입니다.
const RECENT: i64 = 300;
const DAY: i64 = 86_400;
const PROJECT_A: &str = "/Users/alice/working/apps/project-a";
const PROJECT_A_NAME: &str = "~/working/apps/project-a";
const CCWATCH: &str = "/Users/alice/working/tools/ccwatch";
const CCWATCH_PROJECT: &str = "~/working/tools/ccwatch";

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

/// 기기 `host`의 봉투입니다. 이벤트 시각은 `base + seq`초입니다.
fn envelope_at(
    base: i64,
    seq: u64,
    session: &str,
    event: &str,
    data: Value,
    host: &str,
    cwd: &str,
) -> Envelope {
    Envelope {
        v: ENVELOPE_VERSION,
        provider: PROVIDER.to_owned(),
        host: host.to_owned(),
        seq,
        ts: at(base + i64::try_from(seq).expect("small")),
        claude_pid: Some(PID),
        proc_start: Timestamp::from_unix_secs(T0),
        parent_claude_pid: None,
        parent_proc_start: None,
        entrypoint: None,
        event: event.to_owned(),
        session_id: session.to_owned(),
        cwd: cwd.to_owned(),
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

/// 요청 하나를 보내 (상태, JSON 본문)를 돌려줍니다.
async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Option<Value>) {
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
    let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024)
        .await
        .expect("a body");
    let json = serde_json::from_slice(&bytes).ok();
    (status, json)
}

/// 토큰 없이 `GET`을 보내 (상태, JSON 본문)를 돌려줍니다.
async fn get(app: &Router, uri: &str) -> (StatusCode, Option<Value>) {
    call(app, Method::GET, uri, None, None).await
}

async fn post_ingest(app: &Router, token: &str, body: Value) -> StatusCode {
    call(app, Method::POST, "/api/v1/ingest", Some(token), Some(body))
        .await
        .0
}

async fn heartbeat(app: &Router, token: &str, host: &str) -> StatusCode {
    call(
        app,
        Method::POST,
        "/api/v1/heartbeat",
        Some(token),
        Some(heartbeat_body(host, json!([alive_process()]))),
    )
    .await
    .0
}

/// 400이어야 하는 요청의 오류 코드입니다.
async fn refused(app: &Router, query: &str) -> String {
    let (status, json) = get(app, &format!("/api/v1/activity{query}")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{query:?}: {json:?}");
    json.as_ref()
        .and_then(|json| json["error"].as_str())
        .unwrap_or_default()
        .to_owned()
}

/// 200이어야 하는 요청의 JSON 본문입니다. `query`는 `?`로 시작합니다.
async fn listed(app: &Router, query: &str) -> Value {
    let (status, json) = get(app, &format!("/api/v1/activity{query}")).await;
    assert_eq!(status, StatusCode::OK, "{query:?}: {json:?}");
    json.expect("json")
}

/// RFC 3339 시각을 유닉스 시각(초)으로 읽습니다.
fn secs(text: &str) -> i64 {
    Timestamp::parse(text)
        .expect("an RFC 3339 time")
        .unix_timestamp()
}

/// 질의 문자열에 넣을 시각입니다. `:`는 percent 표기로 적습니다.
fn query_time(at: Timestamp) -> String {
    at.to_string().replace(':', "%3A")
}

/// `from`·`to`가 있는 질의입니다. 시각은 유닉스 초입니다.
fn range(from: i64, to: i64) -> String {
    format!("?from={}&to={}", query_time(at(from)), query_time(at(to)))
}

/// 기간을 정한 끝점의 주소입니다([`range`] 참고).
fn window(from: i64, to: i64) -> String {
    format!("/api/v1/activity{}", range(from, to))
}

/// 질의에 넣을 프로젝트 이름입니다(`~`와 `/`는 percent 표기).
fn query_project(project: &str) -> String {
    project.replace('~', "%7E").replace('/', "%2F")
}

/// 응답의 키들입니다(차례대로).
fn keys(json: &Value) -> Vec<&str> {
    json.as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect()
}

/// 항목을 (시각, `seq`, 세션, 종류, 값의 키, 값)으로 옮깁니다. 시각은 유닉스 초입니다.
type Item = (i64, u64, String, String, Option<String>, Option<String>);

fn items(json: &Value) -> Vec<Item> {
    json["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| {
            let value = ["text", "tool", "agent_type", "source", "reason"]
                .into_iter()
                .find(|key| item.get(*key).is_some());
            (
                secs(item["at"].as_str().expect("a time")),
                u64::try_from(item["seq"].as_i64().expect("a seq")).expect("small"),
                item["session_id"].as_str().expect("a session").to_owned(),
                item["kind"].as_str().expect("a kind").to_owned(),
                value.map(str::to_owned),
                value.and_then(|key| item[key].as_str()).map(str::to_owned),
            )
        })
        .collect()
}

/// 항목을 (기준 시각부터의 초, `seq`, 세션)으로 옮깁니다.
fn brief(json: &Value, base: i64) -> Vec<(i64, u64, String)> {
    items(json)
        .into_iter()
        .map(|(at, seq, session, _, _, _)| (at - base, seq, session))
        .collect()
}

/// 응답에 실린 세션 id들입니다(차례대로).
fn sessions(json: &Value) -> Vec<&str> {
    json["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .map(|session| session["session_id"].as_str().expect("an id"))
        .collect()
}

/// 응답에서 세션 id의 행입니다.
fn session<'a>(json: &'a Value, id: &str) -> &'a Value {
    json["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .find(|session| session["session_id"] == id)
        .unwrap_or_else(|| panic!("no session {id} in {:?}", sessions(json)))
}

/// 세션 셋의 봉투들입니다(기준 시각 `base`, 봉투의 시각은 `base + seq`). 차례대로
/// `mac-b` 것과 `mac-c` 것입니다.
///
/// ```text
/// mac-b   seq 1 SessionStart(+1)  2 UserPromptSubmit(+2)  3 PreToolUse(+3)
///         seq 4 PostToolUse(+4, 항목 아님)      5 SessionEnd(+5, s-ended)
/// mac-c   seq 1 UserPromptSubmit(+1, m-one)
/// ```
///
/// `mac-b`에는 이름 있는 작업 중인 세션과 끝난 세션, `mac-c`에는 다른 프로젝트의
/// 세션이 있습니다.
fn seed(base: i64) -> [Vec<Envelope>; 2] {
    let mac_b = |seq: u64, session: &str, event: &str, data: Value| {
        envelope_at(base, seq, session, event, data, "mac-b", PROJECT_A)
    };
    [
        vec![
            mac_b(
                1,
                "s-working",
                "SessionStart",
                json!({"source": "startup", "session_title": "타이틀"}),
            ),
            mac_b(
                2,
                "s-working",
                "UserPromptSubmit",
                json!({"prompt_excerpt": "진행 상황 알려줘"}),
            ),
            mac_b(3, "s-working", "PreToolUse", json!({"tool_name": "Bash"})),
            // 항목이 아닌 이벤트는 응답에 없습니다.
            mac_b(4, "s-working", "PostToolUse", json!({"tool_name": "Bash"})),
            mac_b(5, "s-ended", "SessionEnd", json!({"reason": "exit"})),
        ],
        vec![envelope_at(
            base,
            1,
            "m-one",
            "UserPromptSubmit",
            json!({"prompt_excerpt": "mac-c 프롬프트"}),
            "mac-c",
            CCWATCH,
        )],
    ]
}

/// 세션 셋을 넣고 그 기준 시각(유닉스 초)을 돌려줍니다.
async fn seeded(hub: &TestApp) -> i64 {
    let base = Timestamp::now().unix_timestamp() - RECENT;
    let [mac_b, mac_c] = seed(base);
    assert_eq!(
        post_ingest(&hub.app, TOKEN_MAC_B, ingest_body("mac-b", &mac_b)).await,
        StatusCode::OK
    );
    assert_eq!(
        post_ingest(&hub.app, TOKEN_MAC_C, ingest_body("mac-c", &mac_c)).await,
        StatusCode::OK
    );
    base
}

/// 두 기기를 `online`으로 두고, 접속 전이를 세션 전이보다 앞으로 옮깁니다. 접속
/// 전이의 시각은 허브 시계라 이벤트(기기 시계)보다 늦게 적힙니다. 옮기지 않으면
/// 창의 시작에서 기기가 아직 연결된 적이 없는 것으로 보여 상태가 모두 `unknown`입니다.
async fn seed_online(hub: &TestApp, base: i64) {
    for (token, host) in [(TOKEN_MAC_B, "mac-b"), (TOKEN_MAC_C, "mac-c")] {
        assert_eq!(heartbeat(&hub.app, token, host).await, StatusCode::OK);
    }
    let mut conn = rusqlite::Connection::open(&hub.db).expect("open the database");
    let tx = conn.transaction().expect("a transaction");
    tx.execute(
        "UPDATE transitions SET at = ?1 WHERE kind = 'host'",
        [at(base).to_string()],
    )
    .expect("backdate the host transitions");
    tx.commit().expect("commit");
}

#[tokio::test]
async fn the_activity_endpoint_needs_no_token_and_answers_an_empty_shape() {
    let hub = test_app();
    let now = Timestamp::now().unix_timestamp();
    let (status, json) = get(&hub.app, "/api/v1/activity").await;
    assert_eq!(status, StatusCode::OK);
    let json = json.expect("json");
    // 키는 명세의 것뿐이고 차례도 같습니다.
    assert_eq!(
        keys(&json),
        [
            "from",
            "to",
            "server_time",
            "sessions",
            "items",
            "truncated"
        ]
    );
    assert_eq!(
        json,
        json!({
            "from": json["from"],
            "to": json["to"],
            "server_time": json["server_time"],
            "sessions": [],
            "items": [],
            "truncated": false,
        }),
        "nothing is recorded yet"
    );
    // 기본 기간은 지금부터 10분입니다. 시각은 모두 RFC 3339(UTC, 밀리초)입니다.
    let (from, to) = (
        secs(json["from"].as_str().expect("a time")),
        secs(json["to"].as_str().expect("a time")),
    );
    assert_eq!(to - from, 600);
    assert!(to.abs_diff(now) <= 5, "to is now: {to} vs {now}");
    assert!(secs(json["server_time"].as_str().expect("a time")).abs_diff(now) <= 5);

    // `to`만 있으면 그때부터 10분 전까지입니다.
    let (_, json) = get(
        &hub.app,
        &format!("/api/v1/activity?to={}", query_time(at(now - DAY))),
    )
    .await;
    let json = json.expect("json");
    assert_eq!(
        (
            secs(json["from"].as_str().expect("a time")),
            secs(json["to"].as_str().expect("a time")),
        ),
        (now - DAY - 600, now - DAY)
    );

    // 읽기만 받습니다. 토큰은 보지 않습니다.
    let (status, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/activity",
        None,
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    let (status, json) = get(&hub.app, "/api/v1/activity").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json.expect("json")["items"], json!([]));
}

#[tokio::test]
async fn activity_lists_the_items_in_order_with_the_sessions_to_paint() {
    let hub = test_app();
    let base = seeded(&hub).await;
    seed_online(&hub, base).await;

    let (status, json) = get(&hub.app, "/api/v1/activity").await;
    assert_eq!(status, StatusCode::OK);
    let json = json.expect("json");
    // 항목은 시각, 그 다음 `seq`, 그 다음 기기 이름 순입니다. 값은 그 종류의 이름으로
    // 들어가고 없으면 키 자체가 없습니다.
    assert_eq!(
        items(&json),
        [
            // 1초: 두 기기의 첫 이벤트가 같은 시각·같은 `seq`입니다(`mac-b`가 앞).
            (
                base + 1,
                1,
                "s-working".to_owned(),
                "session_start".to_owned(),
                Some("source".to_owned()),
                Some("startup".to_owned())
            ),
            (
                base + 1,
                1,
                "m-one".to_owned(),
                "user".to_owned(),
                Some("text".to_owned()),
                Some("mac-c 프롬프트".to_owned())
            ),
            (
                base + 2,
                2,
                "s-working".to_owned(),
                "user".to_owned(),
                Some("text".to_owned()),
                Some("진행 상황 알려줘".to_owned())
            ),
            (
                base + 3,
                3,
                "s-working".to_owned(),
                "tool".to_owned(),
                Some("tool".to_owned()),
                Some("Bash".to_owned())
            ),
            (
                base + 5,
                5,
                "s-ended".to_owned(),
                "session_end".to_owned(),
                Some("reason".to_owned()),
                Some("exit".to_owned())
            ),
        ],
        "PostToolUse (seq 4) is not an item"
    );
    assert_eq!(json["truncated"], false);
    assert_eq!(
        keys(&json["items"][1]),
        ["at", "seq", "session_id", "host", "kind", "text"]
    );
    assert_eq!(json["items"][3]["host"], "mac-b");
    // 항목에는 제목·프로젝트가 없습니다(세션에만 있습니다).
    assert!(json["items"][1].get("title").is_none());
    assert!(json["items"][3].get("text").is_none());

    // 세션은 기기 → 시작 시각 → 세션 id 순이고, 키와 차례는 명세 그대로입니다.
    assert_eq!(sessions(&json), ["s-ended", "s-working", "m-one"]);
    let working = session(&json, "s-working");
    assert_eq!(
        keys(working),
        [
            "session_id",
            "id8",
            "host",
            "project",
            "title",
            "state",
            "state_since",
            "started_at",
            "ended_at"
        ]
    );
    assert_eq!(
        working,
        &json!({
            "session_id": "s-working",
            "id8": "s-workin",
            "host": "mac-b",
            "project": PROJECT_A_NAME,
            "title": "타이틀",
            "state": "starting",
            "state_since": at(base + 1).to_string(),
            "started_at": working["started_at"],
            "ended_at": null,
        })
    );
    assert!(
        secs(working["started_at"].as_str().expect("a time")) >= base + RECENT,
        "started_at is the hub time: {}",
        working["started_at"]
    );
    // 이름이 없는 세션의 제목은 마지막 프롬프트의 첫 줄입니다. 프로젝트마저 없는
    // 세션의 제목은 `id8`뿐입니다.
    let mac_c = session(&json, "m-one");
    assert_eq!(mac_c["title"], "mac-c 프롬프트");
    assert_eq!(mac_c["project"], CCWATCH_PROJECT);
    assert_eq!(mac_c["host"], "mac-c");
    // 범위 안에서 생긴 세션은 첫 전이의 상태입니다.
    assert_eq!(mac_c["state"], "working");
    assert_eq!(mac_c["state_since"], at(base + 1).to_string());
    let ended = session(&json, "s-ended");
    assert_eq!(ended["title"], "project-a · s-ended");
    assert_eq!(ended["id8"], "s-ended");
    assert_eq!(ended["state"], "ended");
    assert!(ended["ended_at"].is_string(), "{ended}");

    // 창의 시작을 옮기면 그때의 상태를 돌려줍니다. 프롬프트가 들어온 때(+2)부터
    // 보면 작업 중인 세션은 이미 `working`입니다. `s-ended`는 창 안(+5)에 끝난
    // 항목이 있어 실리고, `from`에는 아직 생기지 않았으므로 그 첫 모습 그대로입니다.
    let (_, json) = get(&hub.app, &window(base + 2, base + 6)).await;
    let json = json.expect("json");
    assert_eq!(json["from"], at(base + 2).to_string());
    assert_eq!(json["to"], at(base + 6).to_string());
    assert_eq!(sessions(&json), ["s-ended", "s-working", "m-one"]);
    let working = session(&json, "s-working");
    assert_eq!(working["state"], "working");
    assert_eq!(working["state_since"], at(base + 2).to_string());
    assert_eq!(session(&json, "m-one")["state"], "working");
    let ended = session(&json, "s-ended");
    assert_eq!(ended["state"], "ended");
    assert_eq!(ended["state_since"], at(base + 5).to_string());
}

#[tokio::test]
async fn the_window_leaves_out_from_and_takes_to() {
    let hub = test_app();
    let base = seeded(&hub).await;

    // 끝과 같은 시각은 안입니다.
    let (status, json) = get(&hub.app, &window(base, base + 1)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        brief(&json.expect("json"), base),
        [(1, 1, "s-working".to_owned()), (1, 1, "m-one".to_owned())]
    );
    // 시작과 같은 시각은 밖입니다(M6 타임라인과 같은 규칙).
    let (_, json) = get(&hub.app, &window(base + 1, base + 2)).await;
    assert_eq!(
        brief(&json.expect("json"), base),
        [(2, 2, "s-working".to_owned())]
    );
    let (_, json) = get(&hub.app, &window(base + 1, base + 3)).await;
    assert_eq!(
        brief(&json.expect("json"), base),
        [
            (2, 2, "s-working".to_owned()),
            (3, 3, "s-working".to_owned())
        ]
    );
    // 창에 항목이 없어도 그동안 살아 있던 세션은 남습니다(`s-ended`는 +5에
    // 끝났고 `mac-c`·`s-working`은 살아 있습니다).
    let (_, json) = get(&hub.app, &window(base + 6, base + 20)).await;
    let json = json.expect("json");
    assert_eq!(json["items"], json!([]));
    assert_eq!(sessions(&json), ["s-working", "m-one"]);

    // 시간대가 있으면 UTC로 맞춥니다(`+09:00`는 같은 순간의 아홉 시간 뒤 시각).
    let plus_nine = |secs: i64| {
        let text = at(secs + 9 * 3_600).to_string();
        format!("{}+09:00", text.trim_end_matches(".000Z"))
    };
    let zoned = format!(
        "/api/v1/activity?from={}&to={}",
        plus_nine(base + 1).replace(':', "%3A"),
        plus_nine(base + 3).replace(':', "%3A")
    );
    let (status, json) = get(&hub.app, &zoned).await;
    assert_eq!(status, StatusCode::OK);
    let json = json.expect("json");
    assert_eq!(json["from"], at(base + 1).to_string(), "folded to UTC");
    assert_eq!(json["to"], at(base + 3).to_string(), "folded to UTC");
    assert_eq!(brief(&json, base).len(), 2);
}

#[tokio::test]
async fn the_names_filter_items_and_sessions() {
    let hub = test_app();
    seeded(&hub).await;
    let ids = |json: &Value| -> Vec<(u64, String)> {
        items(json)
            .into_iter()
            .map(|(_, seq, session, _, _, _)| (seq, session))
            .collect()
    };
    let s = "s-working".to_owned();
    let m = "m-one".to_owned();

    let json = listed(&hub.app, "?session=m-one").await;
    assert_eq!(ids(&json), [(1, m.clone())]);
    assert_eq!(sessions(&json), ["m-one"]);
    let json = listed(&hub.app, "?session=s-working").await;
    assert_eq!(ids(&json), [(1, s.clone()), (2, s.clone()), (3, s.clone())]);
    assert_eq!(sessions(&json), ["s-working"]);
    // 없는 세션은 빈 응답일 뿐입니다(오류가 아닙니다).
    let json = listed(&hub.app, "?session=nope").await;
    assert_eq!(json["items"], json!([]));
    assert_eq!(json["sessions"], json!([]));

    let json = listed(&hub.app, "?host=mac-c").await;
    assert_eq!(ids(&json), [(1, m)]);
    assert_eq!(sessions(&json), ["m-one"]);
    let json = listed(&hub.app, "?host=mac-b").await;
    assert_eq!(sessions(&json), ["s-ended", "s-working"]);
    assert_eq!(ids(&json).len(), 4);
    assert!(
        json["items"]
            .as_array()
            .expect("items")
            .iter()
            .all(|item| item["host"] == "mac-b")
    );

    // 프로젝트는 percent 표기로 옵니다(브라우저의 `URLSearchParams`와 같은 꼴).
    let json = listed(
        &hub.app,
        &format!("?project={}", query_project(CCWATCH_PROJECT)),
    )
    .await;
    assert_eq!(sessions(&json), ["m-one"]);
    let json = listed(
        &hub.app,
        &format!("?project={}", query_project(PROJECT_A_NAME)),
    )
    .await;
    assert_eq!(sessions(&json), ["s-ended", "s-working"]);
    // 빈 값은 없는 것입니다.
    let json = listed(&hub.app, "?host=&session=&project=").await;
    assert_eq!(sessions(&json).len(), 3);
    // 조건은 묶입니다(둘 다 맞는 것만).
    let json = listed(&hub.app, "?host=mac-b&session=m-one").await;
    assert_eq!(json["items"], json!([]));
    assert_eq!(json["sessions"], json!([]));
    let json = listed(
        &hub.app,
        &format!("?host=mac-b&project={}", query_project(PROJECT_A_NAME)),
    )
    .await;
    assert_eq!(sessions(&json), ["s-ended", "s-working"]);
}

#[tokio::test]
async fn a_range_that_is_too_long_inverted_or_before_the_history_is_400() {
    let hub = test_app();
    let base = seeded(&hub).await;
    let now = Timestamp::now().unix_timestamp();

    // 정확히 24시간은 받습니다.
    let (status, json) = get(&hub.app, &window(now - DAY, now)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json.expect("json")["items"]
            .as_array()
            .expect("items")
            .len(),
        5
    );

    // 넘으면 400과 코드입니다.
    assert_eq!(
        refused(&hub.app, &range(now - DAY - 1, now)).await,
        "range_too_long"
    );
    assert_eq!(
        refused(&hub.app, &range(base + 3, base + 1)).await,
        "inverted_range"
    );
    // 거꾸로 된 기간은 길이보다 앞섭니다.
    assert_eq!(
        refused(&hub.app, &range(base + 3, base - 3 * DAY)).await,
        "inverted_range"
    );
    for (query, expected) in [
        ("?from=soon", "invalid_from"),
        ("?to=", "invalid_to"),
        ("?from=soon&to=soon", "invalid_to"),
        ("?from=2026-12-01", "invalid_from"),
        (
            "?from=a&from=b",
            "the query parameter `from` appears more than once",
        ),
        (
            "?host=a&host=b",
            "the query parameter `host` appears more than once",
        ),
        ("?session=%zz", "invalid_query"),
        ("?project=%ff", "invalid_query"),
    ] {
        assert_eq!(refused(&hub.app, query).await, expected, "{query:?}");
    }

    // 기록 시작은 남아 있는 전이 가운데 가장 이른 시각입니다(구조 맵과 같은 값).
    // 기간 전체가 그 전에 있으면 400입니다.
    let record = secs(
        get(&hub.app, "/api/v1/map").await.1.expect("json")["recorded_since"]
            .as_str()
            .expect("a time"),
    );
    assert_eq!(record, base + 1);
    assert_eq!(
        refused(&hub.app, &range(record - 60, record - 1)).await,
        "before_recorded_history"
    );
    // 정확히 기록 시작까지는 받습니다. 기록 시작에 걸친 기간도 받아 기록이 있는
    // 동안만 돌아옵니다(타임라인과 같습니다).
    let (status, json) = get(&hub.app, &window(record - 60, record)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        brief(&json.expect("json"), base),
        [(1, 1, "s-working".to_owned()), (1, 1, "m-one".to_owned())]
    );
}

/// 상한(20,000개)을 넘기 위해 이벤트 행을 데이터베이스에 바로 넣습니다. ingest로
/// 보내면 요청마다 500개 상한이라 마흔 번 넘게 보내야 합니다. `seq 2..=count`의
/// 도구 호출을 `base + seq`초에 넣습니다.
fn flood(hub: &TestApp, last: i64, base: i64) {
    let mut conn = rusqlite::Connection::open(&hub.db).expect("open the database");
    let tx = conn.transaction().expect("a transaction");
    {
        let mut stmt = tx
            .prepare(
                "INSERT INTO events (host_id, seq, session_id, event, ts, received_at, data_json)
                 VALUES (1, ?1, 's-flood', 'PreToolUse', ?2, ?2, ?3)",
            )
            .expect("prepare");
        for seq in 2..=last {
            let data = json!({"tool_name": "Bash"}).to_string();
            stmt.execute(rusqlite::params![seq, at(base + seq).to_string(), data])
                .expect("insert");
        }
    }
    tx.commit().expect("commit");
}

#[tokio::test]
async fn only_the_newest_twenty_thousand_items_are_returned() {
    let hub = test_app();
    let base = Timestamp::now().unix_timestamp() - RECENT;
    let events = [envelope_at(
        base,
        1,
        "s-flood",
        "PreToolUse",
        json!({"tool_name": "Read"}),
        "mac-b",
        PROJECT_A,
    )];
    assert_eq!(
        post_ingest(&hub.app, TOKEN_MAC_B, ingest_body("mac-b", &events)).await,
        StatusCode::OK
    );
    // 20,001개입니다(저장한 하나와 바로 넣은 20,000개).
    flood(&hub, 20_001, base);
    let (status, json) = get(&hub.app, &window(base, base + 30_000)).await;
    assert_eq!(status, StatusCode::OK);
    let json = json.expect("json");
    // 가장 오래된 하나(seq 1)를 덜어내고 그 사실을 적습니다.
    assert_eq!(json["truncated"], true);
    let listed = json["items"].as_array().expect("items");
    assert_eq!(listed.len(), 20_000);
    assert_eq!(listed[0]["seq"], 2);
    assert_eq!(listed[0]["at"], at(base + 2).to_string());
    assert_eq!(listed[19_999]["seq"], 20_001);
    assert_eq!(sessions(&json), ["s-flood"]);

    // 창을 좁혀 상한 이하가 되면 자르지 않습니다.
    let (_, json) = get(&hub.app, &window(base, base + 10)).await;
    let json = json.expect("json");
    assert_eq!(json["truncated"], false);
    assert_eq!(json["items"].as_array().expect("items").len(), 10);
}

#[tokio::test]
async fn activity_sessions_expose_headless_kind_and_parent_session_id() {
    let hub = test_app();
    let base = Timestamp::now().unix_timestamp() - RECENT;
    let p_start = Timestamp::from_unix_secs(T0);

    let mut parent = envelope_at(
        base,
        1,
        "s-parent",
        "SessionStart",
        json!({"source": "startup", "session_title": "부모"}),
        "mac-b",
        PROJECT_A,
    );
    parent.claude_pid = Some(100);
    parent.proc_start = p_start;

    let mut child = envelope_at(
        base,
        2,
        "s-child",
        "SessionStart",
        json!({"source": "startup", "session_title": "하위"}),
        "mac-b",
        PROJECT_A,
    );
    child.claude_pid = Some(200);
    child.proc_start = Timestamp::from_unix_secs(T0 + 5);
    child.parent_claude_pid = Some(100);
    child.parent_proc_start = p_start;
    child.entrypoint = Some("sdk-cli".to_owned());

    assert_eq!(
        post_ingest(
            &hub.app,
            TOKEN_MAC_B,
            ingest_body("mac-b", &[parent, child])
        )
        .await,
        StatusCode::OK
    );

    let (status, json) = get(&hub.app, &window(base, base + 60)).await;
    assert_eq!(status, StatusCode::OK);
    let json = json.expect("json");
    let p = session(&json, "s-parent");
    assert!(p.get("kind").is_none(), "interactive omits kind");
    assert!(p.get("parent_session_id").is_none());
    let c = session(&json, "s-child");
    assert_eq!(c["kind"], "headless");
    assert_eq!(c["parent_session_id"], "s-parent");
}
