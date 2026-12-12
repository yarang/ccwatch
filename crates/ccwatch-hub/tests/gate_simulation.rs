//! M2 관문 시뮬레이션 (docs/design.md §10의 M2 행, docs/tasks/m2.md "Gate simulation").
//!
//! 하트비트 주기를 1초로 줄인 **가짜 에이전트**가 `127.0.0.1:0`의 실제 허브에
//! 하트비트를 보냅니다. 운영 값(하트비트 30초·오프라인 90초)의 비율을 그대로
//! 유지합니다. 기기는 하트비트 3개 분(여기서는 3초)이 없어야 `offline`입니다.
//!
//! - 프로세스가 하트비트에서 사라진 세션은 3주기 안에 `dead`가 됩니다.
//! - 하트비트가 멈춘면 기기(잠든 노트북)는 `offline`이 되고, 그 세션은 `dead`가 아니라
//!   `unknown`으로 보입니다.
//! - 하트비트가 돌아올 때 프로세스가 없으면 `dead`, 있으면 저장된 상태로 돌아옵니다.
//!
//! 설계 §10의 관문("`kill -9`한 세션이 70초 안에 `dead`")은 이 비율 그대로입니다.
//! 하트비트가 30초이면 없어진 뒤 두 번째 하트비트에 죽으므로 최악도 60초 안입니다.
//!
//! 실제 프로세스를 죽이는 시험은 아닙니다. 프로세스를 나열하고 레지스트리를 읽는 일은 M1 시험이 이미
//! 덮었고, 여기서는 허브의 대조·죽음 판정·깨어움이
//! 주기 1초인 하트비트에서 올바르게 판정하는지만을 봅니다.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use ccwatch_core::envelope::ENVELOPE_VERSION;
use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::PROVIDER;
use ccwatch_core::envelope::Timestamp;
use ccwatch_hub::HostEntry;
use ccwatch_hub::HubConfig;
use ccwatch_hub::HubHandle;
use ccwatch_hub::HubOptions;
use ccwatch_hub::serve;
use ccwatch_hub::sha256_hex;
use serde_json::Value;
use serde_json::json;
use tokio::sync::watch;
use tokio::task::JoinHandle;

const TOKEN: &str = "gate-simulation-token";
const HOST: &str = "mac-a";
/// 하트비트 주기입니다(명세: 시험에서는 1초).
const INTERVAL: Duration = Duration::from_secs(1);
/// 기기가 `offline`이 되는 시간입니다. 운영 값(90초)처럼 하트비트 3개 분입니다.
const OFFLINE_AFTER: Duration = Duration::from_secs(3);
/// 여유 시간입니다. 하트비트 하나가 언제 떨어질지 모르니 한 주기를 더해 크게 잡습니다.
const SLACK: Duration = Duration::from_millis(1_500);
/// 언제를 기다리는 상한입니다. 여기서 기다림에 실패하면 판정하는 로직이가 틀린 것이지 봅니다.
const PATIENCE: Duration = Duration::from_secs(10);

/// 하트비트의 프로세스 하나입니다.
fn process(pid: u32, session: Option<&str>, status: Option<&str>) -> Value {
    json!({
        "pid": pid,
        "proc_start": "2026-12-01T16:24:02Z",
        "exe": "claude",
        "session_id": session,
        "name": session.map(|_| "발견된 세션"),
        "registry_status": status,
        "cwd": "/Users/alice/working/apps/project-a",
        "entrypoint": "cli",
    })
}

fn envelope(seq: u64, pid: u32, session: &str, event: &str, data: Value) -> Envelope {
    let now = Timestamp::now().unix_timestamp();
    Envelope {
        v: ENVELOPE_VERSION,
        provider: PROVIDER.to_owned(),
        host: HOST.to_owned(),
        seq,
        ts: Timestamp::from_unix_secs(now - 60 + i64::try_from(seq).expect("small"))
            .expect("valid"),
        claude_pid: Some(pid),
        proc_start: Timestamp::from_unix_secs(1_733_070_242),
        parent_claude_pid: None,
        parent_proc_start: None,
        entrypoint: None,
        event: event.to_owned(),
        session_id: session.to_owned(),
        cwd: "/Users/alice/working/apps/project-a".to_owned(),
        data: data.as_object().cloned().unwrap_or_default(),
    }
}

struct Hub {
    base: String,
    client: reqwest::Client,
    handle: HubHandle,
    _dir: tempfile::TempDir,
}

async fn start_hub() -> Hub {
    let dir = tempfile::tempdir().expect("temp dir");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the loopback address");
    let addr = listener.local_addr().expect("an addr");
    let config = HubConfig {
        listen: addr,
        db: dir.path().join("hub.db"),
        idle_after: time::Duration::seconds(1_800),
        hosts: vec![HostEntry {
            name: HOST.to_owned(),
            token_sha256: sha256_hex(TOKEN),
        }],
        notify: None,
        dist: None,
        mattermost: None,
        usage: ccwatch_hub::UsageConfig::default(),
    };
    let options = HubOptions {
        offline_after: OFFLINE_AFTER,
        sweep_interval: Duration::from_millis(100),
        // 보관 작업이 시험 도중에 돌지 않게 충분히 길게 둡니다.
        retention_interval: Duration::from_secs(3_600),
        ..HubOptions::default()
    };
    let handle = serve(listener, config, options)
        .await
        .expect("the hub starts");
    Hub {
        base: format!("http://{}", handle.local_addr),
        client: reqwest::Client::new(),
        handle,
        _dir: dir,
    }
}

impl Hub {
    async fn ingest(&self, events: &[Envelope]) {
        let response = self
            .client
            .post(format!("{}/api/v1/ingest", self.base))
            .bearer_auth(TOKEN)
            .json(&json!({"host": HOST, "events": events}))
            .send()
            .await
            .expect("the hub answers");
        assert_eq!(response.status(), reqwest::StatusCode::OK);
    }

    /// (화면 상태, 저장된 상태)입니다. 없는 세션이면 `None`입니다.
    async fn session(&self, session: &str) -> Option<(String, String)> {
        let list: Value = self
            .client
            .get(format!("{}/api/v1/sessions?all=1", self.base))
            .send()
            .await
            .expect("the list")
            .json()
            .await
            .expect("json");
        list["sessions"].as_array()?.iter().find_map(|row| {
            (row["session_id"] == session).then(|| {
                (
                    row["display_state"].as_str().expect("a state").to_owned(),
                    row["state"].as_str().expect("a state").to_owned(),
                )
            })
        })
    }

    async fn host_status(&self) -> String {
        let hosts: Value = self
            .client
            .get(format!("{}/api/v1/hosts", self.base))
            .send()
            .await
            .expect("the hosts")
            .json()
            .await
            .expect("json");
        hosts["hosts"][0]["status"]
            .as_str()
            .unwrap_or("unknown")
            .to_owned()
    }

    async fn shows(&self, session: &str, want: &str) -> bool {
        self.session(session)
            .await
            .is_some_and(|(display, _)| display == want)
    }
}

/// 하트비트를 보내는 가짜 에이전트입니다. `processes`가 지금 살아 있는 프로세스
/// 목록이고, 멈춰면 잠든 기기처럼 하트비트를 보내지 않습니다.
struct FakeAgent {
    processes: Arc<Mutex<Vec<Value>>>,
    paused: Arc<AtomicBool>,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl FakeAgent {
    fn spawn(base: &str) -> Self {
        let processes = Arc::new(Mutex::new(Vec::new()));
        let paused = Arc::new(AtomicBool::new(false));
        let (stop, mut stopped) = watch::channel(false);
        let url = format!("{base}/api/v1/heartbeat");
        let list = Arc::clone(&processes);
        let sleeping = Arc::clone(&paused);
        let task = tokio::spawn(async move {
            let client = reqwest::Client::new();
            let mut tick = tokio::time::interval(INTERVAL);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    biased;
                    _ = stopped.changed() => break,
                    _ = tick.tick() => {
                        if sleeping.load(Ordering::SeqCst) {
                            continue;
                        }
                        let processes = list.lock().expect("the process list").clone();
                        let body = json!({
                            "v": 1,
                            "host": HOST,
                            "ts": Timestamp::now(),
                            "agent_version": "0.1.0",
                            "os": "macos",
                            "capabilities": {"remote_actions": [], "tmux": false},
                            "processes": processes,
                        });
                        // 허브가 잠시 답하지 못해도 그냥 다음 주기를 기다립니다.
                        let _ = client.post(&url).bearer_auth(TOKEN).json(&body).send().await;
                    }
                }
            }
        });
        Self {
            processes,
            paused,
            stop,
            task,
        }
    }

    /// 살아 있는 프로세스 목록을 바꿉니다. `kill -9`는 목록에서 빼는 것입니다.
    fn set_processes(&self, processes: Vec<Value>) {
        *self.processes.lock().expect("the process list") = processes;
    }

    /// 잠듭니다. 하트비트가 멈춥니다.
    fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
    }

    /// 깨어납니다.
    fn resume(&self) {
        self.paused.store(false, Ordering::SeqCst);
    }

    async fn stop(self) {
        let _ = self.stop.send(true);
        let _ = self.task.await;
    }
}

/// `condition`이 참이 될 때까지 기다리고 걸린 시각을 돌려줍니다. 상한을 넘기면
/// 실패합니다.
async fn wait_for<F, Fut>(what: &str, limit: Duration, mut condition: F) -> Duration
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let started = Instant::now();
    let done = tokio::time::timeout(limit, async {
        while !condition().await {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(done.is_ok(), "timed out waiting for {what}");
    started.elapsed()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_m2_gate_in_simulation() {
    let hub = start_hub().await;
    let agent = FakeAgent::spawn(&hub.base);
    // 이벤트로 알게 된 세션(`s-event`, 프로세스 102)과 하트비트로 발견될 세션
    // (`s-found`, 프로세스 101)을 둡니다.
    agent.set_processes(vec![
        process(101, Some("s-found"), Some("busy")),
        process(102, None, None),
    ]);
    hub.ingest(&[
        envelope(
            1,
            102,
            "s-event",
            "SessionStart",
            json!({"source": "startup"}),
        ),
        envelope(
            2,
            102,
            "s-event",
            "UserPromptSubmit",
            json!({"prompt_excerpt": "빌드해 줘"}),
        ),
    ])
    .await;

    wait_for("the host to come online", PATIENCE, || {
        hub.host_status_is("online")
    })
    .await;
    wait_for("the event session to be working", PATIENCE, || {
        hub.shows("s-event", "working")
    })
    .await;
    wait_for("the discovered session to be working", PATIENCE, || {
        hub.shows("s-found", "working")
    })
    .await;

    // `kill -9`: 프로세스 둘이 사라집니다. 하트비트로 발견된 세션도 똑같이 죽습니다.
    let killed = Instant::now();
    agent.set_processes(Vec::new());
    wait_for("both sessions to be dead", INTERVAL * 3 + SLACK, || async {
        hub.shows("s-event", "dead").await && hub.shows("s-found", "dead").await
    })
    .await;
    assert!(
        killed.elapsed() <= INTERVAL * 3 + SLACK,
        "dead within three intervals of the kill"
    );
    assert_eq!(
        hub.session("s-found").await,
        Some(("dead".to_owned(), "dead".to_owned()))
    );
    assert_eq!(
        hub.session("s-event").await,
        Some(("dead".to_owned(), "dead".to_owned()))
    );

    // 잠든 노트북: 프로세스 201의 세션을 하나 더 둡니다.
    agent.set_processes(vec![process(201, None, None)]);
    hub.ingest(&[
        envelope(
            10,
            201,
            "s-sleep",
            "SessionStart",
            json!({"source": "startup"}),
        ),
        envelope(
            11,
            201,
            "s-sleep",
            "UserPromptSubmit",
            json!({"prompt_excerpt": "잠들기 전 프롬프트"}),
        ),
    ])
    .await;
    wait_for("the sleeper to be working", PATIENCE, || {
        hub.shows("s-sleep", "working")
    })
    .await;

    // 하트비트가 멈추면 기기는 `offline`이 되고 세션은 `unknown`입니다. `dead`가 아닙니다.
    agent.pause();
    let slept = Instant::now();
    wait_for("the host to go offline", OFFLINE_AFTER + SLACK, || async {
        hub.host_status_is("offline").await
    })
    .await;
    assert!(
        slept.elapsed() <= OFFLINE_AFTER + SLACK,
        "offline about three intervals after the last heartbeat"
    );
    let unknown = Some(("unknown".to_owned(), "working".to_owned()));
    assert_eq!(hub.session("s-sleep").await, unknown, "unknown, not dead");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        hub.session("s-sleep").await,
        unknown,
        "it stays unknown while the host is unreachable: dead is never guessed"
    );
    // 이미 죽은 세션은 끊겨도 `unknown`이 되지 않습니다.
    assert_eq!(
        hub.session("s-event").await.map(|(_, state)| state),
        Some("dead".to_owned())
    );

    // 깨어납니다: 프로세스가 그대로 있습니다. 저장된 상태로 돌아옵니다.
    agent.resume();
    wait_for("the host to come back", PATIENCE, || {
        hub.host_status_is("online")
    })
    .await;
    wait_for("the sleeper to show its stored state", PATIENCE, || {
        hub.shows("s-sleep", "working")
    })
    .await;

    // 다시 잠들었다가 깨어났는데 그동안 프로세스가 끝났습니다.
    agent.pause();
    wait_for(
        "the host to go offline again",
        OFFLINE_AFTER + SLACK,
        || async { hub.host_status_is("offline").await },
    )
    .await;
    assert_eq!(hub.session("s-sleep").await, unknown);
    agent.set_processes(Vec::new());
    agent.resume();
    // 하트비트가 돌아온 뒤 3주기 안에 죽습니다.
    wait_for("the sleeper to be dead", INTERVAL * 3 + SLACK, || async {
        hub.shows("s-sleep", "dead").await
    })
    .await;
    assert_eq!(
        hub.session("s-sleep").await.map(|(_, state)| state),
        Some("dead".to_owned())
    );

    agent.stop().await;
    hub.handle.stop().await.expect("a graceful stop");
}

impl Hub {
    async fn host_status_is(&self, want: &str) -> bool {
        self.host_status().await == want
    }
}
