//! `[dist]` 내보내기 끝점과 홈 화면 자산의 HTTP 계약 테스트 (docs/tasks/m4.md §2·§5·§6).
//!
//! - `/install.sh`: 자리표시자가 `public_url` 로 바뀐 설치 스크립트.
//! - `/dist/SHA256SUMS`·`/dist/ccwatch-<대상>`: `[dist] dir` 의 파일을 바이트 그대로.
//! - 이름은 허용 목록과 글자 하나까지 같아야 합니다. 순회(traversal) 시도와 모르는
//!   대상은 404 이고, 디렉터리 밖의 파일은 절대 내보내지 않습니다.
//! - `[dist]` 표가 없으면 셋 다 404 입니다.
//! - `/manifest.webmanifest`·`/icon.svg`: `[dist]` 와 무관하게 늘 있습니다.
//!
//! 라우터를 `oneshot` 으로 부르고, 스트리밍은 실제 서버(`127.0.0.1:0`)로 한 번 더
//! 봅니다. 파일과 데이터베이스은 모두 임시 디렉터리에 있습니다.

use std::net::SocketAddr;
use std::path::Path;
use std::path::PathBuf;

use axum::Router;
use axum::body::Body;
use axum::body::to_bytes;
use axum::http::HeaderMap;
use axum::http::Method;
use axum::http::Request;
use axum::http::StatusCode;
use ccwatch_hub::AppState;
use ccwatch_hub::DistConfig;
use ccwatch_hub::HostEntry;
use ccwatch_hub::HubOptions;
use ccwatch_hub::Store;
use ccwatch_hub::app;
use ccwatch_hub::serve;
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tower::ServiceExt;

const PUBLIC_URL: &str = "http://100.64.0.10:7878";
const INSTALL_SCRIPT: &str = include_str!("../../../deploy/install.sh");
const PLACEHOLDER: &str = "__CCWATCH_HUB_URL__";
const LINUX_X86_64: &str = "ccwatch-x86_64-unknown-linux-musl";
const MAC_ARM: &str = "ccwatch-aarch64-apple-darwin";

/// 임시 데이터베이스를 쓰는 라우터입니다.
struct TestApp {
    _dir: tempfile::TempDir,
    app: Router,
}

fn test_app(dist: Option<DistConfig>) -> TestApp {
    let dir = tempfile::tempdir().expect("temp dir");
    let store =
        Store::open(&dir.path().join("hub.db"), time::Duration::seconds(1_800)).expect("open");
    let state =
        AppState::new(store, Vec::<HostEntry>::new(), watch::channel(false).1).with_dist(dist);
    TestApp {
        _dir: dir,
        app: app(state),
    }
}

fn dist_config(dir: &Path) -> DistConfig {
    DistConfig {
        dir: dir.to_path_buf(),
        public_url: PUBLIC_URL.to_owned(),
    }
}

/// 결정적인 가짜 실행 파일입니다. 청크(64 KiB) 경계를 넘게 넉넉히 큽니다.
fn fake_binary(seed: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(200_001);
    let mut state = u32::from(seed).wrapping_mul(2_654_435_761).wrapping_add(1);
    for _ in 0..200_001 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        out.push((state >> 24) as u8);
    }
    out
}

/// 내보내기 디렉터리와 그 안의 파일들입니다. 함정 파일도 함께 둡니다.
struct DistDir {
    _dir: tempfile::TempDir,
    dist: PathBuf,
    binary: Vec<u8>,
    mac: Vec<u8>,
    sums: String,
}

impl DistDir {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("srv");
        let dist = root.join("dist");
        std::fs::create_dir_all(dist.join(LINUX_X86_64))
            .expect("a directory shaped like an artifact");
        let binary = fake_binary(7);
        let mac = fake_binary(9);
        std::fs::write(dist.join(LINUX_X86_64).join("x"), "inside a directory").expect("decoy");
        std::fs::write(dist.join(MAC_ARM), &mac).expect("the mac binary");
        std::fs::write(dist.join("ccwatch-aarch64-unknown-linux-musl"), &binary)
            .expect("the linux binary");
        let sums = format!(
            "{:064x}  {MAC_ARM}\n{:064x}  ccwatch-aarch64-unknown-linux-musl\n{:064x}  {LINUX_X86_64}\n",
            1, 2, 3
        );
        std::fs::write(dist.join("SHA256SUMS"), &sums).expect("the sums file");
        // 내보내면 안 되는 것들: 디렉터리 안의 비밀처럼 보이는 파일과 디렉터리 밖의 파일.
        std::fs::write(dist.join("hub.toml"), "token_sha256 = \"DECOY-INSIDE\"")
            .expect("decoy inside");
        std::fs::write(dist.join("SHA256SUMS.bak"), "DECOY-BAK").expect("decoy backup");
        std::fs::write(root.join("outside.txt"), "DECOY-OUTSIDE").expect("decoy outside");
        Self {
            _dir: dir,
            dist,
            binary,
            mac,
            sums,
        }
    }

    fn config(&self) -> DistConfig {
        dist_config(&self.dist)
    }
}

/// 요청 하나를 보내 (상태, 머리글, 본문)을 돌려줍니다.
async fn get(app: &Router, method: Method, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .unwrap_or_else(|err| panic!("a valid request for {uri}: {err}"));
    let response = app.clone().oneshot(request).await.expect("a response");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 8 * 1024 * 1024)
        .await
        .expect("a body");
    (status, headers, bytes.to_vec())
}

async fn get_bytes(app: &Router, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    get(app, Method::GET, uri).await
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
}

#[tokio::test]
async fn install_sh_is_served_with_the_public_url_in_place_of_the_placeholder() {
    let files = DistDir::new();
    let hub = test_app(Some(files.config()));
    let (status, headers, body) = get_bytes(&hub.app, "/install.sh").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        header(&headers, "content-type"),
        "text/x-shellscript; charset=utf-8"
    );
    assert_eq!(header(&headers, "cache-control"), "no-cache");
    assert_eq!(header(&headers, "x-content-type-options"), "nosniff");
    assert_eq!(header(&headers, "content-length"), body.len().to_string());

    let served = String::from_utf8(body).expect("the script is UTF-8");
    assert_eq!(
        served,
        INSTALL_SCRIPT.replace(PLACEHOLDER, PUBLIC_URL),
        "exactly one substitution: the placeholder becomes public_url"
    );
    assert!(!served.contains(PLACEHOLDER), "{served}");
    assert!(served.starts_with("#!/bin/sh\n"));
    assert!(served.contains(&format!("CCW_HUB='{PUBLIC_URL}'\n")));
    // 자리표시자가 둘 이상이면(주석 따위) 그곳도 바뀝니다. 스크립트에는 하나뿐입니다.
    assert_eq!(INSTALL_SCRIPT.matches(PLACEHOLDER).count(), 1);

    // HEAD 도 받습니다. 본문은 없습니다.
    let (status, _, body) = get(&hub.app, Method::HEAD, "/install.sh").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.is_empty());
    // 쓰기 메서드는 받지 않습니다.
    let (status, _, _) = get(&hub.app, Method::POST, "/install.sh").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn dist_files_are_served_byte_for_byte_as_octet_streams() {
    let files = DistDir::new();
    let hub = test_app(Some(files.config()));

    let (status, headers, body) = get_bytes(&hub.app, "/dist/SHA256SUMS").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(header(&headers, "content-type"), "application/octet-stream");
    assert_eq!(
        header(&headers, "content-length"),
        files.sums.len().to_string()
    );
    assert_eq!(body, files.sums.as_bytes());

    // 청크 경계를 넘는 실행 파일도 바이트 그대로입니다.
    assert!(files.binary.len() > 3 * 64 * 1024);
    let (status, headers, body) =
        get_bytes(&hub.app, "/dist/ccwatch-aarch64-unknown-linux-musl").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(header(&headers, "content-type"), "application/octet-stream");
    assert_eq!(
        header(&headers, "content-length"),
        files.binary.len().to_string()
    );
    assert_eq!(body, files.binary);

    let (status, _, body) = get_bytes(&hub.app, &format!("/dist/{MAC_ARM}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, files.mac);
}

#[tokio::test]
async fn only_whitelisted_names_resolve_and_nothing_outside_the_dir_escapes() {
    let files = DistDir::new();
    let hub = test_app(Some(files.config()));
    // 순회 시도, 모르는 대상, 함정 파일, 허용 목록에 있지만 없는 파일, 실행 파일처럼
    // 이름 붙인 디렉터리.
    for uri in [
        "/dist/..%2Fhub.toml",
        "/dist/..%2Foutside.txt",
        "/dist/%2e%2e/outside.txt",
        "/dist/..%2F..%2Foutside.txt",
        "/dist/ccwatch-aarch64-unknown-linux-musl/..%2Fhub.toml",
        "/dist/..",
        "/dist/.",
        "/dist/",
        "/dist",
        "/dist/hub.toml",
        "/dist/SHA256SUMS.bak",
        "/dist/sha256sums",
        "/dist/ccwatch",
        "/dist/ccwatch-x86_64-unknown-linux-gnu",
        "/dist/ccwatch-aarch64-unknown-linux-gnu",
        "/dist/ccwatch-x86_64-unknown-linux-musl",
        "/dist/ccwatch-x86_64-apple-darwin",
        "/dist/ccwatch-aarch64-unknown-linux-muslx",
        "/dist/CCWATCH-AARCH64-APPLE-DARWIN",
        "/dist/ccwatch-aarch64-apple-darwin.",
        "/dist/ccwatch-aarch64-apple-darwin%20",
        "/dist/%20ccwatch-aarch64-apple-darwin",
    ] {
        let (status, _, body) = get_bytes(&hub.app, uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        let text = String::from_utf8_lossy(&body);
        assert!(
            !text.contains("DECOY") && !text.contains("token_sha256"),
            "{uri} leaked {:?}",
            text
        );
    }
    // 실행 파일처럼 이름 붙인 디렉터리는 파일이 아니라 404 입니다.
    let (status, _, body) = get_bytes(&hub.app, &format!("/dist/{LINUX_X86_64}")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!String::from_utf8_lossy(&body).contains("inside a directory"));

    // 404 본문은 요청받은 이름을 되풀이하지 않습니다.
    let (_, _, body) = get_bytes(&hub.app, "/dist/..%2Fhub.toml").await;
    assert_eq!(
        serde_json::from_slice::<Value>(&body).expect("json")["error"],
        "nothing is distributed at this path"
    );
}

#[tokio::test]
async fn without_a_dist_table_the_routes_are_404() {
    let hub = test_app(None);
    for uri in [
        "/install.sh",
        "/dist/SHA256SUMS",
        "/dist/ccwatch-aarch64-apple-darwin",
        "/dist/..%2Fhub.toml",
    ] {
        let (status, _, _) = get_bytes(&hub.app, uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }
}

#[tokio::test]
async fn the_manifest_and_the_icon_are_always_served() {
    for dist in [None, Some(DistDir::new().config())] {
        let hub = test_app(dist);
        let (status, headers, body) = get_bytes(&hub.app, "/manifest.webmanifest").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            header(&headers, "content-type"),
            "application/manifest+json"
        );
        let manifest: Value = serde_json::from_slice(&body).expect("the manifest is JSON");
        assert_eq!(manifest["name"], "ccwatch");
        assert_eq!(manifest["display"], "standalone");
        assert_eq!(manifest["icons"][0]["src"], "/icon.svg");

        let (status, headers, body) = get_bytes(&hub.app, "/icon.svg").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(header(&headers, "content-type"), "image/svg+xml");
        assert!(
            header(&headers, "content-security-policy").starts_with("default-src 'none'"),
            "{headers:?}"
        );
        assert!(body.starts_with(b"<svg xmlns=\"http://www.w3.org/2000/svg\""));
    }
}

#[tokio::test]
async fn a_missing_file_in_the_dist_dir_is_404_not_an_error() {
    // 디렉터리 자체가 없어도(운영자가 아직 복사 전) 404 일 뿐입니다.
    let empty = tempfile::tempdir().expect("temp dir");
    let hub = test_app(Some(dist_config(&empty.path().join("not-yet"))));
    let (status, _, _) = get_bytes(&hub.app, "/install.sh").await;
    assert_eq!(status, StatusCode::OK, "the script needs no files on disk");
    for uri in ["/dist/SHA256SUMS", "/dist/ccwatch-aarch64-apple-darwin"] {
        let (status, _, _) = get_bytes(&hub.app, uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }
}

// ---- 실제 서버: 스트리밍 본문이 연결을 건너 그대로 가는지 ----

/// `127.0.0.1:0` 의 실제 허브입니다. 데이터베이스 디렉터리는 허브와 같이 삽니다.
struct RunningHub {
    handle: ccwatch_hub::HubHandle,
    base: String,
    _db_dir: tempfile::TempDir,
}

async fn start_hub(dist: Option<DistConfig>) -> RunningHub {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the loopback address");
    let addr: SocketAddr = listener.local_addr().expect("an addr");
    let db_dir = tempfile::tempdir().expect("temp dir");
    let config = ccwatch_hub::HubConfig {
        listen: addr,
        db: db_dir.path().join("hub.db"),
        idle_after: time::Duration::seconds(1_800),
        hosts: Vec::new(),
        notify: None,
        dist,
        mattermost: None,
        usage: ccwatch_hub::UsageConfig::default(),
    };
    let handle = serve(listener, config, HubOptions::default())
        .await
        .expect("the hub starts");
    RunningHub {
        handle,
        base: format!("http://{addr}"),
        _db_dir: db_dir,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_real_server_streams_the_binary_unchanged() {
    let files = DistDir::new();
    let hub = start_hub(Some(files.config())).await;
    let client = reqwest::Client::new();

    let script = client
        .get(format!("{}/install.sh", hub.base))
        .send()
        .await
        .expect("connect")
        .error_for_status()
        .expect("200")
        .text()
        .await
        .expect("the script");
    assert_eq!(script, INSTALL_SCRIPT.replace(PLACEHOLDER, PUBLIC_URL));

    let response = client
        .get(format!(
            "{}/dist/ccwatch-aarch64-unknown-linux-musl",
            hub.base
        ))
        .send()
        .await
        .expect("connect")
        .error_for_status()
        .expect("200");
    let expected_length = files.binary.len().to_string();
    assert_eq!(
        response
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok()),
        Some(expected_length.as_str())
    );
    let bytes = response.bytes().await.expect("the binary");
    assert_eq!(bytes.as_ref(), files.binary.as_slice());

    let status = client
        .get(format!("{}/dist/..%2Fhub.toml", hub.base))
        .send()
        .await
        .expect("connect")
        .status();
    assert_eq!(status, reqwest::StatusCode::NOT_FOUND);
    hub.handle.stop().await.expect("a graceful stop");
}
