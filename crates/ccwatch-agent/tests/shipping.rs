//! 에이전트 배송 통합 테스트 (M1 명세 "Tests"의 "Agent cursor").
//!
//! 에이전트를 프로세스 안에서 돌리고(`ccwatch_agent::run`), 상대는 `127.0.0.1:0`에
//! 띄운 **실제 허브**입니다. 주기는 짧게 줄여 몇 초 안에 끝납니다.
//!
//! - 온전하지 않은 마지막 줄은 보내지 않습니다.
//! - 커서는 2xx 뒤에만 앞으로 갑니다. 허브가 거절(403)하는 동안은 그대로입니다.
//! - 다시 시작하면 커서에서 이어갑니다.
//! - 정리는 확인되지 않은 파일을 건드리지 않습니다.
//!
//! 실제 바이너리(hook·agent)를 함께 쓰는 유실 시험은 `crates/ccwatch/tests/e2e_loss.rs`에
//! 있습니다.

use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use ccwatch_agent::AgentError;
use ccwatch_agent::AgentOptions;
use ccwatch_core::config::Config;
use ccwatch_core::envelope::ENVELOPE_VERSION;
use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::PROVIDER;
use ccwatch_core::envelope::Timestamp;
use ccwatch_hub::HostEntry;
use ccwatch_hub::HubConfig;
use ccwatch_hub::HubOptions;
use ccwatch_hub::serve;
use ccwatch_hub::sha256_hex;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

const TOKEN: &str = "agent-integration-token";
const HOST: &str = "mac-b";
const PID: u32 = 22_380;
/// 짧은 주기들입니다. 운영 값(1초·30초·1시간·1초→60초)의 자릿수만 줄였습니다.
const POLL: Duration = Duration::from_millis(20);
const HEARTBEAT: Duration = Duration::from_millis(200);
const PRUNE: Duration = Duration::from_millis(300);
const BACKOFF_BASE: Duration = Duration::from_millis(20);
const BACKOFF_MAX: Duration = Duration::from_millis(100);
/// 어떤 일이 일어나기를 기다리는 상한입니다.
const PATIENCE: Duration = Duration::from_secs(10);

/// 에이전트의 state 디렉터리·토큰·설정을 갖춘 임시 공간입니다.
struct Device {
    dir: tempfile::TempDir,
    state: PathBuf,
    home: PathBuf,
}

impl Device {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let state = dir.path().join("state");
        let home = dir.path().join("home");
        std::fs::create_dir_all(dir.path().join("state/spool")).expect("spool dir");
        std::fs::create_dir_all(&home).expect("home dir");
        Self { dir, state, home }
    }

    fn spool(&self, name: &str) -> PathBuf {
        self.dir.path().join("state/spool").join(name)
    }

    fn cursor_path(&self) -> PathBuf {
        self.dir.path().join("state/agent-cursor.json")
    }

    /// 토큰 파일을 권한 `0600`으로 만들고 그 경로를 돌려줍니다.
    fn write_token(&self) -> PathBuf {
        let path = self.home.join("token");
        std::fs::write(&path, format!("{TOKEN}\n")).expect("token");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .expect("chmod 600");
        }
        path
    }

    /// 이 기기의 에이전트 설정입니다. `hub_url`만 시험마다 다릅니다.
    fn options(&self, hub_url: String) -> AgentOptions {
        let token = self.write_token();
        let config = Config::from_toml(
            &format!(
                "host = '{HOST}'\n\n[agent]\nhub_url = '{hub_url}'\ntoken_file = '{}'\nheartbeat_secs = 1\nspool_keep_days = 0\n",
                token.display()
            ),
            HOST,
            &self.home,
        )
        .expect("a valid config");
        AgentOptions {
            poll_interval: POLL,
            heartbeat_interval: HEARTBEAT,
            prune_interval: PRUNE,
            backoff_base: BACKOFF_BASE,
            backoff_max: BACKOFF_MAX,
            ..AgentOptions::from_config(&self.state, config, self.home.join("sessions"))
        }
    }
}

fn envelope(seq: u64, session: &str, event: &str) -> Envelope {
    let now = Timestamp::now().unix_timestamp();
    Envelope {
        v: ENVELOPE_VERSION,
        provider: PROVIDER.to_owned(),
        host: HOST.to_owned(),
        seq,
        ts: Timestamp::from_unix_secs(now - 60 + i64::try_from(seq).expect("small"))
            .expect("valid"),
        claude_pid: Some(PID),
        proc_start: Timestamp::from_unix_secs(1_733_070_242),
        parent_claude_pid: None,
        parent_proc_start: None,
        entrypoint: None,
        event: event.to_owned(),
        session_id: session.to_owned(),
        cwd: "/Users/alice/working/apps/project-a".to_owned(),
        data: json!({"tool_name": "Bash"})
            .as_object()
            .cloned()
            .unwrap_or_default(),
    }
}

/// 봉투들을 `file`에 줄 단위로 씁니다. 파일의 바이트 길이를 돌려줍니다.
fn write_spool(path: &Path, envelopes: &[Envelope]) -> usize {
    let mut text = String::new();
    for envelope in envelopes {
        text.push_str(&envelope.to_json_line().expect("serializable"));
        text.push('\n');
    }
    std::fs::write(path, &text).expect("write the spool");
    text.len()
}

/// 프로세스 안에서 도는 에이전트입니다.
struct AgentProcess {
    task: JoinHandle<Result<(), AgentError>>,
    stop: Option<oneshot::Sender<()>>,
}

fn spawn_agent(options: AgentOptions) -> AgentProcess {
    let (stop, stopped) = oneshot::channel();
    let task = tokio::spawn(ccwatch_agent::run(options, async move {
        let _ = stopped.await;
    }));
    AgentProcess {
        task,
        stop: Some(stop),
    }
}

impl AgentProcess {
    /// 종료 신호를 보내고 깨끗이 끝나기를 기다립니다.
    async fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        tokio::time::timeout(PATIENCE, &mut self.task)
            .await
            .expect("the agent stops on the shutdown signal")
            .expect("the agent task joins")
            .expect("the agent exits cleanly");
    }
}

impl Drop for AgentProcess {
    fn drop(&mut self) {
        // `stop`을 부르지 않고 버려지면 남아 돌지 않게 합니다.
        self.task.abort();
    }
}

/// `127.0.0.1:0`에 띄운 허브입니다.
struct Hub {
    handle: ccwatch_hub::HubHandle,
    db: PathBuf,
    _dir: tempfile::TempDir,
}

fn host_entry(name: &str) -> HostEntry {
    HostEntry {
        name: name.to_owned(),
        token_sha256: sha256_hex(TOKEN),
    }
}

impl Hub {
    /// `hosts`에 등록된 기기만 받는 허브를 임시 데이터베이스로 띄웁니다.
    async fn start(hosts: Vec<HostEntry>) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = dir.path().join("hub.db");
        let handle = serve_on("127.0.0.1:0".parse().expect("addr"), db.clone(), hosts).await;
        Self {
            handle,
            db,
            _dir: dir,
        }
    }

    fn url(&self) -> String {
        format!("http://{}", self.handle.local_addr)
    }

    fn port(&self) -> u16 {
        self.handle.local_addr.port()
    }

    /// 같은 포트·같은 데이터베이스으로 다시 띄웁니다(허브가 죽었다 살아난 상황).
    async fn restart(self, hosts: Vec<HostEntry>) -> Self {
        let port = self.port();
        let db = self.db.clone();
        let dir = self._dir;
        self.handle.stop().await.expect("a graceful stop");
        let handle = serve_on(
            format!("127.0.0.1:{port}").parse().expect("addr"),
            db.clone(),
            hosts,
        )
        .await;
        Self {
            handle,
            db,
            _dir: dir,
        }
    }

    /// 데이터베이스의 이벤트 `seq`를 정렬해서 돌려줍니다.
    fn stored_seqs(&self) -> Vec<i64> {
        let conn = rusqlite::Connection::open(&self.db).expect("open the database");
        let mut stmt = conn
            .prepare("SELECT seq FROM events ORDER BY seq")
            .expect("prepare");
        stmt.query_map([], |row| row.get(0))
            .expect("query")
            .map(|row| row.expect("row"))
            .collect()
    }

    /// 기기 행의 상태입니다(`online`·`offline`). 없으면 `None`입니다.
    fn host_status(&self, name: &str) -> Option<String> {
        let conn = rusqlite::Connection::open(&self.db).expect("open the database");
        conn.query_row("SELECT status FROM hosts WHERE name = ?1", [name], |row| {
            row.get(0)
        })
        .ok()
    }
}

async fn serve_on(
    addr: std::net::SocketAddr,
    db: PathBuf,
    hosts: Vec<HostEntry>,
) -> ccwatch_hub::HubHandle {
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
    serve(listener, config, HubOptions::default())
        .await
        .expect("the hub starts")
}

/// `condition`이 참이 될 때까지 기다립니다. 상한을 넘기면 실패합니다.
async fn wait_for(what: &str, mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(PATIENCE, async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

/// 잠시 기다립니다. "일어나지 않아야 하는 일"을 확인할 때 씁니다.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(400)).await;
}

fn cursor_text(device: &Device) -> Option<String> {
    std::fs::read_to_string(device.cursor_path()).ok()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn events_are_shipped_and_the_cursor_marks_what_was_acked() {
    let device = Device::new();
    let hub = Hub::start(vec![host_entry(HOST)]).await;
    let bytes = write_spool(
        &device.spool("20260101.jsonl"),
        &[
            envelope(1, "s1", "SessionStart"),
            envelope(2, "s1", "UserPromptSubmit"),
            envelope(3, "s1", "Stop"),
        ],
    );
    let agent = spawn_agent(device.options(hub.url()));

    wait_for("three events in the database", || {
        hub.stored_seqs() == [1, 2, 3]
    })
    .await;
    // 커서는 확인된 줄 끝을 가리킵니다.
    wait_for("the saved cursor", || {
        cursor_text(&device).is_some_and(|text| text.contains("\"offset\":"))
    })
    .await;
    let cursor: serde_json::Value =
        serde_json::from_str(&cursor_text(&device).expect("a cursor")).expect("json");
    assert_eq!(cursor, json!({"file": "20260101.jsonl", "offset": bytes}));

    // 하트비트도 나갑니다. 기기가 `online`입니다.
    wait_for("the host to come online", || {
        hub.host_status(HOST).as_deref() == Some("online")
    })
    .await;

    agent.stop().await;
    hub.handle.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_partial_last_line_is_not_sent() {
    let device = Device::new();
    let hub = Hub::start(vec![host_entry(HOST)]).await;
    let path = device.spool("20260101.jsonl");
    let line = |seq: u64, event: &str| {
        envelope(seq, "s1", event)
            .to_json_line()
            .expect("serializable")
    };
    let torn = line(3, "PreToolUse");
    // hook이 쓰다 만 조각입니다(개행 없음).
    let head = &torn[..torn.len() / 2];
    let complete_text = format!("{}\n{}\n{head}", line(1, "SessionStart"), line(2, "Stop"));
    std::fs::write(&path, &complete_text).expect("write the spool");
    let complete = complete_text.len() - head.len();

    let agent = spawn_agent(device.options(hub.url()));
    wait_for("the two complete lines", || hub.stored_seqs() == [1, 2]).await;
    wait_for("the saved cursor", || cursor_text(&device).is_some()).await;
    settle().await;
    assert_eq!(hub.stored_seqs(), [1, 2], "the torn line is never sent");
    let cursor: serde_json::Value =
        serde_json::from_str(&cursor_text(&device).expect("a cursor")).expect("json");
    assert_eq!(
        cursor,
        json!({"file": "20260101.jsonl", "offset": complete}),
        "the cursor stops in front of the torn line"
    );

    // 조각이 온전한 줄로 끝나면 그때 보냅니다.
    std::fs::write(&path, format!("{complete_text}{}\n", &torn[head.len()..]))
        .expect("complete the line");
    wait_for("the completed line", || hub.stored_seqs() == [1, 2, 3]).await;

    agent.stop().await;
    hub.handle.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_cursor_waits_for_a_2xx_and_resumes_after_a_restart() {
    let device = Device::new();
    let bytes = write_spool(
        &device.spool("20260101.jsonl"),
        &[
            envelope(1, "s1", "SessionStart"),
            envelope(2, "s1", "UserPromptSubmit"),
        ],
    );
    // 허브는 이 기기를 모릅니다. 토큰이 가리키는 이름이 `mac-c`라 403으로 거절합니다.
    let hub = Hub::start(vec![host_entry("mac-c")]).await;
    let url = hub.url();

    let agent = spawn_agent(device.options(url.clone()));
    settle().await;
    settle().await;
    assert!(
        hub.stored_seqs().is_empty(),
        "a rejected batch is not stored"
    );
    assert!(
        !device.cursor_path().exists(),
        "the cursor is not written before a 2xx"
    );

    agent.stop().await;
    assert!(
        !device.cursor_path().exists(),
        "stopping does not invent a cursor"
    );

    // 허브가 죽었다가 올바른 등록으로 같은 포트·같은 데이터베이스에 살아납니다.
    let hub = hub.restart(vec![host_entry(HOST)]).await;
    // 그 사이 줄이 더 쌓였습니다.
    {
        use std::io::Write;
        let mut spool = std::fs::OpenOptions::new()
            .append(true)
            .open(device.spool("20260101.jsonl"))
            .expect("open the spool");
        for seq in [3, 4] {
            writeln!(
                spool,
                "{}",
                envelope(seq, "s1", "PreToolUse")
                    .to_json_line()
                    .expect("serializable")
            )
            .expect("append");
        }
    }

    let agent = spawn_agent(device.options(url));
    wait_for("all four events", || hub.stored_seqs() == [1, 2, 3, 4]).await;
    // 허브에 저장이 보이는 때보다 에이전트의 커서 저장이 늦습니다. 에이전트는 2xx
    // 응답을 받은 뒤에야 커서를 쓰므로, 커서가 생길 때까지 기다립니다.
    wait_for("the saved cursor", || cursor_text(&device).is_some()).await;
    let cursor: serde_json::Value =
        serde_json::from_str(&cursor_text(&device).expect("a cursor")).expect("json");
    assert_ne!(
        cursor["offset"], bytes,
        "the cursor moved past the lines acked after the restart"
    );
    assert_eq!(hub.stored_seqs().len(), 4, "nothing is stored twice");

    agent.stop().await;
    hub.handle.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pruning_never_deletes_unacknowledged_files() {
    let device = Device::new();
    // 이름이 오래된 파일 둘입니다. 보관 일수가 0이라 확인되면 바로 정리 대상입니다.
    let old = device.spool("20200101.jsonl");
    let newer = device.spool("20200102.jsonl");
    write_spool(&old, &[envelope(1, "s1", "SessionStart")]);
    write_spool(&newer, &[envelope(2, "s1", "Stop")]);

    // 허브는 이 기기를 모릅니다(403). 아무것도 확인되지 않았습니다.
    let hub = Hub::start(vec![host_entry("mac-c")]).await;
    let agent = spawn_agent(device.options(hub.url()));
    settle().await;
    settle().await;
    assert!(
        old.exists() && newer.exists(),
        "unacknowledged files survive pruning"
    );
    assert!(!device.cursor_path().exists());

    agent.stop().await;
    let hub = hub.restart(vec![host_entry(HOST)]).await;
    let agent = spawn_agent(device.options(hub.url()));
    wait_for("both events", || hub.stored_seqs() == [1, 2]).await;
    // 커서가 두 번째 파일로 넘어가면 첫 번째 파일은 "커서보다 전부 앞선" 파일이
    // 되어 지워집니다. 커서의 파일은 남습니다.
    wait_for("the old acknowledged file to be pruned", || !old.exists()).await;
    assert!(newer.exists(), "the cursor's file is never deleted");

    agent.stop().await;
    hub.handle.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agent_refuses_to_start_without_a_private_token_file() {
    let device = Device::new();
    let hub = Hub::start(vec![host_entry(HOST)]).await;
    // `options`가 토큰 파일을 0600으로 만들므로, 그 뒤에 느슨한 권한으로 바꿉니다.
    // 에이전트는 실행 파일을 **시작할 때** 읽습니다.
    let options = device.options(hub.url());
    let token = device.home.join("token");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o644))
            .expect("chmod 644");
    }

    // 종료 신호를 보내지 않습니다. 시작 검사가 실패하면 바로 돌아와야 합니다.
    let (_stop, stopped) = oneshot::channel::<()>();
    let result = tokio::time::timeout(
        PATIENCE,
        ccwatch_agent::run(options, async move {
            let _ = stopped.await;
        }),
    )
    .await
    .expect("a refused start returns at once");
    assert!(
        matches!(result, Err(AgentError::TokenMode { .. })),
        "{result:?}"
    );
    assert!(hub.stored_seqs().is_empty());
    hub.handle.stop().await.expect("a graceful stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agent_refuses_to_start_without_hub_url() {
    let device = Device::new();
    let hub = Hub::start(vec![host_entry(HOST)]).await;
    let mut options = device.options(hub.url());
    options.config.agent.hub_url = None;
    let (_stop, stopped) = oneshot::channel::<()>();
    let result = tokio::time::timeout(
        PATIENCE,
        ccwatch_agent::run(options, async move {
            let _ = stopped.await;
        }),
    )
    .await
    .expect("a refused start returns at once");
    assert!(
        matches!(result, Err(AgentError::MissingHubUrl)),
        "{result:?}"
    );
    hub.handle.stop().await.expect("a graceful stop");
}
