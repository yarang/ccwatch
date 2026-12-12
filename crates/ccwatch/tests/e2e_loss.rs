//! M1 관문: 허브가 죽었다 살아나도 이벤트가 하나도 사라지지 않습니다(시뮬레이션).
//!
//! 실제 바이너리를 그대로 씁니다.
//!
//! 1. `127.0.0.1:0`과 임시 데이터베이스로 허브를 띄웁니다.
//! 2. 실제 `ccwatch agent` 프로세스를 임시 state 디렉터리로 띄웁니다.
//! 3. 실제 `ccwatch hook`으로 이벤트 N개를 씁니다.
//! 4. 허브를 **갑자기** 죽입니다.
//! 5. 허브가 죽은 동안 hook으로 M개를 더 씁니다. 에이전트는 계속 다시 보냅니다.
//! 6. 같은 포트·같은 데이터베이스로 허브를 다시 띄웁니다.
//! 7. 데이터베이스에 정확히 N+M개가 `seq` 1..N+M로 있고 중복이 없는지 봅니다.
//!
//! 주기는 환경 변수로 짧게 줄여 몇 초 안에 끝납니다.

mod common;

use std::time::Duration;

use common::Sandbox;
use common::assert_silent;
use common::m1::ChildProcess;
use common::m1::HOST;
use common::m1::TOKEN;
use common::m1::crash_hub;
use common::m1::hook_payload;
use common::m1::scalar;
use common::m1::start_hub;
use common::m1::stored_seqs;
use common::m1::wait_for;
use common::m1::write_token;
use common::run_hook;

const SESSION: &str = "0f0f0f0f-1111-2222-3333-444444444444";

/// 허브가 살아 있는 동안 쓰는 이벤트 수입니다.
const N: usize = 12;

/// 허브가 죽어 있는 동안 쓰는 이벤트 수입니다.
const M: usize = 9;

/// hook으로 `count`개의 이벤트를 씁니다.
fn write_events(sandbox: &Sandbox, first: usize, count: usize) {
    for i in first..first + count {
        let output = run_hook(sandbox, hook_payload(SESSION, i).as_bytes());
        assert_silent(&output);
    }
}

/// 저장된 커서의 오프셋입니다. 커서 파일이 없으면 0입니다.
fn cursor_offset(sandbox: &Sandbox) -> u64 {
    let Ok(text) = std::fs::read_to_string(sandbox.state().join("agent-cursor.json")) else {
        return 0;
    };
    let cursor: serde_json::Value = serde_json::from_str(&text).expect("json");
    cursor["offset"].as_u64().unwrap_or(0)
}

/// spool 전체의 바이트 수입니다(개행 포함).
fn spool_bytes(sandbox: &Sandbox) -> u64 {
    sandbox
        .spool_lines()
        .iter()
        .map(|(_, line)| line.len() as u64 + 1)
        .sum()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_events_are_lost_across_a_hub_outage() {
    let sandbox = Sandbox::new();
    let hub_dir = tempfile::tempdir().expect("temp dir");
    let db = hub_dir.path().join("hub.db");

    // 1. 허브를 띄웁니다.
    let hub = start_hub("127.0.0.1:0".parse().expect("addr"), &db).await;
    let port = hub.local_addr.port();
    let hub_url = format!("http://127.0.0.1:{port}");

    // 기기 설정과 토큰 파일입니다. 모두 임시 디렉터리에 있습니다.
    let token_path = sandbox.root().join("token");
    write_token(&token_path);
    sandbox.write_config(&format!(
        "host = '{HOST}'\n\n[agent]\nhub_url = '{hub_url}'\ntoken_file = '{}'\nheartbeat_secs = 1\n",
        token_path.display()
    ));

    // 2. 실제 에이전트를 띄웁니다.
    let agent = ChildProcess::spawn_agent(&sandbox);

    // 3. 이벤트 N개를 씁니다.
    write_events(&sandbox, 0, N);
    let expected_first: Vec<i64> = (1..=i64::try_from(N).expect("fits")).collect();
    wait_for("the first N events in the database", || {
        stored_seqs(&db) == expected_first
    })
    .await;

    // 에이전트가 이 N개를 확인받았습니다. 커서가 그만큼 나아가 있습니다.
    wait_for("the cursor to pass the first batch", || {
        cursor_offset(&sandbox) > 0
    })
    .await;

    // 4. 허브를 갑자기 죽입니다(열린 연결과 함께).
    crash_hub(&hub).await;
    let hub_dead_since = std::time::Instant::now();

    // 5. 허브가 죽어 있는 동안 M개를 더 씁니다.
    write_events(&sandbox, N, M);
    // 에이전트가 실패를 겪고 다시 보내고 있기를 잠시 둡니다.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        hub_dead_since.elapsed() >= Duration::from_millis(300),
        "the outage lasted long enough for the agent to retry"
    );
    assert_eq!(
        stored_seqs(&db),
        expected_first,
        "the dead hub stored nothing"
    );
    assert_eq!(
        sandbox.envelopes().len(),
        N + M,
        "the spool keeps everything that was not acknowledged"
    );

    // 6. 같은 포트·같은 데이터베이스로 허브를 다시 띄웁니다.
    let hub = start_hub(format!("127.0.0.1:{port}").parse().expect("addr"), &db).await;
    assert_eq!(hub.local_addr.port(), port);

    // 7. 정확히 N+M개가 `seq` 1..N+M로 있고 중복이 없습니다.
    let expected: Vec<i64> = (1..=i64::try_from(N + M).expect("fits")).collect();
    wait_for("all N+M events after the hub came back", || {
        stored_seqs(&db) == expected
    })
    .await;
    let total = i64::try_from(N + M).expect("fits");
    assert_eq!(
        scalar(&db, "SELECT COUNT(*) FROM events"),
        total,
        "no duplicates, nothing missing"
    );
    assert_eq!(scalar(&db, "SELECT COUNT(DISTINCT seq) FROM events"), total);
    assert_eq!(
        scalar(&db, "SELECT COUNT(*) FROM events WHERE host_id <> 1"),
        0,
        "every event belongs to the one registered host"
    );

    // 에이전트를 우아하게 멈춥니다. SIGTERM 뒤에 exit 0이고 커서가 저장되어 있습니다.
    let (status, stderr) = agent.terminate();
    assert!(
        status.success(),
        "the agent exits 0 on SIGTERM; stderr: {stderr}"
    );
    assert!(!stderr.contains(TOKEN), "the token never reaches the log");
    assert_eq!(
        cursor_offset(&sandbox),
        spool_bytes(&sandbox),
        "the cursor is saved at the end of the spool"
    );
    assert_eq!(
        sandbox.envelopes().len(),
        N + M,
        "the spool is left for the configured keep days"
    );

    hub.stop().await.expect("a graceful stop");
}
