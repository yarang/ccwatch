//! M6 저장소 시험: 상태 전이 기록, 보관 기간, 시점의 구조와 타임라인
//! (docs/tasks/m6.md §1.5).
//!
//! 모두 임시 데이터베이스를 씁니다. 시각은 시험이 정합니다. 세션 전이의 시각은
//! 봉투의 `ts`(기기 시계)이고 기기 전이의 시각은 허브 시각이라, 둘을 따로 옮길 수
//! 있습니다. 순수 함수의 규칙은 `map` 모듈의 시험이 따로 검증하고, 여기서는 DB에서
//! 읽은 행이 그 규칙대로 이어지는지를 봅니다. HTTP 계약은 `tests/map_http.rs`에
//! 있습니다.

use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::PROVIDER;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::Capabilities;
use ccwatch_core::wire::Heartbeat;
use ccwatch_core::wire::IngestBody;
use ccwatch_core::wire::Process;
use serde_json::Value;
use serde_json::json;
use time::Duration;

use super::Store;
use crate::config::HostEntry;
use crate::error::HubError;
use crate::map::DEAD_WINDOW;
use crate::map::MESSAGES_MAX;
use crate::map::MapError;
use crate::map::MessageKind;
use crate::map::Snapshot;

const MAC_B: &str = "mac-b";
const MAC_C: &str = "mac-c";
/// 살아 있는 세션들이 쓰는 기본 프로세스의 pid입니다.
const PID: u32 = 22_380;
/// 테스트의 기준 시각입니다(2024-12-01T19:44:02Z).
const T0: i64 = 1_733_082_242;
const MINUTE: i64 = 60;
const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;
/// 하트비트가 없어도 기기를 살아 있는 것으로 보는 시간입니다(§6.3).
const OFFLINE_AFTER: std::time::Duration = std::time::Duration::from_secs(90);
/// `idle_after`가 30분인 저장소입니다(설정의 기본값).
const IDLE_AFTER: i64 = 1_800;
const PROJECT_A: &str = "/Users/alice/working/apps/project-a";
const PROJECT_A_NAME: &str = "~/working/apps/project-a";
const CCWATCH: &str = "/Users/alice/working/tools/ccwatch";
const CCWATCH_PROJECT: &str = "~/working/tools/ccwatch";

fn host(name: &str) -> HostEntry {
    HostEntry {
        name: name.to_owned(),
        token_sha256: "x".repeat(64),
    }
}

fn at(secs: i64) -> Timestamp {
    Timestamp::from_unix_secs(secs).expect("valid")
}

struct TestHub {
    _dir: tempfile::TempDir,
    store: Store,
}

/// `idle_after`가 30분인 저장소입니다.
fn hub() -> TestHub {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("ccwatch").join("hub.db");
    let store = Store::open(&path, Duration::seconds(IDLE_AFTER)).expect("open");
    TestHub { _dir: dir, store }
}

/// 기기 `mac-b`의 봉투입니다. 프로세스는 `(PID, T0)`이고 일어난 시각은 `T0 + secs`입니다.
fn event(seq: u64, session: &str, name: &str, secs: i64, data: Value) -> Envelope {
    envelope_of(MAC_B, PID, seq, session, name, secs, data, PROJECT_A)
}

#[allow(clippy::too_many_arguments)]
fn envelope_of(
    host: &str,
    pid: u32,
    seq: u64,
    session: &str,
    name: &str,
    secs: i64,
    data: Value,
    cwd: &str,
) -> Envelope {
    Envelope {
        v: 1,
        provider: PROVIDER.to_owned(),
        host: host.to_owned(),
        seq,
        ts: at(T0 + secs),
        claude_pid: Some(pid),
        proc_start: Some(at(T0)),
        parent_claude_pid: None,
        parent_proc_start: None,
        entrypoint: None,
        event: name.to_owned(),
        session_id: session.to_owned(),
        cwd: cwd.to_owned(),
        data: data.as_object().cloned().unwrap_or_default(),
    }
}

/// 살아 있는 세션 하나를 `working`으로 만듭니다(처음부터 작업 중입니다).
fn working(seq: u64, session: &str, secs: i64) -> Envelope {
    event(seq, session, "UserPromptSubmit", secs, json!({}))
}

fn ingest(store: &Store, host_name: &str, envelopes: &[Envelope], now: i64) {
    store
        .ingest(
            &host(host_name),
            &IngestBody {
                host: host_name.to_owned(),
                events: envelopes.to_vec(),
            },
            at(T0 + now),
        )
        .expect("ingest");
}

fn process(pid: u32) -> Process {
    Process {
        pid,
        proc_start: Some(at(T0)),
        exe: "claude".to_owned(),
        session_id: None,
        name: None,
        registry_status: None,
        cwd: None,
        entrypoint: None,
    }
}

fn beat(store: &Store, host_name: &str, secs: i64, processes: Vec<Process>) {
    store
        .heartbeat(
            &host(host_name),
            &Heartbeat {
                v: 1,
                host: host_name.to_owned(),
                ts: at(T0 + secs),
                agent_version: "0.1.0".to_owned(),
                os: Some("macos".to_owned()),
                capabilities: Capabilities::default(),
                processes,
            },
            at(T0 + secs),
        )
        .expect("heartbeat");
}

fn sweep(store: &Store, secs: i64) -> usize {
    store
        .mark_offline_hosts(at(T0 + secs), OFFLINE_AFTER)
        .expect("sweep")
}

/// `transitions` 표의 행 하나를 기록한 차례로 옮긴 것입니다. 시각은 `T0`부터의
/// 초이고, 기기 행의 대상은 `#<기기 id>`입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    kind: &'static str,
    subject: String,
    state: &'static str,
    tool: Option<&'static str>,
    secs: i64,
}

fn rows(store: &Store) -> Vec<Row> {
    let conn = store.lock();
    let mut stmt = conn
        .prepare("SELECT kind, session_id, host_id, state, tool, at FROM transitions ORDER BY id")
        .expect("prepare");
    let raw = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
            ))
        })
        .expect("query")
        .map(|row| row.expect("a row"))
        .collect::<Vec<_>>();
    drop(stmt);
    raw.into_iter()
        .map(|(kind, session, host, state, tool, stamp)| {
            let kind: &'static str = Box::leak(kind.into_boxed_str());
            let state: &'static str = Box::leak(state.into_boxed_str());
            Row {
                kind,
                subject: session.unwrap_or_else(|| format!("#{host}")),
                state,
                tool: tool.map(|tool| &*Box::leak(tool.into_boxed_str())),
                secs: Timestamp::parse(&stamp)
                    .expect("a stored time")
                    .unix_timestamp()
                    - T0,
            }
        })
        .collect()
}

/// 세션 전이 한 행의 기대값입니다.
fn session(state: &'static str, secs: i64, tool: Option<&'static str>) -> Row {
    Row {
        kind: "session",
        subject: "s".to_owned(),
        state,
        tool,
        secs,
    }
}

/// 세션 전이 한 행의 기대값입니다(세션 id를 따로 적습니다).
fn of(id: &str, state: &'static str, secs: i64, tool: Option<&'static str>) -> Row {
    Row {
        subject: id.to_owned(),
        ..session(state, secs, tool)
    }
}

/// 기기 전이 한 행의 기대값입니다. `host`는 기기 id입니다.
fn online(host: i64, secs: i64, status: &'static str) -> Row {
    Row {
        kind: "host",
        subject: format!("#{host}"),
        state: status,
        tool: None,
        secs,
    }
}

/// 구조에 놓인 세션 하나를 옮긴 것입니다: (기기, 프로젝트, 세션 id, 화면 상태,
/// `state_since`, 도구). 시각은 `T0`부터의 초입니다.
type Placed = (String, Option<String>, String, String, i64, Option<String>);

/// 구조에 놓인 세션들을 차례로 돌려줍니다.
fn outline(snapshot: &Snapshot) -> Vec<Placed> {
    snapshot
        .hosts
        .iter()
        .flat_map(|host| {
            host.projects.iter().flat_map(move |project| {
                project.sessions.iter().map(move |s| {
                    (
                        host.host.clone(),
                        project.project.clone(),
                        s.session_id.clone(),
                        s.display_state.to_string(),
                        s.state_since.unix_timestamp() - T0,
                        s.tool.clone(),
                    )
                })
            })
        })
        .collect()
}

#[test]
fn every_state_change_leaves_one_row_and_a_repeat_leaves_none() {
    let hub = hub();
    ingest(
        &hub.store,
        MAC_B,
        &[
            event(1, "s1", "SessionStart", 1, json!({"source": "startup"})),
            event(2, "s1", "PreToolUse", 2, json!({"tool_name": "Bash"})),
            // 같은 상태를 다투는 이벤트입니다. 행을 남기지 않습니다.
            event(3, "s1", "PostToolUse", 3, json!({"tool_name": "Bash"})),
            event(
                4,
                "s1",
                "PermissionRequest",
                4,
                json!({"tool_name": "Bash"}),
            ),
            event(5, "s1", "PostToolUse", 5, json!({"tool_name": "Bash"})),
            event(6, "s1", "Stop", 6, json!({})),
            event(7, "s1", "UserPromptSubmit", 7, json!({})),
            event(8, "s1", "StopFailure", 8, json!({"error": "api_error"})),
            event(9, "s1", "SessionEnd", 9, json!({"reason": "exit"})),
            // 상태를 바꾸지 않는 이벤트가 첫 이벤트여도 세션이 생긴 것이 전이입니다.
            event(10, "quiet", "SubagentStop", 10, json!({})),
        ],
        1_000,
    );
    assert_eq!(
        rows(&hub.store),
        [
            of("s1", "starting", 1, None),
            // `working`으로 바뀔 때만 마지막 도구를 함께 둡니다.
            of("s1", "working", 2, Some("Bash")),
            of("s1", "needs_approval", 4, None),
            of("s1", "working", 5, Some("Bash")),
            of("s1", "waiting_input", 6, None),
            // 도구는 상태가 아니라 세션의 것이라 앞서 알아낸 `Bash`가 남습니다.
            of("s1", "working", 7, Some("Bash")),
            of("s1", "errored", 8, None),
            of("s1", "ended", 9, None),
            of("quiet", "starting", 10, None),
        ]
    );

    // 같은 묶음을 다시 보내도 전이는 하나도 늘지 않습니다.
    ingest(
        &hub.store,
        MAC_B,
        &[event(1, "s1", "SessionStart", 1, json!({}))],
        1_001,
    );
    assert_eq!(rows(&hub.store).len(), 9);
}

#[test]
fn closing_a_session_for_a_restart_is_a_transition_too() {
    let hub = hub();
    ingest(
        &hub.store,
        MAC_B,
        &[
            event(1, "old", "SessionStart", 1, json!({"source": "startup"})),
            event(2, "old", "UserPromptSubmit", 2, json!({})),
            event(
                3,
                "new",
                "SessionStart",
                3,
                json!({"source": "clear", "session_title": "새 세션"}),
            ),
        ],
        1_000,
    );
    // 앞선 세션이 닫힌 것도 적습니다. 시각은 다시 시작한 순간입니다.
    assert_eq!(
        rows(&hub.store),
        [
            of("old", "starting", 1, None),
            of("old", "working", 2, None),
            of("new", "starting", 3, None),
            of("old", "ended", 3, None),
        ]
    );
}

#[test]
fn heartbeat_paths_record_a_row_each() {
    let hub = hub();
    // 하트비트가 보고하는 살아 있는 프로세스 둘입니다. `found`는 작업 중(`busy`),
    // `bare`는 입력 대기(`idle`)입니다.
    let found = || {
        let mut found = process(PID + 1);
        found.session_id = Some("found".to_owned());
        found.registry_status = Some("busy".to_owned());
        found.cwd = Some(PROJECT_A.to_owned());
        found
    };
    let bare = || {
        let mut bare = process(PID + 2);
        bare.session_id = Some("bare".to_owned());
        bare.registry_status = Some("idle".to_owned());
        bare
    };

    // 기기가 `online`이 되고, 세션 둘이 하트비트로 생깁니다(레지스트리 상태로).
    beat(&hub.store, MAC_B, 100, vec![found(), bare()]);
    assert_eq!(
        rows(&hub.store),
        [
            online(1, 100, "online"),
            of("found", "working", 100, None),
            of("bare", "waiting_input", 100, None),
        ]
    );

    // 이미 `online`인 기기의 하트비트와, 레지스트리 상태가 그대로인 대조는 행을
    // 남기지 않습니다.
    beat(&hub.store, MAC_B, 130, vec![found(), bare()]);
    assert_eq!(rows(&hub.store).len(), 3);

    // 이벤트가 한 번이라도 오면 이벤트가 상태를 지배합니다. 첫 이벤트가 상태를
    // 바꾸지 않으면(이미 `working`) 그것도 행을 남기지 않습니다.
    ingest(
        &hub.store,
        MAC_B,
        &[event(
            1,
            "found",
            "PreToolUse",
            200,
            json!({"tool_name": "Read"}),
        )],
        250,
    );
    assert_eq!(rows(&hub.store).len(), 3);

    // 상태가 바뀌는 이벤트는 남깁니다.
    ingest(
        &hub.store,
        MAC_B,
        &[event(2, "found", "Stop", 210, json!({}))],
        260,
    );
    assert_eq!(
        rows(&hub.store).last(),
        Some(&of("found", "waiting_input", 210, None))
    );

    // 프로세스가 2회 연속 없습니다. 이벤트가 있는 세션은 마지막 이벤트 시각에 죽은
    // 것이고, 이벤트가 없는 세션은 마지막으로 살아 있었음이 확인된 하트비트(바로 앞의
    // 하트비트)에 죽은 것입니다.
    beat(&hub.store, MAC_B, 300, Vec::new());
    assert_eq!(rows(&hub.store).len(), 4, "one missing beat is not death");
    beat(&hub.store, MAC_B, 330, Vec::new());
    assert_eq!(
        rows(&hub.store),
        [
            online(1, 100, "online"),
            of("found", "working", 100, None),
            of("bare", "waiting_input", 100, None),
            of("found", "waiting_input", 210, None),
            of("found", "dead", 210, None),
            of("bare", "dead", 300, None),
        ]
    );
    // 죽은 세션은 더 세지 않으므로 행도 늘지 않습니다.
    beat(&hub.store, MAC_B, 360, Vec::new());
    assert_eq!(rows(&hub.store).len(), 6);
}

#[test]
fn a_revived_session_records_the_new_state() {
    let hub = hub();
    ingest(
        &hub.store,
        MAC_B,
        &[
            event(1, "s", "SessionStart", 1, json!({"source": "startup"})),
            event(2, "s", "SessionEnd", 2, json!({"reason": "exit"})),
        ],
        1_000,
    );
    // 같은 세션 id로 이어 갑니다(resume).
    ingest(
        &hub.store,
        MAC_B,
        &[event(
            3,
            "s",
            "SessionStart",
            3,
            json!({"source": "resume"}),
        )],
        1_001,
    );
    assert_eq!(
        rows(&hub.store),
        [
            of("s", "starting", 1, None),
            of("s", "ended", 2, None),
            of("s", "starting", 3, None),
        ]
    );
}

#[test]
fn a_dead_session_corrected_by_a_late_end_leaves_both_rows() {
    let hub = hub();
    ingest(
        &hub.store,
        MAC_B,
        &[
            event(1, "s", "UserPromptSubmit", 1, json!({})),
            event(2, "s", "PreToolUse", 2, json!({"tool_name": "Bash"})),
        ],
        1_000,
    );
    beat(&hub.store, MAC_B, MINUTE, Vec::new());
    beat(&hub.store, MAC_B, MINUTE, Vec::new());
    // 밀린 spool에서 SessionEnd가 늦게 도착했습니다.
    ingest(
        &hub.store,
        MAC_B,
        &[event(3, "s", "SessionEnd", 30, json!({"reason": "exit"}))],
        1_001,
    );
    assert_eq!(
        rows(&hub.store),
        [
            of("s", "working", 1, None),
            // 첫 하트비트가 기기를 `online`으로 만든 것도 전이입니다.
            online(1, MINUTE, "online"),
            of("s", "dead", 2, None),
            of("s", "ended", 30, None),
        ]
    );
}

#[test]
fn a_host_records_online_and_offline_once_each() {
    let hub = hub();
    // 이벤트만으로 생긴 기기는 `offline`입니다. 상태가 바뀐 것이 아니라 행이 없습니다.
    ingest(&hub.store, MAC_B, &[working(1, "s", 1)], 1_000);
    assert_eq!(rows(&hub.store), [session("working", 1, None)]);

    beat(&hub.store, MAC_B, 2_000, vec![process(PID)]);
    beat(&hub.store, MAC_B, 2_030, vec![process(PID)]);
    assert_eq!(
        rows(&hub.store),
        [session("working", 1, None), online(1, 2_000, "online")]
    );

    // 90초 동안 하트비트가 없으면 `offline`입니다. 한 번만 적습니다.
    assert_eq!(
        sweep(&hub.store, 2_030 + 90),
        0,
        "exactly 90 s is not yet over"
    );
    assert_eq!(sweep(&hub.store, 2_030 + 91), 1);
    assert_eq!(sweep(&hub.store, 2_400), 0);
    assert_eq!(
        rows(&hub.store),
        [
            session("working", 1, None),
            online(1, 2_000, "online"),
            online(1, 2_121, "offline"),
        ],
        "the session state is untouched (§6.3)"
    );

    // 하트비트가 돌아오면 다시 `online`입니다.
    beat(&hub.store, MAC_B, 2_500, vec![process(PID)]);
    assert_eq!(rows(&hub.store).last(), Some(&online(1, 2_500, "online")));
    assert_eq!(rows(&hub.store).len(), 4);
}

#[test]
fn hosts_are_independent() {
    let hub = hub();
    ingest(&hub.store, MAC_B, &[working(1, "s", 1)], 1_000);
    ingest(
        &hub.store,
        MAC_C,
        &[envelope_of(
            MAC_C,
            PID,
            10,
            "m",
            "UserPromptSubmit",
            10,
            json!({}),
            CCWATCH,
        )],
        1_000,
    );
    beat(&hub.store, MAC_B, 1_100, vec![process(PID)]);
    beat(&hub.store, MAC_C, 1_200, vec![process(PID)]);
    assert_eq!(
        rows(&hub.store),
        [
            of("s", "working", 1, None),
            of("m", "working", 10, None),
            online(1, 1_100, "online"),
            online(2, 1_200, "online"),
        ]
    );
    assert_eq!(sweep(&hub.store, 1_100 + 91), 1);
    assert_eq!(rows(&hub.store).last(), Some(&online(1, 1_191, "offline")));
    assert_eq!(rows(&hub.store).len(), 5, "mac-c is still online");
}

#[test]
fn a_failing_batch_writes_no_transitions() {
    let hub = hub();
    // 두 번째 봉투의 `seq`가 SQLite 정수 범위를 넘어 묶음 전체가 거절됩니다.
    let batch = [
        event(1, "s", "SessionStart", 1, json!({"source": "startup"})),
        event(u64::MAX, "s", "Stop", 5, json!({})),
    ];
    let err = hub
        .store
        .ingest(
            &host(MAC_B),
            &IngestBody {
                host: MAC_B.to_owned(),
                events: batch.to_vec(),
            },
            at(T0 + 1_000),
        )
        .expect_err("rejected");
    assert!(err.to_string().contains("does not fit"), "{err}");
    assert!(
        rows(&hub.store).is_empty(),
        "transitions are written in the same transaction as the events"
    );
}

#[test]
fn retention_deletes_old_transitions_but_keeps_the_latest_of_each() {
    let hub = hub();
    beat(&hub.store, MAC_B, 0, Vec::new());
    ingest(
        &hub.store,
        MAC_B,
        &[
            event(1, "live", "SessionStart", 1, json!({"source": "startup"})),
            event(2, "live", "UserPromptSubmit", 2, json!({})),
            event(3, "done", "SessionStart", 3, json!({"source": "startup"})),
            event(4, "done", "UserPromptSubmit", 4, json!({})),
            event(5, "done", "SessionEnd", 5, json!({"reason": "exit"})),
        ],
        10_000,
    );
    assert_eq!(rows(&hub.store).len(), 6);
    let thirty_days = Duration::days(30);
    let ninety_days = Duration::days(90);

    // 29일까지는 아무것도 지우지 않습니다.
    let report = hub
        .store
        .retain(at(T0 + 10_000 + 29 * DAY), thirty_days, ninety_days)
        .expect("retain");
    assert_eq!(report.transitions_deleted, 0);

    // 31일: 오래된 전이는 사라지지만 세션·기기마다 마지막 행은 남습니다.
    let report = hub
        .store
        .retain(at(T0 + 10_000 + 31 * DAY), thirty_days, ninety_days)
        .expect("retain");
    assert_eq!(report.transitions_deleted, 3);
    assert_eq!(
        rows(&hub.store),
        [
            online(1, 0, "online"),
            of("live", "working", 2, None),
            of("done", "ended", 5, None),
        ]
    );

    // 남은 행 덕분에 한 달 넘게 한 상태로 머문 세션도 어제 시점의 구조에 있습니다.
    let later = 40 * DAY;
    let snapshot = hub
        .store
        .map_snapshot(at(T0 + later), Some(at(T0 + later - HOUR)), false)
        .expect("read")
        .expect("a valid moment");
    let shown: Vec<(String, String)> = outline(&snapshot)
        .into_iter()
        .map(|(_, _, name, state, _, _)| (name, state))
        .collect();
    // 상태는 그대로입니다(`working`). 끝난 세션은 기본 목록에서 빠집니다.
    assert_eq!(shown, [("live".to_owned(), "working".to_owned())]);
    assert_eq!(snapshot.recorded_since, Some(at(T0)));

    // 세션 행이 지워지면(90일) 그 세션의 전이도 함께 사라집니다.
    let report = hub
        .store
        .retain(at(T0 + 91 * DAY), thirty_days, ninety_days)
        .expect("retain");
    assert_eq!(report.sessions_deleted, 1);
    assert_eq!(report.transitions_deleted, 1);
    assert_eq!(
        rows(&hub.store),
        [online(1, 0, "online"), of("live", "working", 2, None)]
    );
}

#[test]
fn the_live_snapshot_matches_the_sessions_list() {
    let hub = hub();
    beat(&hub.store, MAC_B, 0, vec![process(PID)]);
    // 프로세스를 모르는 세션입니다(하트비트로 죽지 않습니다).
    let mut stale = event(100, "q", "Stop", -2 * HOUR, json!({}));
    stale.claude_pid = None;
    stale.proc_start = None;
    ingest(
        &hub.store,
        MAC_B,
        &[
            event(1, "w", "UserPromptSubmit", 1, json!({})),
            event(2, "w", "PreToolUse", 2, json!({"tool_name": "Bash"})),
            event(3, "a", "PermissionRequest", 3, json!({"tool_name": "Edit"})),
            event(4, "e", "SessionEnd", 4, json!({"reason": "exit"})),
            stale,
        ],
        1_000,
    );
    // `mac-c`에서 온 세션입니다. `mac-c`는 하트비트를 보낸 적이 없어 `unknown`입니다.
    ingest(
        &hub.store,
        MAC_C,
        &[envelope_of(
            MAC_C,
            PID,
            10,
            "m",
            "UserPromptSubmit",
            10,
            json!({}),
            CCWATCH,
        )],
        1_000,
    );
    let now = at(T0 + 3 * HOUR);

    for all in [false, true] {
        let list = hub.store.sessions_json(now, all).expect("sessions");
        let snapshot = hub
            .store
            .map_snapshot(now, None, all)
            .expect("read")
            .expect("a valid moment");
        assert!(snapshot.live);
        assert_eq!((snapshot.at, snapshot.server_time), (now, now));
        // 기기는 하트비트가 없어 세션 목록에는 없는 `mac-c`까지 모두 나옵니다.
        let hosts: Vec<(String, String)> = snapshot
            .hosts
            .iter()
            .map(|host| (host.host.clone(), host.status.as_str().to_owned()))
            .collect();
        assert_eq!(
            hosts,
            [
                ("mac-b".to_owned(), "online".to_owned()),
                ("mac-c".to_owned(), "offline".to_owned())
            ]
        );
        // 구조는 기기 → 프로젝트로 묶여 있고 프로젝트는 세션 행의 값입니다.
        let projects: Vec<(String, Option<String>, Option<String>)> = snapshot
            .hosts
            .iter()
            .flat_map(|host| {
                host.projects
                    .iter()
                    .map(move |p| (host.host.clone(), p.project.clone(), p.cwd.clone()))
            })
            .collect();
        assert_eq!(
            projects,
            [
                (
                    "mac-b".to_owned(),
                    Some(PROJECT_A_NAME.to_owned()),
                    Some(PROJECT_A.to_owned())
                ),
                (
                    "mac-c".to_owned(),
                    Some(CCWATCH_PROJECT.to_owned()),
                    Some(CCWATCH.to_owned())
                ),
            ]
        );
        let cards: Vec<(String, String, String, Option<String>)> = snapshot
            .hosts
            .iter()
            .flat_map(|host| &host.projects)
            .flat_map(|project| &project.sessions)
            .map(|s| {
                (
                    s.session_id.clone(),
                    s.display_state.to_string(),
                    s.state_since.to_string(),
                    s.tool.clone(),
                )
            })
            .collect();
        let listed: Vec<(String, String, String, Option<String>)> = list
            .iter()
            .map(|row| {
                (
                    row["session_id"].as_str().expect("id").to_owned(),
                    row["display_state"].as_str().expect("state").to_owned(),
                    row["state_since"].as_str().expect("a time").to_owned(),
                    row["last_tool"].as_str().map(str::to_owned),
                )
            })
            .collect();
        // 같은 세션들이고 상태·시각·도구가 글자까지 같습니다.
        let mut cards_sorted = cards.clone();
        cards_sorted.sort();
        let mut listed_sorted = listed;
        listed_sorted.sort();
        assert_eq!(cards_sorted, listed_sorted, "all = {all}");
        assert_eq!(cards.len(), if all { 5 } else { 4 }, "{cards:?}");
    }

    // 구조의 차례는 기기 → 프로젝트 → 세션의 급한 순서이고 상태는 목록이 정한
    // 대로입니다(`idle`·`unknown` 포함).
    let snapshot = hub
        .store
        .map_snapshot(now, Some(now), false)
        .expect("read")
        .expect("a valid moment");
    assert!(snapshot.live, "a moment at or after now is the present");
    assert_eq!(
        outline(&snapshot)
            .iter()
            .map(|(host, _, name, state, _, _)| (host.as_str(), name.as_str(), state.as_str()))
            .collect::<Vec<_>>(),
        [
            ("mac-b", "a", "needs_approval"),
            ("mac-b", "w", "working"),
            ("mac-b", "q", "idle"),
            ("mac-c", "m", "unknown"),
        ]
    );
}

#[test]
fn a_past_snapshot_follows_the_transitions() {
    let hub = hub();
    beat(&hub.store, MAC_B, 0, vec![process(PID)]);
    ingest(
        &hub.store,
        MAC_B,
        &[
            event(1, "s", "SessionStart", 1, json!({"source": "startup"})),
            event(2, "s", "UserPromptSubmit", 2, json!({})),
            event(3, "s", "PermissionRequest", 3, json!({"tool_name": "Bash"})),
            event(4, "s", "PostToolUse", 4, json!({"tool_name": "Bash"})),
            event(5, "s", "Stop", 5, json!({})),
            event(6, "gone", "SessionEnd", 6, json!({"reason": "exit"})),
            working(7, "late", 5_000),
        ],
        1_000,
    );
    let read = |secs: i64, all: bool| -> Result<Snapshot, MapError> {
        hub.store
            .map_snapshot(at(T0 + 100_000), Some(at(T0 + secs)), all)
            .expect("read")
    };
    type Shown = Vec<(String, String, i64, Option<String>)>;
    let states = |secs: i64| -> Shown {
        outline(&read(secs, false).expect("a valid moment"))
            .into_iter()
            .map(|(_, _, name, state, since, tool)| (name, state, since, tool))
            .collect()
    };
    let s = |state: &str, since: i64, tool: Option<&str>| {
        vec![(
            "s".to_owned(),
            state.to_owned(),
            since,
            tool.map(str::to_owned),
        )]
    };

    // 기록 시작은 남아 있는 전이 가운데 가장 이른 시각입니다(여기서는 첫 하트비트).
    assert_eq!(
        read(0, false).expect("a valid moment").recorded_since,
        Some(at(T0))
    );
    assert_eq!(read(-1, false), Err(MapError::BeforeRecordedHistory));

    // 전이가 하나도 없던 때는 아무것도 없습니다.
    assert!(states(0).is_empty());
    assert_eq!(states(2), s("working", 2, None));
    assert_eq!(states(3), s("needs_approval", 3, None));
    // `working` 구간에만 도구가 있습니다.
    assert_eq!(states(4), s("working", 4, Some("Bash")));
    // `idle`은 저장하지 않고 읽을 때 정합니다(목록과 같은 규칙).
    assert_eq!(states(5 + IDLE_AFTER - 1), s("waiting_input", 5, None));
    assert_eq!(states(5 + IDLE_AFTER), s("idle", 5, None));
    // `late`는 아직 없던 세션입니다. 전이가 하나도 없으면 그 시점에 없던 것입니다.
    assert_eq!(states(4_999), s("idle", 5, None));
    assert_eq!(states(5_000).len(), 2);
    // 끝난 세션은 `all`에서만 있습니다.
    assert_eq!(states(10_000).len(), 2);
    let all = read(10_000, true).expect("a valid moment");
    assert_eq!(outline(&all).len(), 3);
    assert!(!all.live);
    assert_eq!(all.at, at(T0 + 10_000));

    // 기기가 끊기면 살아 있는 상태는 `unknown`이고 `ended`는 그대로입니다.
    beat(&hub.store, MAC_B, 2_000, vec![process(PID)]);
    assert_eq!(sweep(&hub.store, 2_091), 1);
    let shown: Vec<(String, String)> = outline(&read(3_000, true).expect("a valid moment"))
        .into_iter()
        .map(|(_, _, name, state, _, _)| (name, state))
        .collect();
    assert_eq!(
        shown,
        [
            ("s".to_owned(), "unknown".to_owned()),
            ("gone".to_owned(), "ended".to_owned()),
        ]
    );
    assert_eq!(rows(&hub.store).len(), 9);
}

#[test]
fn a_past_snapshot_names_the_last_tool_called_up_to_the_moment() {
    let hub = hub();
    beat(&hub.store, MAC_B, 0, vec![process(PID)]);
    ingest(
        &hub.store,
        MAC_B,
        &[
            // `w`는 작업 중입니다. 상태는 그대로인 채로 도구만 바뀝니다.
            working(1, "w", 10),
            event(2, "w", "PreToolUse", 20, json!({"tool_name": "Bash"})),
            event(3, "w", "PreToolUse", 30, json!({"tool_name": "Edit"})),
            event(
                4,
                "w",
                "PermissionRequest",
                40,
                json!({"tool_name": "Bash"}),
            ),
            event(5, "w", "PostToolUse", 50, json!({"tool_name": "Write"})),
            event(6, "w", "PreToolUse", 60, json!({"tool_name": "Grep"})),
            // 승인 대기인 세션입니다. 도구를 불렀지만 보이지 않습니다.
            event(
                10,
                "a",
                "PermissionRequest",
                30,
                json!({"tool_name": "Read"}),
            ),
        ],
        1_000,
    );
    // `secs` 시점의 구조에서 세션 `id`의 도구입니다.
    let tool_of = |secs: i64, id: &str| -> Option<String> {
        let snapshot = hub
            .store
            .map_snapshot(at(T0 + 100_000), Some(at(T0 + secs)), true)
            .expect("read")
            .expect("a valid moment");
        outline(&snapshot)
            .into_iter()
            .find(|(_, _, name, _, _, _)| name == id)
            .map(|(_, _, _, _, _, tool)| tool)
            .unwrap_or_else(|| panic!("no card for {id}"))
    };

    // 도구를 부르기 전입니다. 상태로 바뀐 순간에도 도구가 없었으므로 없습니다.
    assert_eq!(tool_of(10, "w"), None);
    assert_eq!(tool_of(19, "w"), None);
    // `at` 또는 그 전의 마지막 `PreToolUse`입니다. 정확히 그 시각도 듩니다.
    assert_eq!(tool_of(20, "w"), Some("Bash".to_owned()));
    assert_eq!(tool_of(30, "w"), Some("Edit".to_owned()));
    // 승인 대기에는 도구가 없습니다.
    assert_eq!(tool_of(40, "w"), None);
    assert_eq!(tool_of(30, "a"), None);
    // 다시 작업 중이 되면 상태로 바뀐 순간의 도구(`Write`)가 아니라 그때까지
    // 마지막으로 부른 도구입니다.
    assert_eq!(tool_of(50, "w"), Some("Edit".to_owned()));
    assert_eq!(tool_of(60, "w"), Some("Grep".to_owned()));
    assert_eq!(tool_of(9_999, "w"), Some("Grep".to_owned()));

    // 늦게 온 이벤트는 도착 차례가 아니라 봉투의 시각으로 놓입니다. 35초의 호출은
    // 35초 이후의 시점에서 마지막이 됩니다(타임라인과 같은 `ts`, `seq` 차례).
    ingest(
        &hub.store,
        MAC_B,
        &[
            event(7, "w", "PreToolUse", 35, json!({"tool_name": "WebFetch"})),
            // `tool_name`이 없는 `PreToolUse`는 도구 호출이 아니라 보지 않습니다.
            event(8, "w", "PreToolUse", 70, json!({})),
        ],
        1_001,
    );
    assert_eq!(
        tool_of(30, "w"),
        Some("Edit".to_owned()),
        "before the late call"
    );
    assert_eq!(tool_of(35, "w"), Some("WebFetch".to_owned()));
    assert_eq!(tool_of(50, "w"), Some("WebFetch".to_owned()));
    assert_eq!(tool_of(60, "w"), Some("Grep".to_owned()));
    assert_eq!(tool_of(70, "w"), Some("Grep".to_owned()), "no tool name");
    // 지금의 구조는 목록의 행 그대로입니다. 목록은 어느 상태든 마지막으로 알려진
    // 도구를 보이므로 승인 대기인 `a`에도 도구가 있습니다.
    let live = hub
        .store
        .map_snapshot(at(T0 + 100_000), None, true)
        .expect("read")
        .expect("a valid moment");
    assert!(live.live);
    assert_eq!(
        outline(&live)
            .into_iter()
            .map(|(_, _, name, _, _, tool)| (name, tool))
            .collect::<Vec<_>>(),
        [
            ("a".to_owned(), Some("Read".to_owned())),
            ("w".to_owned(), Some("WebFetch".to_owned()))
        ]
    );
}

#[test]
fn a_past_snapshot_shows_a_dead_session_for_a_day() {
    let hub = hub();
    beat(&hub.store, MAC_B, 0, vec![process(PID)]);
    ingest(
        &hub.store,
        MAC_B,
        &[
            event(1, "d", "UserPromptSubmit", 10, json!({})),
            event(2, "d", "PreToolUse", 11, json!({"tool_name": "Bash"})),
        ],
        100,
    );
    // `d`의 프로세스가 2회 연속 없습니다. `d`는 마지막 이벤트(T0 + 11)에 죽은 것으로
    // 적습니다.
    beat(&hub.store, MAC_B, 200, Vec::new());
    beat(&hub.store, MAC_B, 230, Vec::new());
    assert!(rows(&hub.store).contains(&of("d", "dead", 11, None)));
    assert_eq!(DEAD_WINDOW, Duration::hours(24));

    let shown = |secs: i64, all: bool| -> Vec<String> {
        outline(
            &hub.store
                .map_snapshot(at(T0 + 100_000), Some(at(T0 + secs)), all)
                .expect("read")
                .expect("a valid moment"),
        )
        .into_iter()
        .map(|(_, _, name, _, _, _)| name)
        .collect()
    };
    let died = 11;
    assert_eq!(shown(died + 86_399, false), ["d"], "inside 24 hours");
    assert_eq!(
        shown(died + 86_400, false),
        ["d"],
        "exactly 24 hours is still inside"
    );
    assert_eq!(shown(died + 86_401, false), Vec::<String>::new());
    assert_eq!(shown(died + 86_401, true), ["d"], "all keeps everything");
}

#[test]
fn the_live_snapshot_shows_a_dead_session_for_a_day_while_the_list_keeps_it() {
    let hub = hub();
    beat(&hub.store, MAC_B, 0, vec![process(PID)]);
    ingest(
        &hub.store,
        MAC_B,
        &[
            event(1, "d", "UserPromptSubmit", 10, json!({})),
            event(2, "d", "PreToolUse", 11, json!({"tool_name": "Bash"})),
        ],
        100,
    );
    // `d`는 마지막 이벤트(T0 + 11)에 죽은 것으로 적힙니다(위의 과거 시점 시험과
    // 같은 준비입니다).
    beat(&hub.store, MAC_B, 200, Vec::new());
    beat(&hub.store, MAC_B, 230, Vec::new());
    assert!(rows(&hub.store).contains(&of("d", "dead", 11, None)));

    // 지금의 구조입니다. `now`는 `T0`부터의 초이고 그것이 기준 시각입니다.
    let live = |now: i64, all: bool| -> Vec<Placed> {
        let snapshot = hub
            .store
            .map_snapshot(at(T0 + now), None, all)
            .expect("read")
            .expect("a valid moment");
        assert!(snapshot.live);
        outline(&snapshot)
    };
    let died = 11;
    // 과거 시점과 같은 규칙으로 거릅니다. 정확히 24시간은 안입니다.
    assert_eq!(live(died + 86_399, false).len(), 1, "inside 24 hours");
    assert_eq!(
        live(died + 86_400, false).len(),
        1,
        "exactly 24 hours is still inside"
    );
    assert!(live(died + 86_401, false).is_empty());
    assert_eq!(live(died + 86_401, true).len(), 1, "all keeps everything");

    // 목록은 바뀌지 않습니다. 나흘이 지나도 죽은 세션을 보입니다.
    let later = died + 4 * DAY;
    let list = hub
        .store
        .sessions_json(at(T0 + later), false)
        .expect("sessions");
    let listed: Vec<(String, String, i64)> = list
        .iter()
        .map(|row| {
            (
                row["session_id"].as_str().expect("id").to_owned(),
                row["display_state"].as_str().expect("state").to_owned(),
                Timestamp::parse(row["state_since"].as_str().expect("a time"))
                    .expect("an RFC 3339 time")
                    .unix_timestamp()
                    - T0,
            )
        })
        .collect();
    assert_eq!(listed, [("d".to_owned(), "dead".to_owned(), died)]);
    // 같은 시각의 구조는 그 세션을 뺍니다. `all`이면 목록의 행과 같은 값으로
    // 보입니다(상태·죽은 시각·도구).
    assert!(live(later, false).is_empty());
    let shown: Vec<(String, String, i64, Option<String>)> = live(later, true)
        .into_iter()
        .map(|(_, _, name, state, since, tool)| (name, state, since, tool))
        .collect();
    assert_eq!(
        shown,
        [(
            "d".to_owned(),
            "dead".to_owned(),
            died,
            Some("Bash".to_owned())
        )]
    );
}

#[test]
fn the_timeline_follows_transitions_events_and_heartbeats() {
    let hub = hub();
    beat(&hub.store, MAC_B, 0, vec![process(PID)]);
    let tools = [
        "Bash",
        "Edit",
        "Bash",
        "Read",
        "Write",
        "Grep",
        "Glob",
        "WebFetch",
        "Task",
        "TodoWrite",
    ];
    let mut batch = vec![
        event(1, "w", "UserPromptSubmit", 10, json!({})),
        event(2, "x", "UserPromptSubmit", 11, json!({})),
    ];
    for (index, name) in tools.iter().enumerate() {
        let seq = u64::try_from(20 + index).expect("small");
        batch.push(event(
            seq,
            "w",
            "PreToolUse",
            10 + seq as i64,
            json!({"tool_name": name}),
        ));
    }
    batch.push(event(
        40,
        "w",
        "PermissionRequest",
        200,
        json!({"tool_name": "Bash"}),
    ));
    batch.push(event(41, "w", "Stop", 300, json!({})));
    ingest(&hub.store, MAC_B, &batch, 1_000);

    // 도구는 나온 순서대로 중복 없이 8개까지이고 넘치면 `+N`입니다. 호출 열 번 가운데
    // 서로 다른 도구는 아홉입니다.
    let capped: Vec<String> = [
        "Bash", "Edit", "Read", "Write", "Grep", "Glob", "WebFetch", "Task", "+1",
    ]
    .iter()
    .map(|name| (*name).to_owned())
    .collect();
    type Shape = Vec<(i64, i64, String, Vec<String>)>;
    let shapes = |from: i64, to: i64, now: i64, id: &str| -> Shape {
        hub.store
            .timeline(at(T0 + now), at(T0 + from), at(T0 + to), None, None, false)
            .expect("timeline")
            .lanes
            .iter()
            .find(|lane| lane.session_id == id)
            .expect("a lane")
            .segments
            .iter()
            .map(|segment| {
                (
                    segment.from.unix_timestamp() - T0,
                    segment.to.unix_timestamp() - T0,
                    segment.state.to_string(),
                    segment.tools.clone(),
                )
            })
            .collect()
    };
    let part = |from: i64, to: i64, state: &str| (from, to, state.to_owned(), Vec::new());

    // 기록 시작은 가장 이른 전이입니다. 호출 자체는 상태를 바꾸지 않으므로 `working`
    // 구간은 하나이고 도구가 모두 거기에 듭니다.
    let timeline = hub
        .store
        .timeline(at(T0 + 4_000), at(T0), at(T0 + 4_000), None, None, false)
        .expect("timeline");
    assert_eq!(timeline.recorded_since, Some(at(T0)));
    assert_eq!(timeline.lanes.len(), 2);
    assert_eq!(
        shapes(0, 190, 4_000, "w"),
        [(10, 190, "working".to_owned(), capped.clone())]
    );
    // 승인 대기와 입력 대기를 거쳐 30분 뒤 `idle`입니다.
    assert_eq!(
        shapes(0, 4_000, 4_000, "w"),
        [
            (10, 200, "working".to_owned(), capped.clone()),
            part(200, 300, "needs_approval"),
            part(300, 300 + IDLE_AFTER, "waiting_input"),
            part(300 + IDLE_AFTER, 4_000, "idle"),
        ]
    );
    // 호출이 없는 작업 구간(`x`)에는 도구가 없고, `to`가 지금보다 늦으면 지금에서
    // 끝납니다.
    assert_eq!(shapes(0, 9_000, 500, "x"), [part(11, 500, "working")]);
    assert_eq!(
        shapes(0, 9_000, 500, "w"),
        [
            (10, 200, "working".to_owned(), capped.clone()),
            part(200, 300, "needs_approval"),
            part(300, 500, "waiting_input"),
        ]
    );

    // 기기가 끊겼다가 돌아옵니다(허브 시각). 그동안 살아 있는 상태는 `unknown`입니다.
    beat(&hub.store, MAC_B, 2_500, vec![process(PID)]);
    assert_eq!(sweep(&hub.store, 2_591), 1);
    beat(&hub.store, MAC_B, 2_700, vec![process(PID)]);
    assert_eq!(
        shapes(0, 4_000, 4_000, "w"),
        [
            (10, 200, "working".to_owned(), capped),
            part(200, 300, "needs_approval"),
            part(300, 300 + IDLE_AFTER, "waiting_input"),
            part(300 + IDLE_AFTER, 2_591, "idle"),
            part(2_591, 2_700, "unknown"),
            part(2_700, 4_000, "idle"),
        ]
    );

    // 줄은 최근 `working` 구간이 있는 줄 먼저이고(2026-12-14 설계 §3), 없으면 기기 →
    // 프로젝트 → 첫 구간 시작 순입니다. `x`는 창의 끝까지 작업 중이고 `w`는 200초에
    // 승인 대기로 바뀌었으므로 `x`가 위입니다. `m`은 기기가 끊겨 `unknown`이라 맨 뒤입니다.
    ingest(
        &hub.store,
        MAC_C,
        &[envelope_of(
            MAC_C,
            PID,
            10,
            "m",
            "UserPromptSubmit",
            5,
            json!({}),
            CCWATCH,
        )],
        1_000,
    );
    let names = |host: Option<&str>, project: Option<&str>| -> Vec<String> {
        hub.store
            .timeline(at(T0 + 4_000), at(T0), at(T0 + 4_000), host, project, false)
            .expect("timeline")
            .lanes
            .iter()
            .map(|lane| lane.session_id.clone())
            .collect()
    };
    assert_eq!(names(None, None), ["x", "w", "m"]);
    assert_eq!(names(Some(MAC_C), None), ["m"]);
    assert_eq!(names(Some(MAC_B), None), ["x", "w"]);
    assert_eq!(names(None, Some(CCWATCH_PROJECT)), ["m"]);
    assert_eq!(names(None, Some("~/working/nope")), Vec::<String>::new());
    assert_eq!(names(Some("nope"), None), Vec::<String>::new());
}

// 끝난 구간과 창 내내 죽어 있던 줄은 기본에서 빠지고 `all`은 죽은 줄만 되살립니다.
#[test]
fn the_timeline_leaves_out_ended_segments_and_lanes_dead_all_along() {
    let hub = hub();
    beat(&hub.store, MAC_B, -10_000, vec![process(PID)]);
    // `stiff`는 다른 프로세스(`PID + 1`)에서 돌다가 창이 시작하기 전에 죽습니다.
    ingest(
        &hub.store,
        MAC_B,
        &[
            // 일하다가 창 안에서 끝난 세션입니다.
            event(
                1,
                "done",
                "SessionStart",
                -5_000,
                json!({"source": "startup"}),
            ),
            event(2, "done", "UserPromptSubmit", -4_900, json!({})),
            event(3, "done", "SessionEnd", -1_000, json!({"reason": "exit"})),
            // 창이 시작하기 전에 끝난 세션입니다.
            event(4, "old", "UserPromptSubmit", -9_000, json!({})),
            event(5, "old", "SessionEnd", -8_000, json!({"reason": "exit"})),
            envelope_of(
                MAC_B,
                PID + 1,
                6,
                "stiff",
                "UserPromptSubmit",
                -7_000,
                json!({}),
                PROJECT_A,
            ),
        ],
        -900,
    );
    // 이벤트가 있는 세션은 마지막 이벤트 시각(-7_000)에 죽은 것으로 적힙니다.
    beat(&hub.store, MAC_B, -800, vec![process(PID)]);
    beat(&hub.store, MAC_B, -700, vec![process(PID)]);
    assert!(rows(&hub.store).contains(&of("stiff", "dead", -7_000, None)));

    type Shape = Vec<(i64, i64, String)>;
    let lanes = |now: i64, from: i64, to: i64, all: bool| -> Vec<(String, Shape)> {
        hub.store
            .timeline(at(T0 + now), at(T0 + from), at(T0 + to), None, None, all)
            .expect("timeline")
            .lanes
            .into_iter()
            .map(|lane| {
                let shape = lane
                    .segments
                    .iter()
                    .map(|segment| {
                        (
                            segment.from.unix_timestamp() - T0,
                            segment.to.unix_timestamp() - T0,
                            segment.state.to_string(),
                        )
                    })
                    .collect();
                (lane.session_id.clone(), shape)
            })
            .collect()
    };
    let done = (
        "done".to_owned(),
        vec![(-3_600, -1_000, "working".to_owned())],
    );
    // 끝난 구간은 어디에도 없습니다. `done`은 끝난 시각에서 멈추고, 창이 시작하기
    // 전에 끝난 `old`와 죽은 지 오래된 `stiff`는 줄이 없습니다.
    assert_eq!(lanes(0, -3_600, 0, false), std::slice::from_ref(&done));
    // `all`은 죽어 있던 줄만 되살립니다. 끝난 세션은 되살리지 않습니다.
    assert_eq!(
        lanes(0, -3_600, 0, true),
        [
            done,
            ("stiff".to_owned(), vec![(-3_600, 0, "dead".to_owned())])
        ]
    );
    // 창이 죽은 시각을 덮으면 죽는 모습이 보이므로 기본에서도 줄이 있습니다.
    assert_eq!(
        lanes(0, -7_500, -6_000, false),
        [(
            "stiff".to_owned(),
            vec![(-7_000, -6_000, "dead".to_owned())]
        )]
    );
}

// 줄마다 제목(이름 → 마지막 프롬프트의 첫 줄 → 프로젝트 · id8)과 창 안의 메시지
// (사용자 메시지·응답 완료·알림)가 실립니다. 글은 저장된 그대로(이미 가림 처리된
// 글)이고 모양을 다듬는 일은 그리는 쪽이 합니다.
#[test]
fn the_timeline_carries_titles_and_messages() {
    let hub = hub();
    beat(&hub.store, MAC_B, 0, vec![process(PID)]);
    let events = vec![
        // 이름이 있는 세션입니다. 제목은 이름(앞뒤 공백을 뗀 것)이고 프롬프트는 보지
        // 않습니다.
        event(
            1,
            "named",
            "SessionStart",
            10,
            json!({"source": "startup", "session_title": "  빌드 <고치기>  "}),
        ),
        event(
            2,
            "named",
            "UserPromptSubmit",
            20,
            json!({"prompt_excerpt": "무시되는 프롬프트"}),
        ),
        event(3, "named", "PreToolUse", 30, json!({"tool_name": "Bash"})),
        event(4, "named", "Stop", 40, json!({})),
        // 제목과 내용이 다른 알림, 같은 알림, 둘 다 없는 알림입니다.
        event(
            5,
            "named",
            "Notification",
            50,
            json!({
                "notification_type": "permission_prompt",
                "title": "권한이 필요합니다",
                "message": "Bash 명령을 쓰려고 합니다",
            }),
        ),
        event(
            6,
            "named",
            "PermissionRequest",
            60,
            json!({"tool_name": "Bash"}),
        ),
        event(7, "named", "PostToolUse", 70, json!({"tool_name": "Bash"})),
        event(
            8,
            "named",
            "Notification",
            80,
            json!({"title": " 같은 글 ", "message": "같은 글"}),
        ),
        event(
            9,
            "named",
            "Notification",
            90,
            json!({"notification_type": "permission_prompt", "title": "   "}),
        ),
        // 이름이 없는 세션입니다. 제목은 마지막 프롬프트의 첫 줄입니다. 글이 없는
        // UserPromptSubmit(하네스가 넣은 메시지·수집 꺼짐)은 세션 행의 프롬프트를
        // 바꾸지 않습니다.
        event(
            10,
            "prompted",
            "UserPromptSubmit",
            15,
            json!({"prompt_excerpt": "\n  첫 프롬프트 줄\n둘째 줄"}),
        ),
        event(11, "prompted", "Stop", 25, json!({})),
        event(
            12,
            "prompted",
            "UserPromptSubmit",
            35,
            json!({"prompt_kind": "system"}),
        ),
        // 이름도 프롬프트도 없는 세션입니다.
        event(13, "bare", "UserPromptSubmit", 12, json!({})),
        // 늦게 도착해 `seq` 차례와 시각 차례가 다른 이벤트입니다.
        event(
            20,
            "skew",
            "UserPromptSubmit",
            45,
            json!({"prompt_excerpt": "프롬프트"}),
        ),
        event(21, "skew", "Stop", 25, json!({})),
        event(
            22,
            "skew",
            "Notification",
            45,
            json!({"title": "뒤에 온 알림"}),
        ),
    ];
    ingest(&hub.store, MAC_B, &events, 1_000);
    // 메시지 502개를 넘긴 세션입니다(짝수는 프롬프트, 홀수는 응답 완료).
    let chatty: Vec<Envelope> = (0..502)
        .map(|index| {
            let name = if index % 2 == 0 {
                "UserPromptSubmit"
            } else {
                "Stop"
            };
            event(
                2_000 + index,
                "chatty",
                name,
                5_000 + i64::try_from(index).expect("small"),
                json!({}),
            )
        })
        .collect();
    ingest(&hub.store, MAC_B, &chatty, 10_000);

    // 창 `(from, to]` 안의 줄의 (제목, 메시지들)입니다. 메시지는 `T0`부터의 초와
    // 종류·글입니다.
    type Shown = Vec<(i64, MessageKind, Option<String>)>;
    let read = |from: i64, to: i64| -> Vec<(String, String, Shown, bool)> {
        hub.store
            .timeline(
                at(T0 + 10_000),
                at(T0 + from),
                at(T0 + to),
                None,
                None,
                false,
            )
            .expect("timeline")
            .lanes
            .into_iter()
            .map(|lane| {
                let messages = lane
                    .messages
                    .iter()
                    .map(|message| {
                        (
                            message.at.unix_timestamp() - T0,
                            message.kind,
                            message.text.clone(),
                        )
                    })
                    .collect();
                (lane.session_id, lane.title, messages, lane.messages_capped)
            })
            .collect()
    };
    let user = |secs: i64, text: Option<&str>| (secs, MessageKind::User, text.map(str::to_owned));
    let done = |secs: i64| (secs, MessageKind::Assistant, None);
    let notice =
        |secs: i64, text: Option<&str>| (secs, MessageKind::Notice, text.map(str::to_owned));

    let shown = read(0, 100);
    let lane = |id: &str| {
        shown
            .iter()
            .find(|lane| lane.0 == id)
            .unwrap_or_else(|| panic!("no lane for {id}"))
    };
    // 제목은 이름 → 프롬프트 첫 줄 → `프로젝트 · id8` 차례입니다.
    assert_eq!(lane("named").1, "빌드 <고치기>");
    assert_eq!(lane("prompted").1, "첫 프롬프트 줄");
    assert_eq!(lane("bare").1, "project-a · bare");
    // 메시지는 세 종류뿐이고(도구 호출·승인 요청은 아님) 시각·종류·글이 저장된
    // 그대로입니다. 알림은 제목과 내용을 합칩니다.
    assert_eq!(
        lane("named").2,
        [
            user(20, Some("무시되는 프롬프트")),
            done(40),
            notice(50, Some("권한이 필요합니다 — Bash 명령을 쓰려고 합니다")),
            notice(80, Some("같은 글")),
            notice(90, None),
        ]
    );
    assert_eq!(
        lane("prompted").2,
        // 저장소는 프롬프트의 앞뒤 공백을 뗀 글을 둡니다. 글이 없는 UserPromptSubmit
        // (하네스가 넣은 메시지·수집 꺼짐)도 글 없는 메시지입니다.
        [
            user(15, Some("첫 프롬프트 줄\n둘째 줄")),
            done(25),
            user(35, None),
        ]
    );
    assert_eq!(lane("bare").2, [user(12, None)]);
    // 차례는 시각, 같은 시각이면 `seq`입니다(도구 호출과 같습니다).
    assert_eq!(
        lane("skew").2,
        [
            done(25),
            user(45, Some("프롬프트")),
            notice(45, Some("뒤에 온 알림"))
        ]
    );
    // 창 밖의 것은 읽지 않고(시작과 같은 시각은 밖, 끝과 같은 시각은 안) 상한을
    // 넘으면 최근 것만 남고 그 사실이 적힙니다.
    let narrow = read(20, 80);
    let named = narrow
        .iter()
        .find(|lane| lane.0 == "named")
        .expect("a lane");
    assert_eq!(
        named.2,
        [
            done(40),
            notice(50, Some("권한이 필요합니다 — Bash 명령을 쓰려고 합니다")),
            notice(80, Some("같은 글"))
        ]
    );
    assert!(!named.3, "not capped");
    let chatty = read(0, 20_000)
        .into_iter()
        .find(|lane| lane.0 == "chatty")
        .expect("a lane");
    assert_eq!(chatty.1, "project-a · chatty");
    assert!(chatty.3, "502 messages are capped");
    assert_eq!(chatty.2.len(), MESSAGES_MAX);
    // 최근 것(앞의 두 개를 덜어냄)이 차례대로 남습니다.
    assert_eq!(chatty.2.first(), Some(&user(5_002, None)));
    assert_eq!(chatty.2.last(), Some(&done(5_501)));
    // 응답(JSON)에는 상한을 넘은 줄에만 `messages_capped`가 있습니다.
    let json = serde_json::to_value(
        hub.store
            .timeline(at(T0 + 10_000), at(T0), at(T0 + 20_000), None, None, false)
            .expect("timeline"),
    )
    .expect("serializable");
    let capped = |id: &str| {
        json["lanes"]
            .as_array()
            .expect("lanes")
            .iter()
            .find(|lane| lane["session_id"] == id)
            .expect("a lane")
            .get("messages_capped")
            .cloned()
    };
    assert_eq!(capped("chatty"), Some(Value::Bool(true)));
    assert_eq!(capped("named"), None);
}

#[test]
fn a_corrupt_transition_row_is_reported_not_guessed() {
    let hub = hub();
    ingest(&hub.store, MAC_B, &[working(1, "s", 1)], 1_000);
    {
        let conn = hub.store.lock();
        conn.execute(
            "UPDATE transitions SET state = 'someday' WHERE session_id = 's'",
            [],
        )
        .expect("corrupt");
    }
    let err = hub
        .store
        .map_snapshot(at(T0 + 2_000), Some(at(T0 + 500)), false)
        .expect_err("must fail loudly");
    assert!(err.to_string().contains("someday"), "{err}");
    let err = hub
        .store
        .timeline(at(T0 + 2_000), at(T0), at(T0 + 2_000), None, None, false)
        .expect_err("must fail loudly");
    assert!(err.to_string().contains("someday"), "{err}");
    // 시각 열이 깨진 행도 기록 시작을 읽는 쪽에서 걸립니다. 과거 시점이든 지금이든
    // 응답은 오류입니다.
    {
        let conn = hub.store.lock();
        conn.execute(
            "UPDATE transitions SET at = 'not a time' WHERE session_id = 's'",
            [],
        )
        .expect("corrupt");
    }
    let err = hub
        .store
        .map_snapshot(at(T0 + 2_000), None, false)
        .expect_err("must fail loudly");
    assert!(
        matches!(err, HubError::StoredTransition { column: "at", .. }),
        "{err}"
    );
}
