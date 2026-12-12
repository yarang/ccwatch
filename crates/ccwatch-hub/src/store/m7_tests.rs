//! M7 저장소 시험: 활동 데이터 (docs/tasks/m7.md §1.2–§1.4).
//!
//! 모두 임시 데이터베이스를 씁니다. 순수 함수의 규칙(상한, 어느 세션을 실을지,
//! `from` 시점의 상태)은 `activity` 모듈의 시험이 따로 검증하고, 여기서는 DB에서
//! 읽은 행이 그 규칙대로 이어지는지와 ingest가 SSE `activity` 메시지를 **커밋한
//! 뒤에** 차례대로 내보내는지를 봅니다. HTTP 계약은 `tests/activity_http.rs`에
//! 있습니다.
//!
//! 시각은 시험이 정합니다. 세션 전이의 시각은 봉투의 `ts`(기기 시계)이고 기기
//! 전이의 시각은 허브 시각이라, 하트비트의 허브 시각을 따로 옮길 수 있습니다.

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
use tokio::sync::broadcast;

use super::Store;
use crate::activity::Activity;
use crate::activity::ActivityItem;
use crate::activity::ItemKind;
use crate::config::HostEntry;
use crate::map::MapError;
use crate::sse::SseMessage;

const MAC_B: &str = "mac-b";
const MAC_C: &str = "mac-c";
/// 살아 있는 세션들이 쓰는 기본 프로세스의 pid입니다.
const PID: u32 = 22_380;
/// 테스트의 기준 시각입니다(2024-12-01T19:44:02Z).
const T0: i64 = 1_733_082_242;
const MINUTE: i64 = 60;
const HOUR: i64 = 3_600;
/// `idle_after`가 30분인 저장소입니다(설정의 기본값).
const IDLE_AFTER: i64 = 1_800;
/// 하트비트가 없어도 기기를 살아 있는 것으로 보는 시간입니다(§6.3).
const OFFLINE_AFTER: std::time::Duration = std::time::Duration::from_secs(90);
/// 봉투를 받은 허브 시각입니다(이벤트 시각보다 뒤). `started_at`·`ended_at`이 됩니다.
const RECEIVED: i64 = 10_000;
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

/// 봉투 하나입니다. 일어난 시각은 `T0 + secs`입니다.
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

/// 기기 `mac-b`의 봉투입니다. 프로세스는 `(PID, T0)`이고 프로젝트는 project-a입니다.
fn event(seq: u64, session: &str, name: &str, secs: i64, data: Value) -> Envelope {
    envelope_of(MAC_B, PID, seq, session, name, secs, data, PROJECT_A)
}

fn start(seq: u64, session: &str, secs: i64) -> Envelope {
    event(
        seq,
        session,
        "SessionStart",
        secs,
        json!({"source": "startup"}),
    )
}

/// 허브 시각 `T0 + now`에 봉투를 받습니다.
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

/// 프로세스가 아니라 하트비트의 프로세스 목록으로만 알게 된 세션입니다(레지스트리가
/// 알려 준 상태를 따라갑니다).
fn discovered(pid: u32, session: &str, status: &str) -> Process {
    let mut process = process(pid);
    process.session_id = Some(session.to_owned());
    process.registry_status = Some(status.to_owned());
    process.cwd = Some(PROJECT_A.to_owned());
    process
}

/// 허브 시각 `T0 + secs`에 하트비트를 받습니다.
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

/// 기간 `(T0 + from, T0 + to]`의 활동 데이터입니다. 걸러내는 이름은 없습니다.
fn read(store: &Store, from: i64, to: i64) -> Activity {
    filtered(store, from, to, None, None, None).expect("a valid range")
}

/// 기간의 활동 데이터입니다(이름으로 걸러냅니다).
fn filtered(
    store: &Store,
    from: i64,
    to: i64,
    session: Option<&str>,
    host: Option<&str>,
    project: Option<&str>,
) -> Result<Activity, MapError> {
    store
        .activity(
            at(T0 + 100_000),
            at(T0 + from),
            at(T0 + to),
            session,
            host,
            project,
        )
        .expect("read the database")
}

/// 항목을 (시각, `seq`, 세션, 종류)로 옮깁니다. 시각은 `T0`부터의 초이고 세션은
/// 짧은 이름입니다(시험의 세션 id는 짧아서 그대로 씁니다).
fn shown(value: &Activity) -> Vec<(i64, u64, &str, ItemKind)> {
    value
        .items
        .iter()
        .map(|item| {
            (
                item.at.unix_timestamp() - T0,
                item.seq,
                item.session_id.as_str(),
                item.kind,
            )
        })
        .collect()
}

/// 항목의 값(글·도구 이름 따위)입니다.
fn values(value: &Activity) -> Vec<Option<&str>> {
    value
        .items
        .iter()
        .map(|item| item.value.as_deref())
        .collect()
}

/// 응답에 실린 세션 id들입니다(차례대로).
fn sessions(value: &Activity) -> Vec<&str> {
    value
        .sessions
        .iter()
        .map(|session| session.session_id.as_str())
        .collect()
}

/// 응답에 실린 세션 하나입니다.
fn session<'a>(value: &'a Activity, id: &str) -> &'a crate::activity::ActivitySession {
    value
        .sessions
        .iter()
        .find(|session| session.session_id == id)
        .unwrap_or_else(|| panic!("no session {id} in {:?}", sessions(value)))
}

/// 항목의 종류가 흐름 보기의 표(§1.1)와 같은지, 값은 저장된 이벤트의 글인지 봅니다.
/// 항목이 아닌 이벤트(`PostToolUse`)는 없습니다.
#[test]
fn items_follow_the_table_in_time_then_seq_order() {
    let hub = hub();
    catalog(&hub.store);
    let value = read(&hub.store, 0, 1_000);
    use ItemKind as K;
    assert_eq!(
        shown(&value),
        [
            (10, 1, "a", K::SessionStart),
            (20, 2, "a", K::User),
            // 같은 시각(25초)의 둘은 다른 기기·세션이라 `seq` 순입니다.
            (25, 1, "b", K::User),
            (25, 21, "c", K::Assistant),
            (30, 3, "a", K::Tool),
            (40, 5, "a", K::Assistant),
            // 늦게 도착한 봉투라 `seq` 차례와 시각 차례가 다릅니다. 시각이 먼저입니다.
            (45, 20, "c", K::User),
            (45, 22, "c", K::Notice),
            (50, 6, "a", K::Notice),
            (60, 7, "a", K::Approval),
            (70, 8, "a", K::SubagentStart),
            (80, 9, "a", K::SubagentStop),
            (90, 10, "a", K::Error),
            (100, 11, "a", K::SessionEnd),
        ]
    );
    assert_eq!(
        values(&value),
        [
            Some("startup"),
            Some("프롬프트"),
            Some("mac-c 프롬프트"),
            None,
            Some("Bash"),
            None,
            Some("프롬프트"),
            Some("뒤에 온 알림"),
            Some("제목 — 내용"),
            Some("Edit"),
            Some("general-purpose"),
            Some("general-purpose"),
            Some("api_error"),
            Some("exit"),
        ]
    );
    let hosts: Vec<&str> = value.items.iter().map(|item| item.host.as_str()).collect();
    assert_eq!(
        hosts,
        [
            "mac-b", "mac-b", "mac-c", "mac-b", "mac-b", "mac-b", "mac-b", "mac-b", "mac-b",
            "mac-b", "mac-b", "mac-b", "mac-b", "mac-b",
        ]
    );
    // 응답의 머리는 요청 그대로입니다(허브 시각은 응답을 만든 때).
    assert!(!value.truncated);
    assert_eq!(value.from, at(T0));
    assert_eq!(value.to, at(T0 + 1_000));
    assert_eq!(value.server_time, at(T0 + 100_000));
    // 세션은 항목이 있는 것들이고, 차례는 기기 → 시작 시각 → 세션 id입니다. 제목은
    // 타임라인과 같습니다(이름 → 마지막 프롬프트 첫 줄).
    assert_eq!(sessions(&value), ["a", "c", "b"]);
    let titles: Vec<&str> = value
        .sessions
        .iter()
        .map(|session| session.title.as_str())
        .collect();
    assert_eq!(titles, ["이름", "프롬프트", "mac-c 프롬프트"]);
    assert_eq!(
        session(&value, "b").project,
        Some(CCWATCH_PROJECT.to_owned())
    );
    assert_eq!(
        session(&value, "a").project,
        Some(PROJECT_A_NAME.to_owned())
    );
    assert_eq!(session(&value, "a").id8, "a");
    assert_eq!(session(&value, "a").started_at, at(T0 + RECEIVED));
}

/// 창은 `(from, to]`입니다. 시작과 같은 시각은 밖, 끝과 같은 시각은 안입니다
/// (M6 타임라인의 메시지와 같은 규칙).
#[test]
fn the_window_leaves_out_from_and_takes_to() {
    let hub = hub();
    catalog(&hub.store);
    let value = read(&hub.store, 25, 45);
    let times: Vec<(i64, u64)> = shown(&value)
        .into_iter()
        .map(|(at, seq, _, _)| (at, seq))
        .collect();
    assert_eq!(times, [(30, 3), (40, 5), (45, 20), (45, 22)]);
    // 창에 항목이 없어도 그동안 살아 있던 세션은 실립니다(`a`는 100초에 끝났습니다).
    let value = read(&hub.store, 500, 600);
    assert!(value.items.is_empty() && !value.truncated);
    assert_eq!(sessions(&value), ["c", "b"]);
    assert_eq!((value.from, value.to), (at(T0 + 500), at(T0 + 600)));
}

/// `session`·`host`·`project`는 글자까지 같은 것만 남깁니다. 항목과 세션 둘 다
/// 좁혀집니다.
#[test]
fn the_names_filter_items_and_sessions() {
    let hub = hub();
    catalog(&hub.store);
    use ItemKind as K;
    let by_session = filtered(&hub.store, 0, 1_000, Some("c"), None, None).expect("ok");
    assert_eq!(
        shown(&by_session),
        [
            (25, 21, "c", K::Assistant),
            (45, 20, "c", K::User),
            (45, 22, "c", K::Notice)
        ]
    );
    assert_eq!(sessions(&by_session), ["c"]);

    let by_host = filtered(&hub.store, 0, 1_000, None, Some(MAC_C), None).expect("ok");
    assert_eq!(shown(&by_host), [(25, 1, "b", K::User)]);
    assert_eq!(sessions(&by_host), ["b"]);
    let by_host = filtered(&hub.store, 0, 1_000, None, Some(MAC_B), None).expect("ok");
    assert_eq!(sessions(&by_host), ["a", "c"]);
    assert!(
        by_host.items.iter().all(|item| item.host == MAC_B),
        "the other host's items are gone"
    );

    let by_project = filtered(&hub.store, 0, 1_000, None, None, Some(CCWATCH_PROJECT)).expect("ok");
    assert_eq!(sessions(&by_project), ["b"]);
    let by_project = filtered(&hub.store, 0, 1_000, None, None, Some(PROJECT_A_NAME)).expect("ok");
    assert_eq!(sessions(&by_project), ["a", "c"]);

    // 없는 이름이나 서로 어긋하는 조건은 빈 응답일 뿐입니다(오류가 아닙니다).
    for (session, host, project) in [
        (Some("nope"), None, None),
        (None, Some("wsl"), None),
        (None, None, Some("~/elsewhere")),
        (Some("a"), Some(MAC_C), None),
        (None, Some(MAC_B), Some(CCWATCH_PROJECT)),
        (Some("A"), None, None),
    ] {
        let empty = filtered(&hub.store, 0, 1_000, session, host, project).expect("ok");
        assert!(
            empty.items.is_empty() && empty.sessions.is_empty(),
            "{session:?} {host:?} {project:?}"
        );
    }
}

/// 항목의 종류와 값을 두루 담은 `mac-b`의 세션 `a`, 늦게 도착한 `c`, 다른 기기·
/// 프로젝트의 `mac-c` 세션 `b`를 넣습니다. `PostToolUse`(seq 4)는 항목이 아닙니다.
fn catalog(store: &Store) {
    let events = [
        event(
            1,
            "a",
            "SessionStart",
            10,
            json!({"source": "startup", "session_title": "이름"}),
        ),
        event(
            2,
            "a",
            "UserPromptSubmit",
            20,
            json!({"prompt_excerpt": "프롬프트"}),
        ),
        event(3, "a", "PreToolUse", 30, json!({"tool_name": "Bash"})),
        event(4, "a", "PostToolUse", 31, json!({"tool_name": "Bash"})),
        event(5, "a", "Stop", 40, json!({})),
        event(
            6,
            "a",
            "Notification",
            50,
            json!({"title": "제목", "message": "내용"}),
        ),
        event(
            7,
            "a",
            "PermissionRequest",
            60,
            json!({"tool_name": "Edit"}),
        ),
        event(
            8,
            "a",
            "SubagentStart",
            70,
            json!({"agent_type": "general-purpose"}),
        ),
        event(
            9,
            "a",
            "SubagentStop",
            80,
            json!({"agent_type": "general-purpose"}),
        ),
        event(10, "a", "StopFailure", 90, json!({"error": "api_error"})),
        event(11, "a", "SessionEnd", 100, json!({"reason": "exit"})),
        // 늦게 도착해 `seq` 차례와 시각 차례가 다른 세션입니다. 같은 시각(45초)의
        // 둘은 `seq` 순입니다.
        event(
            20,
            "c",
            "UserPromptSubmit",
            45,
            json!({"prompt_excerpt": "프롬프트"}),
        ),
        event(21, "c", "Stop", 25, json!({})),
        event(
            22,
            "c",
            "Notification",
            45,
            json!({"title": "뒤에 온 알림"}),
        ),
    ];
    ingest(store, MAC_B, &events, RECEIVED);
    let mac_c = [envelope_of(
        MAC_C,
        PID,
        1,
        "b",
        "UserPromptSubmit",
        25,
        json!({"prompt_excerpt": "mac-c 프롬프트"}),
        CCWATCH,
    )];
    ingest(store, MAC_C, &mac_c, RECEIVED);
}

/// 항목이 상한을 넘으면 최신 쪽만 남고 그 사실이 `truncated`에 적힙니다.
#[test]
fn only_the_newest_twenty_thousand_items_are_kept() {
    let hub = hub();
    // 한 세션에 도구 호출 20,002개입니다(`seq` i는 `1_000 + i`초).
    let calls: Vec<Envelope> = (1..=20_002_u64)
        .map(|seq| {
            event(
                seq,
                "bulk",
                "PreToolUse",
                1_000 + i64::try_from(seq).expect("small"),
                json!({"tool_name": "Bash"}),
            )
        })
        .collect();
    for chunk in calls.chunks(2_000) {
        ingest(&hub.store, MAC_B, chunk, RECEIVED);
    }
    assert_eq!(crate::activity::ITEMS_MAX, 20_000);
    let value = read(&hub.store, 0, 1_000_000);
    assert!(value.truncated, "20,002 items do not fit");
    assert_eq!(value.items.len(), 20_000);
    // 가장 오래된 둘을 덜어냈습니다. 남은 것은 차례대로입니다.
    let edge =
        |item: Option<&ActivityItem>| item.map(|item| (item.seq, item.at.unix_timestamp() - T0));
    assert_eq!(edge(value.items.first()), Some((3, 1_003)));
    assert_eq!(edge(value.items.last()), Some((20_002, 21_002)));
    assert_eq!(sessions(&value), ["bulk"]);

    // 창 안이 정확히 상한이면 자르지 않습니다.
    let value = read(&hub.store, 0, 1_000 + 20_000);
    assert!(!value.truncated, "exactly the limit is not cut");
    assert_eq!(value.items.len(), 20_000);
    assert_eq!(edge(value.items.first()), Some((1, 1_001)));
    assert_eq!(edge(value.items.last()), Some((20_000, 21_000)));
}

/// 세션은 범위 안에 항목이 있거나 범위 동안 살아 있던 것입니다. 범위가 시작하기 전에
/// 끝난 세션은 빠지고, 범위 안에서 끝났거나 그 뒤에 끝난 세션은 남습니다.
#[test]
fn sessions_are_those_with_items_or_alive_during_the_range() {
    let hub = hub();
    let end = |seq: u64, session: &str, secs: i64| {
        event(seq, session, "SessionEnd", secs, json!({"reason": "exit"}))
    };
    ingest(
        &hub.store,
        MAC_B,
        &[
            start(1, "ended-inside", 10),
            end(2, "ended-inside", 50),
            start(10, "ended-before", -500),
            end(11, "ended-before", -400),
            start(20, "ended-after", 10),
            end(21, "ended-after", 2_000),
            start(30, "alive", 10),
            event(
                31,
                "alive",
                "UserPromptSubmit",
                20,
                json!({"prompt_excerpt": "프롬프트"}),
            ),
            event(32, "alive", "Stop", 30, json!({})),
            // 죽은 뒤에 범위 안에서 다시 살아난 세션입니다.
            start(40, "revived", -1_000),
            end(41, "revived", -900),
            event(
                42,
                "revived",
                "SessionStart",
                60,
                json!({"source": "resume"}),
            ),
            // 범위가 끝난 뒤에야 다시 살아난 세션입니다. 지금은 살아 있지만 범위
            // 동안에는 끝나 있었습니다.
            start(50, "revived-later", -1_000),
            end(51, "revived-later", -900),
            event(
                52,
                "revived-later",
                "SessionStart",
                3_000,
                json!({"source": "resume"}),
            ),
        ],
        RECEIVED,
    );
    // 이벤트가 하나도 없는 세션(하트비트로만 알게 됨)도 범위 동안 살아 있으면 실립니다.
    beat(
        &hub.store,
        MAC_B,
        5,
        vec![discovered(PID + 7, "found", "busy")],
    );

    let value = read(&hub.store, 0, 100);
    assert_eq!(
        sessions(&value),
        ["found", "alive", "ended-after", "ended-inside", "revived"],
        "ended-before and revived-later were not alive during (0, 100]"
    );
    // 끝난 시각은 목록의 `ended_at`(허브 시각) 그대로입니다.
    assert_eq!(
        session(&value, "ended-inside").ended_at,
        Some(at(T0 + RECEIVED))
    );
    assert_eq!(
        session(&value, "ended-after").ended_at,
        Some(at(T0 + RECEIVED))
    );
    assert_eq!(session(&value, "alive").ended_at, None);
    assert_eq!(
        session(&value, "revived").ended_at,
        None,
        "it is alive again"
    );
    // 하트비트로 찾은 세션의 시작 시각은 프로세스의 시작 시각이고 항목은 없습니다.
    assert_eq!(session(&value, "found").started_at, at(T0));
    assert!(value.items.iter().all(|item| item.session_id != "found"));
    assert_eq!(session(&value, "found").title, "project-a · found");
    assert_eq!(session(&value, "alive").title, "프롬프트");

    // 창을 옮기면 같은 규칙이 다른 세션을 고릅니다. -500 ~ -300에는 `ended-before`의
    // 끝(-400)이 있지만, 그때 다시 살아나기 전인 `revived` 둘은 이미(-900) 끝나
    // 있었습니다.
    let value = read(&hub.store, -500, -300);
    assert_eq!(sessions(&value), ["ended-before"]);
    assert_eq!(
        session(&value, "ended-before").ended_at,
        Some(at(T0 + RECEIVED)),
        "ended_at is when the hub saw the end, not the event time"
    );
    // -800 ~ -600에는 아무도 살아 있지 않았습니다.
    let value = read(&hub.store, -800, -600);
    assert!(value.sessions.is_empty(), "{:?}", sessions(&value));
    // 끝나기 전의 `revived` 둘은 살아 있었습니다(첫 전이가 -1_000).
    let value = read(&hub.store, -950, -850);
    assert_eq!(sessions(&value), ["revived", "revived-later"]);
    assert_eq!(session(&value, "revived").state_since, Some(at(T0 - 1_000)));
}

/// 세션의 `state`·`state_since`는 세션이 범위 안에서 처음 보이는 순간의 화면 상태입니다.
/// 목록과 같은 함수로 정하므로 `idle`·`unknown`도 있습니다.
#[test]
fn the_session_state_is_the_value_at_from() {
    let hub = hub();
    // 기기는 한 시간 전부터 연결돼 있습니다.
    beat(&hub.store, MAC_B, -HOUR, vec![]);
    ingest(
        &hub.store,
        MAC_B,
        &[
            start(1, "w", 10),
            event(2, "w", "UserPromptSubmit", 20, json!({})),
            event(3, "w", "Stop", 90, json!({})),
            // 범위 안에서 생긴 세션입니다.
            start(10, "born", 60),
            // 입력 대기가 30분을 넘은 세션과 막 시작된 세션입니다.
            event(20, "long-wait", "Stop", -2 * HOUR, json!({})),
            event(30, "fresh-wait", "Stop", -MINUTE, json!({})),
        ],
        RECEIVED,
    );
    let state = |value: &Activity, id: &str| {
        let row = session(value, id);
        (row.state.map(|state| state.to_string()), row.state_since)
    };

    // 창이 30초부터면 `w`는 그때 작업 중이었습니다(지금은 90초에 입력 대기입니다).
    let value = read(&hub.store, 30, 100);
    assert_eq!(sessions(&value), ["born", "fresh-wait", "long-wait", "w"]);
    assert_eq!(
        state(&value, "w"),
        (Some("working".to_owned()), Some(at(T0 + 20)))
    );
    // 범위 안에서 생긴 세션은 첫 전이의 상태·시각입니다.
    assert_eq!(
        state(&value, "born"),
        (Some("starting".to_owned()), Some(at(T0 + 60)))
    );
    assert_eq!(
        state(&value, "long-wait"),
        (Some("idle".to_owned()), Some(at(T0 - 2 * HOUR)))
    );
    assert_eq!(
        state(&value, "fresh-wait"),
        (Some("waiting_input".to_owned()), Some(at(T0 - MINUTE)))
    );

    // 창이 바뀌면 그 창의 `from`에서 다시 정합니다.
    let value = read(&hub.store, 95, 200);
    assert_eq!(sessions(&value), ["born", "fresh-wait", "long-wait", "w"]);
    assert_eq!(
        state(&value, "w"),
        (Some("waiting_input".to_owned()), Some(at(T0 + 90)))
    );
    assert_eq!(
        state(&value, "born"),
        (Some("starting".to_owned()), Some(at(T0 + 60))),
        "it never left its first state"
    );
}

/// 기기가 끊겨 있던 때의 살아 있는 상태는 `unknown`입니다(목록과 같은 규칙).
#[test]
fn a_session_of_a_host_without_a_heartbeat_is_unknown_at_from() {
    let hub = hub();
    ingest(
        &hub.store,
        MAC_B,
        &[
            start(1, "w", 10),
            event(2, "w", "UserPromptSubmit", 20, json!({})),
        ],
        RECEIVED,
    );
    let value = read(&hub.store, 30, 100);
    assert_eq!(
        session(&value, "w").state.map(|state| state.to_string()),
        Some("unknown".to_owned())
    );
    assert_eq!(session(&value, "w").state_since, Some(at(T0 + 20)));
}

/// 연결돼 있다가 `from` 전에 끊긴 기기도 같습니다. 끝난 세션은 끊겨도 그대로입니다.
#[test]
fn a_session_of_a_host_that_went_offline_before_from_is_unknown() {
    let hub = hub();
    beat(&hub.store, MAC_B, -HOUR, vec![]);
    sweep(&hub.store, -MINUTE);
    ingest(
        &hub.store,
        MAC_B,
        &[
            start(1, "w", 10),
            event(2, "w", "UserPromptSubmit", 20, json!({})),
            // -900에 끝났다가 60초에 다시 시작한 세션입니다. `from`(30초)에는 끝나
            // 있었으므로 띠는 끝난 상태에서 시작합니다.
            start(10, "revived", -1_000),
            event(11, "revived", "SessionEnd", -900, json!({"reason": "exit"})),
            event(
                12,
                "revived",
                "SessionStart",
                60,
                json!({"source": "resume"}),
            ),
        ],
        RECEIVED,
    );
    let value = read(&hub.store, 30, 100);
    assert_eq!(sessions(&value), ["revived", "w"]);
    assert_eq!(
        session(&value, "w").state.map(|state| state.to_string()),
        Some("unknown".to_owned())
    );
    assert_eq!(
        session(&value, "revived")
            .state
            .map(|state| state.to_string()),
        Some("ended".to_owned()),
        "a finished session is not covered by unknown"
    );
    assert_eq!(session(&value, "revived").state_since, Some(at(T0 - 900)));
}

/// 죽은 세션이 범위 안에서 다시 살아났으면 응답에 실리고, 띠는 죽은 상태에서
/// 시작합니다.
#[test]
fn a_session_that_came_back_to_life_starts_its_band_dead() {
    // 다른 프로세스(`PID + 1`)에서 돌다 하트비트 두 번을 놓쳐 죽은 세션입니다. 죽은
    // 시각은 마지막 이벤트의 시각이고, 60초에 다시 살아났습니다.
    let hub = hub();
    beat(&hub.store, MAC_B, -HOUR, vec![]);
    let zombie = |seq: u64, name: &str, secs: i64, data: Value| {
        envelope_of(MAC_B, PID + 1, seq, "zombie", name, secs, data, PROJECT_A)
    };
    ingest(
        &hub.store,
        MAC_B,
        &[zombie(
            1,
            "SessionStart",
            -1_000,
            json!({"source": "startup"}),
        )],
        -950,
    );
    beat(&hub.store, MAC_B, -900, vec![process(PID)]);
    beat(&hub.store, MAC_B, -800, vec![process(PID)]);
    ingest(
        &hub.store,
        MAC_B,
        &[zombie(2, "SessionStart", 60, json!({"source": "resume"}))],
        RECEIVED,
    );
    let value = read(&hub.store, 30, 100);
    assert_eq!(sessions(&value), ["zombie"]);
    let row = session(&value, "zombie");
    assert_eq!(row.state, Some(ccwatch_core::state::DisplayState::Dead));
    assert_eq!(row.state_since, Some(at(T0 - 1_000)));
    assert_eq!(row.ended_at, None, "it is alive again now");
    // 죽은 채로만 있던 기간에는 실리지 않습니다.
    let value = read(&hub.store, -700, -600);
    assert!(value.sessions.is_empty(), "{:?}", sessions(&value));
}

/// 기간 전체가 기록 시작보다 이르면 받아들여지지 않습니다. 기록 시작은 남아 있는
/// 전이 가운데 가장 이른 시각입니다(M6의 구조 맵과 같은 값).
#[test]
fn a_range_entirely_before_the_recorded_history_is_refused() {
    let hub = hub();
    // 기록이 하나도 없으면 거절하지 않습니다(빈 응답).
    let value = read(&hub.store, 0, 100);
    assert!(value.items.is_empty() && value.sessions.is_empty());

    ingest(
        &hub.store,
        MAC_B,
        &[
            start(1, "w", 10),
            event(2, "w", "UserPromptSubmit", 20, json!({})),
        ],
        RECEIVED,
    );
    // 기록 시작은 첫 전이(T0 + 10)입니다. 끝이 그 전에 있는 기간은 400입니다.
    for to in [-100, 0, 9] {
        assert_eq!(
            filtered(&hub.store, to - 10, to, None, None, None)
                .expect_err("before the recorded history")
                .to_string(),
            "before_recorded_history",
            "to = {to}"
        );
    }
    // 정확히 기록 시작까지는 받습니다. 기록 시작에 걸친 기간도 받아 기록이 있는
    // 동안만 돌아옵니다(타임라인과 같습니다).
    let value = filtered(&hub.store, -100, 10, None, None, None).expect("ok");
    assert_eq!(shown(&value), [(10, 1, "w", ItemKind::SessionStart)]);
    let value = filtered(&hub.store, -100, 100, None, None, None).expect("ok");
    assert_eq!(value.items.len(), 2);
}

/// 채널에 쌓인 메시지를 (이벤트 이름, JSON)로 돌려줍니다.
fn drained(receiver: &mut broadcast::Receiver<SseMessage>) -> Vec<(&'static str, Value)> {
    let mut messages = Vec::new();
    while let Ok(message) = receiver.try_recv() {
        messages.push((
            message.event,
            serde_json::from_str(&message.data).expect("json"),
        ));
    }
    messages
}

fn body(envelopes: &[Envelope]) -> IngestBody {
    IngestBody {
        host: MAC_B.to_owned(),
        events: envelopes.to_vec(),
    }
}

/// ingest는 항목이 되는 봉투마다 `activity` 메시지를 냅니다. 세션 메시지 뒤에 저장한
/// 차례(`seq`)대로이고, 본문은 다시 읽은 항목에 제목과 프로젝트를 더한 것입니다.
#[test]
fn ingest_publishes_the_items_after_the_session_messages_in_seq_order() {
    let hub = hub();
    let mut rx = hub.store.subscribe();
    // 도착 차례는 뒤죽박죽입니다. 항목은 저장한 차례대로 나갑니다.
    let batch = [
        event(3, "s", "PreToolUse", 30, json!({"tool_name": "Bash"})),
        event(
            1,
            "s",
            "SessionStart",
            10,
            json!({"source": "startup", "session_title": "이름"}),
        ),
        event(4, "s", "PostToolUse", 40, json!({"tool_name": "Bash"})),
        event(
            2,
            "s",
            "UserPromptSubmit",
            20,
            json!({"prompt_excerpt": "프롬프트"}),
        ),
    ];
    ingest(&hub.store, MAC_B, &batch, RECEIVED);
    let messages = drained(&mut rx);
    let names: Vec<&str> = messages.iter().map(|message| message.0).collect();
    assert_eq!(
        names,
        ["session", "activity", "activity", "activity"],
        "PostToolUse is not an item"
    );
    // 세션 메시지는 목록의 행과 같습니다(그대로입니다).
    let rows = hub
        .store
        .sessions_json(at(T0 + RECEIVED), true)
        .expect("sessions");
    assert_eq!(messages[0].1, rows[0]);
    // 항목 메시지는 항목 + 그 세션의 현재 제목 + 프로젝트입니다.
    assert_eq!(
        messages[1].1,
        json!({
            "at": at(T0 + 10).to_string(),
            "seq": 1,
            "session_id": "s",
            "host": "mac-b",
            "kind": "session_start",
            "source": "startup",
            "title": "이름",
            "project": PROJECT_A_NAME,
        })
    );
    assert_eq!(messages[2].1["seq"], 2);
    assert_eq!(messages[2].1["kind"], "user");
    assert_eq!(messages[2].1["text"], "프롬프트");
    assert_eq!(messages[3].1["seq"], 3);
    assert_eq!(messages[3].1["tool"], "Bash");
    // SSE로 받은 항목은 `GET /api/v1/activity`로 다시 읽은 항목과 같습니다.
    let value = read(&hub.store, 0, 1_000);
    assert_eq!(value.items.len(), 3);
    for ((_, sent), item) in messages[1..].iter().zip(&value.items) {
        let mut sent = sent.clone();
        let fields = sent.as_object_mut().expect("an object");
        assert_eq!(fields.remove("title"), Some(json!("이름")));
        assert_eq!(fields.remove("project"), Some(json!(PROJECT_A_NAME)));
        assert_eq!(sent, item.to_json());
    }
}

/// 항목 메시지의 제목은 그 세션의 **현재** 제목입니다(묶음을 다 접은 뒤의 값).
#[test]
fn the_sse_item_carries_the_current_title_and_project() {
    let hub = hub();
    let mut rx = hub.store.subscribe();
    // 이름이 없는 세션입니다. 제목은 마지막 프롬프트의 첫 줄이라 같은 묶음의 두
    // 항목이 둘 다 접힌 뒤의 값을 씁니다.
    ingest(
        &hub.store,
        MAC_B,
        &[
            event(
                1,
                "s",
                "UserPromptSubmit",
                10,
                json!({"prompt_excerpt": "첫 프롬프트"}),
            ),
            event(
                2,
                "s",
                "UserPromptSubmit",
                20,
                json!({"prompt_excerpt": "\n둘째 프롬프트\n둘째 줄"}),
            ),
        ],
        RECEIVED,
    );
    let messages = drained(&mut rx);
    assert_eq!(messages[0].0, "session");
    let items = &messages[1..];
    assert_eq!(items.len(), 2);
    for (_, item) in items {
        assert_eq!(item["title"], "둘째 프롬프트", "{item}");
        assert_eq!(item["project"], PROJECT_A_NAME);
    }
    // 같은 묶음을 다시 보내면 전부 중복이라 아무것도 나가지 않습니다.
    ingest(
        &hub.store,
        MAC_B,
        &[event(
            2,
            "s",
            "UserPromptSubmit",
            20,
            json!({"prompt_excerpt": "다시 보낸 프롬프트"}),
        )],
        RECEIVED,
    );
    assert!(drained(&mut rx).is_empty(), "duplicates publish nothing");

    // 항목이 아닌 이벤트만 있으면 세션 메시지만 나갑니다.
    ingest(
        &hub.store,
        MAC_B,
        &[event(
            3,
            "s",
            "PostToolUse",
            30,
            json!({"tool_name": "Read"}),
        )],
        RECEIVED,
    );
    assert_eq!(
        drained(&mut rx)
            .iter()
            .map(|message| message.0)
            .collect::<Vec<_>>(),
        ["session"]
    );

    // 작업 디렉터리를 모르는 세션은 프로젝트가 비어 있고 제목은 id8뿐입니다.
    let bare = envelope_of(MAC_B, PID + 1, 4, "p", "Stop", 10, json!({}), "");
    ingest(&hub.store, MAC_B, &[bare], RECEIVED);
    let messages = drained(&mut rx);
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1].0, "activity");
    assert_eq!(messages[1].1["title"], "p");
    assert_eq!(messages[1].1["project"], Value::Null);
    assert_eq!(messages[1].1["kind"], "assistant");
    assert!(messages[1].1.get("text").is_none(), "{messages:?}");
}

/// 실패해 되돌린 묶음은 항목 메시지도 내보내지 않습니다. 메시지는 커밋한 뒤에야
/// 나갑니다.
#[test]
fn a_failed_ingest_publishes_no_activity() {
    let hub = hub();
    let mut rx = hub.store.subscribe();
    let mut overflow = event(2, "s", "PreToolUse", 20, json!({"tool_name": "Bash"}));
    overflow.seq = u64::MAX;
    let batch = [start(1, "s", 10), overflow];
    let err = hub
        .store
        .ingest(&host(MAC_B), &body(&batch), at(T0 + RECEIVED))
        .expect_err("rejected");
    assert!(
        matches!(err, crate::error::HubError::SeqOutOfRange(u64::MAX)),
        "{err:?}"
    );
    assert!(
        drained(&mut rx).is_empty(),
        "a rolled-back batch publishes nothing"
    );
    let value = read(&hub.store, 0, 1_000);
    assert!(value.items.is_empty() && value.sessions.is_empty());
    // 거기에 새 이벤트가 오면 그것만 나갑니다.
    ingest(
        &hub.store,
        MAC_B,
        &[start(1, "s", 10), event(3, "s", "Stop", 30, json!({}))],
        RECEIVED,
    );
    let messages = drained(&mut rx);
    assert_eq!(
        messages.iter().map(|message| message.0).collect::<Vec<_>>(),
        ["session", "activity", "activity"]
    );
    assert_eq!(messages[1].1["seq"], 1);
    assert_eq!(messages[2].1["seq"], 3);
}

/// 글(`data_json`)을 읽을 수 없는 이벤트 행은 값만 없는 항목으로 살립니다(시각과
/// 종류만으로도 표시할 수 있습니다). 창에 걸린 행의 시각을 읽을 수 없으면 추측하여
/// 순서를 정하지 않고 오류로 알립니다.
#[test]
fn an_unreadable_event_time_is_reported_and_unreadable_data_only_drops_the_value() {
    let hub = hub();
    catalog(&hub.store);
    {
        let conn = hub.store.lock();
        conn.execute(
            "UPDATE events SET data_json = 'not json' WHERE session_id = 'a' AND seq = 2",
            [],
        )
        .expect("corrupt");
    }
    let value = read(&hub.store, 0, 1_000);
    assert_eq!(value.items.len(), 14, "the row is still an item");
    assert_eq!(value.items[1].kind, ItemKind::User);
    assert_eq!(value.items[1].value, None);

    // 30초 행의 시각에서 초와 시간대를 지웠습니다. 글자순으로는 여전히 창 안입니다.
    {
        let conn = hub.store.lock();
        conn.execute(
            "UPDATE events SET ts = '2024-12-01T19:44:32' WHERE session_id = 'a' AND seq = 3",
            [],
        )
        .expect("corrupt");
    }
    let err = hub
        .store
        .activity(at(T0 + 100_000), at(T0), at(T0 + 1_000), None, None, None)
        .expect_err("must fail loudly");
    assert!(err.to_string().contains("2024-12-01T19:44:32"), "{err}");
}
