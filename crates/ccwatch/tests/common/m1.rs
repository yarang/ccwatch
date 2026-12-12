//! M1 통합 테스트(에이전트·허브·종단 간 유실)의 공통 도구.
//!
//! - 허브는 `127.0.0.1`에만 띄웁니다. 다른 네트워크는 쓰지 않습니다.
//! - 토큰·설정·데이터베이스는 모두 임시 디렉터리에 있습니다.
//! - 하위 프로세스는 `SIGTERM`으로 멈추고, 시험이 실패해도 남지 않게 합니다.
//!
//! `tests/` 바로 아래 두면 Cargo가 이 파일을 독립된 시험으로 컴파일하므로
//! `common/` 안에 둡니다.

#![allow(dead_code)]

use std::io::Read;
use std::io::Write;
use std::net::SocketAddr;
use std::path::Path;
use std::process::Child;
use std::process::Command;
use std::process::ExitStatus;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::Duration;
use std::time::Instant;

use ccwatch_hub::HostEntry;
use ccwatch_hub::HubConfig;
use ccwatch_hub::HubHandle;
use ccwatch_hub::HubOptions;
use ccwatch_hub::serve;
use ccwatch_hub::sha256_hex;

use super::Sandbox;

/// 시험용 허브에 등록된 기기 토큰입니다.
pub const TOKEN: &str = "m1-integration-token";

/// 시험용 기기 이름입니다.
pub const HOST: &str = "mac-b";

/// 무엇을 기다리는 상한입니다.
pub const PATIENCE: Duration = Duration::from_secs(30);

/// 시험용 하트비트 페이로드입니다.
pub fn hook_payload(session: &str, i: usize) -> String {
    let event = match i % 4 {
        0 => "SessionStart",
        1 => "UserPromptSubmit",
        2 => "PreToolUse",
        _ => "Stop",
    };
    let mut payload = serde_json::json!({
        "session_id": session,
        "cwd": "/Users/alice/working/apps/project-a",
        "hook_event_name": event,
        "permission_mode": "default",
        "prompt": format!("실습 프롬프트 {i}"),
        "tool_name": "Bash",
    });
    if event == "SessionStart" {
        payload["source"] = serde_json::json!("startup");
    }
    payload.to_string()
}

/// 이 시험의 기기 하나만 등록된 허브 설정입니다.
pub fn hub_config(addr: SocketAddr, db: &Path) -> HubConfig {
    HubConfig {
        listen: addr,
        db: db.to_path_buf(),
        idle_after: time::Duration::seconds(1_800),
        hosts: vec![HostEntry {
            name: HOST.to_owned(),
            token_sha256: sha256_hex(TOKEN),
        }],
        notify: None,
        dist: None,
        mattermost: None,
        usage: ccwatch_hub::UsageConfig::default(),
    }
}

/// [`hub_config`]에 내보내기 설정(`[dist]` 표)을 더한 허브 설정입니다.
pub fn hub_config_with_dist(
    addr: SocketAddr,
    db: &Path,
    dist: Option<ccwatch_hub::DistConfig>,
) -> HubConfig {
    HubConfig {
        dist,
        ..hub_config(addr, db)
    }
}

/// 내보내기 설정입니다. `dir` 아래의 실행 파일과 체크섬 파일을 허브가 내보냅니다.
pub fn dist_config(dir: &Path, public_url: &str) -> ccwatch_hub::DistConfig {
    ccwatch_hub::DistConfig {
        dir: dir.to_path_buf(),
        public_url: public_url.trim_end_matches('/').to_owned(),
    }
}

/// 허브를 `addr`에 띄웁니다. `127.0.0.1:0`이면 빈 포트를 고릅니다.
pub async fn start_hub(addr: SocketAddr, db: &Path) -> HubHandle {
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("bind the loopback address");
    serve(listener, hub_config(addr, db), HubOptions::default())
        .await
        .expect("the hub starts")
}

/// 허브를 갑자기 죽입니다(열린 연결과 함께). 포트가 풀릴 때까지 기다립니다.
pub async fn crash_hub(hub: &HubHandle) {
    hub.abort();
    tokio::time::timeout(PATIENCE, async {
        while !hub.is_finished() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the crashed hub stops");
}

/// 지금 비어 있는 루프백 포트를 하나 고릅니다.
///
/// 리스너를 닫은 뒤 그 포트를 쓰므로 다른 프로세스가 끼어들 수 있습니다. 시험은
/// `127.0.0.1`에서만 하고 포트를 바로 쓰므로 실제로는 일어나지 않습니다.
pub fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.local_addr().expect("an addr").port()
}

/// 데이터베이스의 이벤트 `seq`를 정렬해서 돌려줍니다.
pub fn stored_seqs(db: &Path) -> Vec<i64> {
    let conn = rusqlite::Connection::open(db).expect("open the database");
    let mut stmt = conn
        .prepare("SELECT seq FROM events ORDER BY seq")
        .expect("prepare");
    stmt.query_map([], |row| row.get(0))
        .expect("query")
        .map(|row| row.expect("row"))
        .collect()
}

/// 데이터베이스에서 `sql`로 숫자 하나를 읽습니다.
pub fn scalar(db: &Path, sql: &str) -> i64 {
    let conn = rusqlite::Connection::open(db).expect("open the database");
    conn.query_row(sql, [], |row| row.get(0)).expect("a number")
}

/// 토큰 파일을 권한 `0600`으로 만듭니다.
pub fn write_token(path: &Path) {
    std::fs::write(path, format!("{TOKEN}\n")).expect("token");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).expect("chmod 600");
    }
}

/// `condition`이 참이 될 때까지 기다립니다. 상한을 넘기면 실패합니다.
pub async fn wait_for(what: &str, mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(PATIENCE, async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

// ---- 아주 작은 HTTP 클라이언트(추가 의존성 없이 루프백만) ----

fn http_request(port: u16, request: &str) -> String {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("a read timeout");
    stream.write_all(request.as_bytes()).expect("send");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read");
    response
}

/// `GET path`의 응답 전체(상태 줄 포함)입니다.
pub fn http_get(port: u16, path: &str) -> String {
    http_request(
        port,
        &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"),
    )
}

/// 서버가 아직 못 받으면 `None`입니다. 기다림에 씁니다.
pub fn try_http_get(port: u16, path: &str) -> Option<String> {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .ok()?;
    let mut response = String::new();
    stream.read_to_string(&mut response).ok()?;
    Some(response)
}

/// `POST path`의 응답 전체입니다. `token`이 있으면 `Authorization: Bearer`로 싣습니다.
pub fn http_post(port: u16, path: &str, token: Option<&str>, body: &str) -> String {
    let authorization = match token {
        Some(token) => format!("Authorization: Bearer {token}\r\n"),
        None => String::new(),
    };
    http_request(
        port,
        &format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n{authorization}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ),
    )
}

/// 응답의 상태 코드입니다(예: 200).
pub fn status(response: &str) -> u16 {
    response
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| panic!("not an HTTP response: {response}"))
}

/// 응답의 본문입니다.
pub fn body(response: &str) -> &str {
    response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body)
        .unwrap_or("")
}

// ---- 하위 프로세스 ----

/// `ccwatch` 하위 프로세스입니다. 버려지면 죽입니다.
///
/// stderr는 백그라운드 스레드가 계속 읽어 들입니다. 그래서 프로세스가 도는 동안에도
/// 로그를 기다릴 수 있고([`ChildProcess::wait_for_log`]) 파이프 버퍼가 차서
/// 하위 프로세스가 멈추는 일도 없습니다.
///
/// `Child`를 `Option`으로 싸는 이유는 소비하는 호출 뒤에 `Drop`이 남은 필드를
/// 정리할 수 있게 하기 위해서입니다.
pub struct ChildProcess {
    child: Option<Child>,
    log: Arc<Mutex<String>>,
    reader: Option<JoinHandle<()>>,
}

impl ChildProcess {
    pub fn spawn(mut command: Command) -> Self {
        command.stdout(Stdio::null()).stderr(Stdio::piped());
        let mut child = command.spawn().expect("spawn ccwatch");
        let stderr = child.stderr.take().expect("piped stderr");
        let log = Arc::new(Mutex::new(String::new()));
        let sink = Arc::clone(&log);
        let reader = std::thread::spawn(move || {
            use std::io::Read;
            let mut stderr = stderr;
            let mut chunk = [0_u8; 4096];
            loop {
                match stderr.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        let text = String::from_utf8_lossy(&chunk[..read]).into_owned();
                        sink.lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push_str(&text);
                    }
                }
            }
        });
        Self {
            child: Some(child),
            log,
            reader: Some(reader),
        }
    }

    /// 실제 `ccwatch agent` 하위 프로세스를 띄웁니다.
    ///
    /// 임시 state 디렉터리·설정 파일만 쓰고, 세션 레지스트리도 임시 디렉터리를
    /// 봅니다. 실제 `~/.claude`, `~/.config/ccwatch`, `~/.local/state/ccwatch`는
    /// 건드리지 않습니다. 주기는 짧게 줄입니다(운영 값은 1초·1초→60초).
    pub fn spawn_agent(sandbox: &Sandbox) -> Self {
        let mut command = sandbox.command();
        command
            .arg("agent")
            .env("CCWATCH_SESSIONS_DIR", sandbox.root().join("sessions"))
            .env("CCWATCH_AGENT_POLL_MS", "20")
            .env("CCWATCH_AGENT_BACKOFF_MS", "20");
        Self::spawn(command)
    }

    /// 지금까지 받은 stderr입니다.
    pub fn stderr(&self) -> String {
        self.log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// stderr에 `needle`이 나타날 때까지 기다립니다. 상한을 넘기면 실패합니다.
    pub fn wait_for_log(&self, needle: &str) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if self.stderr().contains(needle) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {needle:?} in stderr; got: {}",
                self.stderr()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// SIGTERM을 보내고 끝나기를 기다립니다. (종료 상태, stderr)를 돌려줍니다.
    pub fn terminate(mut self) -> (ExitStatus, String) {
        let mut child = self.child.take().expect("the process is running");
        let pid = i32::try_from(child.id()).expect("a pid fits in i32");
        // SAFETY: `kill`은 우리가 spawn한 자식 프로세스의 pid에 표준 신호를 보내는
        // 호출이고 그 외의 전제 조건이 없습니다.
        let status = unsafe { libc::kill(pid, libc::SIGTERM) };
        assert_eq!(status, 0, "SIGTERM is sent");
        let status = child.wait().expect("the process exits");
        // 프로세스가 끝났으니 파이프도 닫힙니다. 읽던 스레드가 끝나기를 기다립니다.
        if let Some(reader) = self.reader.take() {
            reader.join().expect("the stderr reader exits");
        }
        (status, self.stderr())
    }
}

impl Drop for ChildProcess {
    fn drop(&mut self) {
        // 시험이 중간에 실패해도 프로세스가 남지 않게 합니다. 파이프가 닫히면 읽던
        // 스레드는 스스로 끝납니다.
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
