//! M2 저장소 시험: 하트비트 대조(§1), 확인함(§2), 세션 상세(§3), 알림 행(§5).
//!
//! 모두 임시 데이터베이스를 씁니다. 알림을 네트워크로 실제로 보내는 시험은
//! `tests/notify.rs`에 있습니다. 여기는 행이 **같은 트랜잭션 안에서** 정확히 한 번
//! 들어가는지까지만 봅니다.

use std::collections::HashSet;

use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::PROVIDER;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::envelope::format_proc_start_seconds;
use ccwatch_core::wire::Heartbeat;
use ccwatch_core::wire::IngestBody;
use ccwatch_core::wire::Process;
use serde_json::Value;
use serde_json::json;
use time::Duration;
use tokio::sync::broadcast;
use tokio::sync::mpsc;

use super::Store;
use super::alerts::AlertOptions;
use super::alerts::AlertResult;
use super::detail::AckOutcome;
use crate::config::HostEntry;
use crate::notify::Wake;
use crate::sse::SseMessage;

const MAC_B: &str = "mac-b";
const MAC_C: &str = "mac-c";
const PID: u32 = 22_380;
/// 테스트의 기준 시각입니다(2024-12-01T16:24:02Z).
const T0: i64 = 1_733_082_242;
const MINUTE: i64 = 60;
const DAY: i64 = 86_400;
/// 하트비트가 없어도 기기를 살아 있는 것으로 보는 시간입니다(§6.3).
const OFFLINE_AFTER: std::time::Duration = std::time::Duration::from_secs(90);

fn host(name: &str) -> HostEntry {
    HostEntry::new(name, "x".repeat(64))
}

fn at(secs: i64) -> Timestamp {
    Timestamp::from_unix_secs(secs).expect("valid")
}

struct TestHub {
    _dir: tempfile::TempDir,
    store: Store,
}

fn hub(idle_after_secs: i64) -> TestHub {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("ccwatch").join("hub.db");
    let store = Store::open(&path, Duration::seconds(idle_after_secs)).expect("open");
    TestHub { _dir: dir, store }
}

/// 알림이 켜진 저장소와 깨움 신호를 받는 채널입니다.
struct AlertHub {
    _dir: tempfile::TempDir,
    store: Store,
    wake: mpsc::Receiver<Wake>,
}

fn alerting_hub(approval_after_secs: i64, recovery: bool) -> AlertHub {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("ccwatch").join("hub.db");
    let (wake, receiver) = mpsc::channel(16);
    let store = Store::open_with_alerts(
        &path,
        Duration::seconds(1_800),
        Some(AlertOptions {
            recovery,
            ui_base_url: Some("http://hub.test".to_owned()),
            approval_after: Duration::seconds(approval_after_secs),
            headless: false,
            wake,
        }),
    )
    .expect("open");
    AlertHub {
        _dir: dir,
        store,
        wake: receiver,
    }
}

/// 기기 `mac-b`, 프로세스 `(PID, T0)`의 봉투입니다. 이벤트 시각은 `T0 + seq`초입니다.
fn envelope(seq: u64, session: &str, event: &str, data: Value) -> Envelope {
    with_process(seq, session, event, data, Some(PID), Some(T0))
}

/// 기기 `mac-b`의 봉투입니다. 프로세스는 `(pid, 시작 시각)`입니다.
fn with_process(
    seq: u64,
    session: &str,
    event: &str,
    data: Value,
    pid: Option<u32>,
    start: Option<i64>,
) -> Envelope {
    Envelope {
        v: 1,
        provider: PROVIDER.to_owned(),
        host: MAC_B.to_owned(),
        seq,
        ts: at(T0 + i64::try_from(seq).expect("small")),
        claude_pid: pid,
        proc_start: start.map(at),
        parent_claude_pid: None,
        parent_proc_start: None,
        entrypoint: None,
        event: event.to_owned(),
        session_id: session.to_owned(),
        cwd: "/Users/alice/working/apps/project-a".to_owned(),
        data: data.as_object().cloned().unwrap_or_default(),
    }
}

fn body(envelopes: &[Envelope]) -> IngestBody {
    IngestBody {
        host: MAC_B.to_owned(),
        events: envelopes.to_vec(),
    }
}

/// 허브 시각 `now`에 봉투를 받습니다. 알림의 "오래된 상태" 규칙은 이 시각을 기준으로
/// 하므로 시험마다 명시합니다.
fn ingest_at(store: &Store, host: &HostEntry, envelopes: &[Envelope], now: Timestamp) {
    store.ingest(host, &body(envelopes), now).expect("ingest");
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

/// 세션 레지스트리가 세션을 알려 준 프로세스입니다. 이름·작업 디렉터리·진입점도
/// 함께 적혀 있습니다.
fn reported(pid: u32, start: Option<i64>, session: &str, status: Option<&str>) -> Process {
    let mut process = process(pid, Timestamp::UNIX_EPOCH);
    process.proc_start = start.map(at);
    process.session_id = Some(session.to_owned());
    process.registry_status = status.map(str::to_owned);
    process.name = Some("레지스트리 이름".to_owned());
    process.cwd = Some("/Users/alice/working/apps/project-a".to_owned());
    process.entrypoint = Some("claude-desktop".to_owned());
    process
}

fn heartbeat(store: &Store, host: &HostEntry, now: Timestamp, processes: Vec<Process>) {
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
                capabilities: Default::default(),
                processes,
            },
            now,
        )
        .expect("heartbeat");
}

/// 기기에 하트비트를 한 번 보내 `online`으로 만듭니다.
fn online(store: &Store, host: &HostEntry, now: Timestamp) {
    heartbeat(store, host, now, Vec::new());
}

/// 살아 있는 세션 하나를 `working`으로 만듭니다(허브 시각 `now`).
fn working_session(store: &Store, host: &HostEntry, session: &str, seq: u64, now: Timestamp) {
    ingest_at(
        store,
        host,
        &[
            envelope(seq, session, "SessionStart", json!({"source": "startup"})),
            envelope(
                seq + 1,
                session,
                "UserPromptSubmit",
                json!({"prompt_excerpt": "빌드해 줘"}),
            ),
        ],
        now,
    );
}

fn all_rows(store: &Store, now: Timestamp) -> Vec<Value> {
    store.sessions_json(now, true).expect("sessions")
}

/// 목록에서 `session`의 행입니다.
fn session_row(store: &Store, session: &str, now: Timestamp) -> Value {
    all_rows(store, now)
        .into_iter()
        .find(|row| row["session_id"] == session)
        .unwrap_or_else(|| panic!("{session} is not listed"))
}

/// 목록 순서대로 (세션 id, 화면 상태)입니다.
fn listed(store: &Store, now: Timestamp, all: bool) -> Vec<(String, String)> {
    store
        .sessions_json(now, all)
        .expect("sessions")
        .into_iter()
        .map(|row| {
            (
                row["session_id"].as_str().expect("id").to_owned(),
                row["display_state"].as_str().expect("state").to_owned(),
            )
        })
        .collect()
}

/// 목록 순서대로 세션 id입니다.
fn listed_ids(store: &Store, now: Timestamp, all: bool) -> Vec<String> {
    listed(store, now, all)
        .into_iter()
        .map(|(id, _)| id)
        .collect()
}

/// 채널에 쌓인 메시지를 (이벤트 이름, data)로 돌려줍니다.
fn drained(receiver: &mut broadcast::Receiver<SseMessage>) -> Vec<(&'static str, String)> {
    let mut messages = Vec::new();
    while let Ok(message) = receiver.try_recv() {
        messages.push((message.event, message.data));
    }
    messages
}

/// `notifications`표를 만들어진 순서대로 (에피소드, 종류, 상태)로 돌려줍니다.
fn notification_rows(store: &Store) -> Vec<(String, String, String)> {
    let conn = store.lock();
    let mut stmt = conn
        .prepare("SELECT episode, kind, status FROM notifications ORDER BY rowid")
        .expect("prepare");
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .expect("query")
        .map(|row| row.expect("row"))
        .collect()
}

fn woken(wake: &mut mpsc::Receiver<Wake>) -> bool {
    matches!(wake.try_recv(), Ok(Wake))
}

fn lineage_ids(store: &Store, session: &str, now: Timestamp) -> Vec<String> {
    store
        .session_detail(session, now)
        .expect("detail")
        .unwrap_or_else(|| panic!("{session} is not listed"))["lineage"]
        .as_array()
        .expect("an array")
        .iter()
        .map(|item| item["session_id"].as_str().expect("id").to_owned())
        .collect()
}

// ---- §1 대조 작업 ----

#[test]
fn an_unknown_live_session_is_created_from_the_heartbeat() {
    let hub = hub(1_800);
    let mac_b = host(MAC_B);
    let mut rx = hub.store.subscribe();
    let beat = at(T0 + 20);
    heartbeat(
        &hub.store,
        &mac_b,
        beat,
        vec![reported(PID, Some(T0), "found-1", Some("busy"))],
    );

    let row = session_row(&hub.store, "found-1", beat);
    assert_eq!(row["origin"], "heartbeat");
    assert_eq!(row["state"], "working", "busy → working");
    assert_eq!(row["display_state"], "working");
    assert_eq!(row["host"], "mac-b");
    assert_eq!(row["claude_pid"], PID);
    assert_eq!(
        row["proc_start"],
        format_proc_start_seconds(at(T0)).expect("a start")
    );
    assert_eq!(row["name"], "레지스트리 이름");
    assert_eq!(row["entrypoint"], "claude-desktop");
    assert_eq!(row["cwd"], "/Users/alice/working/apps/project-a");
    assert_eq!(row["project"], "~/working/apps/project-a");
    assert_eq!(
        row["started_at"],
        at(T0).to_string(),
        "started_at is the process start"
    );
    assert_eq!(row["last_event_at"], Value::Null, "no event has arrived");
    assert_eq!(row["state_since"], beat.to_string());
    assert_eq!(row["ended_at"], Value::Null);
    assert_eq!(row["acked"], false);
    assert_eq!(row["acked_at"], Value::Null);
    assert_eq!(row["lineage_kind"], Value::Null);
    assert_eq!(row["parent_session_id"], Value::Null);
    assert_eq!(row["missing_beats"], 0);

    // 세션 행이 생겼다는 `session` 메시지와 기기가 살아났다는 `host` 메시지가 나갑니다.
    let messages = drained(&mut rx);
    assert_eq!(
        messages.iter().map(|m| m.0).collect::<Vec<_>>(),
        ["session", "host"]
    );
    assert_eq!(
        serde_json::from_str::<Value>(&messages[0].1).expect("json"),
        row
    );

    // 이벤트로 알게 된 세션은 `events`이고 이벤트 시각이 적힙니다.
    ingest_at(
        &hub.store,
        &mac_b,
        &[envelope(
            1,
            "by-event",
            "SessionStart",
            json!({"source": "startup"}),
        )],
        beat,
    );
    let row = session_row(&hub.store, "by-event", beat);
    assert_eq!(row["origin"], "events");
    assert_eq!(row["last_event_at"], at(T0 + 1).to_string());
    assert_eq!(row["acked"], false);
}

#[test]
fn registry_status_maps_to_a_state_and_a_missing_start_falls_back_to_now() {
    let hub = hub(1_800);
    let mac_b = host(MAC_B);
    let beat = at(T0 + 20);
    heartbeat(
        &hub.store,
        &mac_b,
        beat,
        vec![
            reported(PID, Some(T0), "busy-1", Some("busy")),
            reported(PID + 1, Some(T0), "idle-1", Some("idle")),
            reported(PID + 2, Some(T0), "other-1", Some("waiting")),
            reported(PID + 3, Some(T0), "null-1", None),
            // 이름·디렉터리·진입점이 비어 있어도 만들어집니다.
            {
                let mut bare = reported(PID + 5, Some(T0), "bare-1", Some("idle"));
                bare.name = Some("  ".to_owned());
                bare.cwd = None;
                bare.entrypoint = None;
                bare
            },
        ],
    );
    let state = |session: &str| session_row(&hub.store, session, beat)["state"].clone();
    assert_eq!(state("busy-1"), "working");
    assert_eq!(state("idle-1"), "waiting_input");
    assert_eq!(
        state("other-1"),
        "starting",
        "an unknown status is starting"
    );
    assert_eq!(state("null-1"), "starting", "a missing status is starting");
    let bare = session_row(&hub.store, "bare-1", beat);
    assert_eq!(bare["name"], Value::Null, "a blank name is no name");
    assert_eq!(bare["cwd"], "");
    assert_eq!(bare["project"], Value::Null);
    assert_eq!(bare["entrypoint"], Value::Null);
}

#[test]
fn a_process_without_a_start_time_still_creates_the_session_with_the_hub_time() {
    let hub = hub(1_800);
    let mac_b = host(MAC_B);
    let beat = at(T0 + 20);
    heartbeat(
        &hub.store,
        &mac_b,
        beat,
        vec![reported(PID + 4, None, "nostart-1", Some("busy"))],
    );
    let row = session_row(&hub.store, "nostart-1", beat);
    assert_eq!(
        row["started_at"],
        beat.to_string(),
        "without a process start the hub time is used"
    );
    assert_eq!(row["proc_start"], Value::Null);
    assert_eq!(row["origin"], "heartbeat");
}

#[test]
fn the_registry_drives_a_discovered_session_until_its_first_event() {
    let hub = hub(1_800);
    let mac_b = host(MAC_B);
    let first = at(T0 + 20);
    heartbeat(
        &hub.store,
        &mac_b,
        first,
        vec![reported(PID, Some(T0), "s", Some("busy"))],
    );
    assert_eq!(session_row(&hub.store, "s", first)["state"], "working");

    // 같은 상태의 하트비트는 아무것도 바꾸지 않으므로 아무것도 알리지 않습니다.
    let mut rx = hub.store.subscribe();
    let same = at(T0 + 50);
    heartbeat(
        &hub.store,
        &mac_b,
        same,
        vec![reported(PID, Some(T0), "s", Some("busy"))],
    );
    assert!(drained(&mut rx).is_empty(), "nothing changed");
    assert_eq!(
        session_row(&hub.store, "s", same)["state_since"],
        first.to_string()
    );

    // 레지스트리 상태가 바뀌면 따라가고 `state_since`도 그때로 바뀝니다.
    let idle = at(T0 + 80);
    heartbeat(
        &hub.store,
        &mac_b,
        idle,
        vec![reported(PID, Some(T0), "s", Some("idle"))],
    );
    let row = session_row(&hub.store, "s", idle);
    assert_eq!(row["state"], "waiting_input");
    assert_eq!(row["state_since"], idle.to_string());
    assert_eq!(drained(&mut rx).len(), 1, "the change is published");

    // 첫 이벤트가 오면 이벤트가 상태를 지배합니다. (봉투의 시각은 `T0 + seq`입니다.)
    let event_at = at(T0 + 100);
    ingest_at(
        &hub.store,
        &mac_b,
        &[envelope(
            60,
            "s",
            "PermissionRequest",
            json!({"tool_name": "Bash"}),
        )],
        event_at,
    );
    let row = session_row(&hub.store, "s", event_at);
    assert_eq!(row["state"], "needs_approval");
    assert_eq!(row["state_since"], at(T0 + 60).to_string());
    assert_eq!(row["last_event_at"], at(T0 + 60).to_string());
    assert_eq!(row["origin"], "heartbeat", "where it came from is kept");
    assert_eq!(row["last_tool"], "Bash");

    // 그 뒤로는 레지스트리 상태를 따라가지 않습니다.
    let later = at(T0 + 130);
    heartbeat(
        &hub.store,
        &mac_b,
        later,
        vec![reported(PID, Some(T0), "s", Some("idle"))],
    );
    let row = session_row(&hub.store, "s", later);
    assert_eq!(row["state"], "needs_approval");
    assert_eq!(row["state_since"], at(T0 + 60).to_string());
}

#[test]
fn the_registry_name_fills_only_a_missing_name() {
    let hub = hub(1_800);
    let mac_b = host(MAC_B);
    let now = at(T0 + 20);
    ingest_at(
        &hub.store,
        &mac_b,
        &[
            envelope(
                1,
                "named",
                "SessionStart",
                json!({"source": "startup", "session_title": "이벤트 이름"}),
            ),
            with_process(
                2,
                "unnamed",
                "SessionStart",
                json!({"source": "startup"}),
                Some(PID + 1),
                Some(T0),
            ),
        ],
        now,
    );
    let beat = at(T0 + 40);
    heartbeat(
        &hub.store,
        &mac_b,
        beat,
        vec![
            reported(PID, Some(T0), "named", Some("idle")),
            reported(PID + 1, Some(T0), "unnamed", Some("idle")),
        ],
    );
    assert_eq!(
        session_row(&hub.store, "named", beat)["name"],
        "이벤트 이름",
        "a name from events is never overwritten"
    );
    assert_eq!(
        session_row(&hub.store, "unnamed", beat)["name"],
        "레지스트리 이름"
    );
    // 이벤트로 알게 된 세션의 상태는 레지스트리가 바꾸지 않습니다.
    assert_eq!(
        session_row(&hub.store, "unnamed", beat)["state"],
        "starting"
    );

    // 레지스트리 이름이 바뀌어도 이미 있는 이름은 덮어쓰지 않습니다.
    let mut renamed = reported(PID + 1, Some(T0), "unnamed", Some("idle"));
    renamed.name = Some("다른 이름".to_owned());
    let mut rx = hub.store.subscribe();
    let later = at(T0 + 70);
    heartbeat(
        &hub.store,
        &mac_b,
        later,
        vec![reported(PID, Some(T0), "named", Some("idle")), renamed],
    );
    assert_eq!(
        session_row(&hub.store, "unnamed", later)["name"],
        "레지스트리 이름"
    );
    assert!(
        drained(&mut rx).is_empty(),
        "an unchanged name publishes nothing"
    );
}

#[test]
fn a_session_continued_by_another_process_revives_its_dead_row() {
    let hub = hub(1_800);
    let mac_b = host(MAC_B);
    let start = at(T0 + 20);
    online(&hub.store, &mac_b, start);
    working_session(&hub.store, &mac_b, "s1", 1, start);
    let beat = at(T0 + MINUTE);
    heartbeat(&hub.store, &mac_b, beat, Vec::new());
    heartbeat(&hub.store, &mac_b, beat, Vec::new());
    assert_eq!(session_row(&hub.store, "s1", beat)["display_state"], "dead");
    assert!(matches!(
        hub.store.ack("s1", beat).expect("ack"),
        AckOutcome::Acked(_)
    ));
    let mut rx = hub.store.subscribe();

    // 다른 프로세스(pid 999)가 같은 세션 id를 보고합니다.
    let resumed = at(T0 + 2 * MINUTE);
    heartbeat(
        &hub.store,
        &mac_b,
        resumed,
        vec![reported(999, Some(T0 + MINUTE), "s1", Some("idle"))],
    );
    let row = session_row(&hub.store, "s1", resumed);
    assert_eq!(row["display_state"], "waiting_input", "the registry state");
    assert_eq!(row["state_since"], resumed.to_string());
    assert_eq!(row["claude_pid"], 999);
    assert_eq!(
        row["proc_start"],
        format_proc_start_seconds(at(T0 + MINUTE)).expect("a start")
    );
    assert_eq!(row["missing_beats"], 0);
    assert_eq!(row["ended_at"], Value::Null, "it is alive again");
    assert_eq!(row["end_reason"], Value::Null);
    assert_eq!(row["lineage_kind"], "resume");
    assert_eq!(row["acked"], false, "leaving dead clears the ack");
    assert_eq!(row["acked_at"], Value::Null);
    // 프로세스를 모른 채 죽은 세션의 마지막 프롬프트 앞부분은 그대로입니다.
    assert_eq!(row["last_prompt_excerpt"], "빌드해 줘");
    assert_eq!(
        all_rows(&hub.store, resumed).len(),
        1,
        "no duplicate row is created"
    );
    assert_eq!(
        drained(&mut rx).iter().map(|m| m.0).collect::<Vec<_>>(),
        ["session"],
        "the revived session is published"
    );

    // 같은 프로세스의 다음 하트비트는 아무것도 바꾸지 않습니다.
    heartbeat(
        &hub.store,
        &mac_b,
        at(T0 + 3 * MINUTE),
        vec![reported(999, Some(T0 + MINUTE), "s1", Some("idle"))],
    );
    assert!(drained(&mut rx).is_empty());

    // 살아 있는 행이 다른 프로세스를 보고하면 그 프로세스를 따라갑니다. 이미
    // `lineage_kind`가 있는 행은 그대로 둡니다.
    {
        let conn = hub.store.lock();
        conn.execute(
            "UPDATE sessions SET lineage_kind = 'clear' WHERE session_id = 's1'",
            [],
        )
        .expect("seed");
    }
    let moved = at(T0 + 4 * MINUTE);
    heartbeat(
        &hub.store,
        &mac_b,
        moved,
        vec![reported(1_001, Some(T0 + 3 * MINUTE), "s1", Some("busy"))],
    );
    let row = session_row(&hub.store, "s1", moved);
    assert_eq!(row["lineage_kind"], "clear");
    assert_eq!(
        row["claude_pid"], 1_001,
        "a live row follows the new process too"
    );
    assert_eq!(row["state"], "working");
    assert_eq!(
        all_rows(&hub.store, moved).len(),
        1,
        "still no duplicate row"
    );
}

#[test]
fn an_ended_row_is_revived_by_a_new_process_but_not_by_the_same_one() {
    let hub = hub(1_800);
    let mac_b = host(MAC_B);
    let start = at(T0 + 20);
    ingest_at(
        &hub.store,
        &mac_b,
        &[
            envelope(1, "done", "SessionStart", json!({"source": "startup"})),
            envelope(2, "done", "SessionEnd", json!({"reason": "other"})),
        ],
        start,
    );
    assert_eq!(
        session_row(&hub.store, "done", start)["display_state"],
        "ended"
    );

    // 같은 프로세스가 계속 그 세션 id를 보고합니다(끝난 뒤 남은 레지스트리 항목).
    // 끝난 세션을 다시 열지 않습니다.
    let same = at(T0 + 40);
    heartbeat(
        &hub.store,
        &mac_b,
        same,
        vec![reported(PID, Some(T0), "done", Some("idle"))],
    );
    let row = session_row(&hub.store, "done", same);
    assert_eq!(row["display_state"], "ended");
    assert_eq!(row["end_reason"], "other");
    assert_eq!(
        row["entrypoint"], "claude-desktop",
        "the entrypoint is still recorded"
    );

    // 다른 프로세스가 보고하면 이어 간 것으로 보고 살립니다.
    let resumed = at(T0 + 60);
    heartbeat(
        &hub.store,
        &mac_b,
        resumed,
        vec![reported(777, Some(T0 + 50), "done", Some("busy"))],
    );
    let row = session_row(&hub.store, "done", resumed);
    assert_eq!(row["display_state"], "working");
    assert_eq!(row["end_reason"], Value::Null);
    assert_eq!(row["ended_at"], Value::Null);
    assert_eq!(row["lineage_kind"], "resume");
    assert_eq!(row["claude_pid"], 777);
    assert_eq!(all_rows(&hub.store, resumed).len(), 1, "no duplicate row");
}

#[test]
fn a_session_id_that_belongs_to_another_host_is_left_alone() {
    let hub = hub(1_800);
    let mac_b = host(MAC_B);
    let mac_c = host(MAC_C);
    let start = at(T0 + 20);
    online(&hub.store, &mac_c, start);
    // 이름도 진입점도 없는 `mac-b`의 세션입니다.
    ingest_at(
        &hub.store,
        &mac_b,
        &[envelope(
            1,
            "on-mac-b",
            "SessionStart",
            json!({"source": "startup"}),
        )],
        start,
    );
    let before = session_row(&hub.store, "on-mac-b", start);
    let mut rx = hub.store.subscribe();

    // `mac-c`의 살아 있는 프로세스가 그 세션 id를 보고합니다.
    let beat = at(T0 + 40);
    heartbeat(
        &hub.store,
        &mac_c,
        beat,
        vec![reported(PID, Some(T0), "on-mac-b", Some("idle"))],
    );
    let after = session_row(&hub.store, "on-mac-b", beat);
    assert_eq!(after["host"], "mac-b", "it is not moved");
    assert_eq!(
        after["name"],
        Value::Null,
        "the registry name is not stored"
    );
    assert_eq!(after["entrypoint"], Value::Null);
    assert_eq!(after["state"], before["state"]);
    assert_eq!(after["state_since"], before["state_since"]);
    assert_eq!(
        after["last_event_at"], before["last_event_at"],
        "it is still owned by events on its host"
    );
    assert!(
        drained(&mut rx).is_empty(),
        "nothing about the session is published"
    );
    assert_eq!(
        all_rows(&hub.store, beat).len(),
        1,
        "no row is created for mac-c"
    );
}

#[test]
fn two_processes_reporting_one_session_id_do_not_flip_flop() {
    let hub = hub(1_800);
    let mac_b = host(MAC_B);
    let beat = at(T0 + 20);
    heartbeat(
        &hub.store,
        &mac_b,
        beat,
        vec![
            reported(PID, Some(T0), "shared", Some("idle")),
            reported(PID + 1, Some(T0), "shared", Some("busy")),
        ],
    );
    let first = session_row(&hub.store, "shared", beat);
    assert_eq!(first["claude_pid"], PID, "the first report is used");
    assert_eq!(first["state"], "waiting_input");
    assert_eq!(all_rows(&hub.store, beat).len(), 1, "one row, not two");

    // 보고 순서가 바뀌면 첫 것을 따라갑니다. 어느 쪽이 진짜인지 알 수 없을 때는
    // 행을 늘리는 것보다 낫습니다. 여전히 행은 하나입니다.
    let later = at(T0 + 50);
    heartbeat(
        &hub.store,
        &mac_b,
        later,
        vec![
            reported(PID + 1, Some(T0), "shared", Some("busy")),
            reported(PID, Some(T0), "shared", Some("idle")),
        ],
    );
    let row = session_row(&hub.store, "shared", later);
    assert_eq!(row["claude_pid"], PID + 1);
    assert_eq!(all_rows(&hub.store, later).len(), 1);
}

#[test]
fn a_heartbeat_created_session_is_dead_after_exactly_two_missing_beats() {
    let hub = hub(1_800);
    let mac_b = host(MAC_B);
    let first = at(T0 + 20);
    heartbeat(
        &hub.store,
        &mac_b,
        first,
        vec![reported(PID, Some(T0), "h1", Some("busy"))],
    );

    // 1회: 아직 죽지 않습니다.
    let second = at(T0 + 50);
    heartbeat(&hub.store, &mac_b, second, Vec::new());
    let row = session_row(&hub.store, "h1", second);
    assert_eq!(row["display_state"], "working");
    assert_eq!(row["missing_beats"], 1);

    // 2회 연속: 죽었습니다. 이벤트가 없어 "마지막으로 살아 있었던" 때는 바로 앞의
    // 하트비트입니다.
    let third = at(T0 + 80);
    heartbeat(&hub.store, &mac_b, third, Vec::new());
    let row = session_row(&hub.store, "h1", third);
    assert_eq!(row["display_state"], "dead");
    assert_eq!(row["state"], "dead");
    assert_eq!(row["missing_beats"], 2);
    assert_eq!(row["state_since"], second.to_string());
    assert_eq!(row["ended_at"], third.to_string());
    assert_eq!(row["last_event_at"], Value::Null, "still no event");

    // 죽은 세션은 더 세지 않습니다.
    heartbeat(&hub.store, &mac_b, at(T0 + 110), Vec::new());
    assert_eq!(
        session_row(&hub.store, "h1", at(T0 + 110))["missing_beats"],
        2
    );

    // 같은 프로세스가 다시 보고되면(거짓 판정이었던 경우) 레지스트리 상태로
    // 살아납니다.
    let back = at(T0 + 140);
    heartbeat(
        &hub.store,
        &mac_b,
        back,
        vec![reported(PID, Some(T0), "h1", Some("idle"))],
    );
    let row = session_row(&hub.store, "h1", back);
    assert_eq!(row["display_state"], "waiting_input");
    assert_eq!(row["missing_beats"], 0);
    assert_eq!(row["ended_at"], Value::Null);
    assert_eq!(row["state_since"], back.to_string());
}

#[test]
fn a_discovered_session_survives_a_restart() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("ccwatch").join("hub.db");
    let mac_b = host(MAC_B);
    let beat = at(T0 + 20);
    {
        let store = Store::open(&path, Duration::seconds(1_800)).expect("open");
        heartbeat(
            &store,
            &mac_b,
            beat,
            vec![reported(PID, Some(T0), "h1", Some("idle"))],
        );
    }
    // 같은 파일로 다시 엽니다(허브 재시작). 출처와 "아직 이벤트 없음"이 보존됩니다.
    let store = Store::open(&path, Duration::seconds(1_800)).expect("reopen");
    let row = session_row(&store, "h1", beat);
    assert_eq!(row["origin"], "heartbeat");
    assert_eq!(row["last_event_at"], Value::Null);
    // 레지스트리 상태를 계속 따라갑니다.
    let later = at(T0 + 50);
    heartbeat(
        &store,
        &mac_b,
        later,
        vec![reported(PID, Some(T0), "h1", Some("busy"))],
    );
    assert_eq!(session_row(&store, "h1", later)["state"], "working");
}

// ---- §2 확인함 ----

#[test]
fn ack_marks_dead_and_errored_sessions_and_sorts_them_after_waiting_input() {
    let hub = hub(1_800);
    let mac_b = host(MAC_B);
    let start = at(T0 + 20);
    online(&hub.store, &mac_b, start);
    working_session(&hub.store, &mac_b, "live", 1, start);
    // `dead-1`은 다른 프로세스(4242)에서 돌다 사라질 세션입니다.
    ingest_at(
        &hub.store,
        &mac_b,
        &[
            with_process(
                3,
                "dead-1",
                "SessionStart",
                json!({"source": "startup"}),
                Some(4_242),
                Some(T0),
            ),
            with_process(
                4,
                "dead-1",
                "UserPromptSubmit",
                json!({"prompt_excerpt": "빌드해 줘"}),
                Some(4_242),
                Some(T0),
            ),
            envelope(
                5,
                "err-1",
                "StopFailure",
                json!({"error": "model_not_found"}),
            ),
            envelope(6, "wait", "Stop", json!({})),
        ],
        start,
    );
    // 한 시간 전에 입력을 기다리기 시작한 세션입니다(유휴로 보입니다).
    let mut stale = with_process(100, "idle-1", "Stop", json!({}), None, None);
    stale.ts = at(T0 - 60 * MINUTE);
    ingest_at(&hub.store, &mac_b, &[stale], start);
    // `live`의 프로세스는 살아 있고 `dead-1`의 프로세스는 두 번 연속 없습니다.
    let beat = at(T0 + MINUTE);
    heartbeat(&hub.store, &mac_b, beat, vec![process(PID, at(T0))]);
    heartbeat(&hub.store, &mac_b, beat, vec![process(PID, at(T0))]);
    let now = at(T0 + MINUTE);
    assert_eq!(
        session_row(&hub.store, "dead-1", now)["display_state"],
        "dead"
    );
    assert_eq!(
        listed_ids(&hub.store, now, false),
        ["err-1", "dead-1", "live", "wait", "idle-1"],
        "승인 대기 → 오류 → 죽음 → 작업 중 → 입력 대기 → 유휴"
    );

    // 살아 있는 세션과 없는 세션은 확인할 수 없습니다.
    assert!(matches!(
        hub.store.ack("live", now).expect("a result"),
        AckOutcome::NotDeadOrErrored(state) if state == "working"
    ));
    assert!(matches!(
        hub.store.ack("nope", now).expect("a result"),
        AckOutcome::NotFound
    ));
    assert_eq!(
        session_row(&hub.store, "live", now)["acked"],
        false,
        "a refused ack changes nothing"
    );

    // 죽은 세션을 확인합니다.
    let mut rx = hub.store.subscribe();
    let AckOutcome::Acked(acked) = hub.store.ack("dead-1", now).expect("a result") else {
        panic!("a dead session can be acked");
    };
    assert_eq!(acked["acked"], true);
    assert_eq!(acked["acked_at"], now.to_string());
    let messages = drained(&mut rx);
    assert_eq!(
        messages.iter().map(|m| m.0).collect::<Vec<_>>(),
        ["session"],
        "the ack is published"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&messages[0].1).expect("json"),
        acked
    );

    // 확인한 죽음은 입력 대기 뒤·유휴 앞으로 갑니다.
    assert_eq!(
        listed_ids(&hub.store, now, false),
        ["err-1", "live", "wait", "dead-1", "idle-1"]
    );

    // 다시 확인해도 시각은 그대로이고 아무것도 알리지 않습니다.
    let again = at(T0 + 2 * MINUTE);
    let AckOutcome::Acked(acked) = hub.store.ack("dead-1", again).expect("a result") else {
        panic!("idempotent");
    };
    assert_eq!(
        acked["acked_at"],
        now.to_string(),
        "the first ack time is kept"
    );
    assert!(drained(&mut rx).is_empty(), "nothing changed");

    // 오류도 확인할 수 있고, 새 이벤트가 오면 확인이 풀립니다.
    assert!(matches!(
        hub.store.ack("err-1", again).expect("a result"),
        AckOutcome::Acked(_)
    ));
    assert_eq!(session_row(&hub.store, "err-1", again)["acked"], true);
    assert_eq!(
        listed_ids(&hub.store, again, false),
        ["live", "wait", "err-1", "dead-1", "idle-1"],
        "confirmed dead and errored rows sit together after waiting_input"
    );
    let next = at(T0 + 3 * MINUTE);
    ingest_at(
        &hub.store,
        &mac_b,
        &[envelope(7, "err-1", "UserPromptSubmit", json!({}))],
        next,
    );
    let row = session_row(&hub.store, "err-1", next);
    assert_eq!(row["display_state"], "working");
    assert_eq!(row["acked"], false, "a new event clears the ack");
    assert_eq!(row["acked_at"], Value::Null);
}

// ---- §3 세션 상세 ----

#[test]
fn session_detail_lists_the_lineage_in_both_directions() {
    let hub = hub(1_800);
    let mac_b = host(MAC_B);
    let start = at(T0 + 20);
    online(&hub.store, &mac_b, start);
    // A(pid 100)에서 `/clear`로 B(pid 100)가 시작됩니다.
    ingest_at(
        &hub.store,
        &mac_b,
        &[with_process(
            1,
            "A",
            "SessionStart",
            json!({"source": "startup", "session_title": "루트"}),
            Some(100),
            Some(T0),
        )],
        start,
    );
    let second = at(T0 + 30);
    ingest_at(
        &hub.store,
        &mac_b,
        &[with_process(
            2,
            "B",
            "SessionStart",
            json!({"source": "clear"}),
            Some(100),
            Some(T0),
        )],
        second,
    );
    // A가 다른 프로세스(pid 300)에서 이어 갑니다.
    let resumed = at(T0 + 40);
    heartbeat(
        &hub.store,
        &mac_b,
        resumed,
        vec![reported(300, Some(T0 + 35), "A", Some("busy"))],
    );
    // 그 프로세스에서 compact로 C가 시작됩니다. 부모는 살아 있던 A입니다.
    let third = at(T0 + 50);
    ingest_at(
        &hub.store,
        &mac_b,
        &[with_process(
            3,
            "C",
            "SessionStart",
            json!({"source": "compact"}),
            Some(300),
            Some(T0 + 35),
        )],
        third,
    );
    let now = at(T0 + MINUTE);
    assert_eq!(
        lineage_ids(&hub.store, "A", now),
        ["A", "B", "C"],
        "the session, then its descendants oldest first"
    );
    assert_eq!(lineage_ids(&hub.store, "B", now), ["A", "B"]);
    assert_eq!(lineage_ids(&hub.store, "C", now), ["A", "C"]);

    // 항목의 모양입니다.
    let detail = hub
        .store
        .session_detail("C", now)
        .expect("detail")
        .expect("listed");
    assert_eq!(detail["session_id"], "C");
    assert_eq!(detail["parent_session_id"], "A");
    assert_eq!(detail["lineage_kind"], "compact");
    assert_eq!(
        detail["lineage"][0],
        json!({
            "session_id": "A",
            "name": "루트",
            "state": "ended",
            "lineage_kind": "resume",
            "started_at": start.to_string(),
            "ended_at": third.to_string(),
        })
    );
    assert_eq!(detail["lineage"][1]["lineage_kind"], "compact");
    // 목록의 한 행과 같은 모양에 세 가지가 더해집니다.
    let list_row = session_row(&hub.store, "C", now);
    for (key, value) in list_row.as_object().expect("an object") {
        assert_eq!(&detail[key], value, "{key}");
    }
    assert_eq!(detail["host"], "mac-b");
    assert_eq!(detail["host_info"]["name"], "mac-b");
    assert_eq!(detail["host_info"]["status"], "online");
    assert_eq!(detail["resume_command"], "ssh mac-b 'claude --resume C'");

    // 없는 세션입니다.
    assert!(
        hub.store
            .session_detail("nope", now)
            .expect("no error")
            .is_none()
    );

    // 순환: A의 부모를 C로 바꿉니다(A → C → A). 반복되는 id에서 멈춥니다.
    {
        let conn = hub.store.lock();
        conn.execute(
            "UPDATE sessions SET parent_session_id = 'C' WHERE session_id = 'A'",
            [],
        )
        .expect("seed the cycle");
    }
    let lineage = lineage_ids(&hub.store, "A", now);
    assert_eq!(lineage.len(), 3, "{lineage:?}");
    let unique: HashSet<&str> = lineage.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), 3, "no id is listed twice: {lineage:?}");
}

#[test]
fn the_lineage_is_capped_at_fifty_sessions() {
    let hub = hub(1_800);
    let mac_b = host(MAC_B);
    let start = at(T0 + 20);
    // 같은 프로세스에서 60번 `/clear`로 이어진 사슬입니다.
    for seq in 1..=60_u64 {
        let source = if seq == 1 { "startup" } else { "clear" };
        ingest_at(
            &hub.store,
            &mac_b,
            &[envelope(
                seq,
                &format!("chain-{seq}"),
                "SessionStart",
                json!({"source": source}),
            )],
            start,
        );
    }
    let now = at(T0 + MINUTE);
    let lineage = lineage_ids(&hub.store, "chain-60", now);
    assert_eq!(lineage.len(), 50);
    // 가까운 49개의 조상과 그 세션 자신입니다. 먼 조상 10개는 잘립니다.
    assert_eq!(lineage[0], "chain-11");
    assert_eq!(lineage[48], "chain-59");
    assert_eq!(lineage[49], "chain-60");
}

#[test]
fn session_events_are_newest_first_and_paged_with_only_the_whitelisted_fields() {
    let hub = hub(1_800);
    let mac_b = host(MAC_B);
    let start = at(T0 + 20);
    ingest_at(
        &hub.store,
        &mac_b,
        &[
            envelope(
                1,
                "s1",
                "SessionStart",
                json!({"source": "startup", "model": "m"}),
            ),
            envelope(
                2,
                "s1",
                "UserPromptSubmit",
                json!({"prompt_excerpt": "앞부분", "permission_mode": "default", "prompt_id": "p-1"}),
            ),
            envelope(
                3,
                "s1",
                "PreToolUse",
                json!({"tool_name": "Bash", "tool_input": {"command": "SECRET"}}),
            ),
            envelope(4, "s1", "StopFailure", json!({"error": "model_not_found"})),
            envelope(
                5,
                "s1",
                "Notification",
                json!({"notification_type": "permission_prompt", "message": "알림 글"}),
            ),
        ],
        start,
    );
    // 다른 세션의 이벤트는 섞이지 않습니다.
    ingest_at(
        &hub.store,
        &mac_b,
        &[envelope(10, "other", "Stop", json!({}))],
        start,
    );

    let seqs = |page: &[Value]| -> Vec<i64> {
        page.iter()
            .map(|event| event["seq"].as_i64().expect("a seq"))
            .collect()
    };
    let page = hub
        .store
        .session_events("s1", None, 2)
        .expect("events")
        .expect("listed");
    assert_eq!(seqs(&page.events), [5, 4], "newest first");
    assert_eq!(page.next_before_seq, Some(4));

    let next = hub
        .store
        .session_events("s1", page.next_before_seq, 2)
        .expect("events")
        .expect("listed");
    assert_eq!(seqs(&next.events), [3, 2]);
    assert_eq!(next.next_before_seq, Some(2));
    let last = hub
        .store
        .session_events("s1", next.next_before_seq, 2)
        .expect("events")
        .expect("listed");
    assert_eq!(seqs(&last.events), [1]);
    assert_eq!(last.next_before_seq, None, "nothing older");

    // 쪽이 딱 맞아떨어져도 더 없으면 `next_before_seq`는 없습니다.
    let exact = hub
        .store
        .session_events("s1", None, 5)
        .expect("events")
        .expect("listed");
    assert_eq!(exact.events.len(), 5);
    assert_eq!(exact.next_before_seq, None);

    // 허용 목록의 필드만 나갑니다. `model`·`permission_mode`·`prompt_id`·`message`·
    // `tool_input`은 `data`에 있지만 목록에 없습니다.
    let text = serde_json::to_string(&exact.events).expect("serializable");
    for never in [
        "SECRET",
        "tool_input",
        "permission_mode",
        "prompt_id",
        "알림 글",
        "\"model\"",
    ] {
        assert!(!text.contains(never), "{never} leaked: {text}");
    }
    let by_seq = |seq: i64| {
        exact
            .events
            .iter()
            .find(|event| event["seq"] == seq)
            .cloned()
            .unwrap_or_else(|| panic!("{seq} is missing"))
    };
    let notification = by_seq(5);
    let mut keys: Vec<String> = notification
        .as_object()
        .expect("an object")
        .keys()
        .cloned()
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "agent_type",
            "error",
            "event",
            "notification_type",
            "prompt_excerpt",
            "prompt_kind",
            "reason",
            "received_at",
            "seq",
            "source",
            "tool_name",
            "ts",
        ]
    );
    assert_eq!(by_seq(5)["notification_type"], "permission_prompt");
    assert_eq!(
        by_seq(5)["tool_name"],
        Value::Null,
        "absent fields are null"
    );
    assert_eq!(by_seq(4)["error"], "model_not_found");
    assert_eq!(by_seq(3)["tool_name"], "Bash");
    assert_eq!(by_seq(2)["prompt_excerpt"], "앞부분");
    assert_eq!(by_seq(1)["source"], "startup");
    assert_eq!(by_seq(5)["event"], "Notification");
    assert_eq!(by_seq(5)["ts"], at(T0 + 5).to_string());
    assert_eq!(by_seq(5)["received_at"], start.to_string(), "hub time");

    // 없는 세션입니다.
    assert!(
        hub.store
            .session_events("nope", None, 200)
            .expect("no error")
            .is_none()
    );
}

#[test]
fn the_project_filter_lists_every_project_including_ended_sessions() {
    let hub = hub(1_800);
    let mac_b = host(MAC_B);
    let start = at(T0 + 20);
    ingest_at(
        &hub.store,
        &mac_b,
        &[envelope(
            1,
            "live",
            "SessionStart",
            json!({"source": "startup"}),
        )],
        start,
    );
    let ended = |seq: u64, session: &str, cwd: &str| {
        let mut envelope = with_process(
            seq,
            session,
            "SessionEnd",
            json!({"reason": "other"}),
            None,
            None,
        );
        envelope.cwd = cwd.to_owned();
        envelope
    };
    ingest_at(
        &hub.store,
        &mac_b,
        &[
            ended(2, "done", "/Users/alice/Documents/Reports/2026"),
            ended(3, "docs", "/Users/alice/Documents/Notes"),
            ended(4, "outside", "/opt/srv/app"),
        ],
        start,
    );
    // 끝난 세션은 기본 목록에 없지만 프로젝트 선택지에는 있습니다. 순서는
    // 데이터베이스의 글자순입니다(화면이 도메인별로 다시 묶습니다).
    assert_eq!(listed_ids(&hub.store, start, false), ["live"]);
    assert_eq!(
        hub.store.projects().expect("projects"),
        [
            "opt/srv",
            "~/Documents/Notes",
            "~/Documents/Reports",
            "~/working/apps/project-a",
        ]
    );
}

// ---- §5 알림 행 ----

#[test]
fn entering_errored_queues_one_alert_and_old_backlog_queues_none() {
    let AlertHub {
        store,
        mut wake,
        _dir,
    } = alerting_hub(1_800, true);
    let mac_b = host(MAC_B);
    let now = at(T0 + MINUTE);
    online(&store, &mac_b, now);
    ingest_at(
        &store,
        &mac_b,
        &[envelope(
            1,
            "s1",
            "StopFailure",
            json!({"error": "model_not_found"}),
        )],
        now,
    );
    assert_eq!(
        notification_rows(&store),
        [(
            format!("errored:s1:{}", at(T0 + 1)),
            "errored".to_owned(),
            "pending".to_owned()
        )]
    );
    assert!(woken(&mut wake), "the sender is woken");

    // 상태가 풀렸다가 다시 오류가 되면 새 에피소드입니다.
    ingest_at(
        &store,
        &mac_b,
        &[
            envelope(2, "s1", "UserPromptSubmit", json!({})),
            envelope(3, "s1", "StopFailure", json!({"error": "api_error"})),
        ],
        now,
    );
    assert_eq!(notification_rows(&store).len(), 2);
    assert!(woken(&mut wake));

    // 한 시간 넘게 오래된 이벤트(긴 정전 뒤에 들어온 밀린 spool)는 알리지 않습니다.
    let mut old = envelope(10, "old", "StopFailure", json!({"error": "api_error"}));
    old.ts = at(T0 - 2 * 60 * MINUTE);
    ingest_at(&store, &mac_b, &[old], now);
    assert_eq!(
        notification_rows(&store).len(),
        2,
        "a backlog is not alerted"
    );
    assert!(!woken(&mut wake));
    // 경계: 딱 한 시간은 아직 알립니다.
    let mut edge = envelope(11, "edge", "StopFailure", json!({"error": "api_error"}));
    edge.ts = Timestamp::from_unix_secs(T0 + MINUTE - 3_600).expect("valid");
    ingest_at(&store, &mac_b, &[edge], now);
    let rows = notification_rows(&store);
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(rows[2].0.starts_with("errored:edge:"));
    assert!(woken(&mut wake));
    drop(_dir);

    // 알림이 꺼진 저장소는 행을 만들지 않습니다.
    let quiet = hub(1_800);
    let quiet_mac_b = host(MAC_B);
    online(&quiet.store, &quiet_mac_b, now);
    ingest_at(
        &quiet.store,
        &quiet_mac_b,
        &[envelope(
            1,
            "s1",
            "StopFailure",
            json!({"error": "api_error"}),
        )],
        now,
    );
    assert!(notification_rows(&quiet.store).is_empty());
    assert_eq!(quiet.store.approval_alerts(now).expect("off"), 0);
}

#[test]
fn death_and_offline_queue_one_alert_each_and_recovery_follows_a_sent_offline() {
    let AlertHub {
        store, mut wake, ..
    } = alerting_hub(1_800, true);
    let mac_b = host(MAC_B);
    let start = at(T0 + 20);
    online(&store, &mac_b, start);
    working_session(&store, &mac_b, "s1", 1, start);
    let beat = at(T0 + MINUTE);
    heartbeat(&store, &mac_b, beat, Vec::new());
    assert!(
        notification_rows(&store).is_empty(),
        "one missing beat is not death"
    );
    heartbeat(&store, &mac_b, beat, Vec::new());
    assert_eq!(
        notification_rows(&store),
        [(
            format!("dead:s1:{}", at(T0 + 2)),
            "dead".to_owned(),
            "pending".to_owned()
        )]
    );
    assert!(woken(&mut wake));
    // 죽은 세션은 다시 세지 않으므로 행도 하나입니다.
    heartbeat(&store, &mac_b, beat, Vec::new());
    assert_eq!(notification_rows(&store).len(), 1);

    // 기기가 끊깁니다. 에피소드 키는 마지막 하트비트의 시각입니다.
    assert_eq!(
        store
            .mark_offline_hosts(at(T0 + MINUTE + 91), OFFLINE_AFTER)
            .expect("sweep"),
        1
    );
    let offline = format!("offline:mac-b:{beat}");
    assert_eq!(
        notification_rows(&store)[1],
        (offline.clone(), "offline".to_owned(), "pending".to_owned())
    );
    assert!(woken(&mut wake));
    assert_eq!(
        store
            .mark_offline_hosts(at(T0 + 200), OFFLINE_AFTER)
            .expect("sweep"),
        0,
        "once is enough"
    );

    // 다시 연결돼도, 끊김을 아직 보내지 않았으면 "다시 연결됨"이 없습니다.
    heartbeat(&store, &mac_b, at(T0 + 3 * MINUTE), Vec::new());
    assert_eq!(notification_rows(&store).len(), 2);
    // 속도 제한으로 생략된 끊김도 마찬가지입니다.
    store
        .record_alert(&offline, AlertResult::Suppressed, at(T0 + 3 * MINUTE))
        .expect("record");
    let fourth = at(T0 + 4 * MINUTE);
    heartbeat(&store, &mac_b, fourth, Vec::new());
    assert_eq!(notification_rows(&store).len(), 2);

    // 끊김을 보낸 뒤에 다시 끊기고 연결되면 "기기 다시 연결됨"이 큐에 들어갑니다.
    assert_eq!(
        store
            .mark_offline_hosts(at(T0 + 5 * MINUTE + 91), OFFLINE_AFTER)
            .expect("sweep"),
        1
    );
    let second_offline = format!("offline:mac-b:{fourth}");
    assert_eq!(notification_rows(&store)[2].0, second_offline);
    store
        .record_alert(
            &second_offline,
            AlertResult::Sent { attempts: 1 },
            at(T0 + 5 * MINUTE),
        )
        .expect("record");
    let reconnected = at(T0 + 6 * MINUTE);
    heartbeat(&store, &mac_b, reconnected, Vec::new());
    assert_eq!(
        notification_rows(&store)[3],
        (
            format!("online:mac-b:{reconnected}"),
            "online".to_owned(),
            "pending".to_owned()
        )
    );
    assert!(woken(&mut wake));
}

#[test]
fn recovery_off_queues_no_online_alert() {
    let AlertHub { store, .. } = alerting_hub(1_800, false);
    let mac_b = host(MAC_B);
    let start = at(T0 + 20);
    online(&store, &mac_b, start);
    working_session(&store, &mac_b, "s1", 1, start);
    let beat = at(T0 + MINUTE);
    heartbeat(&store, &mac_b, beat, Vec::new());
    heartbeat(&store, &mac_b, beat, Vec::new());
    assert_eq!(
        store
            .mark_offline_hosts(at(T0 + MINUTE + 91), OFFLINE_AFTER)
            .expect("sweep"),
        1
    );
    let offline = format!("offline:mac-b:{beat}");
    store
        .record_alert(&offline, AlertResult::Sent { attempts: 1 }, beat)
        .expect("record");
    heartbeat(&store, &mac_b, at(T0 + 3 * MINUTE), Vec::new());
    let rows = notification_rows(&store);
    assert!(
        rows.iter().all(|row| row.1 != "online"),
        "recovery is opt-in: {rows:?}"
    );
}

#[test]
fn an_approval_alert_fires_once_the_threshold_passes_and_not_after_a_change() {
    let AlertHub {
        store,
        mut wake,
        _dir,
    } = alerting_hub(300, true);
    let mac_b = host(MAC_B);
    let now = at(T0 + MINUTE);
    online(&store, &mac_b, now);
    // s1은 지금부터 승인을 기다립니다. s2는 승인을 기다리다 풀렸습니다.
    ingest_at(
        &store,
        &mac_b,
        &[
            envelope(1, "s1", "PermissionRequest", json!({"tool_name": "Bash"})),
            envelope(2, "s2", "PermissionRequest", json!({"tool_name": "Edit"})),
            envelope(3, "s2", "PostToolUse", json!({"tool_name": "Edit"})),
        ],
        now,
    );
    // state_since는 봉투의 시각(T0 + 1초)입니다. 임계값은 그로부터 5분입니다.
    let threshold = T0 + 1 + 300;
    assert_eq!(
        store.approval_alerts(at(threshold - 1)).expect("check"),
        0,
        "not before approval_after"
    );
    assert!(notification_rows(&store).is_empty());
    assert!(!woken(&mut wake));

    assert_eq!(store.approval_alerts(at(threshold)).expect("check"), 1);
    assert_eq!(
        notification_rows(&store),
        [(
            format!("approval:s1:{}", at(T0 + 1)),
            "approval".to_owned(),
            "pending".to_owned()
        )]
    );
    assert!(woken(&mut wake));
    // 다시 봐도 한 번입니다.
    assert_eq!(
        store
            .approval_alerts(at(threshold + MINUTE))
            .expect("check"),
        0
    );
    assert!(
        !woken(&mut wake),
        "nothing new, nothing to wake the sender for"
    );

    // s1이 승인되고 다시 기다리면 다른 에피소드입니다.
    let round2 = at(T0 + 10 * MINUTE);
    ingest_at(
        &store,
        &mac_b,
        &[
            envelope(4, "s1", "PostToolUse", json!({"tool_name": "Bash"})),
            envelope(
                5,
                "s1",
                "PermissionRequest",
                json!({"tool_name": "WebFetch"}),
            ),
        ],
        round2,
    );
    let threshold2 = T0 + 5 + 300;
    assert_eq!(store.approval_alerts(at(threshold2 - 1)).expect("check"), 0);
    assert_eq!(store.approval_alerts(at(threshold2)).expect("check"), 1);
    assert_eq!(notification_rows(&store).len(), 2);
    drop(_dir);
}

#[test]
fn approval_alerts_skip_offline_hosts_and_old_backlog() {
    let AlertHub { store, .. } = alerting_hub(300, true);
    let mac_b = host(MAC_B);
    let mac_c = host(MAC_C);
    let now = at(T0 + MINUTE);
    online(&store, &mac_b, now);
    // 하트비트가 한 번도 없는 `mac-c`는 `offline`입니다.
    let mut on_mac_c = [envelope(
        1,
        "on-mac-c",
        "PermissionRequest",
        json!({"tool_name": "Bash"}),
    )];
    for envelope in &mut on_mac_c {
        envelope.host = MAC_C.to_owned();
    }
    store
        .ingest(
            &mac_c,
            &IngestBody {
                host: MAC_C.to_owned(),
                events: on_mac_c.to_vec(),
            },
            now,
        )
        .expect("ingest");
    // 세 시간 전부터 기다려온 옛 이벤트입니다(임계값을 넘은 지 오래됐습니다).
    let mut old = envelope(2, "old", "PermissionRequest", json!({"tool_name": "Bash"}));
    old.ts = at(T0 - 3 * 60 * MINUTE);
    ingest_at(&store, &mac_b, &[old], now);
    // 방금 시작된 승인 대기입니다.
    ingest_at(
        &store,
        &mac_b,
        &[envelope(
            3,
            "fresh",
            "PermissionRequest",
            json!({"tool_name": "Bash"}),
        )],
        now,
    );
    // `fresh`는 T0 + 3초부터 기다리므로 임계값은 T0 + 303초입니다.
    assert_eq!(
        store.approval_alerts(at(T0 + 6 * MINUTE)).expect("check"),
        1
    );
    let rows = notification_rows(&store);
    assert_eq!(rows.len(), 1);
    assert!(rows[0].0.starts_with("approval:fresh:"), "{rows:?}");

    // `mac-c`가 다시 연락되면 그때 알립니다.
    online(&store, &mac_c, at(T0 + 7 * MINUTE));
    assert_eq!(
        store
            .approval_alerts(at(T0 + 7 * MINUTE + 30))
            .expect("check"),
        1
    );
    let rows = notification_rows(&store);
    assert_eq!(rows.len(), 2);
    assert!(rows[1].0.starts_with("approval:on-mac-c:"), "{rows:?}");
}

#[test]
fn alert_rows_are_kept_for_ninety_days() {
    let AlertHub { store, .. } = alerting_hub(1_800, true);
    let mac_b = host(MAC_B);
    let start = at(T0 + 20);
    online(&store, &mac_b, start);
    working_session(&store, &mac_b, "s1", 1, start);
    heartbeat(&store, &mac_b, start, Vec::new());
    heartbeat(&store, &mac_b, start, Vec::new());
    assert_eq!(notification_rows(&store).len(), 1);
    let thirty_days = Duration::days(30);
    let ninety_days = Duration::days(90);
    let report = store
        .retain(at(T0 + 89 * DAY), thirty_days, ninety_days)
        .expect("retain");
    assert_eq!(report.notifications_deleted, 0);
    let report = store
        .retain(at(T0 + 91 * DAY), thirty_days, ninety_days)
        .expect("retain");
    assert_eq!(report.notifications_deleted, 1);
    assert!(notification_rows(&store).is_empty());
}

#[test]
fn a_summary_row_never_collides_with_an_older_one() {
    let AlertHub {
        store, mut wake, ..
    } = alerting_hub(1_800, true);
    // 요약 여섯 개가 이미 보내졌고, 그 뒤에 생략된 알림 셋이 있습니다(rowid 7·8·9).
    {
        let conn = store.lock();
        for index in 1..=6 {
            conn.execute(
                "INSERT INTO notifications (episode, kind, created_at, status)
                 VALUES (?1, 'summary', 't', 'sent')",
                [format!("summary:{index}")],
            )
            .expect("a sent summary row");
        }
        for index in 0..3 {
            conn.execute(
                "INSERT INTO notifications (episode, kind, created_at, status)
                 VALUES (?1, 'dead', 't', 'suppressed')",
                [format!("dead:s{index}:t")],
            )
            .expect("a suppressed alert");
        }
    }
    assert!(
        store.needs_summary().expect("a check"),
        "three alerts await a summary"
    );

    // "지금까지의 요약 수"(6)를 키로 쓰면 이미 있는 `summary:6`과 겹쳐 넣지 못합니다.
    // 키는 요약이 다루는 마지막 생략 행의 rowid라 늘 새 것입니다.
    store.queue_summary(at(T0)).expect("a summary is queued");
    assert_eq!(
        notification_rows(&store)[9],
        (
            "summary:9".to_owned(),
            "summary".to_owned(),
            "pending".to_owned()
        )
    );
    assert!(woken(&mut wake), "the sender is woken");
    assert!(
        !store.needs_summary().expect("a check"),
        "one summary is in flight"
    );
    // 보내기 전 글은 앞의 세 생략 행을 셉니다.
    let pending = store.pending_alerts(10, at(T0)).expect("pending");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].message.title, "알림 3건을 생략했습니다");

    // 보낸 뒤에도 알림 기록은 같은 수를 보여 줍니다. 기준은 자기 앞의 마지막으로 보낸
    // 요약이라, 다 보낸 요약 행을 읽을 때 0이 되면 안 됩니다.
    store
        .record_alert("summary:9", AlertResult::Sent { attempts: 1 }, at(T0))
        .expect("record");
    let history = store.notifications_json(50).expect("the history");
    let summary = history
        .iter()
        .find(|row| row["episode"] == "summary:9")
        .expect("the summary row");
    assert_eq!(summary["status"], "sent");
    assert_eq!(summary["suppressed"], 3);
    assert!(!store.needs_summary().expect("a check"), "nothing new");

    // 요약이 보내진 뒤에 생략이 하나 더 생기면(rowid 11) 다음 요약의 키는 그 행입니다.
    {
        let conn = store.lock();
        conn.execute(
            "INSERT INTO notifications (episode, kind, created_at, status)
             VALUES ('errored:s9:t', 'errored', 't', 'suppressed')",
            [],
        )
        .expect("another suppressed alert");
    }
    store
        .queue_summary(at(T0))
        .expect("a second summary is queued");
    let rows = notification_rows(&store);
    assert_eq!(rows.len(), 12);
    assert_eq!(
        rows[11],
        (
            "summary:11".to_owned(),
            "summary".to_owned(),
            "pending".to_owned()
        )
    );
}

// ---- 읽기 모양 ----

#[test]
fn session_json_carries_the_ack_the_origin_and_a_null_last_event_time() {
    let hub = hub(1_800);
    let mac_b = host(MAC_B);
    let now = at(T0 + MINUTE);
    heartbeat(
        &hub.store,
        &mac_b,
        now,
        vec![reported(PID, Some(T0), "h1", Some("idle"))],
    );
    let row = session_row(&hub.store, "h1", now);
    for key in [
        "acked",
        "origin",
        "last_event_at",
        "acked_at",
        "session_id",
        "display_state",
        "state",
        "host",
        "project",
        "entrypoint",
        "lineage_kind",
        "started_at",
        "ended_at",
        "state_since",
    ] {
        assert!(row.get(key).is_some(), "{key} is missing from the row");
    }
    assert_eq!(row["origin"], "heartbeat");
    assert_eq!(row["last_event_at"], Value::Null);
    // 하트비트로 찾은 세션이 입력 대기면 30분 뒤 유휴로 보입니다.
    assert_eq!(
        session_row(&hub.store, "h1", at(T0 + 31 * MINUTE))["display_state"],
        "idle"
    );
}
