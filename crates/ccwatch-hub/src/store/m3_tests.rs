//! M3 저장소 시험: 원격 조작(요청·전달·보고·만료·이력·보관 기간).
//!
//! 모두 임시 데이터베이스를 씁니다. 시각은 시험이 정합니다. 만료(60초)와 보고
//! 유예(120초)를 기다리지 않고 시계를 옮겨 시험합니다. 알림이 네트워크로 실제로
//! 나가는 시험은 `tests/notify.rs`에, HTTP 계약은 `tests/m3_http.rs`에 있습니다.

use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::PROVIDER;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::ActionKind;
use ccwatch_core::wire::ActionOutcome;
use ccwatch_core::wire::ActionRequest;
use ccwatch_core::wire::ActionResult;
use ccwatch_core::wire::Capabilities;
use ccwatch_core::wire::Heartbeat;
use ccwatch_core::wire::IngestBody;
use ccwatch_core::wire::MAX_ACTION_DETAIL_CHARS;
use ccwatch_core::wire::Process;
use ccwatch_core::wire::is_uuid_form;
use serde_json::Value;
use serde_json::json;
use time::Duration;
use tokio::sync::broadcast;
use tokio::sync::mpsc;

use super::Store;
use super::actions::ACTIONS_KEEP;
use super::actions::ActionRefusal;
use super::actions::NO_RESULT_DETAIL;
use super::actions::ReportOutcome;
use super::actions::RequestOutcome;
use super::alerts::AlertOptions;
use crate::config::HostEntry;
use crate::notify::AlertKind;
use crate::notify::Wake;
use crate::sse::SseMessage;

const MAC_B: &str = "mac-b";
const MAC_C: &str = "mac-c";
/// 살아 있는 세션들이 쓰는 기본 프로세스의 pid입니다.
const PID: u32 = 22_380;
/// 테스트의 기준 시각입니다(2024-12-01T19:44:02Z).
const T0: i64 = 1_733_082_242;
const SECOND: i64 = 1;
const MINUTE: i64 = 60;
const DAY: i64 = 86_400;
/// 이벤트가 도착한 허브 시각입니다.
const RECEIVED: i64 = T0 + 10_000;
/// 조작을 요청하는 기준 시각입니다.
const ASKED: i64 = RECEIVED + MINUTE;
/// `T0`의 `proc_start` 열 모양입니다.
const PROC_START: &str = "2024-12-01T19:44:02Z";
const CWD: &str = "/Users/alice/working/apps/project-a";
/// 살아 있는 세션의 이름입니다(`SessionStart`의 `session_title`).
const NAME: &str = "마케팅 포인트";

fn host(name: &str) -> HostEntry {
    HostEntry::new(name, "x".repeat(64))
}

fn at(secs: i64) -> Timestamp {
    Timestamp::from_unix_secs(secs).expect("valid")
}

fn caps(kinds: &[&str], tmux: bool) -> Capabilities {
    Capabilities {
        remote_actions: kinds.iter().map(|kind| (*kind).to_owned()).collect(),
        tmux,
    }
}

fn everything() -> Capabilities {
    caps(&["kill", "resume"], true)
}

struct TestHub {
    _dir: tempfile::TempDir,
    store: Store,
}

/// 알림이 꺼진 저장소입니다.
fn hub() -> TestHub {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("ccwatch").join("hub.db");
    let store = Store::open(&path, Duration::seconds(1_800)).expect("open");
    TestHub { _dir: dir, store }
}

/// 알림이 켜진 저장소와 깨움 신호를 받는 채널입니다.
fn alerting_hub() -> (TestHub, mpsc::Receiver<Wake>) {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("ccwatch").join("hub.db");
    let (wake, receiver) = mpsc::channel(16);
    let store = Store::open_with_alerts(
        &path,
        Duration::seconds(1_800),
        Some(AlertOptions {
            recovery: false,
            ui_base_url: Some("http://hub.test".to_owned()),
            approval_after: Duration::seconds(300),
            headless: false,
            wake,
        }),
    )
    .expect("open");
    (TestHub { _dir: dir, store }, receiver)
}

/// 기기 `mac-b`의 봉투입니다. 프로세스는 `(pid, T0)`이고 `seq`초 뒤에 일어났습니다.
fn envelope_of(pid: u32, seq: u64, session: &str, event: &str, data: Value) -> Envelope {
    Envelope {
        v: 1,
        provider: PROVIDER.to_owned(),
        host: MAC_B.to_owned(),
        seq,
        ts: at(T0 + i64::try_from(seq).expect("small")),
        claude_pid: Some(pid),
        proc_start: Some(at(T0)),
        parent_claude_pid: None,
        parent_proc_start: None,
        entrypoint: None,
        event: event.to_owned(),
        session_id: session.to_owned(),
        cwd: CWD.to_owned(),
        data: data.as_object().cloned().unwrap_or_default(),
    }
}

/// 기기 `mac-b`, 프로세스 `(PID, T0)`의 봉투입니다.
fn envelope(seq: u64, session: &str, event: &str, data: Value) -> Envelope {
    envelope_of(PID, seq, session, event, data)
}

fn body(envelopes: &[Envelope]) -> IngestBody {
    IngestBody {
        host: MAC_B.to_owned(),
        events: envelopes.to_vec(),
    }
}

fn ingest(store: &Store, envelopes: &[Envelope]) {
    store
        .ingest(&host(MAC_B), &body(envelopes), at(RECEIVED))
        .expect("ingest");
}

fn beat(
    store: &Store,
    host: &HostEntry,
    now: Timestamp,
    processes: Vec<Process>,
    caps: Capabilities,
) {
    store
        .heartbeat(
            host,
            &Heartbeat {
                v: 1,
                host: host.name.clone(),
                ts: now,
                agent_version: "0.1.0".to_owned(),
                os: Some("macos".to_owned()),
                arch: Some("aarch64".to_owned()),
                capabilities: caps,
                processes,
            },
            now,
        )
        .expect("heartbeat");
}

/// 기기를 `online`으로 두고 kill·resume을 허락합니다.
fn online(store: &Store) {
    beat(store, &host(MAC_B), at(T0), Vec::new(), everything());
}

fn process(pid: u32, start: Timestamp) -> Process {
    Process {
        pid,
        proc_start: Some(start),
        exe: "claude".to_owned(),
        session_id: None,
        name: None,
        registry_status: None,
        cwd: None,
        entrypoint: None,
    }
}

/// 살아 있는 기본 프로세스 하나가 달린 하트비트입니다.
fn live_beat(store: &Store, host: &HostEntry, now: Timestamp, caps: Capabilities) {
    beat(store, host, now, vec![process(PID, at(T0))], caps);
}

/// 살아 있는 세션 하나를 `working`으로 만듭니다. 기본 프로세스 `(PID, T0)`가
/// 돌리고, 이름은 [`NAME`]입니다.
fn working(store: &Store, session: &str, seq: u64) {
    ingest(
        store,
        &[
            envelope(
                seq,
                session,
                "SessionStart",
                json!({"source": "startup", "session_title": NAME}),
            ),
            envelope(seq + 1, session, "UserPromptSubmit", json!({})),
        ],
    );
}

/// 죽은 세션을 만듭니다(이름은 [`NAME`]). 그 세션만 자기 프로세스(`PID + seq`)를
/// 쓰고, 하트비트에 그 프로세스가 2회 연속 없습니다. 기본 프로세스의 세션은
/// 하트비트에 계속 보이므로 살아 있습니다.
fn dead(store: &Store, session: &str, seq: u64) {
    let pid = PID + u32::try_from(seq).expect("small");
    ingest(
        store,
        &[
            envelope_of(
                pid,
                seq,
                session,
                "SessionStart",
                json!({"source": "startup", "session_title": NAME}),
            ),
            envelope_of(pid, seq + 1, session, "UserPromptSubmit", json!({})),
        ],
    );
    live_beat(store, &host(MAC_B), at(ASKED), everything());
    live_beat(store, &host(MAC_B), at(ASKED), everything());
    assert_eq!(row(store, session)["state"], "dead", "{session}");
}

/// 이름 없는 죽은 세션입니다(이벤트 하나뿐이라 이름을 모릅니다).
fn dead_unnamed(store: &Store, session: &str, seq: u64) {
    let pid = PID + u32::try_from(seq).expect("small");
    ingest(
        store,
        &[envelope_of(
            pid,
            seq,
            session,
            "UserPromptSubmit",
            json!({}),
        )],
    );
    live_beat(store, &host(MAC_B), at(ASKED), everything());
    live_beat(store, &host(MAC_B), at(ASKED), everything());
    assert_eq!(row(store, session)["state"], "dead", "{session}");
}

/// 끝난 세션을 만듭니다(기본 프로세스).
fn ended(store: &Store, session: &str, seq: u64) {
    working(store, session, seq);
    ingest(
        store,
        &[envelope(
            seq + 2,
            session,
            "SessionEnd",
            json!({"reason": "exit"}),
        )],
    );
    assert_eq!(row(store, session)["state"], "ended");
}

/// 죽은 세션이 `at_secs` 에 다시 살아납니다. 사용자가 터미널에서 `claude --resume`
/// 을 실행했거나 원격 resume이 성공한 모양입니다. `seq` 부터 두 이벤트가 `pid`
/// 프로세스에서 오고, 그 프로세스가 살아 있다는 하트비트가 바로 뒤따릅니다.
fn revive(store: &Store, session: &str, pid: u32, seq: u64, at_secs: i64) {
    store
        .ingest(
            &host(MAC_B),
            &body(&[
                envelope_of(
                    pid,
                    seq,
                    session,
                    "SessionStart",
                    json!({"source": "resume"}),
                ),
                envelope_of(pid, seq + 1, session, "UserPromptSubmit", json!({})),
            ]),
            at(at_secs),
        )
        .expect("ingest");
    beat(
        store,
        &host(MAC_B),
        at(at_secs),
        vec![process(PID, at(T0)), process(pid, at(T0))],
        everything(),
    );
}

/// 기본 프로세스(`PID`)만 살아 있는 하트비트를 두 번 보냅니다. 그 밖의 프로세스를
/// 알던 살아 있는 세션은 `at_secs` 에 `dead` 가 됩니다.
fn end_again(store: &Store, at_secs: i64) {
    live_beat(store, &host(MAC_B), at(at_secs), everything());
    live_beat(store, &host(MAC_B), at(at_secs), everything());
}

/// 데이터베이스의 `last_ended_at` 열입니다(M4 §5). 화면에는 나가지 않습니다.
fn last_ended_at(store: &Store, session: &str) -> Option<Timestamp> {
    let conn = store.lock();
    conn.query_row(
        "SELECT last_ended_at FROM sessions WHERE session_id = ?1",
        [session],
        |row| row.get::<_, Option<String>>(0),
    )
    .expect("a stored session")
    .map(|text| Timestamp::parse(&text).expect("a stored timestamp"))
}

fn ask(kind: ActionKind) -> ActionRequest {
    ActionRequest {
        kind,
        confirm: "checked at the HTTP layer".to_owned(),
    }
}

/// `session`에 `kind`를 요청합니다. 받아들여지면 화면용 JSON, 아니면 거절 이유입니다.
fn request(
    store: &Store,
    session: &str,
    kind: ActionKind,
    now: Timestamp,
) -> Result<Value, ActionRefusal> {
    match store
        .request_action(session, &ask(kind), "ui@100.64.0.11", now)
        .expect("the request is handled")
    {
        RequestOutcome::Created(action) => Ok(serde_json::to_value(action).expect("json")),
        RequestOutcome::Refused(reason) => Err(reason),
        RequestOutcome::NotFound => panic!("{session} should exist"),
    }
}

/// 세션에 조작을 하나 만들고 화면용 JSON을 돌려줍니다.
fn created(store: &Store, session: &str, kind: ActionKind, now: Timestamp) -> Value {
    request(store, session, kind, now).unwrap_or_else(|reason| panic!("{session}: {reason:?}"))
}

fn id_of(action: &Value) -> &str {
    action["action_id"].as_str().expect("an id")
}

/// 목록에서 `session`의 행입니다.
fn row(store: &Store, session: &str) -> Value {
    store
        .sessions_json(at(ASKED), true)
        .expect("sessions")
        .into_iter()
        .find(|row| row["session_id"] == session)
        .unwrap_or_else(|| panic!("{session} is not listed"))
}

fn detail(store: &Store, session: &str) -> Value {
    store
        .session_detail(session, at(ASKED))
        .expect("the detail")
        .unwrap_or_else(|| panic!("{session} exists"))
}

/// 데이터베이스의 `actions` 행을 열 이름 → 값으로 돌려줍니다. 없으면 `None`입니다.
/// 값은 SQLite가 출력하는 글자 그대로입니다(`null`은 `None`).
fn stored(store: &Store, action_id: &str) -> Option<serde_json::Map<String, Value>> {
    const NAMES: [&str; 15] = [
        "session_id",
        "host_id",
        "kind",
        "status",
        "requested_at",
        "requested_by",
        "expires_at",
        "nonce",
        "result_detail",
        "completed_at",
        "pid",
        "proc_start",
        "cwd",
        "delivered_at",
        "tmux_session",
    ];
    let conn = store.lock();
    let mut stmt = conn
        .prepare(
            "SELECT session_id, host_id, kind, status, requested_at, requested_by, expires_at,
                    nonce, result_detail, completed_at, pid, proc_start, cwd, delivered_at,
                    tmux_session
             FROM actions WHERE action_id = ?1",
        )
        .expect("prepare");
    let mut map = serde_json::Map::new();
    let found: Result<(), rusqlite::Error> = stmt.query_row([action_id], |row| {
        for (index, name) in NAMES.iter().enumerate() {
            let text: Option<String> = match row.get_ref(index).expect("a value") {
                rusqlite::types::ValueRef::Null => None,
                rusqlite::types::ValueRef::Integer(number) => Some(number.to_string()),
                rusqlite::types::ValueRef::Real(number) => Some(number.to_string()),
                rusqlite::types::ValueRef::Text(bytes) | rusqlite::types::ValueRef::Blob(bytes) => {
                    Some(String::from_utf8_lossy(bytes).into_owned())
                }
            };
            map.insert((*name).to_owned(), json!(text));
        }
        Ok(())
    });
    found.ok().map(|()| map)
}

/// 채널에 쌓인 `action` 메시지의 JSON입니다(차례대로). 다른 메시지는 버립니다.
fn action_events(receiver: &mut broadcast::Receiver<SseMessage>) -> Vec<Value> {
    let mut events = Vec::new();
    while let Ok(message) = receiver.try_recv() {
        if message.event == "action" {
            events.push(serde_json::from_str(&message.data).expect("json"));
        }
    }
    events
}

/// 최근 알림 기록입니다(최신 것부터).
fn notifications(store: &Store) -> Vec<Value> {
    store.notifications_json(50).expect("notifications")
}

// ---- §2 운영자 요청 ----

#[test]
fn a_request_needs_an_online_host_that_can_do_the_kind() {
    let hub = hub();
    let mac_b = host(MAC_B);
    working(&hub.store, "s-live", 1);

    // 하트비트가 한 번도 없는 기기는 `offline`입니다.
    assert_eq!(
        request(&hub.store, "s-live", ActionKind::Kill, at(ASKED)),
        Err(ActionRefusal::HostOffline)
    );
    // 능력이 비어 있으면 어느 조작도 받지 않습니다. (하트비트에는 살아 있는 기본
    // 프로세스를 싣습니다. 빈 목록을 두 번 보내면 세션이 죽은 것으로 셉니다.)
    live_beat(&hub.store, &mac_b, at(T0), caps(&[], false));
    assert_eq!(
        request(&hub.store, "s-live", ActionKind::Kill, at(ASKED)),
        Err(ActionRefusal::NotAllowed)
    );
    assert_eq!(
        request(&hub.store, "s-live", ActionKind::Resume, at(ASKED)),
        Err(ActionRefusal::NotAllowed)
    );
    // kill만 허락한 기기에서는 resume을 받지 않습니다. `tmux`가 참이어도 목록에
    // 없으면 안 됩니다.
    live_beat(&hub.store, &mac_b, at(T0), caps(&["kill"], true));
    assert_eq!(
        request(&hub.store, "s-live", ActionKind::Resume, at(ASKED)),
        Err(ActionRefusal::NotAllowed)
    );
    assert!(request(&hub.store, "s-live", ActionKind::Kill, at(ASKED)).is_ok());

    // resume은 능력 목록에 있어도 `tmux`가 거짓이면 안 됩니다.
    dead(&hub.store, "s-dead", 10);
    live_beat(
        &hub.store,
        &mac_b,
        at(ASKED),
        caps(&["kill", "resume"], false),
    );
    assert_eq!(
        request(&hub.store, "s-dead", ActionKind::Resume, at(ASKED + SECOND)),
        Err(ActionRefusal::NoTmux)
    );
    live_beat(&hub.store, &mac_b, at(ASKED), everything());
    assert!(request(&hub.store, "s-dead", ActionKind::Resume, at(ASKED + SECOND)).is_ok());
    // 거절된 요청은 행을 남기지 않습니다. 받아들인 요청 두 개만 있습니다.
    let count: i64 = hub
        .store
        .lock()
        .query_row("SELECT COUNT(*) FROM actions", [], |row| row.get(0))
        .expect("count");
    assert_eq!(count, 2);
}

#[test]
fn kill_needs_a_live_session_with_a_known_process() {
    let hub = hub();
    online(&hub.store);
    // 살아 있는 다섯 상태 모두 끝낼 수 있습니다.
    for (index, (session, event, data)) in [
        ("s-starting", "SessionStart", json!({"source": "startup"})),
        ("s-working", "UserPromptSubmit", json!({})),
        (
            "s-approval",
            "PermissionRequest",
            json!({"tool_name": "Bash"}),
        ),
        ("s-waiting", "Stop", json!({})),
        (
            "s-errored",
            "StopFailure",
            json!({"error": "model_not_found"}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let seq = u64::try_from(index).expect("small") * 10 + 1;
        ingest(&hub.store, &[envelope(seq, session, event, data)]);
        assert!(
            request(&hub.store, session, ActionKind::Kill, at(ASKED)).is_ok(),
            "{session} ({event}) can be killed"
        );
    }

    // 죽었거나 끝난 세션은 kill하지 않습니다. 프로세스가 이미 없습니다.
    dead(&hub.store, "s-dead", 100);
    ended(&hub.store, "s-ended", 110);
    for (session, state) in [("s-dead", "dead"), ("s-ended", "ended")] {
        assert_eq!(row(&hub.store, session)["state"], state);
        assert_eq!(
            request(&hub.store, session, ActionKind::Kill, at(ASKED)),
            Err(ActionRefusal::BadState(state.to_owned())),
            "{session}"
        );
    }
    // 프로세스를 모르는 세션도 끝낼 수 없습니다. 기기가 검증할 `(pid, 시작 시각)`이
    // 없습니다.
    let mut blind = envelope(200, "s-blind", "UserPromptSubmit", json!({}));
    blind.claude_pid = None;
    blind.proc_start = None;
    ingest(&hub.store, &[blind]);
    assert_eq!(
        request(&hub.store, "s-blind", ActionKind::Kill, at(ASKED)),
        Err(ActionRefusal::BadState("working".to_owned()))
    );
    // 시작 시각만 모르는 경우도 같습니다.
    let mut no_start = envelope(210, "s-nostart", "UserPromptSubmit", json!({}));
    no_start.proc_start = None;
    ingest(&hub.store, &[no_start]);
    assert_eq!(
        request(&hub.store, "s-nostart", ActionKind::Kill, at(ASKED)),
        Err(ActionRefusal::BadState("working".to_owned()))
    );
}

#[test]
fn resume_needs_a_dead_or_ended_session_with_a_cwd() {
    let hub = hub();
    online(&hub.store);
    working(&hub.store, "s-live", 1);
    assert_eq!(
        request(&hub.store, "s-live", ActionKind::Resume, at(ASKED)),
        Err(ActionRefusal::BadState("working".to_owned()))
    );
    dead(&hub.store, "s-dead", 10);
    ended(&hub.store, "s-ended", 20);
    assert!(request(&hub.store, "s-dead", ActionKind::Resume, at(ASKED)).is_ok());
    assert!(request(&hub.store, "s-ended", ActionKind::Resume, at(ASKED)).is_ok());

    // 작업 디렉터리를 모르는 죽은 세션은 다시 열 수 없습니다.
    let mut nowhere = envelope_of(999, 100, "s-nowhere", "UserPromptSubmit", json!({}));
    nowhere.cwd = String::new();
    ingest(&hub.store, &[nowhere]);
    live_beat(&hub.store, &host(MAC_B), at(ASKED), everything());
    live_beat(&hub.store, &host(MAC_B), at(ASKED), everything());
    assert_eq!(row(&hub.store, "s-nowhere")["state"], "dead");
    assert_eq!(
        request(&hub.store, "s-nowhere", ActionKind::Resume, at(ASKED)),
        Err(ActionRefusal::BadState("dead".to_owned()))
    );
}

#[test]
fn the_row_copies_the_process_and_cwd_from_the_session_at_request_time() {
    let hub = hub();
    let mut rx = hub.store.subscribe();
    online(&hub.store);
    working(&hub.store, "s-live", 1);

    let action = created(&hub.store, "s-live", ActionKind::Kill, at(ASKED));
    let action_id = id_of(&action).to_owned();
    // 화면용 JSON입니다. nonce는 없습니다.
    assert_eq!(
        action,
        json!({
            "action_id": action_id,
            "session_id": "s-live",
            "host": "mac-b",
            "kind": "kill",
            "status": "pending",
            "requested_at": at(ASKED).to_string(),
            "requested_by": "ui@100.64.0.11",
            "expires_at": at(ASKED + 60).to_string(),
            "completed_at": null,
            "result_detail": null,
            "tmux_session": null,
        })
    );
    let saved = stored(&hub.store, &action_id).expect("the row");
    assert_eq!(saved["pid"], json!("22380"));
    assert_eq!(saved["proc_start"], json!(PROC_START));
    assert_eq!(saved["cwd"], json!(CWD));
    assert_eq!(saved["session_id"], json!("s-live"));
    assert_eq!(saved["status"], json!("pending"));
    assert_eq!(saved["requested_at"], json!(at(ASKED).to_string()));
    assert_eq!(saved["expires_at"], json!(at(ASKED + 60).to_string()));
    assert_eq!(saved["requested_by"], json!("ui@100.64.0.11"));
    assert_eq!(saved["delivered_at"], Value::Null);
    assert_eq!(saved["tmux_session"], Value::Null);
    let nonce = saved["nonce"].as_str().expect("a nonce").to_owned();
    assert_eq!(nonce.len(), 32, "{nonce}");
    assert!(
        nonce.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "{nonce}"
    );
    assert!(is_uuid_form(&action_id), "{action_id}");
    // 행이 만들어지면 화면에 `action` 메시지가 나갑니다. 내용은 응답과 같고 nonce는
    // 없습니다.
    let events = action_events(&mut rx);
    assert_eq!(events, vec![action.clone()]);
    assert!(events[0].get("nonce").is_none());

    // 그 사이 세션이 다른 프로세스로 옮겨 갔습니다. 조작 행은 요청 시점의 값을
    // 그대로 들고 있습니다. 기기는 바뀐 값을 따르지 않습니다.
    let mut moved = envelope(3, "s-live", "SessionStart", json!({"source": "resume"}));
    moved.claude_pid = Some(999);
    moved.proc_start = Some(at(T0 + 500));
    moved.cwd = "/somewhere/else".to_owned();
    ingest(&hub.store, &[moved]);
    let stored_again = stored(&hub.store, &action_id).expect("the row");
    assert_eq!(stored_again["pid"], json!("22380"));
    assert_eq!(stored_again["proc_start"], json!(PROC_START));
    assert_eq!(stored_again["cwd"], json!(CWD));

    // 기기가 가져갈 때 요청 시점의 값으로 검사하도록 같은 값이 나갑니다. nonce는
    // 이 응답에만 있습니다.
    let handed = hub
        .store
        .next_action(&host(MAC_B), at(ASKED + SECOND))
        .expect("next")
        .expect("an action");
    let agent = serde_json::to_value(&handed).expect("json");
    assert_eq!(
        agent,
        json!({
            "action_id": action_id,
            "kind": "kill",
            "session_id": "s-live",
            "pid": 22380,
            "proc_start": PROC_START,
            "cwd": CWD,
            "nonce": nonce,
            "issued_at": at(ASKED).to_string(),
            "expires_at": at(ASKED + 60).to_string(),
        })
    );
    // 같은 조작을 두 번 건네지 않습니다.
    assert_eq!(
        hub.store
            .next_action(&host(MAC_B), at(ASKED + SECOND))
            .expect("next"),
        None
    );
    let delivered = action_events(&mut rx);
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0]["status"], "delivered");
    assert!(
        !delivered[0].to_string().contains(&nonce),
        "the nonce never rides an operator message"
    );
}

#[test]
fn only_one_action_per_session_is_in_flight() {
    let hub = hub();
    online(&hub.store);
    working(&hub.store, "s-live", 1);
    let first = created(&hub.store, "s-live", ActionKind::Kill, at(ASKED));
    assert_eq!(
        request(&hub.store, "s-live", ActionKind::Kill, at(ASKED + SECOND)),
        Err(ActionRefusal::Busy),
        "a second request waits while the first is pending"
    );
    // 전달된 뒤에도 결과가 올 때까지는 바쁩니다.
    hub.store
        .next_action(&host(MAC_B), at(ASKED + 2 * SECOND))
        .expect("next")
        .expect("an action");
    assert_eq!(
        request(
            &hub.store,
            "s-live",
            ActionKind::Kill,
            at(ASKED + 3 * SECOND)
        ),
        Err(ActionRefusal::Busy)
    );
    // 결과가 오면 다시 요청할 수 있습니다.
    hub.store
        .report_action(
            &host(MAC_B),
            id_of(&first),
            &ActionResult::rejected("pid not running"),
            at(ASKED + 4 * SECOND),
        )
        .expect("reported");
    assert!(
        request(
            &hub.store,
            "s-live",
            ActionKind::Kill,
            at(ASKED + 5 * SECOND)
        )
        .is_ok()
    );
}

// ---- §3 기기 쪽 ----

#[test]
fn next_action_hands_over_the_oldest_unexpired_action_of_this_host() {
    let hub = hub();
    let mut rx = hub.store.subscribe();
    online(&hub.store);
    beat(&hub.store, &host(MAC_C), at(T0), Vec::new(), everything());
    let mut on_mini = vec![envelope(50, "m-live", "UserPromptSubmit", json!({}))];
    for envelope in &mut on_mini {
        envelope.host = MAC_C.to_owned();
    }
    hub.store
        .ingest(
            &host(MAC_C),
            &IngestBody {
                host: MAC_C.to_owned(),
                events: on_mini,
            },
            at(RECEIVED),
        )
        .expect("ingest");
    working(&hub.store, "s-a", 1);
    working(&hub.store, "s-b", 10);

    let a = created(&hub.store, "s-a", ActionKind::Kill, at(ASKED));
    let b = created(&hub.store, "s-b", ActionKind::Kill, at(ASKED + SECOND));
    let m = match hub
        .store
        .request_action(
            "m-live",
            &ask(ActionKind::Kill),
            "ui@10.0.0.2",
            at(ASKED + 2 * SECOND),
        )
        .expect("handled")
    {
        RequestOutcome::Created(action) => serde_json::to_value(action).expect("json"),
        other => panic!("mac-c's request must be accepted: {other:?}"),
    };
    assert_eq!(action_events(&mut rx).len(), 3, "one per request");

    // mac-c의 조작은 mac-b가 가져가지 않습니다. mac-b는 자기 것 중 가장 오래된
    // 것부터 가져갑니다.
    let take = |name: &str, now: Timestamp| {
        hub.store
            .next_action(&host(name), now)
            .expect("next")
            .map(|action| action.action_id)
    };
    assert_eq!(
        take(MAC_B, at(ASKED + 3 * SECOND)).as_deref(),
        Some(id_of(&a))
    );
    assert_eq!(
        take(MAC_B, at(ASKED + 3 * SECOND)).as_deref(),
        Some(id_of(&b))
    );
    assert_eq!(
        take(MAC_B, at(ASKED + 4 * SECOND)),
        None,
        "each action is handed over once"
    );
    assert_eq!(
        take(MAC_C, at(ASKED + 4 * SECOND)).as_deref(),
        Some(id_of(&m))
    );
    // 두 행은 `delivered`이고 전달 시각이 적혀 있습니다. 끝난 것은 아닙니다.
    let delivered = stored(&hub.store, id_of(&a)).expect("a");
    assert_eq!(delivered["status"], json!("delivered"));
    assert_eq!(
        delivered["delivered_at"],
        json!(at(ASKED + 3 * SECOND).to_string())
    );
    assert_eq!(delivered["completed_at"], Value::Null);
    assert_eq!(
        stored(&hub.store, id_of(&m)).expect("a row")["delivered_at"],
        json!(at(ASKED + 4 * SECOND).to_string())
    );

    // 화면에는 전달마다 `action` 메시지가 나가고 nonce는 어디에도 없습니다.
    let events = action_events(&mut rx);
    let statuses: Vec<&str> = events
        .iter()
        .map(|event| event["status"].as_str().expect("a status"))
        .collect();
    assert_eq!(statuses, ["delivered", "delivered", "delivered"]);
    assert!(events.iter().all(|event| event.get("nonce").is_none()));

    // 만료된 `pending`은 건네지 않습니다. 만료 1초 전까지는 건네줍니다.
    working(&hub.store, "s-late", 20);
    let late = created(
        &hub.store,
        "s-late",
        ActionKind::Kill,
        at(ASKED + 10 * SECOND),
    );
    assert_eq!(
        take(MAC_B, at(ASKED + 10 * SECOND + 60)),
        None,
        "exactly at the expiry it is no longer handed over"
    );
    assert_eq!(
        stored(&hub.store, id_of(&late)).expect("a row")["status"],
        json!("pending"),
        "the sweeper ends it, not the hand-over"
    );
    assert_eq!(
        take(MAC_B, at(ASKED + 10 * SECOND + 59)).as_deref(),
        Some(id_of(&late))
    );
}

#[test]
fn results_are_recorded_and_validated() {
    let hub = hub();
    let mut rx = hub.store.subscribe();
    online(&hub.store);
    working(&hub.store, "s-live", 1);
    let action = created(&hub.store, "s-live", ActionKind::Kill, at(ASKED));
    let action_id = id_of(&action).to_owned();
    let _ = action_events(&mut rx);

    // 없는 조작과 다른 기기의 조작은 같은 답입니다.
    assert_eq!(
        hub.store
            .report_action(
                &host(MAC_B),
                "0f0f0f0f-1111-4222-8333-444444444444",
                &ActionResult::succeeded("x"),
                at(ASKED)
            )
            .expect("handled"),
        ReportOutcome::NotFound
    );
    assert_eq!(
        hub.store
            .report_action(
                &host(MAC_C),
                &action_id,
                &ActionResult::succeeded("x"),
                at(ASKED)
            )
            .expect("handled"),
        ReportOutcome::NotFound
    );
    // 아직 전달되지 않은 조작에는 결과가 없습니다.
    let outcome = hub
        .store
        .report_action(
            &host(MAC_B),
            &action_id,
            &ActionResult::succeeded("x"),
            at(ASKED),
        )
        .expect("handled");
    assert!(
        matches!(&outcome, ReportOutcome::NotDelivered(current) if current.status.as_str() == "pending"),
        "{outcome:?}"
    );
    hub.store
        .next_action(&host(MAC_B), at(ASKED + SECOND))
        .expect("next")
        .expect("an action");
    let _ = action_events(&mut rx);

    // `tmux_session`은 성공한 resume에만, `ccw-<8자 16진수>` 모양으로만 쓸 수 있습니다.
    for (label, report) in [
        (
            "a kill",
            ActionResult {
                tmux_session: Some("ccw-0a1b2c3d".to_owned()),
                ..ActionResult::succeeded("terminated by SIGTERM")
            },
        ),
        (
            "a rejected result",
            ActionResult {
                tmux_session: Some("ccw-0a1b2c3d".to_owned()),
                ..ActionResult::rejected("no transcript")
            },
        ),
        (
            "a malformed name",
            ActionResult {
                tmux_session: Some("ccw-0A1B2C3D".to_owned()),
                ..ActionResult::succeeded("x")
            },
        ),
        (
            "a default-socket session",
            ActionResult {
                tmux_session: Some("main".to_owned()),
                ..ActionResult::succeeded("x")
            },
        ),
        (
            "a command instead of a name",
            ActionResult {
                tmux_session: Some("ccw-0a1b2c3d; rm -rf /".to_owned()),
                ..ActionResult::succeeded("x")
            },
        ),
    ] {
        let outcome = hub
            .store
            .report_action(&host(MAC_B), &action_id, &report, at(ASKED + 2 * SECOND))
            .expect("handled");
        assert!(
            matches!(&outcome, ReportOutcome::TmuxNotApplicable),
            "{label}: {outcome:?}"
        );
    }

    // 거절을 적습니다. 설명·끝난 시각이 들어가고 `tmux_session`은 비어 있습니다.
    let outcome = hub
        .store
        .report_action(
            &host(MAC_B),
            &action_id,
            &ActionResult::rejected("pid not running"),
            at(ASKED + 3 * SECOND),
        )
        .expect("handled");
    let ReportOutcome::Recorded(recorded) = &outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(recorded.status.as_str(), "rejected");
    assert_eq!(recorded.result_detail.as_deref(), Some("pid not running"));
    assert_eq!(recorded.completed_at, Some(at(ASKED + 3 * SECOND)));
    assert_eq!(recorded.tmux_session, None);
    let stored = stored(&hub.store, &action_id).expect("the row");
    assert_eq!(stored["status"], json!("rejected"));
    assert_eq!(stored["result_detail"], json!("pid not running"));
    assert_eq!(
        stored["completed_at"],
        json!(at(ASKED + 3 * SECOND).to_string())
    );
    assert_eq!(stored["tmux_session"], Value::Null);
    let events = action_events(&mut rx);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["status"], "rejected");
    assert_eq!(events[0]["result_detail"], "pid not running");

    // 같은 끝 상태를 다시 보고하면 받은 것으로 봅니다(보고가 다시 온 것). 다시
    // 적지 않으므로 돌려주는 행도 그대로입니다.
    let again = hub
        .store
        .report_action(
            &host(MAC_B),
            &action_id,
            &ActionResult::rejected("pid not running"),
            at(ASKED + 4 * SECOND),
        )
        .expect("handled");
    assert_eq!(
        again,
        ReportOutcome::Already(recorded.clone()),
        "the idempotent repeat returns the same row"
    );
    // 다른 끝 상태는 거절합니다. 조작은 이미 끝났습니다.
    let other = hub
        .store
        .report_action(
            &host(MAC_B),
            &action_id,
            &ActionResult::succeeded("terminated by SIGTERM"),
            at(ASKED + 5 * SECOND),
        )
        .expect("handled");
    assert!(matches!(other, ReportOutcome::NotDelivered(_)), "{other:?}");
    assert!(
        action_events(&mut rx).is_empty(),
        "nothing changed, nothing is published"
    );
}

#[test]
fn a_succeeded_resume_keeps_its_tmux_session_and_long_details_are_cut() {
    let hub = hub();
    online(&hub.store);
    dead(&hub.store, "s-dead", 1);
    let action = created(&hub.store, "s-dead", ActionKind::Resume, at(ASKED));
    let action_id = id_of(&action).to_owned();
    hub.store
        .next_action(&host(MAC_B), at(ASKED + SECOND))
        .expect("next")
        .expect("an action");
    let mut report = ActionResult::succeeded("tmux -L ccwatch attach -t ccw-0a1b2c3d");
    report.tmux_session = Some("ccw-0a1b2c3d".to_owned());
    let outcome = hub
        .store
        .report_action(&host(MAC_B), &action_id, &report, at(ASKED + 2 * SECOND))
        .expect("handled");
    let ReportOutcome::Recorded(recorded) = &outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(recorded.status.as_str(), "succeeded");
    assert_eq!(recorded.tmux_session.as_deref(), Some("ccw-0a1b2c3d"));
    let stored = stored(&hub.store, &action_id).expect("the row");
    assert_eq!(stored["tmux_session"], json!("ccw-0a1b2c3d"));
    assert_eq!(
        stored["result_detail"],
        json!("tmux -L ccwatch attach -t ccw-0a1b2c3d")
    );
    assert_eq!(
        stored["completed_at"],
        json!(at(ASKED + 2 * SECOND).to_string())
    );

    // 설명은 500자에서 자릅니다.
    working(&hub.store, "s-long", 10);
    let long = created(&hub.store, "s-long", ActionKind::Kill, at(ASKED));
    hub.store
        .next_action(&host(MAC_B), at(ASKED + SECOND))
        .expect("next")
        .expect("an action");
    let outcome = hub
        .store
        .report_action(
            &host(MAC_B),
            id_of(&long),
            &ActionResult::failed(format!("{}끝", "x".repeat(1_000))),
            at(ASKED + 2 * SECOND),
        )
        .expect("handled");
    let ReportOutcome::Recorded(recorded) = &outcome else {
        panic!("{outcome:?}");
    };
    let detail = recorded.result_detail.as_deref().expect("a detail");
    assert_eq!(MAX_ACTION_DETAIL_CHARS, 500);
    assert_eq!(detail.chars().count(), MAX_ACTION_DETAIL_CHARS);
    assert!(
        detail.chars().all(|c| c == 'x'),
        "the cut happens at 500 characters"
    );

    // 공백뿐인 설명은 없는 것입니다.
    working(&hub.store, "s-blank", 20);
    let blank = created(&hub.store, "s-blank", ActionKind::Kill, at(ASKED));
    hub.store
        .next_action(&host(MAC_B), at(ASKED + SECOND))
        .expect("next")
        .expect("an action");
    let outcome = hub
        .store
        .report_action(
            &host(MAC_B),
            id_of(&blank),
            &ActionResult {
                status: ActionOutcome::Failed,
                detail: Some("   \n ".to_owned()),
                tmux_session: None,
            },
            at(ASKED + 2 * SECOND),
        )
        .expect("handled");
    let ReportOutcome::Recorded(recorded) = &outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(recorded.result_detail, None);
    assert_eq!(recorded.status.as_str(), "failed");
}

// ---- 만료와 알림 ----

#[test]
fn the_sweeper_fails_a_delivered_action_that_got_no_result() {
    let (hub, _wake) = alerting_hub();
    let mut rx = hub.store.subscribe();
    online(&hub.store);
    working(&hub.store, "s-stale", 1);
    let stale = created(&hub.store, "s-stale", ActionKind::Kill, at(ASKED));
    // ASKED + 5에 전달됐고 기기는 결과를 보고하지 않습니다.
    hub.store
        .next_action(&host(MAC_B), at(ASKED + 5 * SECOND))
        .expect("next")
        .expect("the action");
    let _ = action_events(&mut rx);

    // 전달 120초가 지기 전에는 아무것도 끝내지 않습니다.
    assert_eq!(
        hub.store
            .expire_actions(at(ASKED + 5 * SECOND + 119))
            .expect("sweep"),
        0
    );
    assert_eq!(
        stored(&hub.store, id_of(&stale)).expect("a row")["status"],
        json!("delivered")
    );
    // 정확히 120초째에 `failed`입니다.
    assert_eq!(
        hub.store
            .expire_actions(at(ASKED + 5 * SECOND + 120))
            .expect("sweep"),
        1
    );
    let failed = stored(&hub.store, id_of(&stale)).expect("a row");
    assert_eq!(failed["status"], json!("failed"));
    assert_eq!(failed["result_detail"], json!(NO_RESULT_DETAIL));
    assert_eq!(failed["completed_at"], json!(at(ASKED + 125).to_string()));
    assert_eq!(NO_RESULT_DETAIL, "agent did not report a result");
    // 끝난 행은 다시 끝내지 않습니다. 늦게 온 결과도 받지 않습니다.
    assert_eq!(
        hub.store
            .expire_actions(at(ASKED + 10 * MINUTE))
            .expect("sweep"),
        0
    );
    assert!(matches!(
        hub.store
            .report_action(
                &host(MAC_B),
                id_of(&stale),
                &ActionResult::succeeded("too late"),
                at(ASKED + 10 * MINUTE)
            )
            .expect("handled"),
        ReportOutcome::NotDelivered(_)
    ));

    // 알림은 종류 `action_failed`로 한 번만 들어갑니다.
    let rows = notifications(&hub.store);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["kind"], "action_failed");
    assert_eq!(rows[0]["session_id"], "s-stale");
    assert_eq!(
        rows[0]["episode"],
        format!("action_failed:{}:{}", id_of(&stale), at(ASKED + 125))
    );
    assert_eq!(
        hub.store
            .expire_actions(at(ASKED + 20 * MINUTE))
            .expect("sweep"),
        0
    );
    assert_eq!(notifications(&hub.store).len(), 1);
    // 화면에도 `failed`가 나갔습니다.
    let events = action_events(&mut rx);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["status"], "failed");
    assert_eq!(events[0]["result_detail"], NO_RESULT_DETAIL);
    // 이 세션은 이제 다시 조작할 수 있습니다.
    assert!(
        request(
            &hub.store,
            "s-stale",
            ActionKind::Kill,
            at(ASKED + 20 * MINUTE)
        )
        .is_ok()
    );
}

#[test]
fn a_pending_action_expires_sixty_seconds_after_it_was_requested() {
    let (hub, _wake) = alerting_hub();
    let mut rx = hub.store.subscribe();
    online(&hub.store);
    working(&hub.store, "s-live", 1);
    let action = created(&hub.store, "s-live", ActionKind::Kill, at(ASKED));
    let id = id_of(&action).to_owned();
    let _ = action_events(&mut rx);
    assert_eq!(hub.store.expire_actions(at(ASKED + 59)).expect("sweep"), 0);
    assert_eq!(hub.store.expire_actions(at(ASKED + 60)).expect("sweep"), 1);
    let expired = stored(&hub.store, &id).expect("the row");
    assert_eq!(expired["status"], json!("expired"));
    assert_eq!(expired["completed_at"], json!(at(ASKED + 60).to_string()));
    assert_eq!(expired["result_detail"], Value::Null);
    // 만료된 뒤에 결과가 와도 받지 않습니다.
    assert!(matches!(
        hub.store
            .report_action(
                &host(MAC_B),
                &id,
                &ActionResult::succeeded("late"),
                at(ASKED + 61)
            )
            .expect("handled"),
        ReportOutcome::NotDelivered(_)
    ));
    let rows = notifications(&hub.store);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["kind"], "action_failed");
    assert_eq!(
        rows[0]["episode"],
        format!("action_failed:{id}:{}", at(ASKED + 60))
    );
    let events = action_events(&mut rx);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["status"], "expired");
    // 세션은 이제 다시 조작할 수 있습니다.
    assert!(request(&hub.store, "s-live", ActionKind::Kill, at(ASKED + 61)).is_ok());
}

#[test]
fn failed_rejected_and_expired_actions_alert_but_a_succeeded_one_does_not() {
    let (hub, mut wake) = alerting_hub();
    online(&hub.store);
    working(&hub.store, "s-rejected", 1);
    working(&hub.store, "s-failed", 10);
    working(&hub.store, "s-ok", 20);
    dead(&hub.store, "s-resumed", 30);
    dead_unnamed(&hub.store, "s-expired", 40);

    let rejected = created(&hub.store, "s-rejected", ActionKind::Kill, at(ASKED));
    let failed = created(&hub.store, "s-failed", ActionKind::Kill, at(ASKED));
    let ok = created(&hub.store, "s-ok", ActionKind::Kill, at(ASKED));
    let resumed = created(&hub.store, "s-resumed", ActionKind::Resume, at(ASKED));
    // 만료될 조작은 가장 나중에 요청해 가장 마지막에 건네지게 합니다. 그리고 건네지
    // 않습니다.
    let expired = created(
        &hub.store,
        "s-expired",
        ActionKind::Resume,
        at(ASKED + 30 * SECOND),
    );
    for action in [&rejected, &failed, &ok, &resumed] {
        let id = id_of(action);
        assert_eq!(
            hub.store
                .next_action(&host(MAC_B), at(ASKED + SECOND))
                .expect("next")
                .map(|handed| handed.action_id)
                .as_deref(),
            Some(id),
            "actions are handed over oldest first: {id}"
        );
    }
    hub.store
        .report_action(
            &host(MAC_B),
            id_of(&rejected),
            &ActionResult::rejected("pid not running"),
            at(ASKED + 2 * SECOND),
        )
        .expect("handled");
    hub.store
        .report_action(
            &host(MAC_B),
            id_of(&failed),
            &ActionResult::failed("process still running after SIGKILL"),
            at(ASKED + 3 * SECOND),
        )
        .expect("handled");
    hub.store
        .report_action(
            &host(MAC_B),
            id_of(&ok),
            &ActionResult::succeeded("terminated by SIGTERM"),
            at(ASKED + 4 * SECOND),
        )
        .expect("handled");
    let mut resumed_report = ActionResult::succeeded("tmux -L ccwatch attach -t ccw-0a1b2c3d");
    resumed_report.tmux_session = Some("ccw-0a1b2c3d".to_owned());
    hub.store
        .report_action(
            &host(MAC_B),
            id_of(&resumed),
            &resumed_report,
            at(ASKED + 5 * SECOND),
        )
        .expect("handled");
    // 보내는 작업자를 깨웠습니다.
    assert!(wake.try_recv().is_ok(), "the notification sender is woken");

    // 만료는 쓸어내기가 끝냅니다(ASKED + 30 + 60 = ASKED + 90 이후).
    assert_eq!(hub.store.expire_actions(at(ASKED + 89)).expect("sweep"), 0);
    assert_eq!(
        stored(&hub.store, id_of(&expired)).expect("a row")["status"],
        json!("pending"),
        "not delivered and not yet expired"
    );
    assert_eq!(hub.store.expire_actions(at(ASKED + 90)).expect("sweep"), 1);
    assert_eq!(
        stored(&hub.store, id_of(&expired)).expect("a row")["status"],
        json!("expired")
    );
    assert!(wake.try_recv().is_ok(), "woken again for the expired one");

    // 죽은 세션에는 `dead` 알림도 남습니다. 원격 조작 실패 알림만 셉니다.
    let rows: Vec<Value> = notifications(&hub.store)
        .into_iter()
        .filter(|row| row["kind"] == "action_failed")
        .collect();
    assert_eq!(rows.len(), 3);
    let mut subjects: Vec<String> = rows
        .iter()
        .map(|row| row["session_id"].as_str().expect("a session").to_owned())
        .collect();
    subjects.sort();
    assert_eq!(
        subjects,
        ["s-expired", "s-failed", "s-rejected"],
        "the succeeded kill and the succeeded resume do not notify"
    );
    for row in &rows {
        assert_eq!(row["status"], "pending");
        assert!(
            row["episode"]
                .as_str()
                .expect("an episode")
                .starts_with("action_failed:")
        );
    }

    // 알림 글은 기기·종류·대상·상태를 담습니다. 세션 이름이 있으면 이름, 없으면
    // 짧은 id입니다.
    let pending = hub
        .store
        .pending_alerts(50, at(ASKED + MINUTE))
        .expect("pending");
    let mut titles: Vec<String> = pending
        .iter()
        .filter(|alert| alert.kind == Some(AlertKind::ActionFailed))
        .map(|alert| alert.message.title.clone())
        .collect();
    titles.sort();
    assert_eq!(
        titles,
        [
            format!(
                "⚠ 원격 조작 실패 — mac-b: kill {NAME} (failed: process still running after SIGKILL)"
            ),
            format!("⚠ 원격 조작 실패 — mac-b: kill {NAME} (rejected: pid not running)"),
            "⚠ 원격 조작 실패 — mac-b: resume s-expire (expired)".to_owned(),
        ]
    );
    let rejected_link = pending
        .iter()
        .find(|alert| alert.message.title.contains("(rejected"))
        .expect("the rejected alert")
        .message
        .link
        .clone()
        .expect("a link");
    assert_eq!(rejected_link, "http://hub.test/#/s/s-rejected");
}

// ---- §4 읽기 ----

#[test]
fn list_rows_carry_the_pending_action() {
    let hub = hub();
    online(&hub.store);
    working(&hub.store, "s-live", 1);
    assert_eq!(row(&hub.store, "s-live")["pending_action"], Value::Null);
    let action = created(&hub.store, "s-live", ActionKind::Kill, at(ASKED));
    let pending = json!({
        "action_id": id_of(&action),
        "kind": "kill",
        "status": "pending",
    });
    assert_eq!(row(&hub.store, "s-live")["pending_action"], pending);
    // 상세에도 같은 값이 있습니다.
    assert_eq!(detail(&hub.store, "s-live")["pending_action"], pending);
    hub.store
        .next_action(&host(MAC_B), at(ASKED + SECOND))
        .expect("next")
        .expect("an action");
    assert_eq!(
        row(&hub.store, "s-live")["pending_action"]["status"],
        "delivered"
    );
    hub.store
        .report_action(
            &host(MAC_B),
            id_of(&action),
            &ActionResult::succeeded("terminated by SIGTERM"),
            at(ASKED + 2 * SECOND),
        )
        .expect("handled");
    assert_eq!(row(&hub.store, "s-live")["pending_action"], Value::Null);
    // 세션 행이 바뀔 때마다 나가는 SSE 메시지에도 같은 값이 실립니다.
    working(&hub.store, "s-other", 10);
    let action = created(&hub.store, "s-other", ActionKind::Kill, at(ASKED));
    let mut rx = hub.store.subscribe();
    ingest(&hub.store, &[envelope(12, "s-other", "Stop", json!({}))]);
    let message = {
        let mut session = None;
        while let Ok(message) = rx.try_recv() {
            if message.event == "session" {
                session = Some(serde_json::from_str::<Value>(&message.data).expect("json"));
            }
        }
        session.expect("a session message")
    };
    assert_eq!(message["pending_action"]["action_id"], id_of(&action));
}

#[test]
fn the_detail_lists_the_last_twenty_actions_newest_first() {
    let hub = hub();
    online(&hub.store);
    working(&hub.store, "s-live", 1);
    // 조작 25개를 차례로 만들어 끝냅니다.
    let mut ids = Vec::new();
    for index in 0..25 {
        let at_secs = ASKED + index * 10 * SECOND;
        let action = created(&hub.store, "s-live", ActionKind::Kill, at(at_secs));
        let id = id_of(&action).to_owned();
        hub.store
            .next_action(&host(MAC_B), at(at_secs + SECOND))
            .expect("next")
            .expect("an action");
        hub.store
            .report_action(
                &host(MAC_B),
                &id,
                &ActionResult::rejected("pid not running"),
                at(at_secs + 2 * SECOND),
            )
            .expect("handled");
        ids.push(id);
    }
    let detail = detail(&hub.store, "s-live");
    let history = detail["actions"].as_array().expect("an array");
    assert_eq!(history.len(), 20, "the last twenty");
    let mut newest_first = ids.clone();
    newest_first.reverse();
    newest_first.truncate(20);
    assert_eq!(history.iter().map(id_of).collect::<Vec<_>>(), newest_first);
    assert_eq!(history[0]["status"], "rejected");
    assert_eq!(history[0]["result_detail"], "pid not running");
    assert_eq!(history[0]["host"], "mac-b");
    assert_eq!(history[0]["requested_by"], "ui@100.64.0.11");
    assert!(history.iter().all(|action| action.get("nonce").is_none()));
    // 붙기 명령은 성공한 resume이 없으면 키 자체가 없습니다.
    assert!(detail.get("attach_command").is_none());
    assert_eq!(
        detail["resume_command"],
        "ssh mac-b 'claude --resume s-live'"
    );
}

#[test]
fn the_attach_command_needs_a_live_session_whose_resume_is_newer_than_the_last_end() {
    let hub = hub();
    online(&hub.store);
    dead(&hub.store, "s-dead", 1);
    assert!(detail(&hub.store, "s-dead").get("attach_command").is_none());
    let first = created(&hub.store, "s-dead", ActionKind::Resume, at(ASKED));

    // 거절된 resume은 붙기 명령을 만들지 않습니다.
    hub.store
        .next_action(&host(MAC_B), at(ASKED + SECOND))
        .expect("next")
        .expect("an action");
    hub.store
        .report_action(
            &host(MAC_B),
            id_of(&first),
            &ActionResult::rejected("no transcript"),
            at(ASKED + 2 * SECOND),
        )
        .expect("handled");
    assert!(detail(&hub.store, "s-dead").get("attach_command").is_none());

    // 성공한 resume은 만듭니다.
    let second = created(&hub.store, "s-dead", ActionKind::Resume, at(ASKED + MINUTE));
    hub.store
        .next_action(&host(MAC_B), at(ASKED + MINUTE + SECOND))
        .expect("next")
        .expect("an action");
    let resumed = |name: &str| {
        let mut report = ActionResult::succeeded(format!("tmux -L ccwatch attach -t {name}"));
        report.tmux_session = Some(name.to_owned());
        report
    };
    hub.store
        .report_action(
            &host(MAC_B),
            id_of(&second),
            &resumed("ccw-11111111"),
            at(ASKED + MINUTE + 2 * SECOND),
        )
        .expect("handled");
    // M4 §5: 세션이 아직 죽은 채라면 붙기 명령이 없습니다. 기기가 성공을 보고한
    // 직후, 이어 간 세션이 살아난 이벤트가 오기 전입니다.
    assert!(
        detail(&hub.store, "s-dead").get("attach_command").is_none(),
        "a dead session has nothing to attach to"
    );

    // 이어 간 세션이 살아납니다. resume(ASKED + 62초)이 마지막 끝(ASKED)보다
    // 나중이므로 명령이 생깁니다.
    let pid = PID + 1;
    revive(&hub.store, "s-dead", pid, 10, ASKED + MINUTE + 10 * SECOND);
    assert_eq!(
        detail(&hub.store, "s-dead")["attach_command"],
        "ssh mac-b -t tmux -L ccwatch attach -t ccw-11111111"
    );
    assert_eq!(row(&hub.store, "s-dead")["ended_at"], Value::Null);
    assert_eq!(
        last_ended_at(&hub.store, "s-dead"),
        Some(at(ASKED)),
        "the last end survives the revival"
    );

    // 이어 간 세션이 다시 죽습니다(M3 화면에서 명령이 남아 있던 경우). 사라집니다.
    end_again(&hub.store, ASKED + 2 * MINUTE);
    assert_eq!(row(&hub.store, "s-dead")["state"], "dead");
    assert!(
        detail(&hub.store, "s-dead").get("attach_command").is_none(),
        "a session that died again has nothing to attach to"
    );
    assert_eq!(
        last_ended_at(&hub.store, "s-dead"),
        Some(at(ASKED + 2 * MINUTE))
    );

    // 사용자가 터미널에서 직접 이어 갑니다. 세션은 살아 있지만 ccwatch 의 tmux
    // 세션은 죽은 채입니다. resume 이 마지막 끝보다 앞서므로 명령은 없습니다.
    revive(
        &hub.store,
        "s-dead",
        pid,
        20,
        ASKED + 2 * MINUTE + 10 * SECOND,
    );
    assert_ne!(row(&hub.store, "s-dead")["state"], "dead");
    assert!(
        detail(&hub.store, "s-dead").get("attach_command").is_none(),
        "a session revived by hand is not in the ccwatch tmux session"
    );

    // 더 최근에 성공한 resume이 있으면 그 세션을 씁니다.
    // 다시 죽은 뒤 원격 resume을 한 번 더 합니다. 새 tmux 세션의 명령이 생깁니다.
    end_again(&hub.store, ASKED + 3 * MINUTE);
    let third = created(
        &hub.store,
        "s-dead",
        ActionKind::Resume,
        at(ASKED + 4 * MINUTE),
    );
    hub.store
        .next_action(&host(MAC_B), at(ASKED + 4 * MINUTE + SECOND))
        .expect("next")
        .expect("an action");
    hub.store
        .report_action(
            &host(MAC_B),
            id_of(&third),
            &resumed("ccw-22222222"),
            at(ASKED + 4 * MINUTE + 2 * SECOND),
        )
        .expect("handled");
    assert!(
        detail(&hub.store, "s-dead").get("attach_command").is_none(),
        "still dead right after the report"
    );
    revive(
        &hub.store,
        "s-dead",
        pid,
        30,
        ASKED + 4 * MINUTE + 10 * SECOND,
    );
    assert_eq!(
        detail(&hub.store, "s-dead")["attach_command"],
        "ssh mac-b -t tmux -L ccwatch attach -t ccw-22222222"
    );
}

// ---- 보관 기간·무결성 ----

#[test]
fn actions_are_kept_for_a_year() {
    let hub = hub();
    online(&hub.store);
    working(&hub.store, "s-live", 1);
    let old = created(&hub.store, "s-live", ActionKind::Kill, at(ASKED));
    hub.store
        .next_action(&host(MAC_B), at(ASKED + SECOND))
        .expect("next")
        .expect("an action");
    hub.store
        .report_action(
            &host(MAC_B),
            id_of(&old),
            &ActionResult::succeeded("done"),
            at(ASKED + 2 * SECOND),
        )
        .expect("handled");
    let fresh = created(&hub.store, "s-live", ActionKind::Kill, at(ASKED + DAY));
    assert_eq!(ACTIONS_KEEP, Duration::days(365));
    let retain = |now: Timestamp| {
        hub.store
            .retain(now, Duration::days(30), Duration::days(90))
            .expect("retain")
    };
    assert_eq!(retain(at(ASKED + 364 * DAY)).actions_deleted, 0);
    assert!(stored(&hub.store, id_of(&old)).is_some());
    let report = retain(at(ASKED + 366 * DAY));
    assert_eq!(report.actions_deleted, 1);
    assert!(stored(&hub.store, id_of(&old)).is_none());
    assert!(stored(&hub.store, id_of(&fresh)).is_some());
    assert_eq!(
        detail(&hub.store, "s-live")["actions"]
            .as_array()
            .expect("rows")
            .len(),
        1
    );
    // 다시 돌아도 지울 것이 없습니다.
    assert_eq!(retain(at(ASKED + 366 * DAY)).actions_deleted, 0);
}

#[test]
fn a_corrupt_action_row_is_reported_not_guessed() {
    let hub = hub();
    online(&hub.store);
    working(&hub.store, "s-live", 1);
    let action = created(&hub.store, "s-live", ActionKind::Kill, at(ASKED));
    let id = id_of(&action).to_owned();
    {
        let conn = hub.store.lock();
        conn.execute_batch("PRAGMA ignore_check_constraints = ON")
            .expect("pragma");
        conn.execute(
            "UPDATE actions SET kind = 'restart' WHERE action_id = ?1",
            [&id],
        )
        .expect("corrupt");
    }
    let err = hub
        .store
        .next_action(&host(MAC_B), at(ASKED + SECOND))
        .expect_err("must fail loudly");
    let text = err.to_string();
    assert!(text.contains(&id), "{text}");
    assert!(
        text.contains("not readable") && text.contains("unknown kind"),
        "{text}"
    );
    assert!(
        hub.store.session_actions("s-live").is_err(),
        "the history refuses to show a row it cannot read"
    );
}
