//! 세션 맵 HTTP 계약 통합 테스트 (docs/tasks/m6.md §1.4–§1.5, §2.2–§2.4).
//!
//! 라우터에 `oneshot`으로 요청을 보냅니다. 데이터베이스는 임시 디렉터리에
//! 있습니다. 순수 함수의 규칙은 `map` 모듈이, DB에서 읽은 행의 이어짐은
//! `store::m6_tests`가 따로 검증합니다. 여기서는 끝점의 모양과 오류 코드, 그리고
//! 지금의 구조가 `/api/v1/sessions`와 어긋나지 않는지를 봅니다. SVG 끝점
//! (`/api/v1/map.svg`)은 머리글과 오류 본문, 그림에 사용자의 글이 이스케이프되어
//! 들어가는지를 봅니다.

use std::path::PathBuf;

use axum::Router;
use axum::body::Body;
use axum::body::to_bytes;
use axum::http::HeaderMap;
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
/// 첫 이벤트가 지금으로부터 몇 초 전인지입니다. `idle_after`(30분)보다 훨씬 짧아
/// 이 이벤트들의 입력 대기는 `idle`로 보이지 않습니다.
const RECENT: i64 = 300;
/// 시험에서 접속 전이를 세션 전이보다 몇 초 앞으로 옮기는지입니다([`seed_online`]).
const BACKDATE: i64 = 10;
const PROJECT: &str = "~/working/apps/project-a";
const CWD: &str = "/Users/alice/working/apps/project-a";

fn registered_hosts() -> Vec<HostEntry> {
    [("mac-b", TOKEN_MAC_B), ("mac-c", TOKEN_MAC_C)]
        .into_iter()
        .map(|(name, token)| HostEntry {
            name: name.to_owned(),
            token_sha256: sha256_hex(token),
        })
        .collect()
}

/// 기기 `host`의 봉투입니다. 이벤트 시각은 지금으로부터 `RECENT`초 전부터
/// `seq`초 간격입니다.
fn envelope(seq: u64, session: &str, event: &str, data: Value, host: &str) -> Envelope {
    let now = Timestamp::now().unix_timestamp();
    Envelope {
        v: ENVELOPE_VERSION,
        provider: PROVIDER.to_owned(),
        host: host.to_owned(),
        seq,
        ts: Timestamp::from_unix_secs(now - RECENT + i64::try_from(seq).expect("small"))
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

/// 토큰 없이 `GET`을 보내고 (상태, JSON 본문)를 돌려줍니다.
async fn get(app: &Router, uri: &str) -> (StatusCode, Option<Value>) {
    let (status, json, _) = call(app, Method::GET, uri, None, None).await;
    (status, json)
}

/// 토큰 없이 `GET`을 보내고 (상태, 머리글, 본문의 바이트)를 돌려줍니다. 그림처럼
/// JSON이 아닌 본문을 볼 때 씁니다.
async fn get_raw(app: &Router, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    let request = Request::builder()
        .method(Method::GET)
        .uri(uri)
        .body(Body::empty())
        .expect("a valid request");
    let response = app.clone().oneshot(request).await.expect("a response");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 8 * 1024 * 1024)
        .await
        .expect("a body");
    (status, headers, bytes.to_vec())
}

/// 머리글 하나의 글입니다. 없으면 빈 글자입니다.
fn header_text(headers: &HeaderMap, name: header::HeaderName) -> String {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned()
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

fn error_code(json: &Option<Value>) -> String {
    json.as_ref()
        .and_then(|json| json["error"].as_str())
        .unwrap_or_default()
        .to_owned()
}

/// RFC 3339 시각을 유닉스 시각(초)으로 읽습니다.
fn secs(text: &str) -> i64 {
    Timestamp::parse(text)
        .expect("an RFC 3339 time")
        .unix_timestamp()
}

/// 질의 문자열에 넣을 시각입니다. `:`는 percent 표기로 적습니다(브라우저의
/// `URLSearchParams`와 같은 꼴).
fn query_time(at: Timestamp) -> String {
    at.to_string().replace(':', "%3A")
}

/// 구조와 목록을 같은 모양으로 옮긴 행입니다: (세션 id, 기기, 화면 상태, `state_since`).
type Row = (String, String, String, String);

/// 구조에 놓인 세션들을 기기와 함께 옮깁니다.
fn cards(map: &Value) -> Vec<Row> {
    map["hosts"]
        .as_array()
        .expect("hosts")
        .iter()
        .flat_map(|host| {
            let name = host["host"].as_str().expect("a host name");
            host["projects"]
                .as_array()
                .expect("projects")
                .iter()
                .flat_map(move |project| {
                    project["sessions"]
                        .as_array()
                        .expect("sessions")
                        .iter()
                        .map(move |s| {
                            (
                                s["session_id"].as_str().expect("id").to_owned(),
                                name.to_owned(),
                                s["display_state"].as_str().expect("state").to_owned(),
                                s["state_since"].as_str().expect("a time").to_owned(),
                            )
                        })
                })
        })
        .collect()
}

/// 구조의 (세션 id, 도구)입니다.
fn tools(map: &Value) -> Vec<(String, Option<String>)> {
    map["hosts"]
        .as_array()
        .expect("hosts")
        .iter()
        .flat_map(|host| host["projects"].as_array().expect("projects"))
        .flat_map(|project| project["sessions"].as_array().expect("sessions"))
        .map(|s| {
            (
                s["session_id"].as_str().expect("id").to_owned(),
                s["tool"].as_str().map(str::to_owned),
            )
        })
        .collect()
}

/// `/api/v1/sessions`의 행을 같은 모양으로 옮깁니다.
fn listed(sessions: &Value) -> Vec<Row> {
    sessions["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .map(|row| {
            (
                row["session_id"].as_str().expect("id").to_owned(),
                row["host"].as_str().expect("a host").to_owned(),
                row["display_state"].as_str().expect("state").to_owned(),
                row["state_since"].as_str().expect("a time").to_owned(),
            )
        })
        .collect()
}

/// 타임라인에서 세션 id의 줄을 찾습니다.
fn lane_of<'a>(timeline: &'a Value, id: &str) -> &'a Value {
    timeline["lanes"]
        .as_array()
        .expect("lanes")
        .iter()
        .find(|lane| lane["session_id"] == id)
        .unwrap_or_else(|| panic!("no lane for {id}"))
}

/// 타임라인의 줄들이 가리키는 세션 id들입니다(차례대로).
fn lane_ids(timeline: &Value) -> Vec<&str> {
    timeline["lanes"]
        .as_array()
        .expect("lanes")
        .iter()
        .map(|lane| lane["session_id"].as_str().expect("id"))
        .collect()
}

/// 한 줄의 구간 상태 이름들입니다.
fn states(lane: &Value) -> Vec<&str> {
    lane["segments"]
        .as_array()
        .expect("segments")
        .iter()
        .map(|segment| segment["state"].as_str().expect("state"))
        .collect()
}

/// 목록 행의 (세션 id, 마지막 도구)입니다.
fn listed_tools(sessions: &Value) -> Vec<(String, Option<String>)> {
    sessions["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .map(|row| {
            (
                row["session_id"].as_str().expect("id").to_owned(),
                row["last_tool"].as_str().map(str::to_owned),
            )
        })
        .collect()
}

/// 세션 셋을 만듭니다(작업 중·승인 대기·끝남). 이벤트 시각은 최근입니다. 첫
/// 이벤트의 시각(유닉스 초)을 돌려줍니다. 하트비트 전이라면 그것이 기록 시작입니다.
async fn seed(app: &Router) -> i64 {
    let events = [
        envelope(
            1,
            "s-working",
            "SessionStart",
            json!({"source": "startup"}),
            "mac-b",
        ),
        envelope(2, "s-working", "UserPromptSubmit", json!({}), "mac-b"),
        envelope(
            3,
            "s-working",
            "PreToolUse",
            json!({"tool_name": "Bash"}),
            "mac-b",
        ),
        envelope(
            4,
            "s-approval",
            "SessionStart",
            json!({"source": "startup"}),
            "mac-b",
        ),
        envelope(
            5,
            "s-approval",
            "PermissionRequest",
            json!({"tool_name": "Edit"}),
            "mac-b",
        ),
        envelope(
            6,
            "s-ended",
            "SessionEnd",
            json!({"reason": "exit"}),
            "mac-b",
        ),
    ];
    let status = post_ingest(app, TOKEN_MAC_B, ingest_body("mac-b", &events)).await;
    assert_eq!(status, StatusCode::OK);
    events[0].ts.unix_timestamp()
}

/// 세션 셋을 만들고 `mac-b`에 하트비트를 보내 `online`으로 만듭니다. 접속 전이를
/// 옮긴 시각을 돌려줍니다. 그것이 기록 시작입니다.
///
/// 접속 전이의 시각은 허브 시계라 이벤트(기기 시계)보다 늦게 적힙니다. 시험에서는
/// 둘이 같은 시계를 쓰지 않으므로, 접속 전이를 세션 전이보다 [`BACKDATE`]초 앞으로
/// 옮겨 세션 전이 뒤의 어느 시점이든 기기가 연결돼 있던 것으로 보이게 합니다.
async fn seed_online(app: &TestApp) -> Timestamp {
    seed(&app.app).await;
    assert_eq!(
        heartbeat(&app.app, TOKEN_MAC_B, "mac-b").await,
        StatusCode::OK
    );
    let map = get(&app.app, "/api/v1/map").await.1.expect("json");
    let latest = cards(&map)
        .iter()
        .map(|row| secs(&row.3))
        .min()
        .expect("a session");
    let host_at = Timestamp::from_unix_secs(latest - BACKDATE).expect("valid");
    let conn = rusqlite::Connection::open(&app.db).expect("open the database");
    conn.execute(
        "UPDATE transitions SET at = ?1 WHERE kind = 'host'",
        [host_at.to_string()],
    )
    .expect("backdate the host transition");
    host_at
}

/// 나흘 전에 죽은 세션을 만들고 죽은 시각(`state_since`)을 돌려줍니다. 그 세션만
/// 자기 프로세스(`PID + 1`)를 쓰고 마지막 이벤트가 지금으로부터 나흘 전이라, 죽은
/// 시각도 그때입니다. 하트비트에 그 프로세스가 2회 연속 없습니다. 기본 프로세스
/// `(PID, T0)`는 하트비트에 계속 보이므로 그 프로세스의 세션은 살아 있습니다.
async fn dead_for_days(app: &Router, seq: u64, session: &str) -> Timestamp {
    let died = Timestamp::now()
        .checked_sub(time::Duration::days(4))
        .expect("valid");
    let mut stale = envelope(seq, session, "UserPromptSubmit", json!({}), "mac-b");
    stale.ts = died;
    stale.claude_pid = Some(PID + 1);
    let status = post_ingest(app, TOKEN_MAC_B, ingest_body("mac-b", &[stale])).await;
    assert_eq!(status, StatusCode::OK);
    for _ in 0..2 {
        assert_eq!(heartbeat(app, TOKEN_MAC_B, "mac-b").await, StatusCode::OK);
    }
    died
}

#[tokio::test]
async fn the_map_endpoints_need_no_token_and_answer_an_empty_shape() {
    let hub = test_app();
    let now = Timestamp::now().unix_timestamp();
    let (status, json, _) = call(&hub.app, Method::GET, "/api/v1/map", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let json = json.expect("json");
    assert_eq!(
        json,
        json!({
            "at": json["at"],
            "server_time": json["at"],
            "recorded_since": null,
            "live": true,
            "hosts": [],
        }),
        "nothing is recorded yet"
    );
    let stamped = secs(json["at"].as_str().expect("a time"));
    assert!(stamped.abs_diff(now) <= 5, "{stamped} vs {now}");

    let (status, json, _) = call(&hub.app, Method::GET, "/api/v1/map?all=1", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json.expect("json")["hosts"], json!([]));

    // 타임라인의 기본 기간은 지금부터 6시간입니다.
    let (status, json, _) = call(&hub.app, Method::GET, "/api/v1/timeline", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let json = json.expect("json");
    assert_eq!(
        json,
        json!({
            "from": json["from"],
            "to": json["to"],
            "recorded_since": null,
            "lanes": [],
        })
    );
    let (from, to) = (
        secs(json["from"].as_str().expect("a time")),
        secs(json["to"].as_str().expect("a time")),
    );
    assert_eq!(to - from, 6 * 3_600);
    assert!(to.abs_diff(now) <= 5, "to is now: {to} vs {now}");

    // 쓰기는 받지 않습니다.
    for path in ["/api/v1/map", "/api/v1/timeline"] {
        let (status, _, _) = call(&hub.app, Method::POST, path, None, Some(json!({}))).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{path}");
    }
}

#[tokio::test]
async fn the_live_map_matches_the_sessions_list() {
    let hub = test_app();
    let first_event = seed(&hub.app).await;

    for all in ["", "?all=1", "?all=true", "?all=0"] {
        let list = get(&hub.app, &format!("/api/v1/sessions{all}"))
            .await
            .1
            .expect("json");
        let map = get(&hub.app, &format!("/api/v1/map{all}"))
            .await
            .1
            .expect("json");
        assert_eq!(map["live"], true, "{all}");
        // 상태·시각·도구가 목록과 글자까지 같습니다.
        let mut left = cards(&map);
        let mut right = listed(&list);
        left.sort();
        right.sort();
        assert_eq!(left, right, "{all}");
        let mut tools_left = tools(&map);
        let mut tools_right = listed_tools(&list);
        tools_left.sort();
        tools_right.sort();
        assert_eq!(tools_left, tools_right, "{all}");
        // 하트비트가 아직 없어 살아 있는 세션은 `unknown`입니다.
        let mut states: Vec<&str> = left.iter().map(|row| row.2.as_str()).collect();
        states.sort();
        // 끝난 세션은 `all`에서만 있습니다.
        let expected: Vec<&str> = if all == "?all=1" || all == "?all=true" {
            vec!["ended", "unknown", "unknown"]
        } else {
            vec!["unknown", "unknown"]
        };
        assert_eq!(states, expected, "{all}");
        // 하트비트 전이라 기록 시작은 가장 이른 전이, 곧 첫 세션의 첫 이벤트입니다.
        assert_eq!(
            secs(map["recorded_since"].as_str().expect("a time")),
            first_event
        );
    }

    // 하트비트가 오면 기기는 `online`이고 세션은 저장된 상태 그대로입니다.
    assert_eq!(
        heartbeat(&hub.app, TOKEN_MAC_B, "mac-b").await,
        StatusCode::OK
    );
    let list = get(&hub.app, "/api/v1/sessions?all=1")
        .await
        .1
        .expect("json");
    let map = get(&hub.app, "/api/v1/map?all=1").await.1.expect("json");
    assert_eq!(map["live"], true);
    let mut left = cards(&map);
    let mut right = listed(&list);
    left.sort();
    right.sort();
    assert_eq!(left, right);
    let states: Vec<&str> = left.iter().map(|row| row.2.as_str()).collect();
    // `left`는 세션 id로 정렬되어 있습니다(s-approval·s-ended·s-working).
    assert_eq!(states, ["needs_approval", "ended", "working"]);
    // 기기 → 프로젝트 → 세션 계층과 카드의 모양은 명세 그대로입니다.
    assert_eq!(map["hosts"].as_array().expect("hosts").len(), 1);
    let mac_b = &map["hosts"][0];
    assert_eq!(mac_b["host"], "mac-b");
    assert_eq!(mac_b["status"], "online");
    assert_eq!(mac_b["projects"].as_array().expect("projects").len(), 1);
    let project = &mac_b["projects"][0];
    assert_eq!(project["project"], PROJECT);
    assert_eq!(project["cwd"], CWD);
    // 프로젝트 안에서는 급한 세션 순, 그 다음 상태에 든 지 오래된 순입니다.
    let order: Vec<&str> = project["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .map(|s| s["session_id"].as_str().expect("id"))
        .collect();
    assert_eq!(order, ["s-approval", "s-working", "s-ended"]);
    let working = &project["sessions"][1];
    assert_eq!(
        working,
        &json!({
            "session_id": "s-working",
            "id8": "s-workin",
            "name": null,
            "display_state": "working",
            "state_since": working["state_since"],
            "tool": "Bash",
            "pending_action": null,
        })
    );
}

#[tokio::test]
async fn the_live_map_hides_a_session_dead_for_days_but_the_list_keeps_it() {
    let hub = test_app();
    seed_online(&hub).await;
    // 기기 `mac-b`의 `seq`는 `seed`가 1부터 6까지 썼으므로 그 뒤를 씁니다.
    let died = dead_for_days(&hub.app, 7, "s-dead").await;
    let died_text = died.to_string();

    // 목록은 바뀌지 않습니다. 죽은 세션을 오래된 것까지 보입니다.
    for all in ["", "?all=1"] {
        let list = get(&hub.app, &format!("/api/v1/sessions{all}"))
            .await
            .1
            .expect("json");
        let row = listed(&list)
            .into_iter()
            .find(|row| row.0 == "s-dead")
            .expect("the list keeps a dead session");
        assert_eq!(
            (row.2.as_str(), row.3.as_str()),
            ("dead", died_text.as_str()),
            "{all}"
        );
    }

    // 기본 구조는 그 세션을 뺍니다. 남은 세션은 목록과 글자까지 같습니다.
    let map = get(&hub.app, "/api/v1/map").await.1.expect("json");
    assert_eq!(map["live"], true);
    let list = get(&hub.app, "/api/v1/sessions").await.1.expect("json");
    let mut expected: Vec<Row> = listed(&list)
        .into_iter()
        .filter(|row| row.0 != "s-dead")
        .collect();
    let mut shown = cards(&map);
    expected.sort();
    shown.sort();
    assert_eq!(shown, expected);
    assert!(
        shown.iter().all(|row| row.0 != "s-dead"),
        "a session dead for days is not on the map: {shown:?}"
    );

    // `all=1`이면 넣고 값은 목록의 행과 같습니다.
    let map = get(&hub.app, "/api/v1/map?all=1").await.1.expect("json");
    let list = get(&hub.app, "/api/v1/sessions?all=1")
        .await
        .1
        .expect("json");
    let mut expected = listed(&list);
    let mut shown = cards(&map);
    expected.sort();
    shown.sort();
    assert_eq!(shown, expected);
    assert!(
        shown.contains(&(
            "s-dead".to_owned(),
            "mac-b".to_owned(),
            "dead".to_owned(),
            died_text.clone()
        )),
        "all keeps the dead session: {shown:?}"
    );

    // 그림도 같은 구조입니다(JSON 끝점과 같은 규칙).
    let (_, _, body) = get_raw(&hub.app, "/api/v1/map.svg").await;
    let body = String::from_utf8(body).expect("UTF-8");
    assert!(body.contains("href=\"#/s/s-working\""), "{body}");
    assert!(!body.contains("href=\"#/s/s-dead\""), "{body}");
    let (_, _, body) = get_raw(&hub.app, "/api/v1/map.svg?all=1").await;
    let body = String::from_utf8(body).expect("UTF-8");
    assert!(body.contains("href=\"#/s/s-dead\""), "{body}");

    // 과거 시점도 같은 규칙입니다. 죽음이 기록된 뒤의 시점이라 지금의 구조와
    // 같은 세션들이 같은 차례로 보입니다.
    let at = Timestamp::now()
        .checked_sub(time::Duration::seconds(5))
        .expect("valid");
    for (past_query, live_query) in [("", ""), ("&all=1", "?all=1")] {
        let (status, past, _) = call(
            &hub.app,
            Method::GET,
            &format!("/api/v1/map?at={}{}", query_time(at), past_query),
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let past = past.expect("json");
        assert_eq!(past["live"], false, "{live_query}");
        let now = get(&hub.app, &format!("/api/v1/map{live_query}"))
            .await
            .1
            .expect("json");
        assert_eq!(cards(&past), cards(&now), "{live_query}");
        let dead = cards(&past).iter().filter(|row| row.0 == "s-dead").count();
        assert_eq!(
            dead,
            if live_query.is_empty() { 0 } else { 1 },
            "{live_query}"
        );
    }
}

#[tokio::test]
async fn a_past_map_just_before_now_agrees_with_the_live_one() {
    let hub = test_app();
    seed_online(&hub).await;
    let live = get(&hub.app, "/api/v1/map?all=1").await.1.expect("json");
    let recorded_since = secs(live["recorded_since"].as_str().expect("a time"));
    let at = Timestamp::now()
        .checked_sub(time::Duration::seconds(5))
        .expect("valid");

    let (status, past, _) = call(
        &hub.app,
        Method::GET,
        &format!("/api/v1/map?at={}&all=1", query_time(at)),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "a percent-encoded time is accepted");
    let past = past.expect("json");
    assert_eq!(past["live"], false);
    assert_eq!(past["at"], at.to_string());
    assert_eq!(past["recorded_since"], live["recorded_since"]);
    // 모든 전이 뒤의 시점이라 상태·시각이 지금의 구조와 같습니다.
    assert_eq!(cards(&past), cards(&live));
    assert_eq!(past["hosts"][0]["status"], "online");
    // 과거 시점에는 진행 중인 조작이 없습니다.
    let pending: Vec<&Value> = past["hosts"]
        .as_array()
        .expect("hosts")
        .iter()
        .flat_map(|host| host["projects"].as_array().expect("projects"))
        .flat_map(|project| project["sessions"].as_array().expect("sessions"))
        .map(|s| &s["pending_action"])
        .collect();
    assert!(pending.iter().all(|value| value.is_null()));
    // 과거 시점의 도구는 `working`일 때만 있고, 그때까지 마지막으로 부른 도구입니다.
    // 작업 중인 채로 바뀐 도구(`PreToolUse`)는 상태를 바꾸지 않아 전이에 없으므로
    // 이벤트에서 읽습니다. `working`이 아닌 세션(승인 대기)에는 과거 시점의 도구가
    // 없습니다. 지금의 구조(목록의 행)는 어느 상태든 마지막 도구를 보입니다.
    let mut past_tools = tools(&past);
    past_tools.sort();
    assert_eq!(
        past_tools,
        [
            ("s-approval".to_owned(), None),
            ("s-ended".to_owned(), None),
            ("s-working".to_owned(), Some("Bash".to_owned())),
        ]
    );
    assert!(tools(&live).contains(&("s-working".to_owned(), Some("Bash".to_owned()))));

    // 기록 시작보다 이르면 400과 코드입니다. 정확히 기록 시작은 받습니다.
    let early = Timestamp::from_unix_secs(recorded_since - 1).expect("valid");
    let (status, json, _) = call(
        &hub.app,
        Method::GET,
        &format!("/api/v1/map?at={}", query_time(early)),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json, Some(json!({"error": "before_recorded_history"})));
    let start = Timestamp::from_unix_secs(recorded_since).expect("valid");
    let (status, json, _) = call(
        &hub.app,
        Method::GET,
        &format!("/api/v1/map?at={}", query_time(start)),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json.expect("json")["live"], false);
}

#[tokio::test]
async fn the_map_rejects_what_it_cannot_read() {
    let hub = test_app();
    for (query, code) in [
        ("at=soon", "invalid_at"),
        ("at=", "invalid_at"),
        ("at=2024-12-01", "invalid_at"),
        ("at=2024-13-40T00:00:00Z", "invalid_at"),
        ("at=%zz", "invalid_query"),
        ("at=%ff", "invalid_query"),
    ] {
        let (status, json, _) = call(
            &hub.app,
            Method::GET,
            &format!("/api/v1/map?{query}"),
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query:?}");
        assert_eq!(json, Some(json!({"error": code})), "{query:?}");
    }
    // `all`은 `/api/v1/sessions`와 같은 규칙과 글입니다.
    for query in ["all=2", "all=", "all=1&all=0", "at=a&at=b"] {
        let (status, json, _) = call(
            &hub.app,
            Method::GET,
            &format!("/api/v1/map?{query}"),
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query:?}");
        let text = error_code(&json);
        assert!(
            text.contains('`') && !text.contains('\n'),
            "a sentence naming the parameter: {query:?}: {text}"
        );
    }
    // 읽을 수 있는 시각은 시간대가 있어도 받습니다(`+`는 글자 그대로).
    let (status, json, _) = call(
        &hub.app,
        Method::GET,
        "/api/v1/map?at=2024-12-02T01:25:00+09:00",
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "nothing is recorded yet");
    let json = json.expect("json");
    assert_eq!(json["live"], false);
    assert_eq!(json["at"], "2024-12-01T16:25:00.000Z");
    assert_eq!(json["recorded_since"], Value::Null);
    // `at`이 지금이거나 앞으로면 지금의 구조입니다.
    let now = Timestamp::now()
        .checked_add(time::Duration::seconds(60))
        .expect("valid");
    let (status, json, _) = call(
        &hub.app,
        Method::GET,
        &format!("/api/v1/map?at={}", query_time(now)),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json.expect("json")["live"], true);
}

#[tokio::test]
async fn the_timeline_rejects_long_inverted_and_unreadable_ranges() {
    let hub = test_app();
    let night = "2024-12-01T00:00:00Z";
    for (query, code) in [
        (
            format!("from={night}&to=2024-12-08T00:00:01Z"),
            "range_too_long",
        ),
        (
            "from=2024-12-02T00:00:00Z&to=2024-12-01T00:00:00Z".to_owned(),
            "inverted_range",
        ),
        ("from=soon".to_owned(), "invalid_from"),
        ("to=".to_owned(), "invalid_to"),
        (format!("from=1&to={night}"), "invalid_from"),
    ] {
        let (status, json, _) = call(
            &hub.app,
            Method::GET,
            &format!("/api/v1/timeline?{query}"),
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query:?}");
        assert_eq!(json, Some(json!({"error": code})), "{query:?}");
    }
    // 길이가 0인 기간과 정확히 7일은 받습니다. 아직 기록이 없어 빈 타임라인입니다.
    let (status, json, _) = call(
        &hub.app,
        Method::GET,
        &format!("/api/v1/timeline?from={night}&to={night}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json = json.expect("json");
    assert_eq!(json["from"], json["to"]);
    let (status, json, _) = call(
        &hub.app,
        Method::GET,
        &format!("/api/v1/timeline?from={night}&to=2024-12-08T00:00:00Z"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json.expect("json")["lanes"], json!([]));
}

#[tokio::test]
async fn the_timeline_lists_lanes_with_their_tools() {
    let hub = test_app();
    let host_at = seed_online(&hub).await;
    // `mac-c`에서 온 세션입니다. `mac-c`는 하트비트를 보낸 적이 없습니다.
    let on_mac_c = [
        envelope(1, "m", "UserPromptSubmit", json!({}), "mac-c"),
        envelope(2, "m", "Stop", json!({}), "mac-c"),
    ];
    assert_eq!(
        post_ingest(&hub.app, TOKEN_MAC_C, ingest_body("mac-c", &on_mac_c)).await,
        StatusCode::OK
    );

    // 기본 기간(지금부터 6시간)에는 최근 이벤트가 모두 듭니다. 줄은 기기 → 프로젝트 →
    // 첫 구간 시작 순입니다. `s-ended`는 기간 안에 `ended` 구간만 있어(끝난 뒤의
    // 모습뿐이라) 줄이 없습니다.
    let timeline = get(&hub.app, "/api/v1/timeline").await.1.expect("json");
    assert_eq!(lane_ids(&timeline), ["s-working", "s-approval", "m"]);
    assert_eq!(
        states(lane_of(&timeline, "s-working")),
        ["starting", "working"]
    );
    assert_eq!(
        states(lane_of(&timeline, "s-approval")),
        ["starting", "needs_approval"]
    );
    // 하트비트가 없는 기기의 살아 있는 상태는 `unknown`입니다.
    assert_eq!(states(lane_of(&timeline, "m")), ["unknown", "unknown"]);

    let working = lane_of(&timeline, "s-working");
    assert_eq!(working["id8"], "s-workin");
    assert_eq!(working["host"], "mac-b");
    assert_eq!(working["project"], PROJECT);
    assert_eq!(working["name"], Value::Null);
    // 이름도 마지막 프롬프트도 없는 세션의 제목은 `프로젝트 · id8`입니다.
    assert_eq!(working["title"], "project-a · s-workin");
    let segments = working["segments"].as_array().expect("segments");
    // 구간은 이어지고(빈틈이 없고) 마지막은 지금에서 끝납니다.
    let (first, last) = (&segments[0], &segments[1]);
    assert_eq!(first["to"], last["from"]);
    assert!(!first.as_object().expect("an object").contains_key("tools"));
    assert_eq!(last["state"], "working");
    assert_eq!(last["tools"], json!(["Bash"]));
    let now = Timestamp::now().unix_timestamp();
    let end = secs(last["to"].as_str().expect("a time"));
    assert!(end.abs_diff(now) <= 5, "{} vs {now}", end);
    // `working`이 아닌 구간에는 `tools`가 없습니다.
    assert!(
        !lane_of(&timeline, "s-approval")["segments"][1]
            .as_object()
            .expect("an object")
            .contains_key("tools")
    );
    // 기록 시작은 가장 이른 전이입니다. 여기서는 접속 전이를 세션 전이보다 앞으로
    // 옮겼으므로 그 시각입니다.
    assert_eq!(timeline["recorded_since"], host_at.to_string());

    // 기기·프로젝트로 걸러냅니다. 값은 percent 표기로 와도 됩니다.
    let by_host = get(&hub.app, "/api/v1/timeline?host=mac-c")
        .await
        .1
        .expect("json");
    assert_eq!(by_host["lanes"].as_array().expect("lanes").len(), 1);
    assert_eq!(by_host["lanes"][0]["session_id"], "m");
    let encoded = "project=%7E%2Fworking%2Fapps%2Fproject-a";
    let by_project = get(&hub.app, &format!("/api/v1/timeline?{encoded}"))
        .await
        .1
        .expect("json");
    // 이 시험의 세션은 모두 같은 작업 디렉터리에서 돕니다.
    assert_eq!(lane_ids(&by_project), ["s-working", "s-approval", "m"]);
    let other = get(&hub.app, "/api/v1/timeline?project=%7E%2Fworking%2Fnope")
        .await
        .1
        .expect("json");
    assert_eq!(other["lanes"], json!([]));
    let none = get(&hub.app, "/api/v1/timeline?host=linux-a")
        .await
        .1
        .expect("json");
    assert_eq!(none["lanes"], json!([]));

    // 기간을 주면 그 기간으로 자릅니다. 응답의 `from`·`to`는 요청 그대로입니다.
    let now = Timestamp::now();
    let (from, to) = (
        now.checked_sub(time::Duration::seconds(RECENT - 1))
            .expect("valid"),
        now.checked_sub(time::Duration::seconds(RECENT - 2))
            .expect("valid"),
    );
    let narrow = get(
        &hub.app,
        &format!(
            "/api/v1/timeline?from={}&to={}",
            query_time(from),
            query_time(to)
        ),
    )
    .await
    .1
    .expect("json");
    assert_eq!(narrow["from"], from.to_string());
    assert_eq!(narrow["to"], to.to_string());
    let ids: Vec<&str> = narrow["lanes"]
        .as_array()
        .expect("lanes")
        .iter()
        .map(|lane| lane["session_id"].as_str().expect("id"))
        .collect();
    // 세션 전이가 `RECENT`초 전부터 1초 간격이라, 그 첫 1초 안에는 첫 이벤트의
    // 세션과 `mac-c`의 세션만 있습니다. 승인 대기·끝난 세션은 아직 없었습니다.
    assert_eq!(ids, ["s-working", "m"]);
    for lane in narrow["lanes"].as_array().expect("lanes") {
        let segments = lane["segments"].as_array().expect("segments");
        // 구간은 창의 경계에서 잘리고 이어집니다.
        assert_eq!(segments[0]["from"], from.to_string(), "{lane}");
        let last = segments.last().expect("a segment");
        assert_eq!(last["to"], to.to_string(), "{lane}");
        for pair in segments.windows(2) {
            assert_eq!(pair[0]["to"], pair[1]["from"], "{lane}");
        }
    }
}

// 타임라인의 줄마다 제목(이름 → 마지막 프롬프트의 첫 줄)과 메시지(사용자 메시지·
// 응답 완료·알림)가 JSON과 SVG에 같은 글로 실립니다("M6 후속").
#[tokio::test]
async fn the_timeline_carries_titles_and_messages_in_json_and_svg() {
    let hub = test_app();
    seed_online(&hub).await;
    let now = Timestamp::now();
    let hostile = "<script>alert('x')</script> & \"가\"";
    let prompt = "타임라인 <고치기> & \"부탁\"";
    // 분 단위로 떨어진 네 이벤트입니다(6시간 그림에서 표시가 서로 6px 넘게 떨어집니다).
    let said = |seq: u64, session: &str, secs: i64, event: &str, data: Value| Envelope {
        ts: Timestamp::from_unix_secs(now.unix_timestamp() - secs).expect("valid"),
        ..envelope(seq, session, event, data, "mac-b")
    };
    let mut events = vec![
        said(
            10,
            "s-talk",
            3_600,
            "SessionStart",
            json!({"source": "startup", "session_title": hostile}),
        ),
        said(
            11,
            "s-talk",
            1_800,
            "UserPromptSubmit",
            json!({"prompt_excerpt": prompt}),
        ),
        said(12, "s-talk", 900, "Stop", json!({})),
        said(
            13,
            "s-talk",
            300,
            "Notification",
            json!({"notification_type": "permission_prompt", "title": "Bash 권한이 필요합니다"}),
        ),
        // 이름이 없는 세션입니다. 제목은 마지막 프롬프트의 첫 줄입니다.
        said(
            20,
            "s-plain",
            2_400,
            "UserPromptSubmit",
            json!({"prompt_excerpt": "\n\n이름 없는 세션의 프롬프트\n둘째 줄"}),
        ),
    ];
    // 서로 1초 간격의 세 메시지입니다(6시간 그림에서 한 묶음입니다).
    events.extend([
        envelope(
            30,
            "s-burst",
            "UserPromptSubmit",
            json!({"prompt_excerpt": "요약해 줘"}),
            "mac-b",
        ),
        envelope(31, "s-burst", "Stop", json!({}), "mac-b"),
        envelope(
            32,
            "s-burst",
            "Notification",
            json!({"title": "Claude is waiting for your input"}),
            "mac-b",
        ),
    ]);
    assert_eq!(
        post_ingest(&hub.app, TOKEN_MAC_B, ingest_body("mac-b", &events)).await,
        StatusCode::OK
    );
    // `secs`초 전 시각입니다. `ago`는 응답 JSON의 표기(RFC 3339)이고 `stamp`는 그림
    // 속 표기(`YYYY-MM-DD HH:MM:SS`, UTC)입니다.
    let ago = |secs: i64| Timestamp::from_unix_secs(now.unix_timestamp() - secs).expect("valid");
    let stamp = |secs: i64| {
        let date = ago(secs).as_offset_datetime();
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            date.year(),
            u8::from(date.month()),
            date.day(),
            date.hour(),
            date.minute(),
            date.second()
        )
    };

    // JSON: 제목과 메시지(시각·종류·글)입니다. 글이 없는 응답 완료에는 `text`가 없습니다.
    let timeline = get(&hub.app, "/api/v1/timeline").await.1.expect("json");
    let talk = lane_of(&timeline, "s-talk");
    assert_eq!(
        (talk["name"].as_str(), talk["title"].as_str()),
        (Some(hostile), Some(hostile))
    );
    assert_eq!(
        talk["messages"],
        json!([
            {"at": ago(1_800).to_string(), "kind": "user", "text": prompt},
            {"at": ago(900).to_string(), "kind": "assistant"},
            {"at": ago(300).to_string(), "kind": "notice", "text": "Bash 권한이 필요합니다"},
        ])
    );
    assert!(
        talk.as_object()
            .expect("an object")
            .get("messages_capped")
            .is_none()
    );
    let plain = lane_of(&timeline, "s-plain");
    assert_eq!(plain["name"], Value::Null);
    assert_eq!(plain["title"], "이름 없는 세션의 프롬프트");
    // 메시지가 없는 줄에는 `messages` 키도 없습니다. 묶는 일은 그림의 일이라 JSON에서는
    // 1초 간격의 메시지도 각각입니다.
    assert!(
        !lane_of(&timeline, "s-approval")
            .as_object()
            .expect("an object")
            .contains_key("messages")
    );
    assert_eq!(
        lane_of(&timeline, "s-burst")["messages"]
            .as_array()
            .expect("messages")
            .len(),
        3
    );

    // SVG: 겉면 글은 `기기 · 제목`이고 설명은 두 줄입니다. 표시마다 설명이 있고
    // 사용자와 모델이 쓴 글은 모두 이스케이프됩니다.
    let (_, _, body) = get_raw(&hub.app, "/api/v1/timeline.svg?host=mac-b").await;
    let body = String::from_utf8(body).expect("UTF-8");
    let tip = "&lt;script&gt;alert(&apos;x&apos;)&lt;/script&gt; &amp; &quot;가&quot;";
    let texts = [
        format!(">mac-b · {tip}</text>"),
        format!("{tip}&#10;mac-b · {PROJECT} · s-talk</title>"),
        ">mac-b · 이름 없는 세션의 프롬프트</text>".to_owned(),
        format!("이름 없는 세션의 프롬프트&#10;mac-b · {PROJECT} · s-plain</title>"),
        format!(
            "사용자 메시지 · {} UTC&#10;타임라인 &lt;고치기&gt; &amp; &quot;부탁&quot;</title>",
            stamp(1_800)
        ),
        format!("Claude 응답 완료 · {} UTC</title>", stamp(900)),
        format!(
            "알림 · {} UTC&#10;Bash 권한이 필요합니다</title>",
            stamp(300)
        ),
        "<polygon class=\"ct-mark ct-k-user\"".to_owned(),
        "<circle class=\"ct-mark ct-k-assistant\"".to_owned(),
        "<polygon class=\"ct-mark ct-k-notice\"".to_owned(),
        // 1초 간격의 세 메시지는 한 묶음(고리)입니다.
        "<circle class=\"ct-mark ct-cluster\"".to_owned(),
        "사용자 메시지: 요약해 줘&#10;Claude 응답 완료&#10;알림: Claude is waiting for your input</title>"
            .to_owned(),
        ">사용자 메시지</text>".to_owned(),
        ">Claude 응답 완료</text>".to_owned(),
        ">알림</text>".to_owned(),
    ];
    for text in &texts {
        assert!(body.contains(text), "{text:?} is missing:\n{body}");
    }
    assert!(!body.contains("<script"), "{body}");
    assert!(body.contains("--m-user:#534AB7;"));
    assert!(body.contains("--m-notice:#EF9F27;"));
}

// ---- 2단계: 구조 맵 SVG ----

#[tokio::test]
async fn the_map_svg_is_an_uncached_image_of_the_structure() {
    let hub = test_app();
    // 세션이 없으면 안내 한 줄짜리 그림입니다.
    let (status, headers, body) = get_raw(&hub.app, "/api/v1/map.svg").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        header_text(&headers, header::CONTENT_TYPE),
        "image/svg+xml; charset=utf-8"
    );
    assert_eq!(header_text(&headers, header::CACHE_CONTROL), "no-store");
    assert_eq!(
        header_text(&headers, header::X_CONTENT_TYPE_OPTIONS),
        "nosniff"
    );
    // 문서로 직접 열 수 있는 SVG라 아이콘과 같은 정책입니다.
    let policy = header_text(&headers, header::CONTENT_SECURITY_POLICY);
    assert!(policy.starts_with("default-src 'none'"), "{policy}");
    assert!(policy.contains("frame-ancestors 'none'"), "{policy}");
    assert!(
        !headers.contains_key(header::CONTENT_DISPOSITION),
        "inline unless asked"
    );
    let body = String::from_utf8(body).expect("UTF-8");
    assert!(body.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
    assert!(body.ends_with("</svg>"));
    assert!(body.contains("표시할 세션이 없습니다"));
    assert!(body.contains("기준 시각: "));
    assert!(body.contains(" (UTC)"));

    // 쓰기는 받지 않습니다.
    let (status, _, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/map.svg",
        None,
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);

    // 세션을 만들고 이름에 태그·`&`·따옴표가 든 세션도 하나 둡니다. 기기 `mac-b`의
    // `seq`는 `seed`가 1부터 6까지 썼으므로 그 뒤를 씁니다.
    seed_online(&hub).await;
    let hostile = [
        envelope(
            7,
            "s-named",
            "SessionStart",
            json!({
                "source": "startup",
                "session_title": "<script>alert('x')</script> & \"가\"",
            }),
            "mac-b",
        ),
        envelope(
            8,
            "s-named",
            "PreToolUse",
            json!({"tool_name": "Edit"}),
            "mac-b",
        ),
    ];
    assert_eq!(
        post_ingest(&hub.app, TOKEN_MAC_B, ingest_body("mac-b", &hostile)).await,
        StatusCode::OK
    );

    let (status, headers, body) = get_raw(&hub.app, "/api/v1/map.svg?all=1").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        header_text(&headers, header::CONTENT_TYPE),
        "image/svg+xml; charset=utf-8"
    );
    assert_eq!(header_text(&headers, header::CACHE_CONTROL), "no-store");
    assert!(
        !headers.contains_key(header::CONTENT_DISPOSITION),
        "no download was asked for"
    );
    let body = String::from_utf8(body).expect("UTF-8");
    // 구조가 그림에 있습니다: 기기 머리글, 프로젝트 상자, 상태 이름, 세부 화면 링크.
    for text in [
        ">mac-b</text>",
        ">online</text>",
        ">project-a</text>",
        ">승인 대기<",
        ">작업 중<",
        ">종료<",
        "href=\"#/s/s-working\"",
        "href=\"#/s/s-approval\"",
        "href=\"#/s/s-ended\"",
        "href=\"#/s/s-named\"",
        "· Bash",
        "· Edit",
        "기준 시각: ",
        "<g class=\"cm-session cm-s-needs_approval\">",
        "<rect class=\"cm-stripe",
    ] {
        assert!(body.contains(text), "{text:?} is missing:\n{body}");
    }
    // 기본 목록에서는 끝난 세션을 뺍니다(JSON 끝점과 같은 규칙). 범례에는 종료 색이
    // 늘 있으므로 링크로 가려냅니다.
    let (_, _, body) = get_raw(&hub.app, "/api/v1/map.svg").await;
    let body = String::from_utf8(body).expect("UTF-8");
    assert!(!body.contains("href=\"#/s/s-ended\""), "{body}");
    assert!(body.contains("href=\"#/s/s-working\""));
    // 사용자와 모델이 쓴 이름은 이스케이프되어 있어 요소가 되지 않습니다.
    assert!(!body.contains("<script"), "{body}");
    assert!(!body.contains("alert('x')</script> & \"가\""));
    assert!(
        body.contains("&lt;script&gt;alert(&apos;x&apos;)&lt;/script&gt; &amp; &quot;가&quot;"),
        "{body}"
    );
    // 두 테마의 상태 색이 그림 안의 스타일에 있습니다.
    assert!(body.contains("@media (prefers-color-scheme:dark){.ccwmap{"));
    assert!(body.contains("--m-needs_approval:#b45309;"));
    assert!(body.contains("--m-needs_approval:#f2b544;"));

    // 같은 시점을 두 번 그리면 글자까지 같은 그림입니다. 지금의 그림은 요청 시각
    // (기준 시각 줄)이 밀리초마다 달라지므로 시점을 고정해 비교합니다.
    let at = Timestamp::now()
        .checked_sub(time::Duration::seconds(5))
        .expect("valid");
    let fixed = format!("/api/v1/map.svg?all=1&at={}", query_time(at));
    let (_, _, again) = get_raw(&hub.app, &fixed).await;
    let (_, _, first) = get_raw(&hub.app, &fixed).await;
    assert_eq!(first, again, "deterministic for the same moment");
    let first = String::from_utf8(first).expect("UTF-8");
    assert!(
        first.contains(&format!("기준 시각: {at} (UTC)")),
        "the moment is in the picture (UTC): {first}"
    );
    // 과거 시점에는 기록 시작 줄이 있습니다.
    assert!(first.contains("기록 시작: "));
}

#[tokio::test]
async fn the_map_svg_downloads_as_an_attachment_named_after_its_moment() {
    let hub = test_app();
    seed_online(&hub).await;

    // 시점을 정하면 파일 이름은 그 시각(UTC)입니다.
    let at = Timestamp::now()
        .checked_sub(time::Duration::seconds(5))
        .expect("valid");
    let (status, headers, _) = get_raw(
        &hub.app,
        &format!("/api/v1/map.svg?download=1&at={}", query_time(at)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        header_text(&headers, header::CONTENT_DISPOSITION),
        format!(
            "attachment; filename=\"ccwatch-map-{}.svg\"",
            at.utc_compact()
        )
    );
    assert_eq!(
        header_text(&headers, header::CONTENT_TYPE),
        "image/svg+xml; charset=utf-8"
    );
    assert_eq!(header_text(&headers, header::CACHE_CONTROL), "no-store");

    // `true`도 받고 `0`·`false`는 내려받기가 아닙니다.
    let (_, headers, _) = get_raw(&hub.app, "/api/v1/map.svg?download=true").await;
    assert_eq!(
        header_text(&headers, header::CONTENT_DISPOSITION),
        format!(
            "attachment; filename=\"ccwatch-map-{}.svg\"",
            Timestamp::now().utc_compact()
        )
    );
    for query in ["download=0", "download=false", ""] {
        let (_, headers, _) = get_raw(&hub.app, &format!("/api/v1/map.svg?{query}")).await;
        assert!(
            !headers.contains_key(header::CONTENT_DISPOSITION),
            "{query:?}"
        );
    }
}

#[tokio::test]
async fn the_map_svg_answers_errors_as_json_400() {
    let hub = test_app();
    for (query, code) in [
        ("at=soon", "invalid_at"),
        ("at=", "invalid_at"),
        ("at=%zz", "invalid_query"),
    ] {
        let (status, headers, body) = get_raw(&hub.app, &format!("/api/v1/map.svg?{query}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query:?}");
        // 오류는 그림이 아니라 JSON 끝점과 같은 JSON 본문입니다.
        assert_eq!(
            header_text(&headers, header::CONTENT_TYPE),
            "application/json",
            "{query:?}"
        );
        assert!(
            !headers.contains_key(header::CONTENT_DISPOSITION),
            "{query:?}"
        );
        let json: Value = serde_json::from_slice(&body).expect("JSON");
        assert_eq!(json, json!({"error": code}), "{query:?}");
    }
    // `all`·`download`의 오류는 `/api/v1/sessions`의 `all`과 같은 글입니다.
    for query in [
        "all=2",
        "all=",
        "all=1&all=0",
        "download=2",
        "download=",
        "download=1&download=0",
    ] {
        let (status, headers, body) = get_raw(&hub.app, &format!("/api/v1/map.svg?{query}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query:?}");
        assert_eq!(
            header_text(&headers, header::CONTENT_TYPE),
            "application/json",
            "{query:?}"
        );
        let json: Value = serde_json::from_slice(&body).expect("JSON");
        let text = error_code(&Some(json));
        assert!(
            text.contains('`') && !text.contains('\n'),
            "a sentence naming the parameter: {query:?}: {text}"
        );
    }

    // 기록 시작보다 이른 시점도 400과 코드입니다(JSON 끝점과 같습니다).
    let recorded_since = seed_online(&hub).await;
    let early = recorded_since
        .checked_sub(time::Duration::seconds(1))
        .expect("valid");
    let (status, json, _) = call(
        &hub.app,
        Method::GET,
        &format!("/api/v1/map.svg?download=1&at={}", query_time(early)),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json, Some(json!({"error": "before_recorded_history"})));
    // 정확히 기록 시작은 그림으로 답합니다.
    let (status, _, body) = get_raw(
        &hub.app,
        &format!("/api/v1/map.svg?at={}", query_time(recorded_since)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.starts_with(b"<svg xmlns=\"http://www.w3.org/2000/svg\""));
}

// ---- 줄의 포함 규칙(끝난 구간·창 내내 죽은 줄)과 3단계: 타임라인 SVG ----

#[tokio::test]
async fn an_ended_session_stops_where_it_ended_and_no_bar_is_ever_ended() {
    let hub = test_app();
    seed_online(&hub).await;
    // 일하다가 기간 안에서 끝난 세션입니다. `mac-b`의 `seq`는 `seed`가 1부터 6까지
    // 썼으므로 그 뒤를 씁니다.
    let done = [
        envelope(
            7,
            "s-done",
            "SessionStart",
            json!({"source": "startup"}),
            "mac-b",
        ),
        envelope(8, "s-done", "UserPromptSubmit", json!({}), "mac-b"),
        envelope(
            9,
            "s-done",
            "PreToolUse",
            json!({"tool_name": "Edit"}),
            "mac-b",
        ),
        envelope(
            10,
            "s-done",
            "SessionEnd",
            json!({"reason": "exit"}),
            "mac-b",
        ),
    ];
    assert_eq!(
        post_ingest(&hub.app, TOKEN_MAC_B, ingest_body("mac-b", &done)).await,
        StatusCode::OK
    );

    // 끝난 구간은 어디에도 없습니다. 일한 세션은 끝난 시각에서 멈추고, 기간 안에
    // `ended` 구간만 있는 `s-ended`(끝난 이벤트 하나뿐)는 줄이 아예 없습니다.
    let timeline = get(&hub.app, "/api/v1/timeline").await.1.expect("json");
    // 줄은 최근 `working` 구간이 있는 줄 먼저입니다: 지금도 작업 중인 `s-working`,
    // 기간 안에 일하고 끝난 `s-done`, 작업 구간이 없는 `s-approval` 차례입니다.
    assert_eq!(lane_ids(&timeline), ["s-working", "s-done", "s-approval"]);
    let finished = lane_of(&timeline, "s-done");
    assert_eq!(states(finished), ["starting", "working"]);
    assert_eq!(finished["segments"][1]["tools"], json!(["Edit"]));
    // 살아 있는 세션의 마지막 구간은 지금(`to`)까지이고, 끝난 세션은 그보다 일찍
    // 멈춥니다.
    for lane in timeline["lanes"].as_array().expect("lanes") {
        assert!(!states(lane).contains(&"ended"), "{lane}");
        assert!(
            lane["segments"].as_array().expect("segments").len() >= 2,
            "no lane is a lone `ended` bar: {lane}"
        );
    }
    let ended_at = &finished["segments"].as_array().expect("segments")[1]["to"];
    let ended_at = Timestamp::parse(ended_at.as_str().expect("a time")).expect("valid");
    assert!(ended_at < Timestamp::now());
    assert_eq!(
        lane_of(&timeline, "s-working")["segments"][1]["to"],
        timeline["to"]
    );

    // `all`은 창 내내 죽어 있던 줄만 되살립니다. 끝난 세션과 끝난 구간은 되살리지
    // 않습니다.
    let all = get(&hub.app, "/api/v1/timeline?all=1")
        .await
        .1
        .expect("json");
    assert_eq!(lane_ids(&all), ["s-working", "s-done", "s-approval"]);
    assert!(
        !serde_json::to_string(&all)
            .expect("serializable")
            .contains("\"ended\""),
        "no `ended` anywhere, even with all=1"
    );

    // 그림도 같은 규칙입니다. 끝난 세션의 링크는 없습니다.
    let (_, _, body) = get_raw(&hub.app, "/api/v1/timeline.svg").await;
    let body = String::from_utf8(body).expect("UTF-8");
    assert!(body.contains("href=\"#/s/s-done\""), "{body}");
    assert!(!body.contains("href=\"#/s/s-ended\""), "{body}");
}

// ---- 유령 세션 숨김 (2026-12-14 설계 §1) ----

#[tokio::test]
async fn hidden_ghosts_leave_the_views_and_show_ghosts_brings_them_back() {
    let hub = test_app();
    seed_online(&hub).await;
    // 나흘 전에 죽은 세션입니다(`stale_dead` 후보).
    dead_for_days(&hub.app, 7, "s-dead").await;

    // 숨기기 전에는 `all=1`로 보입니다.
    let before = get(&hub.app, "/api/v1/timeline?all=1")
        .await
        .1
        .expect("json");
    assert!(lane_ids(&before).contains(&"s-dead"));

    // 허브와 같은 데이터베이스를 열어 `prune --apply`가 하는 일을 합니다.
    let store = Store::open(&hub.db, time::Duration::seconds(1_800)).expect("open");
    let found = store
        .ghost_candidates(Timestamp::now())
        .expect("candidates");
    assert_eq!(
        found
            .iter()
            .map(|c| (c.session_id.as_str(), c.reason.as_str()))
            .collect::<Vec<_>>(),
        [("s-dead", "stale_dead")],
        "only the four-days-dead session is a ghost"
    );
    let report = store.apply_ghost_hides(Timestamp::now()).expect("apply");
    assert_eq!((report.hidden, report.kept, report.unhidden), (1, 0, 0));

    // 기본 목록·타임라인에서 빠집니다.
    let timeline = get(&hub.app, "/api/v1/timeline?all=1")
        .await
        .1
        .expect("json");
    assert_eq!(lane_ids(&timeline), ["s-working", "s-approval"]);
    let sessions = get(&hub.app, "/api/v1/sessions?all=1")
        .await
        .1
        .expect("json");
    let listed: Vec<&str> = sessions["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .map(|row| row["session_id"].as_str().expect("id"))
        .collect();
    assert!(!listed.contains(&"s-dead"), "{listed:?}");

    // `show=ghosts`로 다시 보입니다. 표시(유령)와 사유가 함께 옵니다.
    let shown = get(&hub.app, "/api/v1/timeline?all=1&show=ghosts")
        .await
        .1
        .expect("json");
    assert!(lane_ids(&shown).contains(&"s-dead"));
    let ghost_lane = shown["lanes"]
        .as_array()
        .expect("lanes")
        .iter()
        .find(|lane| lane["session_id"] == "s-dead")
        .expect("the ghost lane");
    assert_eq!(ghost_lane["ghost"], true);
    let sessions = get(&hub.app, "/api/v1/sessions?all=1&show=ghosts")
        .await
        .1
        .expect("json");
    let ghost_row = sessions["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .find(|row| row["session_id"] == "s-dead")
        .expect("the ghost row");
    assert_eq!(ghost_row["ghost_reason"], "stale_dead");
    // 그림도 같은 규칙입니다: 기본에서는 링크가 없고 `show=ghosts`에만 있습니다.
    let (_, _, body) = get_raw(&hub.app, "/api/v1/timeline.svg?all=1").await;
    let body = String::from_utf8(body).expect("UTF-8");
    assert!(!body.contains("href=\"#/s/s-dead\""), "{body}");
    let (_, _, body) = get_raw(&hub.app, "/api/v1/timeline.svg?all=1&show=ghosts").await;
    let body = String::from_utf8(body).expect("UTF-8");
    assert!(body.contains("href=\"#/s/s-dead\""), "{body}");
    assert!(body.contains("ct-ghost"), "{body}");

    // `show`는 `ghosts`만 받습니다.
    for path in [
        "/api/v1/timeline?show=all",
        "/api/v1/timeline.svg?show=1",
        "/api/v1/sessions?show=ghosts&show=ghosts",
    ] {
        let (status, _, _) = get_raw(&hub.app, path).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
    }
}

#[tokio::test]
async fn a_session_dead_before_the_window_has_a_lane_only_with_all() {
    let hub = test_app();
    seed_online(&hub).await;
    // 나흘 전에 죽은 세션입니다. 기본 기간(지금부터 6시간)에는 창이 시작하기 전에
    // 이미 죽어 있었으므로 빠지고 `all=1`이면 들어옵니다.
    let died = dead_for_days(&hub.app, 7, "s-dead").await;
    let timeline = get(&hub.app, "/api/v1/timeline").await.1.expect("json");
    assert_eq!(lane_ids(&timeline), ["s-working", "s-approval"]);
    let all = get(&hub.app, "/api/v1/timeline?all=1")
        .await
        .1
        .expect("json");
    // 창 안에 작업 구간이 있는 줄이 먼저이고, 창 내내 죽어 있던 줄은 맨 뒤입니다.
    assert_eq!(lane_ids(&all), ["s-working", "s-dead", "s-approval"]);
    let dead = lane_of(&all, "s-dead");
    assert_eq!(states(dead), ["dead"]);
    assert_eq!(dead["segments"][0]["from"], all["from"]);
    assert_eq!(dead["segments"][0]["to"], all["to"]);

    // 죽은 시각을 창이 덮으면 죽는 모습이 보이므로 기본에서도 줄이 있습니다.
    let second = time::Duration::seconds(1);
    let window = format!(
        "from={}&to={}",
        query_time(died.checked_sub(60 * second).expect("valid")),
        query_time(died.checked_add(60 * second).expect("valid"))
    );
    let seen = get(&hub.app, &format!("/api/v1/timeline?{window}"))
        .await
        .1
        .expect("json");
    assert_eq!(lane_ids(&seen), ["s-dead"]);
    assert_eq!(states(lane_of(&seen, "s-dead")), ["dead"]);
    assert_eq!(
        lane_of(&seen, "s-dead")["segments"][0]["from"],
        died.to_string()
    );

    // 그림도 같습니다.
    let (_, _, body) = get_raw(&hub.app, "/api/v1/timeline.svg").await;
    let body = String::from_utf8(body).expect("UTF-8");
    assert!(!body.contains("href=\"#/s/s-dead\""), "{body}");
    let (_, _, body) = get_raw(&hub.app, "/api/v1/timeline.svg?all=1").await;
    let body = String::from_utf8(body).expect("UTF-8");
    assert!(body.contains("href=\"#/s/s-dead\""), "{body}");
    assert!(body.contains("<g class=\"ct-seg ct-s-dead\">"), "{body}");

    // `all`은 `/api/v1/sessions`의 `all`과 같은 규칙과 글입니다.
    for query in ["all=2", "all=", "all=1&all=0"] {
        for path in ["/api/v1/timeline", "/api/v1/timeline.svg"] {
            let (status, json, _) = call(
                &hub.app,
                Method::GET,
                &format!("{path}?{query}"),
                None,
                None,
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path}?{query:?}");
            let text = error_code(&json);
            assert!(
                text.contains('`') && !text.contains('\n'),
                "a sentence naming the parameter: {query:?}: {text}"
            );
        }
    }
}

#[tokio::test]
async fn the_timeline_svg_is_an_uncached_image_of_the_range() {
    let hub = test_app();
    // 구간이 없으면 안내 한 줄짜리 그림입니다.
    let (status, headers, body) = get_raw(&hub.app, "/api/v1/timeline.svg").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        header_text(&headers, header::CONTENT_TYPE),
        "image/svg+xml; charset=utf-8"
    );
    assert_eq!(header_text(&headers, header::CACHE_CONTROL), "no-store");
    assert_eq!(
        header_text(&headers, header::X_CONTENT_TYPE_OPTIONS),
        "nosniff"
    );
    // 문서로 직접 열 수 있는 SVG라 아이콘과 같은 정책입니다.
    let policy = header_text(&headers, header::CONTENT_SECURITY_POLICY);
    assert!(policy.starts_with("default-src 'none'"), "{policy}");
    assert!(policy.contains("frame-ancestors 'none'"), "{policy}");
    assert!(
        !headers.contains_key(header::CONTENT_DISPOSITION),
        "inline unless asked"
    );
    let body = String::from_utf8(body).expect("UTF-8");
    assert!(body.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\" class=\"ccwtl\" "));
    assert!(body.ends_with("</svg>"));
    assert!(body.contains("표시할 구간이 없습니다"));
    assert!(body.contains("기간: "));
    assert!(body.contains(" (UTC)"));

    // 쓰기는 받지 않습니다.
    let (status, _, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/timeline.svg",
        None,
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);

    // 세션을 만들고 이름에 태그·`&`·따옴표가 든 세션도 하나 둡니다.
    seed_online(&hub).await;
    let hostile = [
        envelope(
            7,
            "s-named",
            "SessionStart",
            json!({
                "source": "startup",
                "session_title": "<script>alert('x')</script> & \"가\"",
            }),
            "mac-b",
        ),
        envelope(
            8,
            "s-named",
            "PreToolUse",
            json!({"tool_name": "Edit"}),
            "mac-b",
        ),
    ];
    assert_eq!(
        post_ingest(&hub.app, TOKEN_MAC_B, ingest_body("mac-b", &hostile)).await,
        StatusCode::OK
    );

    // 기본 기간은 지금까지라 "지금" 선이 있습니다.
    let (status, headers, body) = get_raw(&hub.app, "/api/v1/timeline.svg").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        header_text(&headers, header::CONTENT_TYPE),
        "image/svg+xml; charset=utf-8"
    );
    assert_eq!(header_text(&headers, header::CACHE_CONTROL), "no-store");
    assert!(
        !headers.contains_key(header::CONTENT_DISPOSITION),
        "no download was asked for"
    );
    let body = String::from_utf8(body).expect("UTF-8");
    // 줄 이름(`기기 · 제목`), 상태 막대와 설명, 세부 화면 링크, 범례, 기간.
    for text in [
        "<title>ccwatch 타임라인</title>",
        // 이름이 없는 세션의 제목은 `프로젝트 · id8`이고 겉면 글에는 기기가 앞에
        // 붙습니다. 설명은 두 줄(제목, 기기 · 프로젝트 경로 · id8)입니다.
        ">mac-b · project-a · s-workin</text>",
        ">project-a · s-workin&#10;mac-b · ~/working/apps/project-a · s-workin</title>",
        "<g class=\"ct-seg ct-s-needs_approval\">",
        "<g class=\"ct-seg ct-s-working\">",
        "도구: Edit",
        "href=\"#/s/s-working\"",
        "href=\"#/s/s-approval\"",
        "href=\"#/s/s-named\"",
        ">승인 대기</text>",
        "<line class=\"ct-now\"",
        ">지금</text>",
        "기간: ",
        "<rect class=\"ct-bar\"",
        // 메시지 표시와 범례의 세 종류입니다.
        "<g class=\"ct-msg\">",
        "사용자 메시지 · ",
        ">사용자 메시지</text>",
        ">Claude 응답 완료</text>",
        ">알림</text>",
    ] {
        assert!(body.contains(text), "{text:?} is missing:\n{body}");
    }
    // 끝난 세션은 줄이 없으므로(기간 안에 `ended` 구간만 있습니다) 링크도 없습니다.
    assert!(!body.contains("href=\"#/s/s-ended\""), "{body}");
    // 사용자와 모델이 쓴 이름은 이스케이프되어 있어 요소가 되지 않습니다.
    assert!(!body.contains("<script"), "{body}");
    assert!(
        body.contains("&lt;script&gt;alert(&apos;x&apos;)&lt;/script&gt; &amp; &quot;가&quot;"),
        "{body}"
    );
    // 두 테마의 상태 색이 그림 안의 스타일에 있습니다.
    assert!(body.contains("@media (prefers-color-scheme:dark){.ccwtl{"));
    assert!(body.contains("--m-needs_approval:#b45309;"));
    assert!(body.contains("--m-needs_approval:#f2b544;"));

    // 같은 기간을 두 번 그리면 글자까지 같은 그림입니다. 지금까지의 기간은 요청
    // 시각마다 다르므로 끝이 과거인 기간으로 고정해 비교합니다. 과거 기간에는
    // "지금" 선이 없습니다.
    let now = Timestamp::now();
    let (from, to) = (
        now.checked_sub(time::Duration::seconds(400))
            .expect("valid"),
        now.checked_sub(time::Duration::seconds(100))
            .expect("valid"),
    );
    let fixed = format!(
        "/api/v1/timeline.svg?from={}&to={}",
        query_time(from),
        query_time(to)
    );
    let (_, _, first) = get_raw(&hub.app, &fixed).await;
    let (_, _, again) = get_raw(&hub.app, &fixed).await;
    assert_eq!(first, again, "deterministic for the same range");
    let first = String::from_utf8(first).expect("UTF-8");
    assert!(
        first.contains(&format!("기간: {from} ~ {to} (UTC)")),
        "the range is in the picture (UTC): {first}"
    );
    // "지금" 선은 없습니다(선의 스타일 규칙 자체는 늘 그림 안에 있습니다).
    assert!(!first.contains("<line class=\"ct-now\""), "{first}");
    assert!(first.contains("href=\"#/s/s-working\""));
    // 걸러낸 이름은 그림에도 적힙니다.
    let by_host = get_raw(&hub.app, "/api/v1/timeline.svg?host=mac-c").await.2;
    let by_host = String::from_utf8(by_host).expect("UTF-8");
    assert!(!by_host.contains("href=\"#/s/s-working\""), "{by_host}");
}

#[tokio::test]
async fn the_timeline_svg_downloads_as_an_attachment_named_after_its_end() {
    let hub = test_app();
    // 기간의 끝을 정하면 파일 이름은 그 시각(UTC)입니다.
    let to = Timestamp::now()
        .checked_sub(time::Duration::seconds(5))
        .expect("valid");
    let (status, headers, _) = get_raw(
        &hub.app,
        &format!("/api/v1/timeline.svg?download=1&to={}", query_time(to)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        header_text(&headers, header::CONTENT_DISPOSITION),
        format!(
            "attachment; filename=\"ccwatch-timeline-{}.svg\"",
            to.utc_compact()
        )
    );
    assert_eq!(
        header_text(&headers, header::CONTENT_TYPE),
        "image/svg+xml; charset=utf-8"
    );
    assert_eq!(header_text(&headers, header::CACHE_CONTROL), "no-store");

    // `true`도 받고 `0`·`false`는 내려받기가 아닙니다.
    let (_, headers, _) = get_raw(&hub.app, "/api/v1/timeline.svg?download=true").await;
    let name = header_text(&headers, header::CONTENT_DISPOSITION);
    assert!(
        name.starts_with("attachment; filename=\"ccwatch-timeline-") && name.ends_with(".svg\""),
        "{name}"
    );
    for query in ["download=0", "download=false", ""] {
        let (_, headers, _) = get_raw(&hub.app, &format!("/api/v1/timeline.svg?{query}")).await;
        assert!(
            !headers.contains_key(header::CONTENT_DISPOSITION),
            "{query:?}"
        );
    }
}

#[tokio::test]
async fn the_timeline_svg_answers_errors_as_json_400() {
    let hub = test_app();
    let night = "2024-12-01T00:00:00Z";
    for (query, code) in [
        ("from=soon".to_owned(), "invalid_from"),
        ("to=".to_owned(), "invalid_to"),
        ("host=%zz".to_owned(), "invalid_query"),
        (
            format!("from={night}&to=2024-12-08T00:00:01Z"),
            "range_too_long",
        ),
        (
            "from=2024-12-02T00:00:00Z&to=2024-12-01T00:00:00Z".to_owned(),
            "inverted_range",
        ),
    ] {
        let (status, headers, body) =
            get_raw(&hub.app, &format!("/api/v1/timeline.svg?{query}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query:?}");
        // 오류는 그림이 아니라 JSON 끝점과 같은 JSON 본문입니다.
        assert_eq!(
            header_text(&headers, header::CONTENT_TYPE),
            "application/json",
            "{query:?}"
        );
        assert!(
            !headers.contains_key(header::CONTENT_DISPOSITION),
            "{query:?}"
        );
        let json: Value = serde_json::from_slice(&body).expect("JSON");
        assert_eq!(json, json!({"error": code}), "{query:?}");
    }
    // `all`·`download`·거듭된 매개변수의 오류는 문장입니다.
    for query in [
        "all=2",
        "all=",
        "download=2",
        "download=",
        "download=1&download=0",
        "host=a&host=b",
    ] {
        let (status, headers, body) =
            get_raw(&hub.app, &format!("/api/v1/timeline.svg?{query}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query:?}");
        assert_eq!(
            header_text(&headers, header::CONTENT_TYPE),
            "application/json",
            "{query:?}"
        );
        let json: Value = serde_json::from_slice(&body).expect("JSON");
        let text = error_code(&Some(json));
        assert!(
            text.contains('`') && !text.contains('\n'),
            "a sentence naming the parameter: {query:?}: {text}"
        );
    }
    // 받아들여지는 기간은 그림으로 답합니다.
    let (status, _, body) = get_raw(
        &hub.app,
        &format!("/api/v1/timeline.svg?from={night}&to={night}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.starts_with(b"<svg xmlns=\"http://www.w3.org/2000/svg\""));
}

#[tokio::test]
async fn map_and_timeline_fold_headless_by_default_and_headless_all_restores_flat_output() {
    let hub = test_app();
    // 부모 1개(pid=100), 자식 3개(1개 live, 2개 ended), 중첩 손자 1개(live),
    // 부모 없는 headless 2개(sdk-cli).
    let p_start = Timestamp::from_unix_secs(T0);
    let c1_start = Timestamp::from_unix_secs(T0 + 10);
    let mut parent = envelope(
        1,
        "parent-0001",
        "SessionStart",
        json!({"source": "startup", "session_title": "대화형 부모"}),
        "mac-b",
    );
    parent.claude_pid = Some(100);
    parent.proc_start = p_start;
    parent.entrypoint = Some("claude-desktop".to_owned());

    let mut parent_work = envelope(
        2,
        "parent-0001",
        "PreToolUse",
        json!({"tool_name": "Bash"}),
        "mac-b",
    );
    parent_work.claude_pid = Some(100);
    parent_work.proc_start = p_start;

    let mk_child = |seq: u64,
                    id: &str,
                    pid: u32,
                    start: Option<Timestamp>,
                    parent_pid: Option<u32>,
                    parent_start: Option<Timestamp>,
                    title: &str| {
        let mut e = envelope(
            seq,
            id,
            "SessionStart",
            json!({"source": "startup", "session_title": title}),
            "mac-b",
        );
        e.claude_pid = Some(pid);
        e.proc_start = start;
        e.parent_claude_pid = parent_pid;
        e.parent_proc_start = parent_start;
        e.entrypoint = Some("sdk-cli".to_owned());
        e
    };

    let c1 = mk_child(3, "child-0001", 201, c1_start, Some(100), p_start, "하위 1");
    let c2 = mk_child(
        4,
        "child-0002",
        202,
        Timestamp::from_unix_secs(T0 + 20),
        Some(100),
        p_start,
        "하위 2",
    );
    let mut c2_end = envelope(
        5,
        "child-0002",
        "SessionEnd",
        json!({"reason": "exit"}),
        "mac-b",
    );
    c2_end.claude_pid = Some(202);
    c2_end.proc_start = Timestamp::from_unix_secs(T0 + 20);
    let c3 = mk_child(
        6,
        "child-0003",
        203,
        Timestamp::from_unix_secs(T0 + 30),
        Some(100),
        p_start,
        "하위 3",
    );
    let mut c3_end = envelope(
        7,
        "child-0003",
        "SessionEnd",
        json!({"reason": "exit"}),
        "mac-b",
    );
    c3_end.claude_pid = Some(203);
    c3_end.proc_start = Timestamp::from_unix_secs(T0 + 30);
    let grand = mk_child(
        8,
        "grand-0001",
        301,
        Timestamp::from_unix_secs(T0 + 40),
        Some(201),
        c1_start,
        "중첩 손자",
    );
    let bg1 = mk_child(
        9,
        "bg-0001",
        401,
        Timestamp::from_unix_secs(T0 + 50),
        None,
        None,
        "백그라운드 1",
    );
    let bg2 = mk_child(
        10,
        "bg-0002",
        402,
        Timestamp::from_unix_secs(T0 + 60),
        None,
        None,
        "백그라운드 2",
    );

    let events = [
        parent,
        parent_work,
        c1,
        c2,
        c2_end,
        c3,
        c3_end,
        grand,
        bg1,
        bg2,
    ];
    let (status, _, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/ingest",
        Some(TOKEN_MAC_B),
        Some(ingest_body("mac-b", &events)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // 1. 구조 맵 JSON·SVG: 기본 접기 vs headless=all.
    let (status, json) = get(&hub.app, "/api/v1/map").await;
    assert_eq!(status, StatusCode::OK);
    let folded_map = json.expect("json");
    let mac_b = &folded_map["hosts"][0];
    let cards = mac_b["projects"][0]["sessions"].as_array().expect("cards");
    assert_eq!(cards.len(), 1, "only interactive parent has a card");
    assert_eq!(cards[0]["session_id"], "parent-0001");
    // ended된 c2·c3는 기본 맵(all=0)에서 빠지고, 살아 있는 c1·grand(2개)가 접힙니다.
    assert_eq!(cards[0]["folded_children"]["total"], 2);
    assert_eq!(cards[0]["folded_children"]["live"], 2);
    assert_eq!(mac_b["background"]["total"], 2);

    let (status, _, svg_bytes) = get_raw(&hub.app, "/api/v1/map.svg").await;
    assert_eq!(status, StatusCode::OK);
    let svg = String::from_utf8(svg_bytes).expect("utf8");
    assert!(svg.contains("+2</text>"), "{svg}");
    assert!(svg.contains("백그라운드 실행 2개"), "{svg}");

    let (status, json) = get(&hub.app, "/api/v1/map?headless=all").await;
    assert_eq!(status, StatusCode::OK);
    let flat_map = json.expect("json");
    assert_eq!(
        flat_map["hosts"][0]["projects"][0]["sessions"]
            .as_array()
            .expect("cards")
            .len(),
        5,
        "parent + c1 + grand + bg1 + bg2"
    );
    assert!(flat_map["hosts"][0].get("background").is_none());

    let (status, _, svg_bytes) = get_raw(&hub.app, "/api/v1/map.svg?headless=all").await;
    assert_eq!(status, StatusCode::OK);
    let flat_svg = String::from_utf8(svg_bytes).expect("utf8");
    assert!(!flat_svg.contains("class=\"cm-badge-text\""));
    assert!(!flat_svg.contains("백그라운드 실행"));

    // 2. 타임라인 JSON·SVG: 기본 접기 vs headless=all. 조상 없는 임시 실행(bg1·bg2)도
    // 제 줄을 갖습니다(2026-12-14 설계 §3). `working` 구간이 있는 것은 부모뿐이라
    // 부모가 가장 위이고, 나머지는 첫 구간 시작 순입니다.
    let (status, json) = get(&hub.app, "/api/v1/timeline").await;
    assert_eq!(status, StatusCode::OK);
    let folded_tl = json.expect("json");
    assert_eq!(lane_ids(&folded_tl), ["parent-0001", "bg-0001", "bg-0002"]);
    assert_eq!(
        folded_tl["lanes"][0]["children"]
            .as_array()
            .expect("children")
            .len(),
        4,
        "c1 + c2 + c3 + grand all ran in the window"
    );

    let (status, _, tl_bytes) = get_raw(&hub.app, "/api/v1/timeline.svg").await;
    assert_eq!(status, StatusCode::OK);
    let tl_svg = String::from_utf8(tl_bytes).expect("utf8");
    assert!(tl_svg.contains("↳ 하위 실행 4개"), "{tl_svg}");
    assert!(tl_svg.contains("mac-b · 백그라운드 1"), "{tl_svg}");
    assert!(tl_svg.contains("mac-b · 백그라운드 2"), "{tl_svg}");

    let (status, json) = get(&hub.app, "/api/v1/timeline?headless=all").await;
    assert_eq!(status, StatusCode::OK);
    let flat_tl = json.expect("json");
    assert_eq!(flat_tl["lanes"].as_array().expect("lanes").len(), 7);
    assert!(flat_tl.get("background").is_none());

    // 3. 잘못된 headless 값은 400입니다.
    for path in [
        "/api/v1/map?headless=1",
        "/api/v1/map.svg?headless=yes",
        "/api/v1/timeline?headless=fold",
        "/api/v1/timeline.svg?headless=all&headless=all",
    ] {
        let (status, _, _) = get_raw(&hub.app, path).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
    }
}

#[tokio::test]
async fn map_and_map_svg_include_24h_message_edges_and_links_zero_turns_them_off() {
    let hub = test_app();
    // 2개 기기(mac-b·mac-c), 대화형 세션 3개(alpha·beta on mac-b, gamma on mac-c) +
    // alpha의 접힌 headless 자식 1개(child-a). 모든 matched_by 종류(name+tool·name·tool·none) 포함.
    let now_s = Timestamp::now().unix_timestamp();
    let at_s = |delta: i64| Timestamp::from_unix_secs(now_s + delta).expect("valid");
    let p_start = at_s(-600);
    let c_start = at_s(-500);

    let mk = |seq: u64, host: &str, sid: &str, event: &str, data: Value, delta: i64| {
        let mut e = envelope(seq, sid, event, data, host);
        e.ts = at_s(delta);
        e
    };

    // mac-b 세션: alpha(부모), beta(같은 기기), child-a(alpha의 headless 자식).
    let mut alpha_start = mk(
        1,
        "mac-b",
        "alpha-0001",
        "SessionStart",
        json!({"source": "startup", "session_title": "알파 부모"}),
        -600,
    );
    alpha_start.claude_pid = Some(1001);
    alpha_start.proc_start = Some(p_start);
    alpha_start.entrypoint = Some("claude-desktop".to_owned());

    let mut beta_start = mk(
        2,
        "mac-b",
        "beta-0002",
        "SessionStart",
        json!({"source": "startup", "session_title": "베타 세션"}),
        -550,
    );
    beta_start.entrypoint = Some("cli".to_owned());

    let mut child_start = mk(
        3,
        "mac-b",
        "child-a-0003",
        "SessionStart",
        json!({"source": "startup", "session_title": "하위 보낸이"}),
        -500,
    );
    child_start.claude_pid = Some(2001);
    child_start.proc_start = Some(c_start);
    child_start.parent_claude_pid = Some(1001);
    child_start.parent_proc_start = Some(p_start);
    child_start.entrypoint = Some("sdk-cli".to_owned());

    // 1. 접힌 headless 자식(child-a)이 SendMessage → mac-c의 gamma가 수신 (`name+tool`).
    let mut child_send = mk(
        4,
        "mac-b",
        "child-a-0003",
        "PreToolUse",
        json!({"tool_name": "SendMessage"}),
        -200,
    );
    child_send.claude_pid = Some(2001);
    child_send.proc_start = Some(c_start);

    // 2. beta(이름만, SendMessage 없음) → alpha가 수신 (`name`).
    let mut rx_from_beta = mk(
        5,
        "mac-b",
        "alpha-0001",
        "UserPromptSubmit",
        json!({"prompt_excerpt": r#"<cross-session-message from="local_beta" from-name="베타 세션">본문"#}),
        -150,
    );
    rx_from_beta.claude_pid = Some(1001);
    rx_from_beta.proc_start = Some(p_start);

    // 3. 외부 노드(`none`, 매칭 실패) → beta가 수신.
    let rx_from_ext = mk(
        6,
        "mac-b",
        "beta-0002",
        "UserPromptSubmit",
        json!({"prompt_excerpt": r#"<cross-session-message from="bridge:session_remote" from-name="원격 세션">본문"#}),
        -100,
    );

    let (status, _, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/ingest",
        Some(TOKEN_MAC_B),
        Some(ingest_body(
            "mac-b",
            &[
                alpha_start,
                beta_start,
                child_start,
                child_send,
                rx_from_beta,
                rx_from_ext,
            ],
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // mac-c 세션: gamma.
    let mut gamma_start = mk(
        1,
        "mac-c",
        "gamma-0004",
        "SessionStart",
        json!({"source": "startup", "session_title": "감마 미니"}),
        -580,
    );
    gamma_start.entrypoint = Some("claude-desktop".to_owned());

    // child-a의 SendMessage 1초 뒤 수신 (`name+tool`, 접힌 자식이므로 부모 alpha 카드에 부착).
    let rx_from_child = mk(
        2,
        "mac-c",
        "gamma-0004",
        "UserPromptSubmit",
        json!({"prompt_excerpt": r#"<cross-session-message from="local_child" from-name="하위 보낸이">본문"#}),
        -199,
    );

    // gamma가 SendMessage → beta가 다른 이름으로 2초 뒤 수신 (`tool`).
    let gamma_send = mk(
        3,
        "mac-c",
        "gamma-0004",
        "PreToolUse",
        json!({"tool_name": "SendMessage"}),
        -50,
    );

    let (status, _, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/ingest",
        Some(TOKEN_MAC_C),
        Some(ingest_body(
            "mac-c",
            &[gamma_start, rx_from_child, gamma_send],
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let rx_from_gamma_tool = mk(
        7,
        "mac-b",
        "beta-0002",
        "UserPromptSubmit",
        json!({"prompt_excerpt": r#"<cross-session-message from="bridge:session_g" from-name="별칭 감마">본문"#}),
        -48,
    );
    let (status, _, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/ingest",
        Some(TOKEN_MAC_B),
        Some(ingest_body("mac-b", &[rx_from_gamma_tool])),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // 1. 기본 `GET /api/v1/map`: 4개 엣지(alpha[child-a 부착]→gamma, beta→alpha, gamma→beta, External→beta).
    let (status, json) = get(&hub.app, "/api/v1/map").await;
    assert_eq!(status, StatusCode::OK);
    let body = json.expect("json");
    let edges = body["edges"].as_array().expect("edges present by default");
    assert_eq!(edges.len(), 4, "{edges:?}");
    assert!(edges.iter().any(|e| {
        e["from"]["kind"] == "session"
            && e["from"]["session_id"] == "alpha-0001"
            && e["to"]["session_id"] == "gamma-0004"
            && e["best_matched_by"] == "name+tool"
    }));
    assert!(edges.iter().any(|e| {
        e["from"]["session_id"] == "beta-0002"
            && e["to"]["session_id"] == "alpha-0001"
            && e["best_matched_by"] == "name"
    }));
    assert!(edges.iter().any(|e| {
        e["from"]["session_id"] == "gamma-0004"
            && e["to"]["session_id"] == "beta-0002"
            && e["best_matched_by"] == "tool"
    }));
    assert!(edges.iter().any(|e| {
        e["from"]["kind"] == "external"
            && e["to"]["session_id"] == "beta-0002"
            && e["best_matched_by"] == "none"
    }));
    assert_eq!(body["external_senders"], json!(["원격 세션"]));

    // 2. 기본 `GET /api/v1/map.svg`: 전용 엣지 층(카드 자리를 뺀 마스크), 점선, 외부 상자, 툴팁.
    let (status, _, svg_bytes) = get_raw(&hub.app, "/api/v1/map.svg").await;
    assert_eq!(status, StatusCode::OK);
    let svg = String::from_utf8(svg_bytes).expect("utf8");
    assert!(svg.contains("<g class=\"cm-edges\" mask=\"url(#cm-edge-mask)\">"));
    assert!(svg.contains("<mask id=\"cm-edge-mask\" maskUnits=\"userSpaceOnUse\""));
    assert!(svg.contains("<g class=\"cm-edge is-dashed\">"));
    assert!(svg.contains("<g class=\"cm-external\">"));
    assert!(svg.contains("시각으로 짐작함"));
    assert!(svg.contains("보낸 세션을 모름"));
    // 엣지의 설명에는 이름·건수·마지막 시각만 있고 메시지 본문은 없습니다.
    assert!(svg.contains("건 · 마지막 "));
    assert!(!svg.contains(">본문"), "no message body in the picture");

    // 3. `links=0`: JSON에서 `edges` 생략, SVG에서 엣지·마스크·외부 상자 생략.
    let (status, json) = get(&hub.app, "/api/v1/map?links=0").await;
    assert_eq!(status, StatusCode::OK);
    let no_links = json.expect("json");
    assert!(no_links.get("edges").is_none());
    assert!(no_links.get("external_senders").is_none());

    let (status, _, svg_bytes) = get_raw(&hub.app, "/api/v1/map.svg?links=0").await;
    assert_eq!(status, StatusCode::OK);
    let plain_svg = String::from_utf8(svg_bytes).expect("utf8");
    assert!(!plain_svg.contains("cm-edges"));
    assert!(!plain_svg.contains("cm-edge-mask"));
    assert!(!plain_svg.contains("cm-external"));
    // 카드·상자의 자리는 엣지를 켤 때와 같습니다(엣지가 카드를 밀지 않습니다).
    fn card_rects(text: &str) -> Vec<&str> {
        text.split("<rect class=\"cm-card\" ")
            .skip(1)
            .map(|rest| rest.split("/>").next().unwrap_or_default())
            .collect()
    }
    assert_eq!(card_rects(&plain_svg), card_rects(&svg));

    // 4. 잘못된 `links` 값은 400입니다.
    for path in [
        "/api/v1/map?links=2",
        "/api/v1/map?links=",
        "/api/v1/map.svg?links=yes",
        "/api/v1/map.svg?links=0&links=1",
    ] {
        let (status, _, _) = get_raw(&hub.app, path).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
    }
}

#[tokio::test]
async fn timeline_and_timeline_svg_render_cross_session_messages_without_excerpts() {
    let hub = test_app();
    let now_s = Timestamp::now().unix_timestamp();
    let at_s = |delta: i64| Timestamp::from_unix_secs(now_s + delta).expect("valid");
    let hms = |ts: Timestamp| {
        let date = ts.as_offset_datetime();
        format!(
            "{:02}:{:02}:{:02}",
            date.hour(),
            date.minute(),
            date.second()
        )
    };
    let mk = |seq: u64, sid: &str, event: &str, data: Value, delta: i64| {
        let mut e = envelope(seq, sid, event, data, "mac-b");
        e.ts = at_s(delta);
        e
    };

    let sender_start = mk(
        1,
        "sender-001",
        "SessionStart",
        json!({"source": "startup", "session_title": "보낸 세션"}),
        -600,
    );
    let receiver_start = mk(
        2,
        "receiver-002",
        "SessionStart",
        json!({"source": "startup", "session_title": "받는 세션"}),
        -590,
    );
    let rx_known = mk(
        3,
        "receiver-002",
        "UserPromptSubmit",
        json!({"prompt_excerpt": r#"<cross-session-message from="local_1" from-name="보낸 세션">비밀 본문 1</cross-session-message>"#}),
        -300,
    );
    let rx_unknown = mk(
        4,
        "receiver-002",
        "UserPromptSubmit",
        json!({"prompt_excerpt": r#"<cross-session-message from="remote_9" from-name="알수없음">비밀 본문 2</cross-session-message>"#}),
        -60,
    );

    assert_eq!(
        post_ingest(
            &hub.app,
            TOKEN_MAC_B,
            ingest_body(
                "mac-b",
                &[sender_start, receiver_start, rx_known, rx_unknown]
            ),
        )
        .await,
        StatusCode::OK
    );

    // 1. JSON: 교차 세션 메시지는 `session_message` 종류이고 본문 앞부분이 절대 나오지 않습니다.
    let (status, json) = get(&hub.app, "/api/v1/timeline").await;
    assert_eq!(status, StatusCode::OK);
    let timeline = json.expect("json");
    let raw_json = timeline.to_string();
    assert!(!raw_json.contains("<cross-session-message"), "{raw_json}");
    assert!(!raw_json.contains("비밀 본문"), "{raw_json}");

    let recv_lane = lane_of(&timeline, "receiver-002");
    assert_eq!(
        recv_lane["messages"],
        json!([
            {"at": at_s(-300).to_string(), "kind": "session_message", "text": "보낸 세션"},
            {"at": at_s(-60).to_string(), "kind": "session_message"},
        ])
    );

    // 2. SVG: 전용 마크 클래스와 `← <보낸 세션> · HH:MM:SS` / `← 보낸 세션을 모름 · HH:MM:SS` 툴팁.
    let (status, _, svg_bytes) = get_raw(&hub.app, "/api/v1/timeline.svg").await;
    assert_eq!(status, StatusCode::OK);
    let svg = String::from_utf8(svg_bytes).expect("utf8");
    assert!(svg.contains("ct-mark ct-k-session_message"), "{svg}");
    assert!(!svg.contains("cross-session-message"), "{svg}");
    assert!(!svg.contains("비밀 본문"), "{svg}");
    assert!(
        svg.contains(&format!("<title>← 보낸 세션 · {}</title>", hms(at_s(-300)))),
        "{svg}"
    );
    assert!(
        svg.contains(&format!(
            "<title>← 보낸 세션을 모름 · {}</title>",
            hms(at_s(-60))
        )),
        "{svg}"
    );
}
