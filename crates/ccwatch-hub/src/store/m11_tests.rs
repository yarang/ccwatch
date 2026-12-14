//! M11 1단계 저장소 단위 테스트: 아키텍처·그룹·버전 비교·`presence`·`sessions_24h`·`first_seen_at`·필터
//! (docs/tasks/m11.md 1단계).

use std::time::Duration as StdDuration;

use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::PROVIDER;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::Capabilities;
use ccwatch_core::wire::Heartbeat;
use ccwatch_core::wire::IngestBody;
use serde_json::Value;
use serde_json::json;
use time::Duration;

use crate::config::HostEntry;
use crate::store::HostFilter;
use crate::store::HostPresence;
use crate::store::Store;
use crate::store::is_outdated;

const T0: i64 = 1_796_947_200; // 2026-12-11T00:00:00Z
const HUB_VER: &str = "0.1.0+abc1234";
const OLD_VER: &str = "0.1.0+old0000";

fn at(secs: i64) -> Timestamp {
    Timestamp::from_unix_secs(secs).expect("valid timestamp")
}

fn at_ms(secs: i64, millis: i64) -> Timestamp {
    at(secs)
        .checked_add(Duration::milliseconds(millis))
        .expect("valid timestamp")
}

fn entry(
    name: &str,
    group: Option<&str>,
    display_name: Option<&str>,
    note: Option<&str>,
) -> HostEntry {
    HostEntry {
        name: name.to_owned(),
        token_sha256: "a".repeat(64),
        group: group.map(str::to_owned),
        display_name: display_name.map(str::to_owned),
        note: note.map(str::to_owned),
    }
}

fn beat(
    store: &Store,
    host: &HostEntry,
    now: Timestamp,
    version: &str,
    os: Option<&str>,
    arch: Option<&str>,
) {
    store
        .heartbeat(
            host,
            &Heartbeat {
                v: 1,
                host: host.name.clone(),
                ts: now,
                agent_version: version.to_owned(),
                os: os.map(str::to_owned),
                arch: arch.map(str::to_owned),
                capabilities: Capabilities::default(),
                processes: Vec::new(),
            },
            now,
        )
        .expect("heartbeat");
}

fn event(host: &str, seq: u64, session: &str, name: &str, ts: Timestamp) -> Envelope {
    Envelope {
        v: 1,
        provider: PROVIDER.to_owned(),
        host: host.to_owned(),
        seq,
        ts,
        claude_pid: None,
        proc_start: None,
        parent_claude_pid: None,
        parent_proc_start: None,
        entrypoint: None,
        event: name.to_owned(),
        session_id: session.to_owned(),
        cwd: "/work/project".to_owned(),
        data: match name {
            "SessionStart" => json!({"source": "startup"}),
            "SessionEnd" => json!({"reason": "exit"}),
            _ => json!({}),
        }
        .as_object()
        .cloned()
        .unwrap_or_default(),
    }
}

fn by_name<'a>(rows: &'a [Value], name: &str) -> &'a Value {
    rows.iter()
        .find(|row| row["name"] == name)
        .unwrap_or_else(|| panic!("host {name} not found in {rows:?}"))
}

#[test]
fn presence_thresholds_match_two_minutes_and_one_hour() {
    let base = at(T0);
    assert_eq!(HostPresence::derive(None, base), HostPresence::Never);
    // 시계 오차(미래 하트비트)·방금·정확히 2분은 모두 `online`입니다.
    assert_eq!(
        HostPresence::derive(Some(at(T0 + 5)), base),
        HostPresence::Online
    );
    assert_eq!(HostPresence::derive(Some(base), base), HostPresence::Online);
    assert_eq!(
        HostPresence::derive(Some(base), at(T0 + 120)),
        HostPresence::Online
    );
    // 2분을 1ms라도 넘으면 `stale`, 정확히 1시간까지 `stale`입니다.
    assert_eq!(
        HostPresence::derive(Some(base), at_ms(T0 + 120, 1)),
        HostPresence::Stale
    );
    assert_eq!(
        HostPresence::derive(Some(base), at(T0 + 1_800)),
        HostPresence::Stale
    );
    assert_eq!(
        HostPresence::derive(Some(base), at(T0 + 3_600)),
        HostPresence::Stale
    );
    // 1시간을 1ms라도 넘으면 `offline`입니다.
    assert_eq!(
        HostPresence::derive(Some(base), at_ms(T0 + 3_600, 1)),
        HostPresence::Offline
    );
    assert_eq!(
        HostPresence::derive(Some(base), at(T0 + 86_400)),
        HostPresence::Offline
    );

    for presence in [
        HostPresence::Online,
        HostPresence::Stale,
        HostPresence::Offline,
        HostPresence::Never,
    ] {
        assert_eq!(HostPresence::parse(presence.as_str()), Some(presence));
    }
    assert_eq!(HostPresence::parse("unknown"), None);
}

#[test]
fn sync_configured_hosts_upserts_never_hosts_and_preserves_removed_history() {
    let dir = tempfile::tempdir().expect("temp dir");
    let db = dir.path().join("hub.db");
    let mac_a = entry("mac-a", Some("mac"), Some("맥 에이"), Some("개발 기기"));
    let linux_a = entry("linux-a", None, None, None);

    let store = Store::open(&db, Duration::minutes(30))
        .expect("open")
        .with_hub_version(HUB_VER)
        .sync_configured_hosts(&[mac_a.clone(), linux_a.clone()])
        .expect("sync");

    // 하트비트 전: 등록된 모든 기기가 `presence: "never"`, `status: "offline"`으로 보입니다.
    let rows = store.hosts_json(at(T0)).expect("hosts");
    assert_eq!(rows.len(), 2);
    let ma = by_name(&rows, "mac-a");
    assert_eq!(ma["display_name"], "맥 에이");
    assert_eq!(ma["group"], "mac");
    assert_eq!(ma["note"], "개발 기기");
    assert_eq!(ma["configured"], true);
    assert_eq!(ma["status"], "offline");
    assert_eq!(ma["presence"], "never");
    assert_eq!(ma["os"], Value::Null);
    assert_eq!(ma["arch"], Value::Null);
    assert_eq!(ma["agent_version"], Value::Null);
    assert_eq!(ma["outdated"], Value::Null);
    assert_eq!(ma["first_seen_at"], Value::Null);
    assert_eq!(ma["last_heartbeat_at"], Value::Null);
    assert_eq!(ma["live_sessions"], 0);
    assert_eq!(ma["sessions_24h"], 0);

    let la = by_name(&rows, "linux-a");
    assert_eq!(la["display_name"], "linux-a");
    assert_eq!(la["group"], Value::Null);
    assert_eq!(la["note"], Value::Null);
    assert_eq!(la["configured"], true);
    assert_eq!(la["presence"], "never");

    // `mac-a`가 하트비트를 보낸 뒤 다시 시작(sync 재호출)해도 하트비트 정보는 보존됩니다.
    beat(
        &store,
        &mac_a,
        at(T0 + 10),
        HUB_VER,
        Some("macos"),
        Some("aarch64"),
    );
    drop(store);

    let linux_b = entry("linux-b", Some("cloud"), Some("리눅스 B"), None);
    // `mac-a`를 설정에서 빼고 `linux-b`만 두고 재시작합니다.
    let restarted = Store::open(&db, Duration::minutes(30))
        .expect("reopen")
        .with_hub_version(HUB_VER)
        .sync_configured_hosts(&[linux_b])
        .expect("sync");

    let rows = restarted.hosts_json(at(T0 + 30)).expect("hosts");
    assert_eq!(rows.len(), 3, "removed host rows stay in history");

    let ma = by_name(&rows, "mac-a");
    assert_eq!(ma["configured"], false);
    assert_eq!(ma["group"], Value::Null);
    assert_eq!(ma["note"], Value::Null);
    assert_eq!(
        ma["display_name"], "mac-a",
        "without hub.toml override, stored display_name is used"
    );
    assert_eq!(ma["arch"], "aarch64");
    assert_eq!(ma["os"], "macos");
    assert_eq!(ma["status"], "online");
    assert_eq!(ma["presence"], "online");
    assert_eq!(ma["outdated"], false);
    assert_eq!(ma["first_seen_at"], at(T0 + 10).to_string());

    let lb = by_name(&rows, "linux-b");
    assert_eq!(lb["configured"], true);
    assert_eq!(lb["group"], "cloud");
    assert_eq!(lb["display_name"], "리눅스 B");
    assert_eq!(lb["presence"], "never");
}

#[test]
fn heartbeat_stores_latest_arch_truthfully_and_keeps_first_seen_at() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(&dir.path().join("hub.db"), Duration::minutes(30))
        .expect("open")
        .with_hub_version(HUB_VER);
    let mac_a = entry("mac-a", None, None, None);

    // 1) 새 에이전트: arch 있음
    beat(
        &store,
        &mac_a,
        at(T0),
        HUB_VER,
        Some("macos"),
        Some("aarch64"),
    );
    let row = &store.hosts_json(at(T0 + 5)).expect("hosts")[0];
    assert_eq!(row["arch"], "aarch64");
    assert_eq!(row["first_seen_at"], at(T0).to_string());

    // 2) 옛 에이전트: arch 없음 → NULL로 덮어씀(이전 값을 유지하지 않음)
    beat(&store, &mac_a, at(T0 + 30), OLD_VER, Some("macos"), None);
    let row = &store.hosts_json(at(T0 + 35)).expect("hosts")[0];
    assert_eq!(row["arch"], Value::Null);
    assert_eq!(row["outdated"], true);
    assert_eq!(
        row["first_seen_at"],
        at(T0).to_string(),
        "first_seen_at never moves forward"
    );

    // 3) 다시 arch 있음
    beat(
        &store,
        &mac_a,
        at(T0 + 60),
        HUB_VER,
        Some("linux"),
        Some("x86_64"),
    );
    let row = &store.hosts_json(at(T0 + 65)).expect("hosts")[0];
    assert_eq!(row["arch"], "x86_64");
    assert_eq!(row["outdated"], false);
    assert_eq!(row["first_seen_at"], at(T0).to_string());
}

#[test]
fn outdated_and_first_seen_at_via_ingest_work_as_specified() {
    assert_eq!(is_outdated(Some(HUB_VER), HUB_VER), Some(false));
    assert_eq!(is_outdated(Some(OLD_VER), HUB_VER), Some(true));
    assert_eq!(is_outdated(Some("0.1.0"), HUB_VER), Some(true));
    assert_eq!(is_outdated(None, HUB_VER), None);
    assert_eq!(is_outdated(Some("  "), HUB_VER), None);
    assert_eq!(is_outdated(Some(HUB_VER), ""), None);

    // 하트비트보다 이벤트가 먼저 들어온 기기의 `first_seen_at`은 최초 ingest 시각입니다.
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(&dir.path().join("hub.db"), Duration::minutes(30))
        .expect("open")
        .with_hub_version(HUB_VER);
    let linux_a = entry("linux-a", None, None, None);
    store
        .ingest(
            &linux_a,
            &IngestBody {
                host: "linux-a".to_owned(),
                events: vec![event("linux-a", 1, "s1", "SessionStart", at(T0 - 10))],
            },
            at(T0),
        )
        .expect("ingest");
    let row = &store.hosts_json(at(T0 + 5)).expect("hosts")[0];
    assert_eq!(row["first_seen_at"], at(T0).to_string());
    assert_eq!(row["presence"], "never", "still no heartbeat");

    // 뒤에 하트비트가 와도 `first_seen_at`은 `T0`을 유지합니다.
    beat(
        &store,
        &linux_a,
        at(T0 + 60),
        HUB_VER,
        Some("linux"),
        Some("x86_64"),
    );
    let row = &store.hosts_json(at(T0 + 70)).expect("hosts")[0];
    assert_eq!(row["first_seen_at"], at(T0).to_string());
    assert_eq!(row["presence"], "online");
}

#[test]
fn sessions_24h_counts_live_and_recent_sessions_only() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(&dir.path().join("hub.db"), Duration::minutes(30))
        .expect("open")
        .with_hub_version(HUB_VER);
    let mac_a = entry("mac-a", None, None, None);
    let now = at(T0 + 5 * 86_400);
    let day = 86_400_i64;
    beat(&store, &mac_a, now, HUB_VER, Some("macos"), Some("aarch64"));

    // 1) 5일 전 시작하고 지금도 살아 있음 → live + 24h 포함
    store
        .ingest(
            &mac_a,
            &IngestBody {
                host: "mac-a".to_owned(),
                events: vec![event("mac-a", 1, "s-live-old", "SessionStart", at(T0))],
            },
            at(T0),
        )
        .expect("ingest");

    // 2) 3일 전 시작하고 2시간 전 종료 → 24h 포함
    store
        .ingest(
            &mac_a,
            &IngestBody {
                host: "mac-a".to_owned(),
                events: vec![event(
                    "mac-a",
                    2,
                    "s-ended-recent",
                    "SessionStart",
                    at(T0 + 2 * day),
                )],
            },
            at(T0 + 2 * day),
        )
        .expect("ingest");
    store
        .ingest(
            &mac_a,
            &IngestBody {
                host: "mac-a".to_owned(),
                events: vec![event(
                    "mac-a",
                    3,
                    "s-ended-recent",
                    "SessionEnd",
                    at(now.unix_timestamp() - 7_200),
                )],
            },
            at(now.unix_timestamp() - 7_200),
        )
        .expect("ingest");

    // 3) 1시간 전 시작하고 30분 전 종료 → 24h 포함
    store
        .ingest(
            &mac_a,
            &IngestBody {
                host: "mac-a".to_owned(),
                events: vec![
                    event(
                        "mac-a",
                        4,
                        "s-recent",
                        "SessionStart",
                        at(now.unix_timestamp() - 3_600),
                    ),
                    event(
                        "mac-a",
                        5,
                        "s-recent",
                        "SessionEnd",
                        at(now.unix_timestamp() - 1_800),
                    ),
                ],
            },
            at(now.unix_timestamp() - 1_800),
        )
        .expect("ingest");

    // 4) 정확히 24시간 전 종료 → 경계(>= cutoff) 포함
    store
        .ingest(
            &mac_a,
            &IngestBody {
                host: "mac-a".to_owned(),
                events: vec![
                    event("mac-a", 6, "s-edge", "SessionStart", at(T0)),
                    event(
                        "mac-a",
                        7,
                        "s-edge",
                        "SessionEnd",
                        at(now.unix_timestamp() - day),
                    ),
                ],
            },
            at(now.unix_timestamp() - day),
        )
        .expect("ingest");

    // 5) 24시간 + 1초 전 종료 → 제외
    store
        .ingest(
            &mac_a,
            &IngestBody {
                host: "mac-a".to_owned(),
                events: vec![
                    event("mac-a", 8, "s-old", "SessionStart", at(T0)),
                    event(
                        "mac-a",
                        9,
                        "s-old",
                        "SessionEnd",
                        at(now.unix_timestamp() - day - 1),
                    ),
                ],
            },
            at(now.unix_timestamp() - day - 1),
        )
        .expect("ingest");

    let row = &store.hosts_json(now).expect("hosts")[0];
    assert_eq!(row["live_sessions"], 1);
    assert_eq!(row["sessions_24h"], 4);
}

#[test]
fn host_filters_and_sse_and_detail_are_consistent() {
    let dir = tempfile::tempdir().expect("temp dir");
    let hosts_cfg = vec![
        entry("mac-a", Some("mac"), Some("Mac Alpha"), Some("주 개발용")),
        entry("mac-b", Some("mac"), None, Some("Build Server")),
        entry(
            "linux-a",
            Some("cloud"),
            Some("클라우드 A"),
            Some("ARM64 VM"),
        ),
        entry("linux-b", None, None, Some("아직 미설치")),
    ];
    let store = Store::open(&dir.path().join("hub.db"), Duration::minutes(30))
        .expect("open")
        .with_hub_version(HUB_VER)
        .sync_configured_hosts(&hosts_cfg)
        .expect("sync");

    let now = at(T0 + 7_200);
    // mac-a: online (30초 전), 최신, aarch64
    beat(
        &store,
        &hosts_cfg[0],
        at(now.unix_timestamp() - 30),
        HUB_VER,
        Some("macos"),
        Some("aarch64"),
    );
    // mac-b: stale (10분 전), 구버전, x86_64 + sweeper로 status=offline
    beat(
        &store,
        &hosts_cfg[1],
        at(now.unix_timestamp() - 600),
        OLD_VER,
        Some("macos"),
        Some("x86_64"),
    );
    // linux-a: offline (2시간 전), 구버전, arch 없음(옛 에이전트) + sweeper로 status=offline
    beat(
        &store,
        &hosts_cfg[2],
        at(now.unix_timestamp() - 7_200),
        OLD_VER,
        Some("linux"),
        None,
    );
    // linux-b: never
    store
        .mark_offline_hosts(now, StdDuration::from_secs(90))
        .expect("sweep");

    let names = |filter: HostFilter| -> Vec<String> {
        store
            .hosts_json_filtered(now, &filter)
            .expect("filtered")
            .into_iter()
            .map(|row| row["name"].as_str().expect("name").to_owned())
            .collect()
    };

    assert_eq!(
        names(HostFilter::default()),
        ["linux-a", "linux-b", "mac-a", "mac-b"]
    );
    assert_eq!(
        names(HostFilter {
            group: Some("mac".to_owned()),
            ..Default::default()
        }),
        ["mac-a", "mac-b"]
    );
    assert_eq!(
        names(HostFilter {
            presence: Some(HostPresence::Online),
            ..Default::default()
        }),
        ["mac-a"]
    );
    assert_eq!(
        names(HostFilter {
            presence: Some(HostPresence::Stale),
            ..Default::default()
        }),
        ["mac-b"]
    );
    assert_eq!(
        names(HostFilter {
            presence: Some(HostPresence::Offline),
            ..Default::default()
        }),
        ["linux-a"]
    );
    assert_eq!(
        names(HostFilter {
            presence: Some(HostPresence::Never),
            ..Default::default()
        }),
        ["linux-b"]
    );
    assert_eq!(
        names(HostFilter {
            status: Some(true),
            ..Default::default()
        }),
        ["mac-a"]
    );
    assert_eq!(
        names(HostFilter {
            status: Some(false),
            ..Default::default()
        }),
        ["linux-a", "linux-b", "mac-b"]
    );
    assert_eq!(
        names(HostFilter {
            arch: Some("aarch64".to_owned()),
            ..Default::default()
        }),
        ["mac-a"]
    );
    assert_eq!(
        names(HostFilter {
            outdated_only: true,
            ..Default::default()
        }),
        ["linux-a", "mac-b"]
    );
    // `q`: name·display_name·note 대소문자 무시 부분 문자열
    assert_eq!(
        names(HostFilter {
            q: Some("alpha".to_owned()),
            ..Default::default()
        }),
        ["mac-a"]
    );
    assert_eq!(
        names(HostFilter {
            q: Some("build".to_owned()),
            ..Default::default()
        }),
        ["mac-b"]
    );
    assert_eq!(
        names(HostFilter {
            q: Some("클라우드".to_owned()),
            ..Default::default()
        }),
        ["linux-a"]
    );
    assert_eq!(
        names(HostFilter {
            q: Some("미설치".to_owned()),
            ..Default::default()
        }),
        ["linux-b"]
    );
    // 복합 필터
    assert_eq!(
        names(HostFilter {
            group: Some("mac".to_owned()),
            outdated_only: true,
            ..Default::default()
        }),
        ["mac-b"]
    );

    // 세션 상세의 `host_info`도 동일한 M11 필드를 싣습니다.
    store
        .ingest(
            &hosts_cfg[0],
            &IngestBody {
                host: "mac-a".to_owned(),
                events: vec![event("mac-a", 1, "s-detail", "SessionStart", now)],
            },
            now,
        )
        .expect("ingest");
    let detail = store
        .session_detail("s-detail", now)
        .expect("detail")
        .expect("present");
    assert_eq!(detail["host_info"]["display_name"], "Mac Alpha");
    assert_eq!(detail["host_info"]["group"], "mac");
    assert_eq!(detail["host_info"]["note"], "주 개발용");
    assert_eq!(detail["host_info"]["configured"], true);
    assert_eq!(detail["host_info"]["arch"], "aarch64");
    assert_eq!(detail["host_info"]["outdated"], false);
    assert_eq!(detail["host_info"]["presence"], "online");
    assert_eq!(detail["host_info"]["sessions_24h"], 1);
}
