//! 토큰 사용량 HTTP 계약 통합 테스트 (docs/tasks/m8.md §1.4–§1.5·§2).
//!
//! 라우터에 `oneshot`으로 요청을 보냅니다. 데이터베이스는 임시 디렉터리에 있습니다.
//! 여기서는 끝점의 계약을 봅니다. 순수 함수의 규칙은 `usage` 모듈이, 저장소의
//! 이어짐(덮어쓰기·보관 기간)은 `store::usage`가 따로 검증합니다.
//!
//! - `POST /api/v1/usage`: 기기 토큰(401), 기기 이름(403), 검사 코드(400), 덮어쓰기
//!   멱등, 본문 상한(413).
//! - `GET /api/v1/usage`: 묻는 기준별 합계와 걸러내기, 창의 경계, 오류 코드,
//!   `[mattermost] timezone`을 따르는 날짜. 2단계: 제공자 묶기·걸러내기, `<synthetic>`
//!   빼기.
//! - `GET /api/v1/usage.svg`(2단계): 그림의 머리글, 같은 질의면 같은 그림, 깃발
//!   (`hide_cache_read`·`hourly`·`download`), 이스케이프, 오류.
//! - 세션 목록·상세의 `usage` 키는 사용량 행이 있을 때만 있습니다.
//!
//! 행은 숫자만 든 손으로 만든 조각입니다. 기기가 무엇을 보내는지(대화 글과 경로가
//! 빠져 있는지)는 `ccwatch-agent`의 시험이 봅니다.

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
use ccwatch_core::wire::IngestBody;
use ccwatch_core::wire::MAX_USAGE_BYTES;
use ccwatch_core::wire::MAX_USAGE_ROWS;
use ccwatch_hub::AppState;
use ccwatch_hub::HubConfig;
use ccwatch_hub::ProviderRule;
use ccwatch_hub::Store;
use ccwatch_hub::USAGE_KEEP;
use ccwatch_hub::app;
use ccwatch_hub::sha256_hex;
use serde_json::Value;
use serde_json::json;
use tokio::sync::watch;
use tower::ServiceExt;

const TOKEN_MAC_B: &str = "token-for-mac-b";
const TOKEN_MAC_C: &str = "token-for-mac-c";
const MAC_B: &str = "mac-b";
const MAC_C: &str = "mac-c";
const SESSION: &str = "caafa479-2eb5-46ea-a355-7cb7625fe2e2";
const OTHER: &str = "0f0f0f0f-1111-4222-8333-444444444444";
const MODEL: &str = "claude-opus-5-5";
const GLM: &str = "glm-5.4";
/// Claude Code의 내부 자리표시자입니다(2단계에서 읽기를 빼는 모델).
const SYNTHETIC: &str = "<synthetic>";
const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;
/// 2026-12-11T00:00:00Z입니다.
const T0: i64 = 1_796_947_200;

fn at(secs: i64) -> Timestamp {
    Timestamp::from_unix_secs(secs).expect("valid")
}

/// 질의 문자열에 넣을 시각입니다. `:`는 percent 표기로 적습니다.
fn query_time(at: Timestamp) -> String {
    at.to_string().replace(':', "%3A")
}

/// 임시 데이터베이스를 쓰는 라우터입니다.
struct TestApp {
    /// 임시 공간입니다. 시험이 끝날 때까지 붙들고 있습니다(비밀 파일 포함).
    _dir: tempfile::TempDir,
    app: Router,
}

/// 등록된 기기 둘 든 허브의 라우터입니다.
///
/// `day_zone`은 `[mattermost] timezone`의 IANA 이름입니다. `Some`이면 `[mattermost]`
/// 표를 넣어 허브가 그 시간대로 날짜를 셉니다. `None`이면 표가 없어 UTC입니다.
fn test_app(day_zone: Option<&str>) -> TestApp {
    test_app_with(day_zone, Vec::new())
}

/// [`test_app`]에 운영자의 제공자 규칙(`hub.toml`의 `[[usage.providers]]`)을 더한
/// 허브의 라우터입니다.
fn test_app_with(day_zone: Option<&str>, providers: Vec<ProviderRule>) -> TestApp {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut toml = format!(
        "db = '{}'\nlisten = '127.0.0.1:9'\n\
         [[hosts]]\nname = '{MAC_B}'\ntoken_sha256 = '{}'\n\
         [[hosts]]\nname = '{MAC_C}'\ntoken_sha256 = '{}'\n",
        dir.path().join("hub.db").display(),
        sha256_hex(TOKEN_MAC_B),
        sha256_hex(TOKEN_MAC_C),
    );
    if let Some(day_zone) = day_zone {
        // 슬래시 명령 토큰 파일입니다. 표가 있으려면 꼭 있어야 해서 만듭니다. 쓰이지는
        // 않습니다.
        let token = dir.path().join("command-token");
        write_secret(&token, "a-command-token");
        toml.push_str(&format!(
            "[mattermost]\ncommand_token_file = '{}'\nallowed_user_ids = ['u1']\ntimezone = '{day_zone}'\n",
            token.display()
        ));
    }
    // 운영자의 제공자 규칙은 `hub.toml`에 적은 대로입니다(시험 이름에는 작은따옴표가
    // 없습니다).
    for rule in &providers {
        toml.push_str(&format!(
            "[[usage.providers]]\nprefix = '{}'\nname = '{}'\n",
            rule.prefix, rule.name
        ));
    }
    let config = HubConfig::from_toml(&toml).expect("a valid hub.toml");
    // 허브는 시작할 때(`serve`) 운영자의 규칙을 저장소에 넣습니다. 여기서는 그것을
    // 흉내 냅니다.
    assert_eq!(config.usage.providers, providers);
    let store = Store::open(&config.db, time::Duration::seconds(1_800))
        .expect("open")
        .with_usage_providers(config.usage.providers.clone());
    let state = AppState::new(store, config.hosts.clone(), watch::channel(false).1)
        .with_mattermost(
            config
                .mattermost
                .as_ref()
                .map(|mattermost| mattermost.resolve(None).expect("the secrets are read")),
        );
    TestApp {
        _dir: dir,
        app: app(state),
    }
}

/// 권한 `0600`인 비밀 파일을 만듭니다.
fn write_secret(path: &std::path::Path, text: &str) {
    std::fs::write(path, text).expect("write the secret");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).expect("chmod 600");
    }
}

/// 이 기기에 시간대 데이터베이스(tzdb)가 있는지입니다. hub는 시간대 규칙을 실행 파일에
/// 넣지 않고 시스템 tzdb에서 읽습니다.
fn has_tzdb() -> bool {
    std::path::Path::new("/usr/share/zoneinfo/Asia/Seoul").is_file()
}

/// 요청 하나를 보내 (상태, JSON 본문)를 돌려줍니다.
async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Vec<u8>>,
) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let body = match body {
        Some(bytes) => Body::from(bytes),
        None => Body::empty(),
    };
    let request = request.body(body).expect("a valid request");
    let response = app.clone().oneshot(request).await.expect("a response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024)
        .await
        .expect("a body");
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

/// `GET` 요청 하나를 보내 (상태, 머리글, 본문 글)을 돌려줍니다. 그림 응답(JSON이
/// 아닌 것)을 볼 때 씁니다.
async fn call_text(app: &Router, uri: &str) -> (StatusCode, HeaderMap, String) {
    let request = Request::builder()
        .method(Method::GET)
        .uri(uri)
        .body(Body::empty())
        .expect("a valid request");
    let response = app.clone().oneshot(request).await.expect("a response");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024)
        .await
        .expect("a body");
    let text = String::from_utf8(bytes.to_vec()).expect("the picture is UTF-8");
    (status, headers, text)
}

/// 그림을 받아야 하는 `GET /api/v1/usage.svg?…`입니다. `query`는 `?`로 시작합니다.
async fn picture(app: &Router, query: &str) -> (HeaderMap, String) {
    let (status, headers, text) = call_text(app, &format!("/api/v1/usage.svg{query}")).await;
    assert_eq!(status, StatusCode::OK, "{query:?}: {text}");
    assert_eq!(
        headers.get(header::CONTENT_TYPE),
        Some(&header::HeaderValue::from_static(
            "image/svg+xml; charset=utf-8"
        )),
        "{query:?}"
    );
    assert_eq!(
        headers.get(header::CACHE_CONTROL),
        Some(&header::HeaderValue::from_static("no-store")),
        "{query:?}"
    );
    (headers, text)
}

/// 행 하나입니다. 입력은 `input`이고 나머지 누계는 행마다 정해진 값입니다(출력 2,
/// 캐시 생성 3, 캐시 읽기 4, 사고 1, 응답 1). 그래서 한 행의 합계는 `input + 9`입니다.
fn row(session: &str, model: &str, source: &str, bucket: &str, input: u64) -> Value {
    json!({
        "session_id": session,
        "model": model,
        "source": source,
        "bucket": bucket,
        "input": input,
        "output": 2,
        "cache_creation": 3,
        "cache_read": 4,
        "thinking": 1,
        "messages": 1,
    })
}

fn body(host: &str, rows: Vec<Value>) -> Vec<u8> {
    serde_json::to_vec(&json!({ "host": host, "rows": rows })).expect("serializable")
}

async fn upload(app: &Router, token: &str, host: &str, rows: Vec<Value>) -> (StatusCode, Value) {
    call(
        app,
        Method::POST,
        "/api/v1/usage",
        Some(token),
        Some(body(host, rows)),
    )
    .await
}

/// 맞는 토큰으로 `mac-b`의 행을 보냅니다. 200이어야 합니다.
async fn send(app: &Router, rows: Vec<Value>) {
    let (status, json) = upload(app, TOKEN_MAC_B, MAC_B, rows).await;
    assert_eq!(status, StatusCode::OK, "{json:?}");
}

/// 200이어야 하는 `GET /api/v1/usage?…`의 JSON입니다. `query`는 `?`로 시작합니다.
async fn report(app: &Router, query: &str) -> Value {
    let (status, json) = call(
        app,
        Method::GET,
        &format!("/api/v1/usage{query}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{query:?}: {json:?}");
    json
}

/// 기간을 정한 질의입니다. 창은 `[from, to)`입니다(유닉스 초).
fn range(from: i64, to: i64) -> String {
    format!("?from={}&to={}", query_time(at(from)), query_time(at(to)))
}

/// `n`행의 합계를 (입력, 출력, 캐시 생성, 캐시 읽기, 사고, 응답 수, 합계)으로 셉니다.
fn of(inputs: &[u64]) -> Vec<u64> {
    let n = inputs.len() as u64;
    vec![
        inputs.iter().sum(),
        2 * n,
        3 * n,
        4 * n,
        n,
        n,
        inputs.iter().sum::<u64>() + 9 * n,
    ]
}

/// 합계를 [`of`]와 같은 차례로 옮깁니다.
fn counters(json: &Value) -> Vec<u64> {
    [
        "input",
        "output",
        "cache_creation",
        "cache_read",
        "thinking",
        "messages",
        "total",
    ]
    .map(|key| {
        json[key]
            .as_u64()
            .unwrap_or_else(|| panic!("{key} in {json}"))
    })
    .to_vec()
}

/// 응답의 키들입니다(차례대로).
fn keys(json: &Value) -> Vec<&str> {
    json.as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect()
}

/// `session`의 이벤트 하나를 저장해 hub가 그 세션을 알게 합니다(기기 `mac-b`).
async fn ingest_session(hub: &TestApp, session: &str, seq: u64) {
    let envelope = Envelope {
        v: ENVELOPE_VERSION,
        provider: PROVIDER.to_owned(),
        host: MAC_B.to_owned(),
        seq,
        ts: at(T0),
        claude_pid: Some(22_380),
        proc_start: None,
        parent_claude_pid: None,
        parent_proc_start: None,
        entrypoint: None,
        event: "SessionStart".to_owned(),
        session_id: session.to_owned(),
        cwd: "/work".to_owned(),
        data: json!({"source": "startup"})
            .as_object()
            .cloned()
            .unwrap_or_default(),
    };
    let request = serde_json::to_value(IngestBody {
        host: MAC_B.to_owned(),
        events: vec![envelope],
    })
    .expect("serializable");
    let (status, json) = call(
        &hub.app,
        Method::POST,
        "/api/v1/ingest",
        Some(TOKEN_MAC_B),
        Some(request.to_string().into_bytes()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json:?}");
}

#[test]
fn the_wire_limits_follow_the_spec() {
    assert_eq!(MAX_USAGE_ROWS, 2_000);
    assert_eq!(MAX_USAGE_BYTES, 1024 * 1024);
    assert_eq!(USAGE_KEEP.whole_days(), 400);
}

#[tokio::test]
async fn upload_needs_a_device_token_for_the_same_host() {
    let hub = test_app(None);
    let rows = vec![row(SESSION, MODEL, "main", "2026-12-11T03:00:00Z", 1)];

    // 토큰이 없거나 모르는 토큰이면 401입니다. 본문은 읽지 않습니다.
    for token in [None, Some("a-token-the-hub-does-not-know")] {
        let (status, json) = call(
            &hub.app,
            Method::POST,
            "/api/v1/usage",
            token,
            Some(body(MAC_B, rows.clone())),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{json:?}");
    }
    // 토큰의 기기와 본문의 `host`가 다르면 403입니다. 그 기기가 등록돼 있어도 남의
    // 토큰으로는 쓸 수 없습니다.
    let (status, json) = upload(&hub.app, TOKEN_MAC_B, MAC_C, rows.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json:?}");
    assert!(
        json["error"]
            .as_str()
            .expect("a message")
            .contains("does not match")
    );
    let (status, _) = upload(&hub.app, TOKEN_MAC_B, "unknown", rows.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // 거절된 동안 아무것도 저장되지 않았습니다.
    let json = report(&hub.app, "").await;
    assert!(json["groups"].as_array().expect("groups").is_empty());

    // 맞는 토큰과 기기 이름이면 받습니다. 응답은 허브 시각과 저장한 행 수입니다.
    let (status, json) = upload(&hub.app, TOKEN_MAC_B, MAC_B, rows).await;
    assert_eq!(status, StatusCode::OK, "{json:?}");
    assert_eq!(keys(&json), ["server_time", "upserted"]);
    assert_eq!(json["upserted"], 1);
    assert!(Timestamp::parse(json["server_time"].as_str().expect("a time")).is_ok());
    // 다른 등록된 기기도 제 것만 씁니다.
    let (status, json) = upload(
        &hub.app,
        TOKEN_MAC_C,
        MAC_C,
        vec![row(OTHER, GLM, "main", "2026-12-11T03:00:00Z", 8)],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json:?}");
    assert_eq!(json["upserted"], 1);
    // 행의 `host`는 본문의 기기 이름입니다. 기기 이름순으로 돌아옵니다.
    let json = report(&hub.app, &range(T0 - DAY, T0 + DAY)).await;
    let listed: Vec<(String, Vec<u64>)> = json["groups"]
        .as_array()
        .expect("groups")
        .iter()
        .map(|group| {
            (
                group["host"].as_str().expect("a host").to_owned(),
                counters(group),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [(MAC_B.to_owned(), of(&[1])), (MAC_C.to_owned(), of(&[8]))]
    );
}

#[tokio::test]
async fn bad_bodies_are_refused_whole_with_a_code() {
    let hub = test_app(None);
    let good = row(SESSION, MODEL, "main", "2026-12-11T03:00:00Z", 1);
    let many = (0..=MAX_USAGE_ROWS)
        .map(|index| {
            let mut row = good.clone();
            row["bucket"] = json!(format!("2026-12-11T{:02}:00:00Z", index % 24));
            row
        })
        .collect();
    let cases = vec![
        (b"not json".to_vec(), "invalid_body"),
        (
            serde_json::to_vec(&json!({"rows": []})).expect("v"),
            "invalid_body",
        ),
        (
            serde_json::to_vec(&json!({"host": MAC_B})).expect("v"),
            "invalid_body",
        ),
        (
            serde_json::to_vec(&json!({"host": MAC_B, "rows": {"a": 1}})).expect("v"),
            "invalid_body",
        ),
        (
            serde_json::to_vec(&json!({"host": MAC_B, "rows": [{"session_id": "s"}]})).expect("v"),
            "invalid_body",
        ),
        (body(MAC_B, many), "too_many_rows"),
        (
            body(
                MAC_B,
                vec![row("", MODEL, "main", "2026-12-11T03:00:00Z", 1)],
            ),
            "invalid_session_id",
        ),
        (
            body(
                MAC_B,
                vec![row("a\nb", MODEL, "main", "2026-12-11T03:00:00Z", 1)],
            ),
            "invalid_session_id",
        ),
        (
            body(
                MAC_B,
                vec![row(SESSION, "", "main", "2026-12-11T03:00:00Z", 1)],
            ),
            "invalid_model",
        ),
        (
            body(
                MAC_B,
                vec![row(
                    SESSION,
                    &"m".repeat(101),
                    "main",
                    "2026-12-11T03:00:00Z",
                    1,
                )],
            ),
            "invalid_model",
        ),
        (
            body(
                MAC_B,
                vec![row(SESSION, MODEL, "Main", "2026-12-11T03:00:00Z", 1)],
            ),
            "invalid_source",
        ),
        (
            body(
                MAC_B,
                vec![row(SESSION, MODEL, "agent", "2026-12-11T03:00:00Z", 1)],
            ),
            "invalid_source",
        ),
        (
            body(
                MAC_B,
                vec![row(SESSION, MODEL, "main", "2026-12-11T03:30:00Z", 1)],
            ),
            "invalid_bucket",
        ),
        (
            body(MAC_B, vec![row(SESSION, MODEL, "main", "soon", 1)]),
            "invalid_bucket",
        ),
        (
            body(MAC_B, vec![row(SESSION, MODEL, "main", "2026-12-11", 1)]),
            "invalid_bucket",
        ),
    ];
    for (bytes, code) in cases {
        let (status, json) = call(
            &hub.app,
            Method::POST,
            "/api/v1/usage",
            Some(TOKEN_MAC_B),
            Some(bytes),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{code}: {json:?}");
        assert_eq!(json["error"], code, "{json:?}");
        assert_eq!(keys(&json), ["error"], "코드만 답합니다");
    }
    // 누계가 음수·소수·글자·넘침이면 `invalid_counter`입니다. serde의 메시지(본문의
    // 값을 되풀이함)는 응답에 들어가지 않습니다.
    for value in [
        json!(-1),
        json!(1.5),
        json!("12"),
        json!(null),
        json!(1_u64 << 63),
    ] {
        let mut bad = good.clone();
        bad["output"] = value.clone();
        let (status, json) = upload(&hub.app, TOKEN_MAC_B, MAC_B, vec![bad]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
        let text = serde_json::to_string(&json).expect("v");
        assert_eq!(text, r#"{"error":"invalid_counter"}"#, "{value}");
    }
    // 좋은 행 하나와 나쁜 행 하나를 함께 보내면 통째로 거절합니다.
    let bad = row(SESSION, MODEL, "main", "2026-12-11T03:30:00Z", 1);
    let (status, json) = upload(&hub.app, TOKEN_MAC_B, MAC_B, vec![good, bad]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json:?}");
    let json = report(&hub.app, "").await;
    assert!(
        json["groups"].as_array().expect("groups").is_empty(),
        "{json}"
    );

    // 본문이 상한(1 MiB)을 넘으면 413입니다.
    let huge = vec![b' '; MAX_USAGE_BYTES + 1];
    let (status, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/usage",
        Some(TOKEN_MAC_B),
        Some(huge),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    // 빈 목록은 받습니다. 저장할 것이 없습니다.
    let (status, json) = upload(&hub.app, TOKEN_MAC_B, MAC_B, Vec::new()).await;
    assert_eq!(status, StatusCode::OK, "{json:?}");
    assert_eq!(json["upserted"], 0);
    // 정확히 2,000행은 한 요청으로 받습니다. 같은 묶음이 겹치면 덮어쓰므로 행 수만
    // 셉니다.
    let exact = vec![row(SESSION, MODEL, "main", "2026-12-11T03:00:00Z", 1); MAX_USAGE_ROWS];
    let (status, json) = upload(&hub.app, TOKEN_MAC_B, MAC_B, exact).await;
    assert_eq!(status, StatusCode::OK, "{json:?}");
    assert_eq!(json["upserted"], MAX_USAGE_ROWS);
}

#[tokio::test]
async fn rows_are_overwritten_never_added_and_zero_empties_a_bucket() {
    let hub = test_app(None);
    let rows = vec![
        row(SESSION, MODEL, "main", "2026-12-11T03:00:00Z", 10),
        row(SESSION, MODEL, "subagent", "2026-12-11T03:00:00Z", 20),
        row(OTHER, GLM, "main", "2026-12-11T05:00:00Z", 40),
    ];
    let window = range(T0 - DAY, T0 + DAY);
    // 같은 본문을 세 번 보냅니다(에이전트가 다시 시작할 때의 모양입니다).
    for _ in 0..3 {
        let (status, json) = upload(&hub.app, TOKEN_MAC_B, MAC_B, rows.clone()).await;
        assert_eq!(status, StatusCode::OK, "{json:?}");
        assert_eq!(json["upserted"], 3, "덮어쓴 행의 수");
    }
    assert_eq!(
        counters(&report(&hub.app, &window).await["total"]),
        of(&[10, 20, 40])
    );

    // 값이 커진 행은 덮어씁니다. 더해지지 않습니다.
    send(
        &hub.app,
        vec![row(SESSION, MODEL, "main", "2026-12-11T03:00:00Z", 15)],
    )
    .await;
    let json = report(&hub.app, &format!("{window}&model={MODEL}")).await;
    assert_eq!(counters(&json["total"]), of(&[15, 20]));

    // 누계가 모두 0인 행은 그 묶음을 비웁니다. 없어진 묶음은 응답에 없습니다.
    let zero = json!({
        "session_id": SESSION, "model": MODEL, "source": "main",
        "bucket": "2026-12-11T03:00:00Z",
        "input": 0, "output": 0, "cache_creation": 0, "cache_read": 0,
        "thinking": 0, "messages": 0,
    });
    let (status, json) = upload(&hub.app, TOKEN_MAC_B, MAC_B, vec![zero.clone()]).await;
    assert_eq!(status, StatusCode::OK, "{json:?}");
    assert_eq!(json["upserted"], 1, "지운 행도 한 번 셉니다");
    let json = report(&hub.app, &format!("{window}&model={MODEL}")).await;
    assert_eq!(counters(&json["total"]), of(&[20]));
    // 비운 본문 묶음은 응답에 없고 같은 모델의 서브에이전트 묶음만 남습니다.
    assert_eq!(json["groups"].as_array().expect("groups").len(), 1);
    assert_eq!(json["groups"][0]["host"], MAC_B);
    // 없는 묶음의 0은 받지만 저장한 행은 0입니다.
    let mut absent = zero.clone();
    absent["bucket"] = json!("2026-12-11T09:00:00Z");
    let (status, json) = upload(&hub.app, TOKEN_MAC_B, MAC_B, vec![absent]).await;
    assert_eq!(status, StatusCode::OK, "{json:?}");
    assert_eq!(json["upserted"], 0);
}

#[tokio::test]
async fn the_report_groups_by_host_model_day_and_session() {
    let hub = test_app(None);
    send(
        &hub.app,
        vec![
            row(SESSION, MODEL, "main", "2026-12-10T23:00:00Z", 1),
            row(SESSION, GLM, "main", "2026-12-11T05:00:00Z", 2),
            row(OTHER, MODEL, "subagent", "2026-12-11T05:00:00Z", 4),
        ],
    )
    .await;
    let (status, json) = upload(
        &hub.app,
        TOKEN_MAC_C,
        MAC_C,
        vec![row(OTHER, GLM, "main", "2026-12-12T00:00:00Z", 8)],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json:?}");
    // `OTHER`는 hub가 아는 세션입니다(이벤트가 있음). `SESSION`은 채우기로만 들어왔습니다.
    ingest_session(&hub, OTHER, 1).await;
    let window = range(T0 - 2 * DAY, T0 + 2 * DAY);

    // 묶는 기준의 기본값은 `host`입니다. 응답의 키 차례와 모양:
    let json = report(&hub.app, &window).await;
    assert_eq!(
        keys(&json),
        [
            "server_time",
            "from",
            "to",
            "group",
            "timezone",
            "groups",
            "total"
        ]
    );
    assert_eq!(json["group"], "host");
    assert_eq!(
        json["timezone"], "UTC",
        "`[mattermost]` 표가 없으면 UTC입니다"
    );
    assert_eq!(json["from"], at(T0 - 2 * DAY).to_string());
    assert_eq!(json["to"], at(T0 + 2 * DAY).to_string());
    assert!(Timestamp::parse(json["server_time"].as_str().expect("a time")).is_ok());
    assert_eq!(counters(&json["total"]), of(&[1, 2, 4, 8]));
    assert_eq!(
        serde_json::to_value(&json["groups"]).expect("value"),
        json!([
            {
                "host": MAC_B,
                "input": 7, "output": 6, "cache_creation": 9, "cache_read": 12,
                "thinking": 3, "messages": 3, "total": 34,
            },
            {
                "host": MAC_C,
                "input": 8, "output": 2, "cache_creation": 3, "cache_read": 4,
                "thinking": 1, "messages": 1, "total": 17,
            },
        ]),
        "기기 이름순"
    );

    let json = report(&hub.app, &format!("{window}&group=model")).await;
    assert_eq!(json["group"], "model");
    let listed: Vec<(String, Vec<u64>)> = json["groups"]
        .as_array()
        .expect("groups")
        .iter()
        .map(|group| {
            (
                group["model"].as_str().expect("a model").to_owned(),
                counters(group),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            (MODEL.to_owned(), of(&[1, 4])),
            (GLM.to_owned(), of(&[2, 8])),
        ],
        "모델 이름순. 출처(main·subagent)는 한 모델로 합쳐집니다"
    );
    for group in json["groups"].as_array().expect("groups") {
        assert!(group.get("host").is_none(), "{group}");
        assert!(
            group.get("provider").is_some(),
            "2단계: 모델 행마다 제공자가 붙습니다"
        );
    }
    assert_eq!(
        json["groups"]
            .as_array()
            .expect("groups")
            .iter()
            .map(|group| (
                group["model"].as_str().expect("a model"),
                group["provider"].as_str().expect("a provider")
            ))
            .collect::<Vec<_>>(),
        [(MODEL, "Anthropic"), (GLM, "Z.ai")],
        "제공자는 봉투의 `provider`(도구)가 아니라 모델 이름으로 정합니다"
    );

    // 제공자로 묶면(2단계) 제공자 이름순이고 열쇠는 `provider`입니다. 모델 행의
    // 제공자와 합계가 맞습니다.
    let json = report(&hub.app, &format!("{window}&group=provider")).await;
    assert_eq!(json["group"], "provider");
    assert_eq!(
        json["groups"],
        json!([
            {"provider": "Anthropic", "input": 5, "output": 4, "cache_creation": 6,
             "cache_read": 8, "thinking": 2, "messages": 2, "total": 23},
            {"provider": "Z.ai", "input": 10, "output": 4, "cache_creation": 6,
             "cache_read": 8, "thinking": 2, "messages": 2, "total": 28},
        ])
    );
    assert_eq!(counters(&json["total"]), of(&[1, 2, 4, 8]));

    // 날짜(UTC)는 시각순입니다. 묶음이 있는 날짜만 돌아옵니다.
    let json = report(&hub.app, &format!("{window}&group=day")).await;
    assert_eq!(json["group"], "day");
    assert_eq!(
        serde_json::to_value(&json["groups"]).expect("value"),
        json!([
            {"day": "2026-12-10", "input": 1, "output": 2, "cache_creation": 3,
             "cache_read": 4, "thinking": 1, "messages": 1, "total": 10},
            {"day": "2026-12-11", "input": 6, "output": 4, "cache_creation": 6,
             "cache_read": 8, "thinking": 2, "messages": 2, "total": 24},
            {"day": "2026-12-12", "input": 8, "output": 2, "cache_creation": 3,
             "cache_read": 4, "thinking": 1, "messages": 1, "total": 17},
        ])
    );

    // 세션은 합계가 큰 것부터입니다(21 · 17 · 13). hub가 아는 세션인지도 싣습니다.
    let json = report(&hub.app, &format!("{window}&group=session")).await;
    assert_eq!(json["group"], "session");
    assert_eq!(
        serde_json::to_value(&json["groups"]).expect("value"),
        json!([
            {"host": MAC_B, "session_id": SESSION, "known": false, "input": 3, "output": 4,
             "cache_creation": 6, "cache_read": 8, "thinking": 2, "messages": 2, "total": 21},
            {"host": MAC_C, "session_id": OTHER, "known": true, "input": 8, "output": 2,
             "cache_creation": 3, "cache_read": 4, "thinking": 1, "messages": 1, "total": 17},
            {"host": MAC_B, "session_id": OTHER, "known": true, "input": 4, "output": 2,
             "cache_creation": 3, "cache_read": 4, "thinking": 1, "messages": 1, "total": 13},
        ])
    );
}

#[tokio::test]
async fn the_report_filters_by_host_and_model_and_honours_the_window() {
    let hub = test_app(None);
    send(
        &hub.app,
        vec![
            row(SESSION, MODEL, "main", "2026-12-11T00:00:00Z", 1),
            row(SESSION, GLM, "main", "2026-12-11T02:00:00Z", 2),
            row(SESSION, MODEL, "main", "2026-12-11T04:00:00Z", 4),
        ],
    )
    .await;
    let (status, json) = upload(
        &hub.app,
        TOKEN_MAC_C,
        MAC_C,
        vec![row(OTHER, MODEL, "main", "2026-12-11T02:00:00Z", 8)],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json:?}");
    let window = range(T0, T0 + DAY);

    // 걸러내기는 글자까지 같은 것만 남깁니다.
    let json = report(&hub.app, &format!("{window}&host={MAC_C}")).await;
    assert_eq!(counters(&json["total"]), of(&[8]));
    let json = report(&hub.app, &format!("{window}&host={MAC_B}&model={MODEL}")).await;
    assert_eq!(counters(&json["total"]), of(&[1, 4]));
    let json = report(&hub.app, &format!("{window}&model={MODEL}")).await;
    assert_eq!(counters(&json["total"]), of(&[1, 4, 8]));
    let json = report(&hub.app, &format!("{window}&host=nobody")).await;
    assert!(json["groups"].as_array().expect("groups").is_empty());
    assert_eq!(counters(&json["total"]), of(&[]));
    let json = report(&hub.app, &format!("{window}&model=unknown")).await;
    assert!(json["groups"].as_array().expect("groups").is_empty());
    let json = report(
        &hub.app,
        &format!("{window}&host={MAC_B}&group=session&model={MODEL}"),
    )
    .await;
    assert_eq!(
        json["groups"].as_array().expect("groups").len(),
        1,
        "걸러낸 뒤의 합계로 세션을 묶습니다"
    );

    // 창은 `[from, to)`입니다. `from` 시각의 묶음은 들어가고 `to` 시각의 묶음은
    // 빠집니다.
    let json = report(&hub.app, &range(T0 + 2 * HOUR, T0 + 4 * HOUR)).await;
    assert_eq!(counters(&json["total"]), of(&[2, 8]), "02시 묶음 둘");
    let json = report(&hub.app, &range(T0 + 3 * HOUR, T0 + 4 * HOUR)).await;
    assert_eq!(counters(&json["total"]), of(&[]), "묶음이 없는 시간대");
    let json = report(&hub.app, &range(T0, T0 + DAY)).await;
    assert_eq!(counters(&json["total"]), of(&[1, 2, 4, 8]));

    // `to`만 있으면 `to`는 그 시각이고 `from`은 30일 전입니다.
    let json = report(&hub.app, &format!("?to={}", query_time(at(T0 + DAY)))).await;
    assert_eq!(json["from"], at(T0 + DAY - 30 * DAY).to_string());
    assert_eq!(json["to"], at(T0 + DAY).to_string());
    assert_eq!(counters(&json["total"]), of(&[1, 2, 4, 8]));
    // 매개변수가 없으면 지금부터 30일 전까지입니다. 이 행들은 시험용 시각(지난날)이라
    // 실제 지금을 기준으로는 30일 안에 있지 않을 수 있습니다. 창만 확인합니다.
    let json = report(&hub.app, "").await;
    let from = Timestamp::parse(json["from"].as_str().expect("a time")).expect("valid");
    let to = Timestamp::parse(json["to"].as_str().expect("a time")).expect("valid");
    assert_eq!(to.checked_sub(time::Duration::days(30)), Some(from));
    assert!(
        to <= Timestamp::now()
            && to
                > Timestamp::now()
                    .checked_sub(time::Duration::minutes(1))
                    .expect("valid")
    );
}

#[tokio::test]
async fn bad_queries_are_400_with_codes() {
    let hub = test_app(None);
    for (query, code) in [
        ("?group=hour", "invalid_group"),
        ("?group=HOST", "invalid_group"),
        ("?group=day&group=host", "more than once"),
        ("?from=soon", "invalid_from"),
        ("?to=", "invalid_to"),
        ("?host=a&host=b", "more than once"),
        ("?model=a&model=b", "more than once"),
        ("?provider=a&provider=b", "more than once"),
        ("?session=a&session=b", "more than once"),
        ("?from=%zz", "invalid_query"),
    ] {
        let (status, json) = call(
            &hub.app,
            Method::GET,
            &format!("/api/v1/usage{query}"),
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query:?}: {json:?}");
        let error = json["error"].as_str().expect("a code").to_owned();
        assert!(error.contains(code), "{query:?}: {error}");
    }
    // 400일을 넘는 기간과 거꾸로 된 기간입니다.
    let long = range(T0 - 401 * DAY, T0);
    let (status, json) = call(
        &hub.app,
        Method::GET,
        &format!("/api/v1/usage{long}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["error"], "range_too_long");
    let inverted = range(T0 + DAY, T0);
    let (status, json) = call(
        &hub.app,
        Method::GET,
        &format!("/api/v1/usage{inverted}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["error"], "inverted_range");
    // 정확히 400일은 받습니다.
    let exact = range(T0 - 400 * DAY, T0);
    let (status, _) = call(
        &hub.app,
        Method::GET,
        &format!("/api/v1/usage{exact}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // 읽기에는 토큰이 필요 없습니다. 토큰을 보내도 같습니다.
    let (status, _) = call(
        &hub.app,
        Method::GET,
        "/api/v1/usage",
        Some("a-token-the-hub-does-not-know"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // 이 주소가 받는 메서드는 GET과 POST뿐입니다.
    let (status, _) = call(
        &hub.app,
        Method::DELETE,
        "/api/v1/usage",
        Some(TOKEN_MAC_B),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn sessions_carry_usage_only_when_rows_exist() {
    let hub = test_app(None);
    ingest_session(&hub, OTHER, 1).await;
    ingest_session(&hub, SESSION, 2).await;
    // 사용량 행이 없으면 목록과 상세 어디에도 `usage` 키가 없습니다.
    let (_, json) = call(&hub.app, Method::GET, "/api/v1/sessions?all=1", None, None).await;
    let rows = json["sessions"].as_array().expect("sessions");
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter().all(|row| row.get("usage").is_none()),
        "{rows:?}"
    );
    let (status, json) = call(
        &hub.app,
        Method::GET,
        &format!("/api/v1/sessions/{OTHER}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.get("usage").is_none());

    // 행을 보냅니다. 모델별로 묶여 목록의 행과 상세에 붙습니다.
    send(
        &hub.app,
        vec![
            row(OTHER, GLM, "main", "2026-12-11T03:00:00Z", 7),
            row(OTHER, MODEL, "main", "2026-12-11T03:00:00Z", 2),
            row(OTHER, MODEL, "subagent", "2026-12-11T04:00:00Z", 3),
        ],
    )
    .await;
    let (_, json) = call(&hub.app, Method::GET, "/api/v1/sessions?all=1", None, None).await;
    let rows = json["sessions"].as_array().expect("sessions");
    let with_usage = |session: &str| {
        rows.iter()
            .find(|row| row["session_id"] == session)
            .cloned()
            .unwrap_or_else(|| panic!("{session} is listed"))
    };
    let listed = with_usage(OTHER);
    let usage = listed["usage"].clone();
    assert_eq!(
        usage,
        json!({
            "models": [
                {"model": MODEL, "provider": "Anthropic", "input": 5, "output": 4,
                 "cache_creation": 6, "cache_read": 8, "thinking": 2, "messages": 2,
                 "total": 23},
                {"model": GLM, "provider": "Z.ai", "input": 7, "output": 2,
                 "cache_creation": 3, "cache_read": 4, "thinking": 1, "messages": 1,
                 "total": 16},
            ],
            "input": 12, "output": 6, "cache_creation": 9, "cache_read": 12,
            "thinking": 3, "messages": 3, "total": 39,
        }),
        "모델마다 제공자가 모델 이름 다음에 옵니다(2단계)"
    );
    // `usage`는 행의 맨 끝에 붙습니다. 사용량이 없는 세션은 그대로입니다.
    let mut listed_keys = keys(&listed);
    assert_eq!(listed_keys.pop(), Some("usage"));
    assert_eq!(listed_keys, keys(&with_usage(SESSION)));
    assert!(with_usage(SESSION).get("usage").is_none());

    // 상세에도 같은 모양으로 붙습니다. 세션 id로 찾으므로 목록과 같은 값입니다.
    let (status, json) = call(
        &hub.app,
        Method::GET,
        &format!("/api/v1/sessions/{OTHER}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let detail = json;
    assert_eq!(detail["usage"], usage);
    let (status, json) = call(
        &hub.app,
        Method::GET,
        &format!("/api/v1/sessions/{SESSION}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.get("usage").is_none());
}

#[tokio::test]
async fn days_follow_the_mattermost_timezone_when_it_is_set() {
    let rows = vec![
        row(SESSION, MODEL, "main", "2026-12-10T14:00:00Z", 1),
        row(SESSION, MODEL, "main", "2026-12-10T15:00:00Z", 2),
        row(SESSION, MODEL, "main", "2026-12-10T23:00:00Z", 4),
    ];
    let window = range(T0 - 2 * DAY, T0 + 2 * DAY);
    let days = |json: &Value| -> Vec<(String, Vec<u64>)> {
        json["groups"]
            .as_array()
            .expect("groups")
            .iter()
            .map(|group| {
                (
                    group["day"].as_str().expect("a day").to_owned(),
                    counters(group),
                )
            })
            .collect()
    };
    // 표가 없는 hub는 UTC로 셉니다. 세 묶음이 같은 날입니다.
    let utc = test_app(None);
    send(&utc.app, rows.clone()).await;
    let json = report(&utc.app, &format!("{window}&group=day")).await;
    assert_eq!(json["timezone"], "UTC");
    assert_eq!(days(&json), [("2026-12-10".to_owned(), of(&[1, 2, 4]))]);

    if !has_tzdb() {
        // 이 기기에 tzdb가 없습니다. hub는 `Asia/Seoul`을 찾지 못해 시작하지 않으므로
        // 시간대가 있는 경우는 시험할 수 없습니다.
        return;
    }
    // 15:00Z는 서울에서 자정입니다. 그 앞의 14:00Z 묶음은 전날 23시입니다.
    let seoul = test_app(Some("Asia/Seoul"));
    send(&seoul.app, rows).await;
    let json = report(&seoul.app, &format!("{window}&group=day")).await;
    assert_eq!(json["timezone"], "Asia/Seoul");
    assert_eq!(
        days(&json),
        [
            ("2026-12-10".to_owned(), of(&[1])),
            ("2026-12-11".to_owned(), of(&[2, 4])),
        ]
    );
    // 합계는 시간대와 상관없이 같습니다. 다른 묶는 기준은 시간대를 쓰지 않습니다.
    assert_eq!(counters(&json["total"]), of(&[1, 2, 4]));
    let hosts = report(&seoul.app, &format!("{window}&group=host")).await;
    assert_eq!(counters(&hosts["total"]), of(&[1, 2, 4]));
    assert_eq!(hosts["groups"].as_array().expect("groups").len(), 1);
}

// ---- M8 2단계: 제공자, `<synthetic>`, 그림 ----

fn rule(prefix: &str, name: &str) -> ProviderRule {
    ProviderRule {
        prefix: prefix.to_owned(),
        name: name.to_owned(),
    }
}

/// (이름, 입력)의 목록입니다. 묶는 기준의 열쇠가 `key`인 응답에 씁니다.
fn named(json: &Value, key: &str) -> Vec<(String, u64)> {
    json["groups"]
        .as_array()
        .expect("groups")
        .iter()
        .map(|group| {
            (
                group[key].as_str().expect("a key").to_owned(),
                group["input"].as_u64().expect("a number"),
            )
        })
        .collect()
}

#[tokio::test]
async fn providers_can_be_grouped_and_filtered_and_operator_rules_win() {
    let rows = vec![
        row(SESSION, MODEL, "main", "2026-12-11T00:00:00Z", 1),
        row(SESSION, GLM, "main", "2026-12-11T02:00:00Z", 2),
        row(
            OTHER,
            "claude-haiku-5-5",
            "subagent",
            "2026-12-11T04:00:00Z",
            4,
        ),
        row(OTHER, "mixtral-8x7b", "main", "2026-12-11T05:00:00Z", 8),
    ];
    let window = range(T0, T0 + DAY);
    let hub = test_app(None);
    send(&hub.app, rows.clone()).await;
    let (status, json) = upload(
        &hub.app,
        TOKEN_MAC_C,
        MAC_C,
        vec![row(
            OTHER,
            "gemma-4-e4b-it-mlx",
            "main",
            "2026-12-11T02:00:00Z",
            70,
        )],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json:?}");

    // 제공자로 묶면 이름순이고 `기타`가 마지막입니다.
    let json = report(&hub.app, &format!("{window}&group=provider")).await;
    assert_eq!(json["group"], "provider");
    assert_eq!(
        named(&json, "provider"),
        [
            ("Anthropic".to_owned(), 5),
            ("Google (Gemma)".to_owned(), 70),
            ("Z.ai".to_owned(), 2),
            ("기타".to_owned(), 8),
        ]
    );
    assert_eq!(counters(&json["total"]), of(&[1, 2, 4, 8, 70]));
    // 걸러내기는 다른 기준과 함께 쓸 수 있습니다.
    let json = report(&hub.app, &format!("{window}&provider=Z.ai")).await;
    assert_eq!(named(&json, "host"), [(MAC_B.to_owned(), 2)]);
    let json = report(
        &hub.app,
        &format!("{window}&group=model&provider=Anthropic"),
    )
    .await;
    assert_eq!(
        named(&json, "model"),
        [("claude-haiku-5-5".to_owned(), 4), (MODEL.to_owned(), 1)]
    );
    let json = report(&hub.app, &format!("{window}&provider=Anthropic&group=day")).await;
    assert_eq!(counters(&json["total"]), of(&[1, 4]));
    // 없는 제공자는 빈 결과이지 오류가 아닙니다.
    let json = report(&hub.app, &format!("{window}&provider=nobody")).await;
    assert!(json["groups"].as_array().expect("groups").is_empty());
    assert_eq!(counters(&json["total"]), of(&[]));

    // 운영자가 `hub.toml`의 `[[usage.providers]]`로 좁은 접두사를 따로 세면 그것이
    // 넓은 기본 규칙보다 먼저 맞습니다. 시작할 때 읽은 설정이 모든 읽기에 쓰입니다.
    let custom = test_app_with(None, vec![rule("claude-haiku-", "Haiku")]);
    send(&custom.app, rows.clone()).await;
    let (status, _) = upload(
        &custom.app,
        TOKEN_MAC_C,
        MAC_C,
        vec![row(
            OTHER,
            "gemma-4-e4b-it-mlx",
            "main",
            "2026-12-11T02:00:00Z",
            70,
        )],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json = report(&custom.app, &format!("{window}&group=provider")).await;
    assert_eq!(
        named(&json, "provider"),
        [
            ("Anthropic".to_owned(), 1),
            ("Google (Gemma)".to_owned(), 70),
            ("Haiku".to_owned(), 4),
            ("Z.ai".to_owned(), 2),
            ("기타".to_owned(), 8),
        ]
    );
    let json = report(&custom.app, &format!("{window}&group=model&provider=Haiku")).await;
    assert_eq!(named(&json, "model"), [("claude-haiku-5-5".to_owned(), 4)]);
    let json = report(
        &custom.app,
        &format!("{window}&group=model&provider=Anthropic"),
    )
    .await;
    assert_eq!(named(&json, "model"), [(MODEL.to_owned(), 1)]);
    // 세션 JSON에도 운영자의 제공자가 붙습니다.
    ingest_session(&custom, OTHER, 1).await;
    let (status, json) = call(
        &custom.app,
        Method::GET,
        &format!("/api/v1/sessions/{OTHER}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let providers: Vec<(&str, &str)> = json["usage"]["models"]
        .as_array()
        .expect("models")
        .iter()
        .map(|model| {
            (
                model["model"].as_str().expect("a model"),
                model["provider"].as_str().expect("a provider"),
            )
        })
        .collect();
    assert_eq!(
        providers,
        [
            ("claude-haiku-5-5", "Haiku"),
            ("gemma-4-e4b-it-mlx", "Google (Gemma)"),
            ("mixtral-8x7b", "기타"),
        ],
        "모델 이름순. 이 세션에는 mac-c가 보낸 gemma 행도 있습니다"
    );
}

#[tokio::test]
async fn the_synthetic_placeholder_is_accepted_but_left_out_of_every_read() {
    let hub = test_app(None);
    // `<synthetic>`도 모양이 맞는 행이라 저장은 됩니다(토큰이 모두 0인 자리표시자).
    let rows = vec![
        row(SESSION, MODEL, "main", "2026-12-11T00:00:00Z", 1),
        row(SESSION, SYNTHETIC, "main", "2026-12-11T01:00:00Z", 100),
        row(OTHER, SYNTHETIC, "subagent", "2026-12-11T02:00:00Z", 50),
    ];
    let (status, json) = upload(&hub.app, TOKEN_MAC_B, MAC_B, rows).await;
    assert_eq!(status, StatusCode::OK, "{json:?}");
    assert_eq!(json["upserted"], 3, "all three rows are stored");
    ingest_session(&hub, OTHER, 1).await;
    ingest_session(&hub, SESSION, 2).await;
    let window = range(T0 - DAY, T0 + DAY);

    // 합계·묶은 행·세션 JSON 어디에도 나오지 않습니다.
    let json = report(&hub.app, &window).await;
    assert_eq!(counters(&json["total"]), of(&[1]));
    assert_eq!(named(&json, "host"), [(MAC_B.to_owned(), 1)]);
    let json = report(&hub.app, &format!("{window}&group=model")).await;
    assert_eq!(
        named(&json, "model"),
        [(MODEL.to_owned(), 1)],
        "`<synthetic>`은 모델 행에도 없습니다"
    );
    let json = report(&hub.app, &format!("{window}&group=provider")).await;
    assert_eq!(named(&json, "provider"), [("Anthropic".to_owned(), 1)]);
    let json = report(&hub.app, &format!("{window}&group=session")).await;
    assert_eq!(named(&json, "session_id"), [(SESSION.to_owned(), 1)]);
    let json = report(&hub.app, &format!("{window}&model=%3Csynthetic%3E")).await;
    assert!(json["groups"].as_array().expect("groups").is_empty());
    assert_eq!(counters(&json["total"]), of(&[]));
    // 세션 목록·상세: `<synthetic>`만 있는 세션에는 `usage` 키가 없습니다.
    let (_, json) = call(&hub.app, Method::GET, "/api/v1/sessions?all=1", None, None).await;
    let rows = json["sessions"].as_array().expect("sessions");
    let usage_of = |session: &str| {
        rows.iter()
            .find(|row| row["session_id"] == session)
            .and_then(|row| row.get("usage"))
            .cloned()
    };
    assert_eq!(usage_of(OTHER), None, "{rows:?}");
    let usage = usage_of(SESSION).expect("the session has usage");
    assert_eq!(
        usage["models"]
            .as_array()
            .expect("models")
            .iter()
            .map(|model| model["model"].as_str().expect("a model"))
            .collect::<Vec<_>>(),
        [MODEL]
    );
    assert_eq!(usage["total"], 10);
    let (status, json) = call(
        &hub.app,
        Method::GET,
        &format!("/api/v1/sessions/{OTHER}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json.get("usage"), None, "{json:?}");
    // 그림에도 없습니다. 세션 OTHER의 그림은 빈 그림입니다.
    let (_, svg) = picture(&hub.app, &format!("{window}&session={OTHER}")).await;
    assert!(svg.contains("표시할 사용량이 없습니다"), "{svg}");
    let (_, svg) = picture(&hub.app, &format!("{window}&session={SESSION}")).await;
    assert!(!svg.contains(SYNTHETIC), "{svg}");
    assert!(svg.contains("세션: caafa479"), "{svg}");
}

#[tokio::test]
async fn the_picture_is_deterministic_and_honours_its_flags() {
    let hub = test_app(None);
    send(
        &hub.app,
        vec![
            row(SESSION, MODEL, "main", "2026-12-10T23:00:00Z", 1),
            row(SESSION, GLM, "main", "2026-12-11T05:00:00Z", 2),
            row(OTHER, MODEL, "main", "2026-12-11T05:00:00Z", 4),
            // 12-13 01시는 창 밖입니다.
            row(OTHER, MODEL, "main", "2026-12-13T01:00:00Z", 1_000),
        ],
    )
    .await;
    // 하루씩 셋(12-10 · 12-11 · 12-12). 12-10의 묶음은 23시, 12-12는 묶음이 없어 빈
    // 막대입니다. 창은 `[from, to)`라 12-13의 묶음은 빠집니다.
    let window = range(T0 - DAY, T0 + 2 * DAY);
    let (headers, svg) = picture(&hub.app, &window).await;
    // 문서로 직접 열 수 있는 SVG라 아이콘·다른 그림과 같은 머리글입니다.
    assert_eq!(
        headers.get(header::X_CONTENT_TYPE_OPTIONS),
        Some(&header::HeaderValue::from_static("nosniff"))
    );
    assert_eq!(
        headers.get(header::CONTENT_SECURITY_POLICY),
        Some(&header::HeaderValue::from_static(
            "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
        ))
    );
    assert!(
        headers.get(header::CONTENT_DISPOSITION).is_none(),
        "inline unless asked"
    );
    assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\" class=\"ccwus\" "));
    assert!(svg.ends_with("</svg>"));
    assert!(svg.contains("<title>ccwatch 토큰 사용량</title>"));
    assert_eq!(
        svg.matches("<g class=\"cu-bar\">").count(),
        3,
        "a bar per day"
    );
    assert!(
        svg.contains(">12-10</text>") && svg.contains(">12-12</text>"),
        "{svg}"
    );
    // 날짜는 `group=day`와 같은 규칙(여기서는 UTC)이고 그림에 시간대가 적힙니다.
    assert!(svg.contains("UTC (허브의 시간대)"), "{svg}");
    // 네 부분이 쌓인 차례로 범례에 있습니다.
    for label in ["입력", "캐시 생성", "캐시 읽기", "출력"] {
        assert!(svg.contains(&format!(">{label}</text>")), "{label}: {svg}");
    }
    // 같은 질의면 언제나 같은 그림입니다.
    let (_, again) = picture(&hub.app, &window).await;
    assert_eq!(svg, again, "the picture is deterministic");

    // 묶는 기준은 그림에 아무 영향이 없습니다(`group`은 보지 않습니다).
    let (_, same) = picture(&hub.app, &format!("{window}&group=model")).await;
    assert_eq!(svg, same);
    // 걸러내기는 머리줄에 적히고 막대에 반영됩니다.
    let (_, filtered) = picture(&hub.app, &format!("{window}&host={MAC_B}&model={GLM}")).await;
    assert!(
        filtered.contains("기기: mac-b · 모델: glm-5.4"),
        "{filtered}"
    );
    assert_eq!(filtered.matches("<g class=\"cu-bar\">").count(), 3);
    assert!(
        filtered.contains("<title>2026-12-11&#10;합계 11&#10;"),
        "{filtered}"
    );

    // 캐시 읽기 숨기기: 막대와 범례에서 빠지고 머리줄에 남습니다. 설명에는 있습니다.
    let (_, hidden) = picture(&hub.app, &format!("{window}&hide_cache_read=1")).await;
    assert!(!hidden.contains(">캐시 읽기</text>"), "{hidden}");
    assert!(hidden.contains("캐시 읽기 숨김"), "{hidden}");
    assert!(hidden.contains("캐시 읽기 4 (숨김)"), "{hidden}");
    assert!(
        !hidden.contains("class=\"cu-seg cu-k-cache_read\""),
        "{hidden}"
    );
    assert_ne!(hidden, svg);

    // 시간별: 막대가 1시간씩이고 머리줄이 "시간별"입니다.
    let hours = range(T0 + 4 * HOUR, T0 + 8 * HOUR);
    let (_, hourly) = picture(&hub.app, &format!("{hours}&hourly=1")).await;
    assert!(hourly.contains(">시간별 사용량 · "), "{hourly}");
    assert_eq!(hourly.matches("<g class=\"cu-bar\">").count(), 4);
    // 05시 묶음에는 행이 둘(입력 2·4)이라 합계는 24입니다.
    assert!(
        hourly.contains("<title>2026-12-11 05:00 ~ 06:00&#10;합계 24&#10;"),
        "{hourly}"
    );
    // 시간별은 48시간까지입니다.
    let (status, json) = call(
        &hub.app,
        Method::GET,
        &format!("/api/v1/usage.svg{}&hourly=1", range(T0, T0 + 49 * HOUR)),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json, json!({"error": "range_too_long"}));
    let (status, _) = call(
        &hub.app,
        Method::GET,
        &format!("/api/v1/usage.svg{}&hourly=1", range(T0, T0 + 48 * HOUR)),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "exactly 48 hours is fine");

    // 내려받기: 첨부 파일이고 이름은 기간의 끝(UTC)입니다.
    let (headers, downloaded) =
        picture(&hub.app, &format!("{window}&download=1&hide_cache_read=1")).await;
    assert_eq!(
        headers.get(header::CONTENT_DISPOSITION),
        Some(&header::HeaderValue::from_static(
            "attachment; filename=\"ccwatch-usage-20261213-000000.svg\""
        ))
    );
    assert_eq!(downloaded, hidden, "the flags do not change the picture");

    // 깃발은 0 아니면 1입니다. 오류는 다른 끝점과 같은 JSON 본문입니다.
    for (query, needle) in [
        ("?hourly=2", "must be 0 or 1"),
        ("?hide_cache_read=yes", "must be 0 or 1"),
        ("?download=true&download=0", "more than once"),
        ("?group=hour", "invalid_group"),
        ("?from=soon", "invalid_from"),
    ] {
        let (status, json) = call(
            &hub.app,
            Method::GET,
            &format!("/api/v1/usage.svg{query}"),
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query:?}");
        let error = json["error"].as_str().expect("a code");
        assert!(error.contains(needle), "{query:?}: {error}");
    }
    // 쓰기 메서드는 받지 않습니다.
    let (status, _) = call(
        &hub.app,
        Method::POST,
        "/api/v1/usage.svg",
        Some(TOKEN_MAC_B),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn the_session_picture_covers_the_sessions_own_buckets() {
    const THIRD: &str = "1a1a1a1a-2222-4333-8444-555555555555";
    let hub = test_app(None);
    send(
        &hub.app,
        vec![
            row(SESSION, MODEL, "main", "2026-12-11T09:00:00Z", 1),
            row(SESSION, MODEL, "main", "2026-12-11T12:00:00Z", 2),
            // `<synthetic>`은 더 이르지만 읽기에서 빠지므로 기간에 들어가지 않습니다.
            row(SESSION, SYNTHETIC, "main", "2026-12-11T05:00:00Z", 100),
            // 다른 세션은 더 이르고(12-09) 더 늦습니다(12-11 23시). 세션 그림은 그 세션의
            // 묶음만 덮습니다.
            row(OTHER, MODEL, "main", "2026-12-09T00:00:00Z", 8),
            row(OTHER, MODEL, "main", "2026-12-11T23:00:00Z", 4),
        ],
    )
    .await;

    // 세션만 적으면 기간은 그 세션의 처음 묶음(09시)부터 마지막 묶음(12시)의 한
    // 시간 뒤까지입니다. 4시간이라 `hourly`를 적지 않아도 1시간 막대입니다.
    let (headers, svg) = picture(&hub.app, &format!("?session={SESSION}")).await;
    assert!(headers.get(header::CONTENT_DISPOSITION).is_none());
    assert!(
        svg.contains(
            "<title>시간별 사용량 · 기간 2026-12-11 09:00 ~ 2026-12-11 13:00 UTC · 세션: caafa479</title>"
        ),
        "{svg}"
    );
    assert_eq!(
        svg.matches("<g class=\"cu-bar\">").count(),
        4,
        "09·10·11·12시"
    );
    assert!(
        svg.contains("<title>2026-12-11 09:00 ~ 10:00&#10;합계 10&#10;"),
        "{svg}"
    );
    assert!(
        svg.contains("<title>2026-12-11 10:00 ~ 11:00&#10;합계 0&#10;"),
        "{svg}"
    );
    // 적으면 그 값 그대로입니다(0 = 하루 막대).
    let (_, svg) = picture(&hub.app, &format!("?session={SESSION}&hourly=0")).await;
    assert!(
        svg.contains("날짜별 사용량 · 기간 2026-12-11 09:00 ~ 2026-12-11 13:00 UTC"),
        "{svg}"
    );
    assert_eq!(svg.matches("<g class=\"cu-bar\">").count(), 1, "{svg}");
    // 깃발은 같이 씁니다. 내려받기 이름의 시각은 세션 기간의 끝입니다.
    let (headers, hidden) = picture(
        &hub.app,
        &format!("?session={SESSION}&hourly=1&hide_cache_read=1&download=1"),
    )
    .await;
    assert_eq!(
        headers.get(header::CONTENT_DISPOSITION),
        Some(&header::HeaderValue::from_static(
            "attachment; filename=\"ccwatch-usage-20261211-130000.svg\""
        ))
    );
    assert!(hidden.contains("캐시 읽기 숨김"), "{hidden}");

    // 이틀 넘게 이어진 세션은 적지 않으면 하루 막대입니다(12-09·12-10·12-11).
    let (_, svg) = picture(&hub.app, &format!("?session={OTHER}")).await;
    assert!(
        svg.contains("날짜별 사용량 · 기간 2026-12-09 00:00 ~ 2026-12-12 00:00 UTC"),
        "{svg}"
    );
    assert_eq!(svg.matches("<g class=\"cu-bar\">").count(), 3, "{svg}");
    // 48시간을 넘는데 1시간 막대를 적으면 받지 않습니다.
    let (status, json) = call(
        &hub.app,
        Method::GET,
        &format!("/api/v1/usage.svg?session={OTHER}&hourly=1"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json, json!({"error": "range_too_long"}));

    // 기간을 적으면 세션 기간이 아니라 적은 기간입니다(`hourly`를 적지 않으면 하루 막대).
    let (_, svg) = picture(
        &hub.app,
        &format!("?session={SESSION}&from=2026-12-11T09:00:00Z&to=2026-12-11T10:00:00Z"),
    )
    .await;
    assert!(
        svg.contains("날짜별 사용량 · 기간 2026-12-11 09:00 ~ 2026-12-11 10:00 UTC"),
        "{svg}"
    );
    assert_eq!(svg.matches("<g class=\"cu-bar\">").count(), 1, "{svg}");
    // 적은 기간에 묶음이 없으면 빈 그림입니다.
    let (_, svg) = picture(
        &hub.app,
        &format!("?session={SESSION}&from=2026-12-11T20:00:00Z&to=2026-12-11T21:00:00Z"),
    )
    .await;
    assert!(svg.contains("표시할 사용량이 없습니다"), "{svg}");

    // 읽을 묶음이 없는 세션(`<synthetic>`만)은 빈 그림이고 오류가 아닙니다.
    send(
        &hub.app,
        vec![row(THIRD, SYNTHETIC, "main", "2026-12-11T09:00:00Z", 1)],
    )
    .await;
    let (_, svg) = picture(&hub.app, &format!("?session={THIRD}")).await;
    assert!(svg.contains("표시할 사용량이 없습니다"), "{svg}");
    assert!(!svg.contains("<g class=\"cu-bar\">"), "{svg}");

    // 400일을 넘는 세션은 끝(마지막 묶음 12-11 23시의 한 시간 뒤)에서 400일까지만
    // 그립니다. 2026-12-12에서 400일 전은 2025-11-07입니다.
    send(
        &hub.app,
        vec![
            row(OTHER, MODEL, "main", "2025-01-01T00:00:00Z", 1),
            row(OTHER, MODEL, "main", "2026-12-11T23:00:00Z", 4),
        ],
    )
    .await;
    let (_, svg) = picture(&hub.app, &format!("?session={OTHER}")).await;
    assert!(
        svg.contains("날짜별 사용량 · 기간 2025-11-07 00:00 ~ 2026-12-12 00:00 UTC"),
        "{svg}"
    );
    // 400일 안의 묶음(12-11 23시)만 보이고 2025-01-01 묶음은 기간 밖입니다.
    assert!(svg.contains("<title>2026-12-11&#10;합계 13&#10;"), "{svg}");
    assert!(!svg.contains("2025-01-01&#10;"), "{svg}");
}

#[tokio::test]
async fn user_text_reaches_the_picture_only_escaped() {
    let hub = test_app(None);
    // 기기 이름·모델 이름은 사용자와 모델이 쓴 글입니다. 걸러내기 값은 머리줄에
    // 그대로 들어가므로 이스케이프되어야 합니다.
    let hostile = "<&\">";
    let (status, json) = upload(
        &hub.app,
        TOKEN_MAC_B,
        MAC_B,
        vec![row(SESSION, hostile, "main", "2026-12-11T00:00:00Z", 1)],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json:?}");
    let window = range(T0 - DAY, T0 + DAY);
    let encoded = "%3C%26%22%3E";
    let (_, svg) = picture(&hub.app, &format!("{window}&model={encoded}")).await;
    assert!(
        !svg.contains(hostile),
        "the raw model name is nowhere: {svg}"
    );
    assert!(svg.contains("모델: &lt;&amp;&quot;&gt;"), "{svg}");
    assert!(
        svg.contains("<title>날짜별 사용량 · 기간 2026-12-10 00:00 ~ 2026-12-12 00:00 UTC · 모델: &lt;&amp;&quot;&gt;</title>"),
        "{svg}"
    );
    // 해석할 수 없는 그림이 되지 않습니다. 날 `&`는 아는 글자 참조뿐입니다.
    let mut rest = svg.as_str();
    while let Some(at) = rest.find('&') {
        let after = &rest[at + 1..];
        let end = after.find(';').expect("a reference ends");
        let name = &after[..end];
        let numeric = name.strip_prefix('#').is_some_and(|digits| {
            !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
        });
        assert!(
            matches!(name, "amp" | "lt" | "gt" | "quot" | "apos") || numeric,
            "an unknown reference `&{name};` in {svg}"
        );
        rest = &after[end + 1..];
    }
    // 같은 모델 이름이 걸러내기에 있어도 그림은 같습니다(같은 질의면 같은 그림).
    let (_, again) = picture(&hub.app, &format!("{window}&model={encoded}")).await;
    assert_eq!(svg, again);
    // 기기 이름도 같습니다.
    let (_, svg) = picture(&hub.app, &format!("{window}&host=%3Cscript%3E")).await;
    assert!(!svg.contains("<script"), "{svg}");
    assert!(svg.contains("기기: &lt;script&gt;"), "{svg}");
    // 데이터가 없으면 빈 그림이지만 오류가 아닙니다.
    let (_, empty) = picture(&hub.app, &range(T0 + 10 * DAY, T0 + 11 * DAY)).await;
    assert!(empty.contains("표시할 사용량이 없습니다"), "{empty}");
    assert!(
        empty.contains("기간: 2026-12-21 00:00 ~ 2026-12-22 00:00 UTC"),
        "{empty}"
    );
}
