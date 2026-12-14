//! M9 2단계 저장소 시험: 하위 실행의 부모 연결, 세션 JSON의 `kind`·`children`, 임시
//! 실행의 알림 가림 (docs/tasks/m9.md §2).
//!
//! 모두 임시 데이터베이스를 씁니다. 알림을 네트워크로 실제로 보내는 시험은
//! `tests/notify.rs`에 있습니다. 여기는 알림 행이 큐에 **들어가는지**까지만 봅니다.

use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::PROVIDER;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::Heartbeat;
use ccwatch_core::wire::IngestBody;
use ccwatch_core::wire::Process;
use serde_json::Value;
use serde_json::json;
use time::Duration;
use tokio::sync::broadcast;
use tokio::sync::mpsc;

use super::SPAWNED_LINEAGE;
use super::SessionKind;
use super::Store;
use super::alerts::AlertOptions;
use super::detail::AckOutcome;
use crate::config::HostEntry;
use crate::notify::Wake;
use crate::sse::EVENT_SESSION;
use crate::sse::SseMessage;

const MAC_B: &str = "mac-b";
const MAC_C: &str = "mac-c";
/// 기준 시각(유닉스 초): 이벤트는 `T0 + seq`초에 일어납니다.
const T0: i64 = 1_733_082_283;
const PROJECT_A: &str = "/Users/alice/working/apps/project-a";

/// 프로세스 하나입니다: (pid, 시작 시각의 유닉스 초).
type Proc = (u32, i64);

/// 부모 세션의 프로세스입니다. 자식보다 한 시간 먼저 시작했습니다.
const PARENT: Proc = (22_380, T0 - 3_600);
/// 하위 실행의 프로세스입니다.
const CHILD: Proc = (22_401, T0 - 60);
/// 임시 실행의 진입점입니다(`claude -p`).
const SDK_CLI: &str = "sdk-cli";

fn host(name: &str) -> HostEntry {
    HostEntry::new(name, "x".repeat(64))
}

fn at(secs: i64) -> Timestamp {
    Timestamp::from_unix_secs(secs).expect("valid")
}

/// 허브가 묶음을 받은 시각입니다. 이벤트보다 10초 뒤입니다.
fn now() -> Timestamp {
    at(T0 + 10)
}

struct TestHub {
    _dir: tempfile::TempDir,
    store: Store,
}

fn hub() -> TestHub {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("hub.db");
    let store = Store::open(&path, Duration::minutes(30)).expect("open");
    TestHub { _dir: dir, store }
}

/// 알림이 켜진 저장소와 깨움 신호를 받는 채널입니다. 승인 대기는 1초부터 알립니다.
/// `headless`가 `hub.toml`의 `[notify] headless`입니다.
fn alerting_hub(headless: bool) -> (TestHub, mpsc::Receiver<Wake>) {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("hub.db");
    let (wake, receiver) = mpsc::channel(16);
    let store = Store::open_with_alerts(
        &path,
        Duration::minutes(30),
        Some(AlertOptions {
            recovery: false,
            ui_base_url: None,
            approval_after: Duration::seconds(1),
            headless,
            wake,
        }),
    )
    .expect("open");
    (TestHub { _dir: dir, store }, receiver)
}

/// 봉투 하나입니다. 이벤트 시각은 `T0 + seq`초이고 프로세스는 `process`입니다.
/// `parent`는 봉투가 가리키는 부모 프로세스입니다(없으면 둘 다 `null`).
fn envelope(
    seq: u64,
    session: &str,
    event: &str,
    data: Value,
    process: Proc,
    parent: Option<Proc>,
) -> Envelope {
    Envelope {
        v: 1,
        provider: PROVIDER.to_owned(),
        host: MAC_B.to_owned(),
        seq,
        ts: at(T0 + i64::try_from(seq).expect("small")),
        claude_pid: Some(process.0),
        proc_start: Some(at(process.1)),
        parent_claude_pid: parent.map(|(pid, _)| pid),
        parent_proc_start: parent.map(|(_, start)| at(start)),
        entrypoint: None,
        event: event.to_owned(),
        session_id: session.to_owned(),
        cwd: PROJECT_A.to_owned(),
        data: data.as_object().cloned().unwrap_or_default(),
    }
}

fn start(seq: u64, session: &str, process: Proc, parent: Option<Proc>) -> Envelope {
    envelope(
        seq,
        session,
        "SessionStart",
        json!({"source": "startup"}),
        process,
        parent,
    )
}

/// 기기 `mac-b`가 봉투를 보냅니다.
fn ingest(store: &Store, envelopes: &[Envelope]) {
    ingest_from(store, MAC_B, envelopes);
}

/// 기기 `host_name`이 봉투를 보냅니다. 봉투의 `host`도 그 기기로 맞춥니다.
fn ingest_from(store: &Store, host_name: &str, envelopes: &[Envelope]) {
    let events = envelopes
        .iter()
        .cloned()
        .map(|mut envelope| {
            envelope.host = host_name.to_owned();
            envelope
        })
        .collect();
    store
        .ingest(
            &host(host_name),
            &IngestBody {
                host: host_name.to_owned(),
                events,
            },
            now(),
        )
        .expect("ingest");
}

/// 살아 있는 세션 하나를 `working`으로 만듭니다(봉투 두 개, `seq`부터).
fn live_session(store: &Store, seq: u64, session: &str, process: Proc) {
    ingest(
        store,
        &[
            start(seq, session, process, None),
            envelope(
                seq + 1,
                session,
                "UserPromptSubmit",
                json!({"prompt_excerpt": "빌드해 줘"}),
                process,
                None,
            ),
        ],
    );
}

/// 세션 레지스트리가 세션을 알려 준 프로세스입니다. `entrypoint`가 진입점입니다.
fn reported(process: Proc, session: &str, entrypoint: Option<&str>) -> Process {
    Process {
        pid: process.0,
        proc_start: Some(at(process.1)),
        exe: "claude".to_owned(),
        session_id: Some(session.to_owned()),
        name: None,
        registry_status: Some("busy".to_owned()),
        cwd: Some(PROJECT_A.to_owned()),
        entrypoint: entrypoint.map(str::to_owned),
    }
}

/// 기기 `mac-b`의 하트비트입니다.
fn beat(store: &Store, processes: Vec<Process>) {
    store
        .heartbeat(
            &host(MAC_B),
            &Heartbeat {
                v: 1,
                host: MAC_B.to_owned(),
                ts: now(),
                agent_version: "0.1.0".to_owned(),
                os: Some("macos".to_owned()),
                arch: Some("aarch64".to_owned()),
                capabilities: Default::default(),
                processes,
            },
            now(),
        )
        .expect("heartbeat");
}

/// 끝난 세션까지 모든 목록 행입니다.
fn rows(store: &Store) -> Vec<Value> {
    store.sessions_json(now(), true).expect("sessions")
}

/// 목록에서 `session`의 행입니다.
fn row(store: &Store, session: &str) -> Value {
    rows(store)
        .into_iter()
        .find(|row| row["session_id"] == session)
        .unwrap_or_else(|| panic!("{session} is not listed"))
}

/// 채널에 쌓인 메시지를 (이벤트 이름, data)로 돌려줍니다.
fn drained(receiver: &mut broadcast::Receiver<SseMessage>) -> Vec<(&'static str, String)> {
    let mut messages = Vec::new();
    while let Ok(message) = receiver.try_recv() {
        messages.push((message.event, message.data));
    }
    messages
}

/// 채널에 쌓인 `session` 메시지의 JSON입니다. 온 차례대로입니다. 그 밖의 메시지는
/// 버립니다.
fn session_messages(receiver: &mut broadcast::Receiver<SseMessage>) -> Vec<Value> {
    drained(receiver)
        .into_iter()
        .filter(|(event, _)| *event == EVENT_SESSION)
        .map(|(_, data)| serde_json::from_str(&data).expect("json"))
        .collect()
}

/// 세션 메시지들의 세션 id입니다(온 차례대로).
fn ids(messages: &[Value]) -> Vec<&str> {
    messages
        .iter()
        .map(|message| message["session_id"].as_str().expect("id"))
        .collect()
}

/// `notifications`표의 (종류, 세션 id)입니다. 만들어진 차례에 의존하지 않도록 정렬합니다.
fn notifications(store: &Store) -> Vec<(String, String)> {
    let conn = store.lock();
    let mut stmt = conn
        .prepare("SELECT kind, COALESCE(session_id, '-') FROM notifications")
        .expect("prepare");
    let mut rows: Vec<(String, String)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))
        .expect("query")
        .map(|row| row.expect("row"))
        .collect();
    rows.sort();
    rows
}

/// 알림 기록의 한 행입니다: (종류, 세션 id).
fn alert(kind: &str, session: &str) -> (String, String) {
    (kind.to_owned(), session.to_owned())
}

// ---- 부모 연결 ----

#[test]
fn a_spawned_run_is_linked_to_the_session_of_its_parent_process() {
    let hub = hub();
    live_session(&hub.store, 1, "parent", PARENT);
    assert_eq!(row(&hub.store, "parent")["parent_session_id"], Value::Null);

    let mut rx = hub.store.subscribe();
    ingest(&hub.store, &[start(3, "child", CHILD, Some(PARENT))]);

    let child = row(&hub.store, "child");
    assert_eq!(child["parent_session_id"], "parent");
    assert_eq!(child["lineage_kind"], "spawned");
    let parent = row(&hub.store, "parent");
    assert_eq!(
        parent["parent_session_id"],
        Value::Null,
        "the parent stays a root"
    );
    assert_eq!(parent["lineage_kind"], Value::Null);
    // 자식 수는 부모 행에만 있습니다.
    assert_eq!(parent["children"], json!({"total": 1, "live": 1}));
    assert!(child.get("children").is_none(), "{child}");

    // 자식 행과 함께 부모 행도 다시 나갑니다(`children`이 생겼습니다). 이 묶음에서
    // 건드리지 않은 부모의 메시지는 목록의 행과 같습니다. 자식은 `lineage_kind = "spawned"`로
    // 이어졌으므로 봉투에 진입점이 없어도 첫 이벤트부터 `headless`입니다.
    let messages = session_messages(&mut rx);
    assert_eq!(ids(&messages), ["child", "parent"]);
    assert_eq!(messages[1], parent);
    assert_eq!(messages[0]["kind"], "headless");
    assert_eq!(child["kind"], "headless");
    assert_eq!(parent["kind"], "interactive");

    // 하트비트가 `sdk-cli`를 알려 주면 진입점도 채워지고 `kind`는 `headless`를 유지합니다.
    beat(&hub.store, vec![reported(CHILD, "child", Some(SDK_CLI))]);
    assert_eq!(row(&hub.store, "child")["entrypoint"], SDK_CLI);
    assert_eq!(row(&hub.store, "child")["kind"], "headless");
    assert_eq!(row(&hub.store, "parent")["kind"], "interactive");
}

#[test]
fn a_parent_first_seen_in_the_same_batch_is_found() {
    let hub = hub();
    // 부모의 첫 이벤트와 자식의 첫 이벤트가 한 묶음입니다. 부모는 아직 데이터베이스에
    // 없지만 세션 행을 모두 저장한 뒤 잇습니다.
    ingest(
        &hub.store,
        &[
            envelope(
                1,
                "parent",
                "PreToolUse",
                json!({"tool_name": "Bash"}),
                PARENT,
                None,
            ),
            start(2, "child", CHILD, Some(PARENT)),
        ],
    );
    assert_eq!(row(&hub.store, "child")["parent_session_id"], "parent");
    assert_eq!(
        row(&hub.store, "parent")["children"],
        json!({"total": 1, "live": 1})
    );
}

#[test]
fn an_unknown_parent_is_retried_on_the_next_envelope() {
    let hub = hub();
    // 허브가 부모 세션을 아직 모릅니다. 비워 둡니다.
    ingest(&hub.store, &[start(3, "child", CHILD, Some(PARENT))]);
    let child = row(&hub.store, "child");
    assert_eq!(child["parent_session_id"], Value::Null);
    assert_eq!(child["lineage_kind"], Value::Null);

    // 부모가 나중에 알려져도 자식 봉투가 없으면 잇지 않습니다.
    live_session(&hub.store, 1, "parent", PARENT);
    assert_eq!(row(&hub.store, "child")["parent_session_id"], Value::Null);

    // 자식의 다음 봉투에서 다시 봅니다.
    ingest(
        &hub.store,
        &[envelope(
            4,
            "child",
            "PostToolUse",
            json!({}),
            CHILD,
            Some(PARENT),
        )],
    );
    let child = row(&hub.store, "child");
    assert_eq!(child["parent_session_id"], "parent");
    assert_eq!(child["lineage_kind"], "spawned");

    // 부모 프로세스가 사라진 뒤의 봉투(부모가 `null`)는 이은 연결을 건드리지 않습니다.
    ingest(
        &hub.store,
        &[envelope(5, "child", "PostToolUse", json!({}), CHILD, None)],
    );
    assert_eq!(row(&hub.store, "child")["parent_session_id"], "parent");
}

#[test]
fn a_parent_is_never_overwritten() {
    let hub = hub();
    let other_parent: Proc = (23_500, T0 - 7_200);
    live_session(&hub.store, 1, "parent-a", PARENT);
    live_session(&hub.store, 3, "parent-b", other_parent);
    ingest(&hub.store, &[start(5, "child", CHILD, Some(PARENT))]);
    assert_eq!(row(&hub.store, "child")["parent_session_id"], "parent-a");

    // 다른 프로세스를 가리키는 봉투가 와도 그대로입니다(이어 가기로 실제 부모가
    // 바뀐 것처럼 보여도 처음 값이 남습니다).
    ingest(
        &hub.store,
        &[envelope(
            6,
            "child",
            "PostToolUse",
            json!({}),
            CHILD,
            Some(other_parent),
        )],
    );
    let child = row(&hub.store, "child");
    assert_eq!(child["parent_session_id"], "parent-a");
    assert_eq!(child["lineage_kind"], "spawned");

    // `/clear` 계보(§5.3)로 먼저 이어진 세션도 봉투의 부모 프로세스로 바뀌지 않습니다.
    // 같은 프로세스의 앞 세션을 부모로 둡니다.
    ingest(
        &hub.store,
        &[envelope(
            7,
            "continued",
            "SessionStart",
            json!({"source": "clear"}),
            PARENT,
            Some(other_parent),
        )],
    );
    let continued = row(&hub.store, "continued");
    assert_eq!(continued["parent_session_id"], "parent-a");
    assert_eq!(continued["lineage_kind"], "clear");
    // `parent-a`의 자식은 하위 실행과 `/clear`로 이어진 세션 둘입니다(둘 다 살아 있습니다).
    assert_eq!(
        row(&hub.store, "parent-a")["children"],
        json!({"total": 2, "live": 2})
    );
}

#[test]
fn the_session_itself_and_its_own_process_are_not_parents() {
    let hub = hub();
    // 같은 프로세스에서 세션 id가 바뀌었습니다. 두 세션의 프로세스가 같습니다.
    live_session(&hub.store, 1, "before", CHILD);
    ingest(&hub.store, &[start(3, "after", CHILD, Some(CHILD))]);
    // 봉투가 자기 프로세스를 부모로 가리켜도 잇지 않습니다. 부모 프로세스는 자기
    // 프로세스의 위에 있는 **다른** 프로세스입니다.
    let after = row(&hub.store, "after");
    assert_eq!(after["parent_session_id"], Value::Null);
    assert_eq!(after["lineage_kind"], Value::Null);
    assert!(row(&hub.store, "before").get("children").is_none());

    // pid만 같고 시작 시각이 다른 프로세스(재사용된 pid)의 세션은 없으므로 잇지 않습니다.
    ingest(
        &hub.store,
        &[start(4, "third", CHILD, Some((CHILD.0, CHILD.1 + 5)))],
    );
    assert_eq!(row(&hub.store, "third")["parent_session_id"], Value::Null);
}

#[test]
fn a_cycle_is_refused() {
    let hub = hub();
    let process_a: Proc = (30_001, T0 - 500);
    let process_b: Proc = (30_002, T0 - 400);
    // B는 A가 띄웠습니다.
    live_session(&hub.store, 1, "a", process_a);
    ingest(&hub.store, &[start(3, "b", process_b, Some(process_a))]);
    assert_eq!(row(&hub.store, "b")["parent_session_id"], "a");

    // A가 B의 Bash 도구에서 이어집니다(`claude --resume`). A의 새 프로세스 위에는 B의
    // 프로세스가 있습니다. A → B → A가 되므로 잇지 않습니다.
    let resumed: Proc = (30_003, T0 - 30);
    ingest(
        &hub.store,
        &[envelope(
            4,
            "a",
            "SessionStart",
            json!({"source": "resume"}),
            resumed,
            Some(process_b),
        )],
    );
    let a = row(&hub.store, "a");
    assert_eq!(a["parent_session_id"], Value::Null, "A stays a root");
    assert_eq!(a["lineage_kind"], Value::Null);
    assert_eq!(
        row(&hub.store, "a")["children"],
        json!({"total": 1, "live": 1}),
        "B is still under A"
    );
    assert_eq!(row(&hub.store, "b")["children"], Value::Null);

    // 저장된 사슬에 순환이 있어도(손으로 넣은 경우) 검사는 금방 멈추고, c가 a의
    // 자손이 아니면 잇습니다.
    {
        let conn = hub.store.lock();
        conn.execute(
            "UPDATE sessions SET parent_session_id = 'a' WHERE session_id = 'a'",
            [],
        )
        .expect("plant a self-cycle");
    }
    ingest(
        &hub.store,
        &[start(5, "c", (30_004, T0 - 20), Some(resumed))],
    );
    assert_eq!(row(&hub.store, "c")["parent_session_id"], "a");
}

#[test]
fn the_same_pid_on_another_host_is_not_the_parent() {
    let hub = hub();
    // `mac-c`에 같은 `(pid, proc_start)`의 세션이 있습니다.
    live_session_on(&hub.store, MAC_C, 1, "on-mac-c", PARENT);
    // `mac-b`의 하위 실행이 같은 pid를 가리켜도 다른 기기의 세션과는 잇지 않습니다.
    ingest(&hub.store, &[start(3, "child", CHILD, Some(PARENT))]);
    assert_eq!(row(&hub.store, "child")["parent_session_id"], Value::Null);
    assert!(row(&hub.store, "on-mac-c").get("children").is_none());

    // 같은 기기에 부모 세션이 생기면 다음 봉투에서 잇습니다.
    live_session(&hub.store, 4, "parent", PARENT);
    ingest(
        &hub.store,
        &[envelope(
            6,
            "child",
            "PostToolUse",
            json!({}),
            CHILD,
            Some(PARENT),
        )],
    );
    assert_eq!(row(&hub.store, "child")["parent_session_id"], "parent");
}

/// 기기 `host_name`에 살아 있는 세션 하나를 만듭니다.
fn live_session_on(store: &Store, host_name: &str, seq: u64, session: &str, process: Proc) {
    ingest_from(
        store,
        host_name,
        &[
            start(seq, session, process, None),
            envelope(
                seq + 1,
                session,
                "UserPromptSubmit",
                json!({"prompt_excerpt": "빌드해 줘"}),
                process,
                None,
            ),
        ],
    );
}

#[test]
fn a_parent_with_another_start_time_is_not_the_parent() {
    let hub = hub();
    live_session(&hub.store, 1, "parent", PARENT);
    // pid는 같지만 시작 시각이 다릅니다(재사용된 pid).
    ingest(
        &hub.store,
        &[start(3, "reused", CHILD, Some((PARENT.0, PARENT.1 + 5)))],
    );
    assert_eq!(row(&hub.store, "reused")["parent_session_id"], Value::Null);
    // 시작 시각을 모르면 pid만으로는 잇지 않습니다.
    let mut unknown_start = start(4, "unknown-start", CHILD, Some(PARENT));
    unknown_start.parent_proc_start = None;
    ingest(&hub.store, &[unknown_start]);
    assert_eq!(
        row(&hub.store, "unknown-start")["parent_session_id"],
        Value::Null
    );
    // 시작 시각까지 같아야 합니다.
    ingest(&hub.store, &[start(5, "child", CHILD, Some(PARENT))]);
    assert_eq!(row(&hub.store, "child")["parent_session_id"], "parent");
}

#[test]
fn the_most_recent_session_of_the_parent_process_is_the_parent() {
    let hub = hub();
    // 부모 프로세스에서 세션 id가 바뀌었습니다(`/clear`). 두 세션의 프로세스가 같습니다.
    live_session(&hub.store, 1, "p-old", PARENT);
    ingest(&hub.store, &[start(3, "p-new", PARENT, None)]);
    ingest(&hub.store, &[start(5, "child", CHILD, Some(PARENT))]);
    assert_eq!(row(&hub.store, "child")["parent_session_id"], "p-new");
    assert_eq!(
        row(&hub.store, "p-new")["children"],
        json!({"total": 1, "live": 1})
    );
    assert!(row(&hub.store, "p-old").get("children").is_none());
}

#[test]
fn a_nested_run_is_linked_under_its_own_parent() {
    let hub = hub();
    // parent ← child ← grandchild. 손자는 자식의 프로세스가 띄웠습니다. 한 묶음입니다.
    let grandchild: Proc = (22_402, T0 - 30);
    live_session(&hub.store, 1, "parent", PARENT);
    ingest(
        &hub.store,
        &[
            start(3, "child", CHILD, Some(PARENT)),
            start(4, "grandchild", grandchild, Some(CHILD)),
        ],
    );
    assert_eq!(row(&hub.store, "grandchild")["parent_session_id"], "child");
    assert_eq!(
        row(&hub.store, "child")["children"],
        json!({"total": 1, "live": 1})
    );
    // `children`은 바로 아래 자식만 셉니다. 손자는 자식 행에 있습니다.
    assert_eq!(
        row(&hub.store, "parent")["children"],
        json!({"total": 1, "live": 1})
    );
}

// ---- `kind`·`children` ----

#[test]
fn kind_comes_from_the_entrypoint_or_spawned_lineage() {
    assert_eq!(SessionKind::of(Some(SDK_CLI), None), SessionKind::Headless);
    assert_eq!(
        SessionKind::of(Some(SDK_CLI), Some(SPAWNED_LINEAGE)),
        SessionKind::Headless
    );
    assert_eq!(
        SessionKind::of(None, Some(SPAWNED_LINEAGE)),
        SessionKind::Headless,
        "spawned lineage alone classifies a session as headless"
    );
    assert_eq!(
        SessionKind::of(Some("claude-desktop"), Some(SPAWNED_LINEAGE)),
        SessionKind::Headless,
        "inherited claude-desktop entrypoint still yields headless when spawned"
    );
    assert_eq!(SessionKind::of(Some(SDK_CLI), None).as_str(), "headless");
    // 비교는 대소문자와 앞뒤 글자를 가립니다. 저장소가 진입점을 저장하기 전에 앞뒤
    // 공백은 떼므로, 그 밖의 값은 계보가 `spawned`가 아니면 모두 대화형입니다.
    for entrypoint in [
        "claude-desktop",
        "cli",
        "claude-vscode",
        "sdk",
        "",
        "SDK-CLI",
        "sdk-cli ",
    ] {
        assert_eq!(
            SessionKind::of(Some(entrypoint), None),
            SessionKind::Interactive,
            "{entrypoint:?}"
        );
    }
    for lineage in ["clear", "compact", "resume", "", "SPAWNED", "spawned "] {
        assert_eq!(
            SessionKind::of(None, Some(lineage)),
            SessionKind::Interactive,
            "lineage={lineage:?}"
        );
        assert_eq!(
            SessionKind::of(Some("claude-desktop"), Some(lineage)),
            SessionKind::Interactive,
            "desktop+lineage={lineage:?}"
        );
    }
    assert_eq!(
        SessionKind::of(None, None),
        SessionKind::Interactive,
        "unknown"
    );
    assert_eq!(SessionKind::Interactive.as_str(), "interactive");

    let hub = hub();
    live_session(&hub.store, 1, "no-heartbeat", PARENT);
    beat(
        &hub.store,
        vec![
            reported(CHILD, "headless", Some(SDK_CLI)),
            reported((24_001, T0 - 5), "desktop", Some("claude-desktop")),
        ],
    );
    assert_eq!(row(&hub.store, "headless")["kind"], "headless");
    assert_eq!(row(&hub.store, "headless")["entrypoint"], SDK_CLI);
    assert_eq!(row(&hub.store, "desktop")["kind"], "interactive");
    // 하트비트를 한 번도 받지 못한 세션은 진입점이 없습니다.
    let unknown = row(&hub.store, "no-heartbeat");
    assert_eq!(unknown["kind"], "interactive");
    assert_eq!(unknown["entrypoint"], Value::Null);
}

#[test]
fn kind_from_spawned_lineage_alone_leaves_interactive_unaffected() {
    let hub = hub();
    live_session(&hub.store, 1, "parent", PARENT);
    // 진입점도 하트비트도 없이 부모만 이어진 하위 실행은 `lineage_kind = "spawned"`만으로
    // `headless`입니다.
    ingest(&hub.store, &[start(3, "spawned-only", CHILD, Some(PARENT))]);
    let spawned = row(&hub.store, "spawned-only");
    assert_eq!(spawned["entrypoint"], Value::Null);
    assert_eq!(spawned["lineage_kind"], SPAWNED_LINEAGE);
    assert_eq!(spawned["kind"], "headless");

    // `/clear`·`/compact` 계보와 `resume` 계보는 부모나 계보가 있어도 대화형 그대로입니다.
    ingest(
        &hub.store,
        &[envelope(
            4,
            "cleared",
            "SessionStart",
            json!({"source": "clear"}),
            PARENT,
            None,
        )],
    );
    let cleared = row(&hub.store, "cleared");
    assert_eq!(cleared["parent_session_id"], "parent");
    assert_eq!(cleared["lineage_kind"], "clear");
    assert_eq!(cleared["kind"], "interactive");

    ingest(
        &hub.store,
        &[envelope(
            5,
            "compacted",
            "SessionStart",
            json!({"source": "compact"}),
            PARENT,
            None,
        )],
    );
    let compacted = row(&hub.store, "compacted");
    assert_eq!(compacted["parent_session_id"], "cleared");
    assert_eq!(compacted["lineage_kind"], "compact");
    assert_eq!(compacted["kind"], "interactive");

    let resumed_proc: Proc = (25_001, T0 - 10);
    beat(
        &hub.store,
        vec![reported(resumed_proc, "compacted", Some("claude-desktop"))],
    );
    // 이미 `compact` 계보가 있으므로 유지됩니다. 계보가 없는 세션을 다른 프로세스가
    // 이어 가면 `lineage_kind = "resume"`이 되며 여전히 대화형입니다.
    live_session(&hub.store, 6, "standalone", (25_002, T0 - 200));
    beat(
        &hub.store,
        vec![reported(
            (25_003, T0 - 5),
            "standalone",
            Some("claude-desktop"),
        )],
    );
    let resumed = row(&hub.store, "standalone");
    assert_eq!(resumed["lineage_kind"], "resume");
    assert_eq!(resumed["kind"], "interactive");
    assert_eq!(row(&hub.store, "parent")["kind"], "interactive");
}

#[test]
fn children_counts_live_and_ended_children() {
    let hub = hub();
    live_session(&hub.store, 1, "parent", PARENT);
    let second: Proc = (22_402, T0 - 50);
    ingest(
        &hub.store,
        &[
            start(3, "child-1", CHILD, Some(PARENT)),
            start(4, "child-2", second, Some(PARENT)),
        ],
    );
    assert_eq!(
        row(&hub.store, "parent")["children"],
        json!({"total": 2, "live": 2})
    );

    // 둘 중 하나가 끝납니다. 부모 행이 다시 나가고 수치가 바뀝니다.
    let mut rx = hub.store.subscribe();
    ingest(
        &hub.store,
        &[envelope(
            5,
            "child-1",
            "SessionEnd",
            json!({"reason": "exit"}),
            CHILD,
            Some(PARENT),
        )],
    );
    let messages = session_messages(&mut rx);
    assert_eq!(ids(&messages), ["child-1", "parent"]);
    let parent = row(&hub.store, "parent");
    assert_eq!(parent["children"], json!({"total": 2, "live": 1}));
    assert_eq!(messages[1], parent);

    // 자식 수와 무관한 변화에는 부모 행을 다시 보내지 않습니다.
    ingest(
        &hub.store,
        &[envelope(
            6,
            "parent",
            "PostToolUse",
            json!({"tool_name": "Read"}),
            PARENT,
            None,
        )],
    );
    let messages = session_messages(&mut rx);
    assert_eq!(ids(&messages), ["parent"], "only the parent's own row");
    ingest(
        &hub.store,
        &[envelope(
            7,
            "child-2",
            "PostToolUse",
            json!({"tool_name": "Read"}),
            second,
            Some(PARENT),
        )],
    );
    let messages = session_messages(&mut rx);
    assert_eq!(ids(&messages), ["child-2"], "a live child staying live");

    // 끝난 자식이 살아나면(이벤트) `live`가 돌아옵니다.
    ingest(
        &hub.store,
        &[envelope(
            8,
            "child-1",
            "UserPromptSubmit",
            json!({}),
            CHILD,
            Some(PARENT),
        )],
    );
    assert_eq!(
        row(&hub.store, "parent")["children"],
        json!({"total": 2, "live": 2})
    );
    assert_eq!(ids(&session_messages(&mut rx)), ["child-1", "parent"]);

    // 상세에도 같은 수치가 있습니다.
    let detail = |session: &str| {
        hub.store
            .session_detail(session, now())
            .expect("detail")
            .unwrap_or_else(|| panic!("{session} exists"))
    };
    assert_eq!(detail("parent")["children"], json!({"total": 2, "live": 2}));
    assert_eq!(detail("parent")["parent_session_id"], Value::Null);
    let child = detail("child-1");
    assert!(child.get("children").is_none(), "{child}");
    assert_eq!(child["parent_session_id"], "parent");
    assert_eq!(child["lineage_kind"], "spawned");
}

#[test]
fn a_child_killed_by_the_heartbeat_republishes_its_parent() {
    let hub = hub();
    live_session(&hub.store, 1, "parent", PARENT);
    ingest(&hub.store, &[start(3, "child", CHILD, Some(PARENT))]);

    // 하트비트에 자식 프로세스가 없습니다. 한 번으로는 죽지 않습니다.
    beat(&hub.store, vec![reported(PARENT, "parent", None)]);
    assert_eq!(
        row(&hub.store, "parent")["children"],
        json!({"total": 1, "live": 1})
    );
    let mut rx = hub.store.subscribe();
    // 두 번째이면 `dead`입니다. 자식 행과 함께 부모 행도 나갑니다.
    beat(&hub.store, vec![reported(PARENT, "parent", None)]);
    assert_eq!(row(&hub.store, "child")["display_state"], "dead");
    let messages = session_messages(&mut rx);
    assert_eq!(ids(&messages), ["child", "parent"]);
    assert_eq!(messages[1]["children"], json!({"total": 1, "live": 0}));
    assert_eq!(messages[1], row(&hub.store, "parent"));
}

#[test]
fn an_acked_parent_keeps_its_children_in_the_reply_and_the_message() {
    let hub = hub();
    live_session(&hub.store, 1, "parent", PARENT);
    ingest(&hub.store, &[start(3, "child", CHILD, Some(PARENT))]);
    // 부모만 죽습니다(하트비트에 자식 프로세스만 남습니다).
    beat(&hub.store, vec![reported(CHILD, "child", None)]);
    beat(&hub.store, vec![reported(CHILD, "child", None)]);
    assert_eq!(row(&hub.store, "parent")["display_state"], "dead");

    let mut rx = hub.store.subscribe();
    let AckOutcome::Acked(replied) = hub.store.ack("parent", now()).expect("ack") else {
        panic!("a dead session can be acknowledged");
    };
    assert_eq!(replied["acked"], true);
    assert_eq!(replied["children"], json!({"total": 1, "live": 1}));
    let messages = session_messages(&mut rx);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0], replied);
    assert_eq!(messages[0], row(&hub.store, "parent"));
}

// ---- 알림 가림 ----

/// 대화형 세션(`interactive`, 프로세스 `PARENT`)과 임시 실행(`headless`, 프로세스
/// `CHILD`)을 만들고 하트비트로 진입점을 알려 줍니다.
fn headless_and_interactive(store: &Store) {
    live_session(store, 1, "interactive", PARENT);
    live_session(store, 3, "headless", CHILD);
    beat(
        store,
        vec![
            reported(PARENT, "interactive", Some("claude-desktop")),
            reported(CHILD, "headless", Some(SDK_CLI)),
        ],
    );
}

#[test]
fn headless_alerts_are_muted_by_default() {
    let (hub, mut wake) = alerting_hub(false);
    headless_and_interactive(&hub.store);
    assert_eq!(row(&hub.store, "headless")["kind"], "headless");

    // 오류: 대화형 세션만 알립니다.
    ingest(
        &hub.store,
        &[
            envelope(
                5,
                "headless",
                "StopFailure",
                json!({"error": "api_error"}),
                CHILD,
                None,
            ),
            envelope(
                6,
                "interactive",
                "StopFailure",
                json!({"error": "api_error"}),
                PARENT,
                None,
            ),
        ],
    );
    assert_eq!(notifications(&hub.store), [alert("errored", "interactive")]);
    assert!(
        matches!(wake.try_recv(), Ok(Wake)),
        "the sender is woken once"
    );

    // 죽음: 두 프로세스가 모두 사라져도 대화형 세션만 알립니다.
    beat(&hub.store, Vec::new());
    beat(&hub.store, Vec::new());
    assert_eq!(row(&hub.store, "headless")["display_state"], "dead");
    assert_eq!(row(&hub.store, "interactive")["display_state"], "dead");
    let mut got = notifications(&hub.store);
    got.retain(|(kind, _)| kind == "dead");
    assert_eq!(got, [alert("dead", "interactive")]);
}

#[test]
fn headless_alerts_are_sent_when_configured() {
    let (hub, _wake) = alerting_hub(true);
    headless_and_interactive(&hub.store);
    ingest(
        &hub.store,
        &[envelope(
            5,
            "headless",
            "StopFailure",
            json!({"error": "api_error"}),
            CHILD,
            None,
        )],
    );
    assert_eq!(notifications(&hub.store), [alert("errored", "headless")]);
    beat(&hub.store, Vec::new());
    beat(&hub.store, Vec::new());
    let mut got = notifications(&hub.store);
    got.retain(|(kind, _)| kind == "dead");
    got.sort();
    assert_eq!(
        got,
        [alert("dead", "headless"), alert("dead", "interactive")]
    );
}

#[test]
fn an_approval_wait_on_a_headless_run_is_muted_unless_configured() {
    for headless in [false, true] {
        let (hub, _wake) = alerting_hub(headless);
        headless_and_interactive(&hub.store);
        ingest(
            &hub.store,
            &[
                envelope(
                    5,
                    "headless",
                    "PermissionRequest",
                    json!({"tool_name": "Bash"}),
                    CHILD,
                    None,
                ),
                envelope(
                    6,
                    "interactive",
                    "PermissionRequest",
                    json!({"tool_name": "Bash"}),
                    PARENT,
                    None,
                ),
            ],
        );
        // 상태가 생긴 뒤 1초(`approval_after`)가 지났습니다.
        hub.store.approval_alerts(now()).expect("approval alerts");
        let mut got = notifications(&hub.store);
        got.retain(|(kind, _)| kind == "approval");
        got.sort();
        let expected = if headless {
            vec![
                alert("approval", "headless"),
                alert("approval", "interactive"),
            ]
        } else {
            vec![alert("approval", "interactive")]
        };
        assert_eq!(got, expected, "[notify] headless = {headless}");
    }
}

#[test]
fn a_session_without_a_known_entrypoint_alerts_as_interactive() {
    // 봉투에 진입점이 비어 있는 경우(예: 옛 hook, 환경 변수 미설정)에는 하트비트 전까지
    // 대화형으로 셈되어 알림이 나갑니다.
    let (hub, _wake) = alerting_hub(false);
    ingest(
        &hub.store,
        &[envelope(
            1,
            "short",
            "StopFailure",
            json!({"error": "api_error"}),
            CHILD,
            None,
        )],
    );
    assert_eq!(row(&hub.store, "short")["kind"], "interactive");
    assert_eq!(notifications(&hub.store), [alert("errored", "short")]);
}

fn with_entrypoint(mut env: Envelope, entrypoint: &str) -> Envelope {
    env.entrypoint = Some(entrypoint.to_owned());
    env
}

#[test]
fn envelope_entrypoint_classifies_a_short_headless_run_without_a_heartbeat() {
    // 기기는 온라인이지만 하트비트에 한 번도 실리지 않은 짧은 `claude -p`라도,
    // 봉투에 `entrypoint = "sdk-cli"`가 있으면 첫 이벤트부터 `headless`로 저장되고
    // `[notify] headless = false`에서 오류·승인 대기 알림이 바로 가려집니다.
    for headless in [false, true] {
        let (hub, _wake) = alerting_hub(headless);
        // 기기만 온라인 상태로 둡니다(세션 프로세스는 보고하지 않습니다).
        beat(&hub.store, Vec::new());
        ingest(
            &hub.store,
            &[
                with_entrypoint(
                    envelope(
                        1,
                        "short-err",
                        "StopFailure",
                        json!({"error": "api_error"}),
                        CHILD,
                        None,
                    ),
                    SDK_CLI,
                ),
                with_entrypoint(
                    envelope(
                        2,
                        "short-wait",
                        "PermissionRequest",
                        json!({"tool_name": "Bash"}),
                        (22_402, T0 - 50),
                        None,
                    ),
                    SDK_CLI,
                ),
            ],
        );
        assert_eq!(row(&hub.store, "short-err")["entrypoint"], SDK_CLI);
        assert_eq!(row(&hub.store, "short-err")["kind"], "headless");
        assert_eq!(row(&hub.store, "short-wait")["entrypoint"], SDK_CLI);
        assert_eq!(row(&hub.store, "short-wait")["kind"], "headless");
        hub.store.approval_alerts(now()).expect("approval alerts");

        let mut got = notifications(&hub.store);
        got.sort();
        let expected = if headless {
            vec![
                alert("approval", "short-wait"),
                alert("errored", "short-err"),
            ]
        } else {
            Vec::new()
        };
        assert_eq!(got, expected, "[notify] headless = {headless}");
    }
}

#[test]
fn envelope_fills_null_or_empty_session_entrypoint() {
    let hub = hub();
    // 1) 진입점이 NULL인 기존 행을 뒤이은 봉투가 채웁니다.
    ingest(&hub.store, &[start(1, "was-null", CHILD, None)]);
    assert_eq!(row(&hub.store, "was-null")["entrypoint"], Value::Null);
    ingest(
        &hub.store,
        &[with_entrypoint(
            envelope(
                2,
                "was-null",
                "PostToolUse",
                json!({"tool_name": "Read"}),
                CHILD,
                None,
            ),
            SDK_CLI,
        )],
    );
    assert_eq!(row(&hub.store, "was-null")["entrypoint"], SDK_CLI);
    assert_eq!(row(&hub.store, "was-null")["kind"], "headless");

    // 2) 데이터베이스에 빈 문자열(`""`)이 들어 있던 행도 채웁니다.
    let second: Proc = (22_402, T0 - 50);
    ingest(&hub.store, &[start(3, "was-empty", second, None)]);
    {
        let conn = hub.store.lock();
        conn.execute(
            "UPDATE sessions SET entrypoint = '' WHERE session_id = 'was-empty'",
            [],
        )
        .expect("seed empty entrypoint");
    }
    ingest(
        &hub.store,
        &[with_entrypoint(
            envelope(
                4,
                "was-empty",
                "PostToolUse",
                json!({"tool_name": "Read"}),
                second,
                None,
            ),
            "cli",
        )],
    );
    assert_eq!(row(&hub.store, "was-empty")["entrypoint"], "cli");
    assert_eq!(row(&hub.store, "was-empty")["kind"], "interactive");
}

#[test]
fn envelope_never_overwrites_existing_entrypoint_and_logs_difference() {
    use std::io;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::PoisonError;

    struct BufferWriter(Arc<Mutex<Vec<u8>>>);
    impl io::Write for BufferWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let captured = Arc::new(Mutex::new(Vec::<u8>::new()));
    let writer_buf = Arc::clone(&captured);
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .with_target(false)
        .with_writer(move || BufferWriter(Arc::clone(&writer_buf)))
        .finish();
    let take_logs = || {
        let mut buf = captured.lock().unwrap_or_else(PoisonError::into_inner);
        let text = String::from_utf8_lossy(&buf).into_owned();
        buf.clear();
        text
    };

    let hub = hub();
    // 하트비트가 먼저 `claude-desktop`을 적습니다.
    beat(
        &hub.store,
        vec![reported(PARENT, "desktop", Some("claude-desktop"))],
    );
    assert_eq!(row(&hub.store, "desktop")["entrypoint"], "claude-desktop");

    tracing::subscriber::with_default(subscriber, || {
        // 같은 값의 봉투는 덮어쓰지도 않고 debug 로그도 남기지 않습니다.
        ingest(
            &hub.store,
            &[with_entrypoint(
                start(1, "desktop", PARENT, None),
                "claude-desktop",
            )],
        );
        assert_eq!(row(&hub.store, "desktop")["entrypoint"], "claude-desktop");
        let same_logs = take_logs();
        assert!(
            !same_logs.contains("keeping existing session entrypoint"),
            "matching entrypoint should not log: {same_logs}"
        );

        // 다른 값(`sdk-cli`)의 봉투가 와도 하트비트 값을 유지하고 debug 로그를 남깁니다.
        ingest(
            &hub.store,
            &[with_entrypoint(
                envelope(
                    2,
                    "desktop",
                    "PostToolUse",
                    json!({"tool_name": "Read"}),
                    PARENT,
                    None,
                ),
                SDK_CLI,
            )],
        );
        assert_eq!(row(&hub.store, "desktop")["entrypoint"], "claude-desktop");
        assert_eq!(row(&hub.store, "desktop")["kind"], "interactive");
        let diff_logs = take_logs();
        assert!(
            diff_logs.contains("DEBUG")
                && diff_logs.contains("keeping existing session entrypoint")
                && diff_logs.contains("claude-desktop")
                && diff_logs.contains(SDK_CLI),
            "expected debug log on entrypoint mismatch, got: {diff_logs}"
        );
    });

    // 봉투가 먼저 채운 진입점은, `entrypoint: null`인 하트비트가 와도 유지됩니다.
    ingest(
        &hub.store,
        &[with_entrypoint(start(3, "from-hook", CHILD, None), SDK_CLI)],
    );
    beat(&hub.store, vec![reported(CHILD, "from-hook", None)]);
    assert_eq!(row(&hub.store, "from-hook")["entrypoint"], SDK_CLI);
    assert_eq!(row(&hub.store, "from-hook")["kind"], "headless");
}

#[test]
fn envelope_entrypoint_is_sanitized_at_ingest() {
    let hub = hub();
    let long = "x".repeat(40);
    ingest(
        &hub.store,
        &[
            with_entrypoint(start(1, "bad-chars", CHILD, None), "bad/entry!"),
            with_entrypoint(start(2, "blank", (22_402, T0 - 50), None), "   "),
            with_entrypoint(start(3, "trimmed", (22_403, T0 - 40), None), "  sdk-cli \n"),
            with_entrypoint(start(4, "capped", (22_404, T0 - 30), None), &long),
        ],
    );
    assert_eq!(row(&hub.store, "bad-chars")["entrypoint"], Value::Null);
    assert_eq!(row(&hub.store, "blank")["entrypoint"], Value::Null);
    assert_eq!(row(&hub.store, "trimmed")["entrypoint"], SDK_CLI);
    assert_eq!(row(&hub.store, "trimmed")["kind"], "headless");
    assert_eq!(row(&hub.store, "capped")["entrypoint"], "x".repeat(32));
}

#[test]
fn spawned_run_with_inherited_desktop_entrypoint_is_headless_and_muted_without_heartbeat() {
    // 실측 사례: Claude Desktop 세션의 Bash 도구에서 `env -i` 없이 띄운 `claude -p`는
    // 부모의 `CLAUDE_CODE_ENTRYPOINT=claude-desktop`을 물려받아 봉투에 `claude-desktop`이
    // 실립니다. 하트비트가 오기 전에 끝나거나 오류·승인 대기·죽음을 겪어도, 부모가
    // 이어졌으면(`lineage_kind = "spawned"`) `headless`로 판정되어 기본으로 알림이
    // 가려집니다. 대화형 부모 세션의 알림은 그대로 나갑니다.
    for headless in [false, true] {
        let (hub, _wake) = alerting_hub(headless);
        // 부모(Claude Desktop 대화형 세션)를 올리고 기기를 온라인으로 둡니다.
        ingest(
            &hub.store,
            &[with_entrypoint(
                start(1, "parent", PARENT, None),
                "claude-desktop",
            )],
        );
        beat(
            &hub.store,
            vec![reported(PARENT, "parent", Some("claude-desktop"))],
        );
        assert_eq!(row(&hub.store, "parent")["kind"], "interactive");

        let err_proc: Proc = (22_401, T0 - 60);
        let end_proc: Proc = (22_402, T0 - 50);
        let wait_proc: Proc = (22_403, T0 - 40);
        let dead_proc: Proc = (22_404, T0 - 30);

        let mut rx = hub.store.subscribe();
        // 한 묶음으로 들어오는 짧은 하위 실행들입니다(하트비트에 한 번도 실리지 않음).
        // 모두 부모의 `claude-desktop` 진입점을 물려받았습니다.
        ingest(
            &hub.store,
            &[
                with_entrypoint(
                    start(2, "short-err", err_proc, Some(PARENT)),
                    "claude-desktop",
                ),
                with_entrypoint(
                    envelope(
                        3,
                        "short-err",
                        "StopFailure",
                        json!({"error": "api_error"}),
                        err_proc,
                        Some(PARENT),
                    ),
                    "claude-desktop",
                ),
                with_entrypoint(
                    envelope(
                        4,
                        "short-err",
                        "SessionEnd",
                        json!({"reason": "exit"}),
                        err_proc,
                        Some(PARENT),
                    ),
                    "claude-desktop",
                ),
                with_entrypoint(
                    start(5, "short-end", end_proc, Some(PARENT)),
                    "claude-desktop",
                ),
                with_entrypoint(
                    envelope(
                        6,
                        "short-end",
                        "SessionEnd",
                        json!({"reason": "exit"}),
                        end_proc,
                        Some(PARENT),
                    ),
                    "claude-desktop",
                ),
                with_entrypoint(
                    start(7, "short-wait", wait_proc, Some(PARENT)),
                    "claude-desktop",
                ),
                with_entrypoint(
                    envelope(
                        8,
                        "short-wait",
                        "PermissionRequest",
                        json!({"tool_name": "Bash"}),
                        wait_proc,
                        Some(PARENT),
                    ),
                    "claude-desktop",
                ),
                with_entrypoint(
                    start(9, "short-dead", dead_proc, Some(PARENT)),
                    "claude-desktop",
                ),
            ],
        );

        let messages = session_messages(&mut rx);
        for id in ["short-err", "short-end", "short-wait", "short-dead"] {
            let session = row(&hub.store, id);
            assert_eq!(session["entrypoint"], "claude-desktop", "{id}");
            assert_eq!(session["parent_session_id"], "parent", "{id}");
            assert_eq!(session["lineage_kind"], SPAWNED_LINEAGE, "{id}");
            assert_eq!(session["kind"], "headless", "{id}");
            let msg = messages
                .iter()
                .find(|m| m["session_id"] == id)
                .unwrap_or_else(|| panic!("SSE message for {id}"));
            assert_eq!(msg["kind"], "headless", "SSE for {id}");
        }
        assert_eq!(row(&hub.store, "short-err")["display_state"], "ended");
        assert_eq!(row(&hub.store, "short-end")["display_state"], "ended");
        assert_eq!(
            row(&hub.store, "parent")["children"],
            json!({"total": 4, "live": 2})
        );

        // 승인 대기 검사: `short-wait`는 `lineage_kind = "spawned"`라 기본으로 가려집니다.
        hub.store.approval_alerts(now()).expect("approval alerts");

        // `short-dead`가 하트비트에 보고되지 못한 채 사라져 `dead`가 됩니다(진입점은 끝까지
        // `claude-desktop`).
        let parent_only = || vec![reported(PARENT, "parent", Some("claude-desktop"))];
        beat(&hub.store, parent_only());
        beat(&hub.store, parent_only());
        assert_eq!(row(&hub.store, "short-dead")["display_state"], "dead");
        assert_eq!(
            row(&hub.store, "short-dead")["entrypoint"],
            "claude-desktop"
        );
        assert_eq!(row(&hub.store, "short-dead")["kind"], "headless");

        // 대화형 부모 세션은 오류·승인 대기·죽음 모두 그대로 알립니다.
        ingest(
            &hub.store,
            &[
                with_entrypoint(
                    envelope(
                        10,
                        "parent",
                        "StopFailure",
                        json!({"error": "api_error"}),
                        PARENT,
                        None,
                    ),
                    "claude-desktop",
                ),
                with_entrypoint(
                    envelope(
                        11,
                        "parent",
                        "PermissionRequest",
                        json!({"tool_name": "Bash"}),
                        PARENT,
                        None,
                    ),
                    "claude-desktop",
                ),
            ],
        );
        hub.store
            .approval_alerts(at(T0 + 20))
            .expect("approval alerts");
        beat(&hub.store, Vec::new());
        beat(&hub.store, Vec::new());
        assert_eq!(row(&hub.store, "parent")["kind"], "interactive");
        assert_eq!(row(&hub.store, "parent")["display_state"], "dead");

        let got = notifications(&hub.store);
        let mut expected = vec![
            alert("approval", "parent"),
            alert("dead", "parent"),
            alert("errored", "parent"),
        ];
        if headless {
            expected.extend([
                alert("approval", "short-wait"),
                alert("dead", "short-dead"),
                alert("dead", "short-wait"),
                alert("errored", "short-err"),
            ]);
        }
        expected.sort();
        assert_eq!(got, expected, "[notify] headless = {headless}");
    }
}
