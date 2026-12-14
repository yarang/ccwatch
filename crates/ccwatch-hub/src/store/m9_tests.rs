//! M9 1단계 저장소 시험: 세션 사이 메시지 짝짓기·지연 보낸 쪽 격상·채우기·보관·활동·SSE
//! (docs/tasks/m9.md §1).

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
use crate::activity::ItemKind;
use crate::config::HostEntry;
use crate::links::MatchedBy;
use crate::links::SenderKind;
use crate::sse::EVENT_ACTIVITY;
use crate::sse::SseMessage;

const MAC_B: &str = "mac-b";
const MAC_C: &str = "mac-c";
const PID: u32 = 22_380;
/// 기준 시각: 2026-12-04T23:34:43Z.
const T0: i64 = 1_796_427_283;
const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;
const PROJECT_A: &str = "/Users/alice/working/apps/project-a";
const CCWATCH: &str = "/Users/alice/working/tools/ccwatch";

fn host(name: &str) -> HostEntry {
    HostEntry::new(name, "x".repeat(64))
}

fn at(secs: i64) -> Timestamp {
    Timestamp::from_unix_secs(secs).expect("valid")
}

fn at_ms(secs: i64, millis: i64) -> Timestamp {
    at(secs)
        .checked_add(Duration::milliseconds(millis))
        .expect("valid")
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

fn env_at(
    host_name: &str,
    seq: u64,
    session: &str,
    event: &str,
    ts: Timestamp,
    data: Value,
    cwd: &str,
) -> Envelope {
    Envelope {
        v: 1,
        provider: PROVIDER.to_owned(),
        host: host_name.to_owned(),
        seq,
        ts,
        claude_pid: Some(PID),
        proc_start: Some(at(T0 - 600)),
        parent_claude_pid: None,
        parent_proc_start: None,
        entrypoint: None,
        event: event.to_owned(),
        session_id: session.to_owned(),
        cwd: cwd.to_owned(),
        data: data.as_object().cloned().unwrap_or_default(),
    }
}

fn ingest(store: &Store, host_name: &str, envelopes: &[Envelope], now: Timestamp) {
    store
        .ingest(
            &host(host_name),
            &IngestBody {
                host: host_name.to_owned(),
                events: envelopes.to_vec(),
            },
            now,
        )
        .expect("ingest");
}

fn register_named_session(
    store: &Store,
    host_name: &str,
    session: &str,
    name: &str,
    pid: u32,
    cwd: &str,
    now: Timestamp,
) {
    store
        .heartbeat(
            &host(host_name),
            &Heartbeat {
                v: 1,
                host: host_name.to_owned(),
                ts: now,
                os: Some("macos".to_owned()),
                arch: Some("aarch64".to_owned()),
                agent_version: "0.1.0".to_owned(),
                capabilities: Capabilities::default(),
                processes: vec![Process {
                    pid,
                    proc_start: Some(at(T0 - 600)),
                    exe: "claude".to_owned(),
                    session_id: Some(session.to_owned()),
                    name: Some(name.to_owned()),
                    registry_status: Some("working".to_owned()),
                    cwd: Some(cwd.to_owned()),
                    entrypoint: Some("claude-desktop".to_owned()),
                }],
            },
            now,
        )
        .expect("heartbeat");
}

fn drain_activity(rx: &mut broadcast::Receiver<SseMessage>) -> Vec<Value> {
    let mut out = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        if msg.event == EVENT_ACTIVITY {
            out.push(serde_json::from_str(&msg.data).expect("json"));
        }
    }
    out
}

#[test]
fn live_ingest_links_all_four_rules_and_excludes_receiver_self() {
    let hub = hub();
    let now = at(T0 + 5);

    // 규칙 1(`name+tool`): 실측과 같은 형태 (보낸 시각 23:34:43.187 → 받은 시각 23:34:43.371).
    // 같은 이름의 더 먼 후보(30초 전)와 받는 세션 자신(0.05초 전)이 있어도 가장 가까운
    // 다른 세션 `tx-near`를 고릅니다.
    register_named_session(
        &hub.store,
        MAC_B,
        "tx-far",
        "시스템 분석 및 진행 파일 검토",
        1001,
        PROJECT_A,
        at(T0 - 100),
    );
    register_named_session(
        &hub.store,
        MAC_B,
        "tx-near",
        "시스템 분석 및 진행 파일 검토",
        1002,
        PROJECT_A,
        at(T0 - 100),
    );
    register_named_session(
        &hub.store,
        MAC_B,
        "rx-1",
        "시스템 분석 및 진행 파일 검토",
        1003,
        CCWATCH,
        at(T0 - 100),
    );
    ingest(
        &hub.store,
        MAC_B,
        &[
            env_at(
                MAC_B,
                1,
                "tx-far",
                "PreToolUse",
                at(T0 - 30),
                json!({"tool_name": "SendMessage"}),
                PROJECT_A,
            ),
            env_at(
                MAC_B,
                2,
                "tx-near",
                "PreToolUse",
                at_ms(T0, 187),
                json!({"tool_name": "SendMessage"}),
                PROJECT_A,
            ),
            // 받는 세션 자신이 더 가까이 SendMessage를 냈어도 후보에서 제외됩니다.
            env_at(
                MAC_B,
                3,
                "rx-1",
                "PreToolUse",
                at_ms(T0, 350),
                json!({"tool_name": "SendMessage"}),
                CCWATCH,
            ),
            env_at(
                MAC_B,
                4,
                "rx-1",
                "UserPromptSubmit",
                at_ms(T0, 371),
                json!({
                    "prompt_excerpt": "<cross-session-message from=\"local_app1\" from-name=\"시스템 분석 및 진행 파일 검토\">\nSUPER_SECRET_BODY_DO_NOT_LEAK"
                }),
                CCWATCH,
            ),
        ],
        now,
    );

    // 규칙 2(`name`): 24시간 안 활동이 있는 유일한 이름 세션(SendMessage 없음).
    register_named_session(
        &hub.store,
        MAC_B,
        "tx-name-only",
        "단독 이름 세션",
        1004,
        PROJECT_A,
        at(T0 - 2 * HOUR),
    );
    ingest(
        &hub.store,
        MAC_B,
        &[
            env_at(
                MAC_B,
                5,
                "tx-name-only",
                "Stop",
                at(T0 - HOUR),
                json!({}),
                PROJECT_A,
            ),
            env_at(
                MAC_B,
                6,
                "rx-1",
                "UserPromptSubmit",
                at(T0 + 100),
                json!({
                    "prompt_excerpt": "<cross-session-message from=\"local_app2\" from-name=\"단독 이름 세션\">\nSECRET_2"
                }),
                CCWATCH,
            ),
        ],
        at(T0 + 105),
    );

    // 규칙 3(`tool`): 다른 기기(`mac-c`)의 세션이 이름이 달라도 10초 안 유일한 SendMessage.
    register_named_session(
        &hub.store,
        MAC_C,
        "tx-mac-c",
        "다른 이름의 mac-c 세션",
        2001,
        PROJECT_A,
        at(T0 + 200),
    );
    ingest(
        &hub.store,
        MAC_C,
        &[env_at(
            MAC_C,
            1,
            "tx-mac-c",
            "PreToolUse",
            at(T0 + 295),
            json!({"tool_name": "SendMessage"}),
            PROJECT_A,
        )],
        at(T0 + 296),
    );
    ingest(
        &hub.store,
        MAC_B,
        &[env_at(
            MAC_B,
            7,
            "rx-1",
            "UserPromptSubmit",
            at(T0 + 300),
            json!({
                "prompt_excerpt": "<cross-session-message from=\"bridge:session_abc\" from-name=\"모르는 제목\" from-mode=\"prompting\">\nSECRET_3"
            }),
            CCWATCH,
        )],
        at(T0 + 301),
    );

    // 규칙 4(`none`): 이름·도구 모두 못 찾음 → 외부 노드(`bridge`·`local`).
    ingest(
        &hub.store,
        MAC_B,
        &[
            env_at(
                MAC_B,
                8,
                "rx-1",
                "UserPromptSubmit",
                at(T0 + 400),
                json!({
                    "prompt_excerpt": "<cross-session-message from=\"bridge:session_ext\" from-name=\"원격 서버\" from-mode=\"prompting\">\nSECRET_4"
                }),
                CCWATCH,
            ),
            env_at(
                MAC_B,
                9,
                "rx-1",
                "UserPromptSubmit",
                at(T0 + 401),
                json!({
                    "prompt_excerpt": "<cross-session-message from=\"local_ext\" from-name=\"외부 로컬\">\nSECRET_5"
                }),
                CCWATCH,
            ),
        ],
        at(T0 + 405),
    );

    let res = hub
        .store
        .links(at(T0 + 500), at(T0 - 10), at(T0 + 500), None)
        .expect("links");
    assert!(!res.truncated);
    assert_eq!(res.links.len(), 5);
    // 최신순입니다.
    assert_eq!(res.links[0].matched_by, MatchedBy::None);
    assert_eq!(res.links[0].sender_kind, SenderKind::Local);
    assert_eq!(res.links[0].sender_session, None);
    assert_eq!(res.links[0].sender_label, "외부 로컬");

    assert_eq!(res.links[1].matched_by, MatchedBy::None);
    assert_eq!(res.links[1].sender_kind, SenderKind::Bridge);
    assert_eq!(res.links[1].sender_session, None);
    assert_eq!(res.links[1].sender_label, "원격 서버");

    assert_eq!(res.links[2].matched_by, MatchedBy::Tool);
    assert_eq!(res.links[2].sender_kind, SenderKind::Session);
    assert_eq!(res.links[2].sender_session.as_deref(), Some("tx-mac-c"));
    assert_eq!(res.links[2].sender_host.as_deref(), Some(MAC_C));
    assert_eq!(res.links[2].receiver_host.as_deref(), Some(MAC_B));

    assert_eq!(res.links[3].matched_by, MatchedBy::Name);
    assert_eq!(res.links[3].sender_session.as_deref(), Some("tx-name-only"));

    assert_eq!(res.links[4].matched_by, MatchedBy::NameTool);
    assert_eq!(res.links[4].sender_session.as_deref(), Some("tx-near"));
    assert_eq!(
        res.links[4].sender_name.as_deref(),
        Some("시스템 분석 및 진행 파일 검토")
    );

    // 개인정보: 어떤 링크 응답에도 메시지 본문이 들어 있지 않습니다.
    let serialized = serde_json::to_string(&res).expect("json");
    assert!(!serialized.contains("SUPER_SECRET_BODY_DO_NOT_LEAK"));
    assert!(!serialized.contains("SECRET_2"));
    assert!(!serialized.contains("SECRET_3"));
}

#[test]
fn late_sender_upgrades_none_and_name_links_idempotently_and_reemits_same_link_id() {
    let hub = hub();
    let mut sse = hub.store.subscribe();

    // 시나리오 A: 받는 쪽이 먼저 도착해 `none`으로 기록됨 → 늦게 도착한 보낸 쪽이 `name+tool`로 격상.
    register_named_session(&hub.store, MAC_B, "rx-a", "받는 A", 101, CCWATCH, at(T0));
    ingest(
        &hub.store,
        MAC_B,
        &[env_at(
            MAC_B,
            1,
            "rx-a",
            "UserPromptSubmit",
            at(T0 + 20),
            json!({
                "prompt_excerpt": "<cross-session-message from=\"local_late\" from-name=\"늦은 보낸이\">\nSECRET_LATE"
            }),
            CCWATCH,
        )],
        at(T0 + 21),
    );
    let initial_sse = drain_activity(&mut sse);
    // 기존 `user` 항목과 새 `session_message` 항목이 모두 나갑니다.
    let user_msg = initial_sse
        .iter()
        .find(|v| v["kind"] == "user")
        .expect("user item stays unchanged");
    assert!(
        user_msg["text"]
            .as_str()
            .expect("text")
            .contains("cross-session-message")
    );
    let link_msg = initial_sse
        .iter()
        .find(|v| v["kind"] == "session_message")
        .expect("session_message item");
    let link_id = link_msg["link_id"].as_i64().expect("link_id");
    assert_eq!(link_msg["session_id"], "rx-a");
    assert_eq!(link_msg["receiver_session"], "rx-a");
    assert_eq!(link_msg["sender_session"], Value::Null);
    assert_eq!(link_msg["sender_kind"], "local");
    assert_eq!(link_msg["matched_by"], "none");
    assert!(!link_msg.to_string().contains("SECRET_LATE"));

    // 이제 다른 기기(`mac-c`)에서 보낸 세션이 등록되고 `SendMessage`가 늦게 도착합니다.
    register_named_session(
        &hub.store,
        MAC_C,
        "tx-late",
        "늦은 보낸이",
        201,
        PROJECT_A,
        at(T0 + 25),
    );
    ingest(
        &hub.store,
        MAC_C,
        &[env_at(
            MAC_C,
            1,
            "tx-late",
            "PreToolUse",
            at(T0 + 19),
            json!({"tool_name": "SendMessage"}),
            PROJECT_A,
        )],
        at(T0 + 26),
    );
    let upgrade_sse = drain_activity(&mut sse);
    let upgraded = upgrade_sse
        .iter()
        .find(|v| v["kind"] == "session_message")
        .expect("upgraded session_message SSE");
    // 같은 `link_id`로 재발행됩니다!
    assert_eq!(upgraded["link_id"].as_i64(), Some(link_id));
    assert_eq!(upgraded["session_id"], "rx-a");
    assert_eq!(upgraded["host"], MAC_B);
    assert_eq!(upgraded["sender_session"], "tx-late");
    assert_eq!(upgraded["sender_kind"], "session");
    assert_eq!(upgraded["matched_by"], "name+tool");

    // 같은 이벤트를 중복 전송해도 멱등(추가 재발행 없음).
    ingest(
        &hub.store,
        MAC_C,
        &[env_at(
            MAC_C,
            1,
            "tx-late",
            "PreToolUse",
            at(T0 + 19),
            json!({"tool_name": "SendMessage"}),
            PROJECT_A,
        )],
        at(T0 + 27),
    );
    assert!(drain_activity(&mut sse).is_empty());

    // 시나리오 B: `name`으로 먼저 매칭된 링크는 무관한 10초 안 `SendMessage`로 `tool` 강등되지 않고,
    // 같은 이름 세션의 `SendMessage`가 늦게 오면 `name+tool`로 격상됩니다.
    register_named_session(
        &hub.store,
        MAC_B,
        "tx-b",
        "시나리오 B 보낸이",
        102,
        PROJECT_A,
        at(T0 + 100),
    );
    ingest(
        &hub.store,
        MAC_B,
        &[
            env_at(MAC_B, 2, "tx-b", "Stop", at(T0 + 110), json!({}), PROJECT_A),
            env_at(
                MAC_B,
                3,
                "rx-a",
                "UserPromptSubmit",
                at(T0 + 120),
                json!({
                    "prompt_excerpt": "<cross-session-message from=\"local_b\" from-name=\"시나리오 B 보낸이\">\nBODY_B"
                }),
                CCWATCH,
            ),
        ],
        at(T0 + 121),
    );
    let b_sse = drain_activity(&mut sse);
    let b_link = b_sse
        .iter()
        .find(|v| v["kind"] == "session_message")
        .expect("b link");
    let b_link_id = b_link["link_id"].as_i64().expect("id");
    assert_eq!(b_link["matched_by"], "name");
    assert_eq!(b_link["sender_session"], "tx-b");

    // 무관한 다른 세션이 2초 전에 SendMessage를 냈어도 `name`을 `tool`로 덮어쓰지 않습니다.
    register_named_session(
        &hub.store,
        MAC_C,
        "unrelated",
        "딴 세션",
        202,
        PROJECT_A,
        at(T0 + 122),
    );
    ingest(
        &hub.store,
        MAC_C,
        &[env_at(
            MAC_C,
            2,
            "unrelated",
            "PreToolUse",
            at(T0 + 118),
            json!({"tool_name": "SendMessage"}),
            PROJECT_A,
        )],
        at(T0 + 123),
    );
    let unrelated_sse = drain_activity(&mut sse);
    assert!(
        unrelated_sse.iter().all(|v| v["kind"] != "session_message"),
        "name match must not be downgraded to unrelated tool match"
    );

    // 이제 진짜 `tx-b`의 SendMessage가 늦게 도착하면 `name+tool`로 격상됩니다.
    ingest(
        &hub.store,
        MAC_B,
        &[env_at(
            MAC_B,
            4,
            "tx-b",
            "PreToolUse",
            at(T0 + 119),
            json!({"tool_name": "SendMessage"}),
            PROJECT_A,
        )],
        at(T0 + 125),
    );
    let b_up = drain_activity(&mut sse);
    let b_upgraded = b_up
        .iter()
        .find(|v| v["kind"] == "session_message")
        .expect("upgraded to name+tool");
    assert_eq!(b_upgraded["link_id"].as_i64(), Some(b_link_id));
    assert_eq!(b_upgraded["matched_by"], "name+tool");
    assert_eq!(b_upgraded["sender_session"], "tx-b");

    // 시나리오 C: `none`이었고 이름도 안 맞는 보낸 쪽이 10초 안 유일한 SendMessage로 늦게 도착 → `tool`로 격상.
    ingest(
        &hub.store,
        MAC_B,
        &[env_at(
            MAC_B,
            5,
            "rx-a",
            "UserPromptSubmit",
            at(T0 + 300),
            json!({
                "prompt_excerpt": "<cross-session-message from=\"local_c\" from-name=\"일치하는 이름 없음\">\nBODY_C"
            }),
            CCWATCH,
        )],
        at(T0 + 301),
    );
    let c_init = drain_activity(&mut sse);
    let c_id = c_init
        .iter()
        .find(|v| v["kind"] == "session_message")
        .expect("c link")["link_id"]
        .as_i64()
        .expect("id");
    ingest(
        &hub.store,
        MAC_C,
        &[env_at(
            MAC_C,
            3,
            "tx-late",
            "PreToolUse",
            at(T0 + 297),
            json!({"tool_name": "SendMessage"}),
            PROJECT_A,
        )],
        at(T0 + 302),
    );
    let c_up = drain_activity(&mut sse);
    let c_upgraded = c_up
        .iter()
        .find(|v| v["kind"] == "session_message")
        .expect("upgraded to tool");
    assert_eq!(c_upgraded["link_id"].as_i64(), Some(c_id));
    assert_eq!(c_upgraded["matched_by"], "tool");
    assert_eq!(c_upgraded["sender_session"], "tx-late");
}

#[test]
fn retention_prunes_old_session_links_with_events_keep_period() {
    let hub = hub();
    ingest(
        &hub.store,
        MAC_B,
        &[
            env_at(
                MAC_B,
                1,
                "rx-old",
                "UserPromptSubmit",
                at(T0 - 40 * DAY),
                json!({
                    "prompt_excerpt": "<cross-session-message from=\"local_old\" from-name=\"오래됨\">\nold"
                }),
                CCWATCH,
            ),
            env_at(
                MAC_B,
                2,
                "rx-new",
                "UserPromptSubmit",
                at(T0 - 5 * DAY),
                json!({
                    "prompt_excerpt": "<cross-session-message from=\"local_new\" from-name=\"최근\">\nnew"
                }),
                CCWATCH,
            ),
        ],
        at(T0),
    );

    let report = hub
        .store
        .retain(at(T0), Duration::days(30), Duration::days(90))
        .expect("retain");
    assert_eq!(report.links_deleted, 1);

    let remaining = hub
        .store
        .links(at(T0), at(T0 - 6 * DAY), at(T0), None)
        .expect("links");
    assert_eq!(remaining.links.len(), 1);
    assert_eq!(remaining.links[0].receiver_session, "rx-new");
}

#[test]
fn store_activity_includes_session_message_alongside_user_item() {
    let hub = hub();
    register_named_session(&hub.store, MAC_B, "tx-1", "보낸이", 101, PROJECT_A, at(T0));
    register_named_session(&hub.store, MAC_B, "rx-1", "받는이", 102, CCWATCH, at(T0));
    ingest(
        &hub.store,
        MAC_B,
        &[
            env_at(
                MAC_B,
                1,
                "tx-1",
                "PreToolUse",
                at(T0 + 10),
                json!({"tool_name": "SendMessage"}),
                PROJECT_A,
            ),
            env_at(
                MAC_B,
                2,
                "rx-1",
                "UserPromptSubmit",
                at(T0 + 11),
                json!({
                    "prompt_excerpt": "<cross-session-message from=\"local_1\" from-name=\"보낸이\">\nSECRET_BODY"
                }),
                CCWATCH,
            ),
        ],
        at(T0 + 12),
    );

    let act = hub
        .store
        .activity(at(T0 + 20), at(T0), at(T0 + 20), Some("rx-1"), None, None)
        .expect("db")
        .expect("range");
    let kinds: Vec<ItemKind> = act.items.iter().map(|i| i.kind).collect();
    assert_eq!(kinds, [ItemKind::User, ItemKind::SessionMessage]);
    let msg = &act.items[1];
    assert_eq!(msg.session_id, "rx-1");
    let meta = msg.session_message.as_ref().expect("meta");
    assert_eq!(meta.receiver_session, "rx-1");
    assert_eq!(meta.sender_session.as_deref(), Some("tx-1"));
    assert_eq!(meta.sender_label, "보낸이");
    assert_eq!(meta.sender_kind, SenderKind::Session);
    assert_eq!(meta.matched_by, MatchedBy::NameTool);
    assert!(!msg.to_json().to_string().contains("SECRET_BODY"));
}

#[test]
fn backfill_links_is_idempotent() {
    let hub = hub();
    register_named_session(&hub.store, MAC_B, "tx-1", "보낸이", 101, PROJECT_A, at(T0));
    ingest(
        &hub.store,
        MAC_B,
        &[
            env_at(
                MAC_B,
                1,
                "tx-1",
                "PreToolUse",
                at(T0 + 10),
                json!({"tool_name": "SendMessage"}),
                PROJECT_A,
            ),
            env_at(
                MAC_B,
                2,
                "rx-1",
                "UserPromptSubmit",
                at(T0 + 11),
                json!({
                    "prompt_excerpt": "<cross-session-message from=\"local_1\" from-name=\"보낸이\">\nbody"
                }),
                CCWATCH,
            ),
        ],
        at(T0 + 12),
    );
    // 이미 ingest가 연결해 둔 상태에서 backfill을 돌려도 중복 행이 생기지 않습니다.
    let first = hub.store.backfill_links().expect("backfill");
    assert_eq!(first.scanned, 1);
    assert_eq!(first.linked, 0);
    assert_eq!(first.skipped, 1);
    let second = hub.store.backfill_links().expect("backfill again");
    assert_eq!(second, first);
    let rows = hub
        .store
        .links(at(T0 + 20), at(T0), at(T0 + 20), None)
        .expect("links");
    assert_eq!(rows.links.len(), 1);
}
