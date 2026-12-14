//! 유령 세션 시험 (docs/ghost-cleanup-state-colors-design-2026-12-14.md §1).
//!
//! 판정 기준 네 가지, 숨김의 갱신(다시 살아나면 풀림), 그리고 읽기 걸러냄(목록·
//! 타임라인에서 빼고 `show_ghosts`로 다시 보는 것)을 봅니다. 행은 SQL로 직접 심습니다.
//! 판정이 읽는 열(`sessions`·`hosts`·`transitions`·`session_hides`)만 쓰면 되기
//! 때문입니다.

use ccwatch_core::envelope::Timestamp;

use super::Store;
use super::ghost::GhostReason;

/// 기준 시각(초)입니다. 2026-12-14T00:00:00Z.
const NOW: i64 = 1_797_206_400;
/// 하루입니다(초).
const DAY: i64 = 86_400;
/// 한 시간입니다(초).
const HOUR: i64 = 3_600;

fn at(secs: i64) -> Timestamp {
    Timestamp::from_unix_secs(NOW + secs).expect("valid")
}

/// 상태 이름을 감소기 상태로 옮깁니다. 모르는 이름은 `starting`입니다.
fn session_state(name: &str) -> ccwatch_core::state::SessionState {
    use ccwatch_core::state::SessionState as S;
    match name {
        "working" => S::Working,
        "waiting_input" => S::WaitingInput,
        "needs_approval" => S::NeedsApproval,
        "errored" => S::Errored,
        "ended" => S::Ended,
        "dead" => S::Dead,
        _ => S::Starting,
    }
}

/// 임시 데이터베이스가 든 저장소와 그 디렉터리입니다. 디렉터리는 시험이 끝날 때
/// 지워지도록 시험 안에 `_dir`로 남겨 둡니다.
fn store() -> (Store, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("hub.db");
    let store = Store::open(&path, ccwatch_core::state::DEFAULT_IDLE_AFTER).expect("open");
    (store, dir)
}

/// 세션 한 행을 심습니다. 전이는 `(몇 초 전, 상태)` 목록대로 적습니다.
#[allow(clippy::too_many_arguments)]
fn seed(
    store: &Store,
    session: &str,
    host: &str,
    state: &str,
    state_since_ago: i64,
    last_event_ago: i64,
    project: Option<&str>,
    pid: Option<i64>,
    transitions: &[(i64, &str)],
) {
    let conn = store.lock();
    conn.execute(
        "INSERT INTO hosts (name, status, heartbeat_processes_json)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(name) DO NOTHING",
        rusqlite::params![
            host,
            "online",
            serde_json::to_string(&serde_json::json!([{
                "pid": 900,
                "proc_start": "2026-12-13T00:00:00Z",
                "exe": "claude",
                "session_id": "live-session",
            }]))
            .expect("json")
        ],
    )
    .expect("host");
    let host_id: i64 = conn
        .query_row("SELECT host_id FROM hosts WHERE name = ?1", [host], |row| {
            row.get(0)
        })
        .expect("host id");
    // 목록 읽기가 `view_json`을 되읽으므로 진짜 감소기 상태를 심습니다.
    let mut view = ccwatch_core::state::SessionView::new(session);
    view.state = session_state(state);
    view.state_since = at(-state_since_ago);
    view.last_event_at = at(-last_event_ago);
    view.claude_pid = pid.map(|pid| u32::try_from(pid).expect("small pid"));
    view.proc_start = Some(at(-DAY));
    conn.execute(
        "INSERT INTO sessions (session_id, host_id, pid, proc_start, project, state, state_since,
                               last_event_at, started_at, view_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?7, ?9)",
        rusqlite::params![
            session,
            host_id,
            pid,
            at(-DAY).to_string(),
            project,
            state,
            at(-state_since_ago).to_string(),
            at(-last_event_ago).to_string(),
            serde_json::to_string(&view).expect("view json"),
        ],
    )
    .expect("session");
    for (ago, state) in transitions {
        conn.execute(
            "INSERT INTO transitions (at, kind, session_id, host_id, state)
             VALUES (?1, 'session', ?2, ?3, ?4)",
            rusqlite::params![at(-ago).to_string(), session, host_id, state],
        )
        .expect("transition");
    }
}

/// 후보의 (세션 id, 사유) 목록입니다.
fn found(store: &Store) -> Vec<(String, GhostReason)> {
    let mut candidates = store.ghost_candidates(at(0)).expect("candidates");
    candidates.sort_by(|a, b| a.session_id.cmp(&b.session_id));
    candidates
        .into_iter()
        .map(|candidate| (candidate.session_id, candidate.reason))
        .collect()
}

#[test]
fn a_stale_dead_session_is_a_ghost_but_a_recent_one_is_not() {
    let (store, _dir) = store();
    // 나흘 전에 마지막 이벤트가 온 죽은 세션과 방금 죽은 세션입니다.
    seed(
        &store,
        "old-dead",
        "mac-b",
        "dead",
        4 * DAY,
        4 * DAY,
        Some("~/working/a"),
        None,
        &[(4 * DAY, "working"), (4 * DAY, "dead")],
    );
    seed(
        &store,
        "fresh-dead",
        "mac-b",
        "dead",
        HOUR,
        HOUR,
        Some("~/working/a"),
        None,
        &[(HOUR, "working"), (HOUR, "dead")],
    );
    assert_eq!(
        found(&store),
        [("old-dead".to_owned(), GhostReason::StaleDead)]
    );
    // 끝난 세션도 같은 규칙입니다.
    seed(
        &store,
        "old-ended",
        "mac-b",
        "ended",
        2 * DAY,
        2 * DAY,
        None,
        None,
        &[(2 * DAY, "ended")],
    );
    assert_eq!(
        found(&store),
        [
            ("old-dead".to_owned(), GhostReason::StaleDead),
            ("old-ended".to_owned(), GhostReason::StaleDead),
        ]
    );
}

#[test]
fn a_session_that_never_worked_and_went_quiet_is_a_ghost() {
    let (store, _dir) = store();
    // 이틀 전에 starting만 찍고 조용해진 재등록 흔적입니다.
    seed(
        &store,
        "trace",
        "mac-b",
        "starting",
        2 * DAY,
        2 * DAY,
        Some("~/working/a"),
        None,
        &[(2 * DAY, "starting")],
    );
    // 일한 적이 있으면(working 전이) 유령이 아닙니다.
    seed(
        &store,
        "worked",
        "mac-b",
        "waiting_input",
        2 * DAY,
        2 * DAY,
        Some("~/working/a"),
        None,
        &[(2 * DAY, "working"), (2 * DAY, "waiting_input")],
    );
    // 조용하지 않은(방금 시작한) 세션도 유령이 아닙니다.
    seed(
        &store,
        "fresh",
        "mac-b",
        "starting",
        60,
        60,
        Some("~/working/a"),
        None,
        &[(60, "starting")],
    );
    assert_eq!(
        found(&store),
        [("trace".to_owned(), GhostReason::NeverWorked)]
    );
}

#[test]
fn a_live_pid_missing_from_the_heartbeat_is_a_ghost() {
    let (store, _dir) = store();
    // 하트비트(심기에서 온라인 상태)는 pid 900(`live-session`)만 삽니다. pid가
    // 다른 살아 있는 세션은 프로세스가 확인되지 않습니다.
    seed(
        &store,
        "gone-pid",
        "mac-b",
        "starting",
        HOUR,
        HOUR,
        Some("~/working/a"),
        Some(1234),
        &[(HOUR, "starting")],
    );
    // pid를 모르는 세션은 판정할 수 없습니다.
    seed(
        &store,
        "no-pid",
        "mac-b",
        "starting",
        HOUR,
        HOUR,
        Some("~/working/a"),
        None,
        &[(HOUR, "starting")],
    );
    // 하트비트가 보고한 세션 id는 살아 있습니다.
    seed(
        &store,
        "live-session",
        "mac-b",
        "working",
        HOUR,
        HOUR,
        Some("~/working/a"),
        Some(900),
        &[(HOUR, "working")],
    );
    // 죽었거나 끝난 세션은 이 기준으로 보지 않습니다(stale_dead가 있음).
    seed(
        &store,
        "dead-pid",
        "mac-b",
        "dead",
        30,
        30,
        Some("~/working/a"),
        Some(4321),
        &[(30, "dead")],
    );
    assert_eq!(
        found(&store),
        [("gone-pid".to_owned(), GhostReason::PidMissing)]
    );
}

#[test]
fn a_tmp_project_idle_for_an_hour_is_a_ghost() {
    let (store, _dir) = store();
    seed(
        &store,
        "tmp-old",
        "mac-b",
        "working",
        2 * HOUR,
        2 * HOUR,
        Some("/tmp/scratch"),
        Some(900),
        &[(2 * HOUR, "working")],
    );
    // 같은 임시 경로라도 활동이 최근이면 유령이 아닙니다.
    seed(
        &store,
        "tmp-fresh",
        "mac-b",
        "working",
        10 * 60,
        10 * 60,
        Some("/private/tmp/scratch"),
        Some(900),
        &[(10 * 60, "working")],
    );
    // 임시 경로가 아닌 프로젝트는 무활동이 길어도 이 기준에 해당하지 않습니다.
    // (`~/working/sandbox/tmp`는 이름이 tmp일 뿐 앞부분이 임시 경로가 아닙니다.)
    seed(
        &store,
        "named-tmp",
        "mac-b",
        "working",
        2 * HOUR,
        2 * HOUR,
        Some("~/working/sandbox/tmp"),
        Some(900),
        &[(2 * HOUR, "working")],
    );
    // `/tmpfoo`는 임시 경로가 아닙니다.
    seed(
        &store,
        "tmpfoo",
        "mac-b",
        "working",
        2 * HOUR,
        2 * HOUR,
        Some("/tmpfoo"),
        Some(900),
        &[(2 * HOUR, "working")],
    );
    assert_eq!(
        found(&store),
        [("tmp-old".to_owned(), GhostReason::TmpPath)]
    );
}

#[test]
fn apply_hides_then_unhides_when_a_session_comes_back() {
    let (store, _dir) = store();
    seed(
        &store,
        "ghost-1",
        "mac-b",
        "dead",
        3 * DAY,
        3 * DAY,
        Some("~/working/a"),
        None,
        &[(3 * DAY, "dead")],
    );
    seed(
        &store,
        "live-1",
        "mac-b",
        "working",
        60,
        60,
        Some("~/working/a"),
        Some(900),
        &[(60, "working")],
    );
    let report = store.apply_ghost_hides(at(0)).expect("apply");
    assert_eq!(
        (report.hidden, report.kept, report.unhidden),
        (1, 0, 0),
        "the stale dead session is hidden"
    );
    // 다시 실행해도 결과가 같습니다(멱등).
    let report = store.apply_ghost_hides(at(0)).expect("apply again");
    assert_eq!((report.hidden, report.kept, report.unhidden), (0, 1, 0));
    {
        let conn = store.lock();
        let (reason,): (String,) = conn
            .query_row(
                "SELECT reason FROM session_hides WHERE session_id = 'ghost-1'",
                [],
                |row| Ok((row.get(0)?,)),
            )
            .expect("the hide row");
        assert_eq!(reason, "stale_dead");
    }

    // 숨긴 세션은 기본 목록·타임라인에서 빠지고 `show_ghosts`로 다시 보입니다.
    let ids = |ghosts: bool| -> Vec<String> {
        store
            .sessions_json_filtered(at(0), true, None, ghosts)
            .expect("list")
            .iter()
            .map(|row| row["session_id"].as_str().expect("id").to_owned())
            .collect()
    };
    assert_eq!(ids(false), ["live-1"]);
    let shown = ids(true);
    assert_eq!(shown.len(), 2);
    let ghost_row = store
        .sessions_json_filtered(at(0), true, None, true)
        .expect("list")
        .into_iter()
        .find(|row| row["session_id"] == "ghost-1")
        .expect("the ghost row");
    assert_eq!(ghost_row["ghost_reason"], "stale_dead");

    let timeline = |ghosts: bool| -> Vec<String> {
        store
            .timeline_with(at(0), at(-DAY), at(0), None, None, true, false, ghosts)
            .expect("timeline")
            .lanes
            .into_iter()
            .map(|lane| lane.session_id)
            .collect()
    };
    assert_eq!(timeline(false), ["live-1"]);
    let shown = store
        .timeline_with(at(0), at(-DAY), at(0), None, None, true, false, true)
        .expect("timeline");
    assert_eq!(shown.lanes.len(), 2);
    let ghost_lane = shown
        .lanes
        .iter()
        .find(|lane| lane.session_id == "ghost-1")
        .expect("the ghost lane");
    assert!(ghost_lane.ghost);
    let live_lane = shown
        .lanes
        .iter()
        .find(|lane| lane.session_id == "live-1")
        .expect("the live lane");
    assert!(!live_lane.ghost);
    // 숨긴 유령 줄만 응답에 표시가 붙습니다.
    let json = serde_json::to_value(&shown).expect("serializable");
    let ghost_json = json["lanes"]
        .as_array()
        .expect("lanes")
        .iter()
        .find(|lane| lane["session_id"] == "ghost-1")
        .expect("the ghost lane");
    assert_eq!(ghost_json["ghost"], true);

    // 숨긴 세션이 다시 살아나면(죽음이 오래되지 않으면) 다시 실행했을 때 풀립니다.
    {
        let conn = store.lock();
        conn.execute(
            "UPDATE sessions SET state = 'working', state_since = ?1, last_event_at = ?1
             WHERE session_id = 'ghost-1'",
            rusqlite::params![at(-60).to_string()],
        )
        .expect("revive");
        conn.execute(
            "INSERT INTO transitions (at, kind, session_id, host_id, state)
             VALUES (?1, 'session', 'ghost-1',
                     (SELECT host_id FROM sessions WHERE session_id = 'ghost-1'), 'working')",
            rusqlite::params![at(-60).to_string()],
        )
        .expect("transition");
    }
    let report = store.apply_ghost_hides(at(0)).expect("apply");
    assert_eq!(
        (report.hidden, report.kept, report.unhidden),
        (0, 0, 1),
        "the revived session is unhidden"
    );
    assert_eq!(ids(false), ["ghost-1", "live-1"]);
}
