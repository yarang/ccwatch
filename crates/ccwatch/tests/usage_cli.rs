//! `ccwatch usage backfill` 하위 명령 통합 테스트 (M8 1단계). 실제 바이너리를 띄웁니다.
//!
//! - `--dry-run`은 읽기만 하고 묶음 수와 합계만 출력합니다. 파일 경로·파일 이름·대화
//!   내용은 출력하지 않고 허브 주소·토큰도 필요 없습니다.
//! - 기본 기간은 30일입니다. `--since`로 늘리면 더 오래된 기록 파일도 읽습니다.
//! - `CLAUDE_CONFIG_DIR`가 있으면 그 아래의 `projects/`를 봅니다.
//! - 보내기는 실제 허브를 상대로 합니다. 다시 실행해도 행은 같습니다(누계 덮어쓰기).
//!
//! 기록 파일 조각은 손으로 만든 것이고 대화 글과 경로가 일부러 심어져 있습니다.
//! 실제 `~/.claude`는 읽지도 쓰지도 않습니다.

mod common;

use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use common::Sandbox;
use common::m1::HOST;
use common::m1::scalar;
use common::m1::start_hub;
use common::m1::write_token;
use common::text;

const SESSION: &str = "caafa479-2eb5-46ea-a355-7cb7625fe2e2";
const OLD: &str = "0f0f0f0f-1111-4222-8333-444444444444";
const MODEL: &str = "claude-opus-5-5";

/// 심어 둔 글자들입니다. 명령의 출력에 없어야 합니다.
const SECRETS: [&str; 4] = [
    "SECRET-CONVERSATION-TEXT",
    "secret-project",
    "secret_file.rs",
    "agent-a1.jsonl",
];

/// 응답 줄 조각입니다. 내용 블록에 대화 글과 파일 경로가 심어져 있습니다.
fn assistant(id: &str, at: &str, input: u64, output: u64, sidechain: bool) -> String {
    serde_json::json!({
        "isSidechain": sidechain,
        "cwd": "/Users/alice/secret-project",
        "type": "assistant",
        "message": {
            "id": id,
            "model": MODEL,
            "content": [{
                "type": "tool_use",
                "input": {
                    "file_path": "/Users/alice/secret-project/src/secret_file.rs",
                    "old_string": "SECRET-CONVERSATION-TEXT",
                },
            }],
            "usage": {
                "input_tokens": input,
                "cache_creation_input_tokens": 49033,
                "cache_read_input_tokens": 41736,
                "output_tokens": output,
                "output_tokens_details": {"thinking_tokens": 284},
            },
        },
        "timestamp": at,
    })
    .to_string()
}

/// 샘플의 `CLAUDE_CONFIG_DIR`입니다. 그 아래의 `projects/`에 기록 파일 조각을 둡니다.
fn claude_dir(sandbox: &Sandbox) -> PathBuf {
    sandbox.root().join("claude-config")
}

fn project(sandbox: &Sandbox) -> PathBuf {
    claude_dir(sandbox)
        .join("projects")
        .join("-Users-alice-secret-project")
}

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent dirs");
    }
    std::fs::write(path, text).expect("write a transcript snippet");
}

/// 최근 세션 하나(본문과 서브에이전트 파일)와 40일 전에 바뀐 오래된 세션 하나를 만듭니다.
fn plant(sandbox: &Sandbox) {
    let project = project(sandbox);
    let mut main = format!(
        "{}\n",
        serde_json::json!({
            "type": "user", "cwd": "/Users/alice/secret-project",
            "message": {"role": "user", "content": "SECRET-CONVERSATION-TEXT"},
            "timestamp": "2026-12-11T03:05:00.000Z",
        })
    );
    for line in [
        assistant("msg_1", "2026-12-11T03:10:00.000Z", 2, 341, false),
        // 같은 응답의 반복 줄입니다. 한 번만 셉니다.
        assistant("msg_1", "2026-12-11T03:10:01.000Z", 2, 341, false),
        assistant("msg_2", "2026-12-11T04:20:00.000Z", 3, 10, false),
    ] {
        main.push_str(&line);
        main.push('\n');
    }
    write(&project.join(format!("{SESSION}.jsonl")), &main);
    write(
        &project
            .join(SESSION)
            .join("subagents")
            .join("agent-a1.jsonl"),
        &format!(
            "{}\n",
            assistant("agent_a1", "2026-12-11T03:40:00.000Z", 6, 40, true)
        ),
    );
    // `model-calls/`는 기록 파일이 아닙니다. 보지 않습니다.
    write(
        &project
            .join(SESSION)
            .join("subagents")
            .join("model-calls")
            .join("meta.jsonl"),
        &format!(
            "{}\n",
            assistant("not_counted", "2026-12-11T03:55:00.000Z", 999, 9, true)
        ),
    );
    // 세션 id 모양이 아닌 파일도 보지 않습니다.
    write(
        &project.join("notes.jsonl"),
        &format!(
            "{}\n",
            assistant(
                "not_counted_either",
                "2026-12-11T03:55:00.000Z",
                999,
                9,
                false
            )
        ),
    );
    // 40일 전에 마지막으로 바뀐 세션입니다.
    let old = project.join(format!("{OLD}.jsonl"));
    write(
        &old,
        &format!(
            "{}\n",
            assistant("old_1", "2026-11-01T03:10:00.000Z", 1, 1, false)
        ),
    );
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&old)
        .expect("open to set the mtime");
    file.set_modified(std::time::SystemTime::now() - Duration::from_secs(40 * 86_400))
        .expect("set an old mtime");
}

/// `ccwatch usage backfill`을 돌립니다. 설정은 없어도 됩니다(`--dry-run`은 읽기만
/// 합니다). (성공 여부, stdout, stderr)를 돌려줍니다.
fn backfill(sandbox: &Sandbox, args: &[&str], config: Option<&Path>) -> (bool, String, String) {
    let mut command = sandbox.command();
    command.arg("usage").arg("backfill").args(args);
    command.env("CLAUDE_CONFIG_DIR", claude_dir(sandbox));
    if let Some(config) = config {
        command.env("CCWATCH_CONFIG", config);
    }
    let output = command.output().expect("run ccwatch usage backfill");
    (
        output.status.success(),
        text(&output.stdout),
        text(&output.stderr),
    )
}

/// 심어 둔 글자가 출력에 없는지 확인합니다.
fn assert_no_secrets(output: &str, what: &str) {
    for secret in SECRETS {
        assert!(
            !output.contains(secret),
            "{secret:?} leaked into {what}: {output}"
        );
    }
}

#[test]
fn dry_run_prints_counts_and_totals_only_and_needs_no_hub() {
    let sandbox = Sandbox::new();
    plant(&sandbox);
    // 설정 파일도 허브도 토큰도 없습니다. `--dry-run`은 네트워크를 쓰지 않습니다.
    let (ok, stdout, stderr) = backfill(&sandbox, &["--dry-run"], None);
    assert!(ok, "stdout: {stdout}stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(
        stdout,
        concat!(
            "sessions=1 files=2 rows=3 responses=4 skipped=1 unreadable=0\n",
            "input=11 output=391 cache_creation=147099 cache_read=125208 thinking=852 messages=3 total=272709\n",
            "dry-run: nothing was sent\n",
        ),
        "묶음 수와 합계만 출력합니다"
    );
    // 경로·파일 이름·대화 글은 출력에 없습니다.
    assert_no_secrets(&stdout, "the dry-run output");
    for word in [".jsonl", "/Users", "claude-config", "projects"] {
        assert!(!stdout.contains(word), "{word:?} leaked: {stdout}");
    }
    // 아무것도 보내지 않았고 state 디렉터리도 건드리지 않았습니다.
    assert!(
        !sandbox.state().exists(),
        "backfill does not write the state dir"
    );
    // 없는 디렉터리도 조용히 끝납니다.
    let empty = Sandbox::new();
    let (ok, stdout, _) = backfill(&empty, &["--dry-run"], None);
    assert!(ok);
    assert!(stdout.starts_with("sessions=0 files=0 rows=0"), "{stdout}");
}

#[test]
fn the_default_window_is_thirty_days_and_since_widens_it() {
    let sandbox = Sandbox::new();
    plant(&sandbox);
    let (_, narrow, _) = backfill(&sandbox, &["--dry-run"], None);
    assert!(narrow.starts_with("sessions=1 files=2 rows=3"), "{narrow}");
    // 40일 전의 세션은 기본 30일 밖입니다. `--since 60d`로 넓히면 들어옵니다.
    let (ok, wide, stderr) = backfill(&sandbox, &["--dry-run", "--since", "60d"], None);
    assert!(ok, "{stderr}");
    assert!(
        wide.starts_with("sessions=2 files=3 rows=4 responses=5"),
        "{wide}"
    );
    assert!(
        wide.contains("input=12 output=392 cache_creation=196132 cache_read=166944 thinking=1136 messages=4 total=363480\n"),
        "{wide}"
    );
    // 1일이면 방금 만든 세션만 있습니다.
    let (ok, day, _) = backfill(&sandbox, &["--dry-run", "--since", "12h"], None);
    assert!(ok);
    assert!(day.starts_with("sessions=1 files=2 rows=3"), "{day}");

    // 쓸 수 없는 `--since`는 거절합니다.
    for bad in ["soon", "0", "1y"] {
        let (ok, stdout, stderr) = backfill(&sandbox, &["--dry-run", "--since", bad], None);
        assert!(!ok, "--since {bad:?} must be refused");
        assert!(stdout.is_empty(), "{stdout}");
        assert!(stderr.contains("--since"), "{stderr}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rows_are_sent_to_the_hub_and_a_rerun_changes_nothing() {
    let sandbox = Sandbox::new();
    plant(&sandbox);
    let hub_dir = tempfile::tempdir().expect("temp dir");
    let db = hub_dir.path().join("hub.db");
    let hub = start_hub("127.0.0.1:0".parse().expect("addr"), &db).await;
    let token_path = sandbox.root().join("token");
    write_token(&token_path);
    let config = sandbox.root().join("device.toml");
    std::fs::write(
        &config,
        format!(
            "host = '{HOST}'\n\n[agent]\nhub_url = 'http://{}'\ntoken_file = '{}'\n",
            hub.local_addr,
            token_path.display()
        ),
    )
    .expect("the device config");

    let (ok, stdout, stderr) = backfill(&sandbox, &[], Some(&config));
    assert!(ok, "stdout: {stdout}stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_no_secrets(&stdout, "the backfill output");
    assert!(
        stdout.ends_with("sent batches=1\n"),
        "보낸 뒤에는 묶음 수만 적습니다: {stdout}"
    );
    assert!(!stdout.contains("dry-run"), "{stdout}");

    // 허브의 `usage` 표에 묶음별 누계가 들어갔습니다. 대화 글과 경로는 없습니다.
    let rows = |sql: &str| -> Vec<String> {
        let conn = rusqlite::Connection::open(&db).expect("open the database");
        let mut stmt = conn.prepare(sql).expect("prepare");
        stmt.query_map([], |row| row.get::<_, String>(0))
            .expect("query")
            .map(|row| row.expect("a row"))
            .collect()
    };
    let dump = || {
        rows(
            "SELECT host || '|' || session_id || '|' || model || '|' || source || '|' || bucket
             || '|' || input || '|' || output || '|' || cache_creation || '|' || cache_read
             || '|' || thinking || '|' || messages
             FROM usage ORDER BY source, bucket",
        )
    };
    let stored = dump();
    assert_eq!(
        stored,
        [
            format!(
                "{HOST}|{SESSION}|{MODEL}|main|2026-12-11T03:00:00.000Z|2|341|49033|41736|284|1"
            ),
            format!(
                "{HOST}|{SESSION}|{MODEL}|main|2026-12-11T04:00:00.000Z|3|10|49033|41736|284|1"
            ),
            format!(
                "{HOST}|{SESSION}|{MODEL}|subagent|2026-12-11T03:00:00.000Z|6|40|49033|41736|284|1"
            ),
        ],
        "반복 줄은 한 번만 셉니다. `model-calls/`와 세션 id 모양이 아닌 파일은 보지 않습니다"
    );
    assert_eq!(scalar(&db, "SELECT COUNT(*) FROM usage"), 3);
    // 허브 데이터베이스 어디에도 심어 둔 글자가 없습니다.
    let everything =
        rows("SELECT group_concat(session_id || model || source || bucket) FROM usage").join(" ");
    assert_no_secrets(&everything, "the hub database");
    // 세션 id 모양을 한 번 더 확인합니다. 출력과 본문에 그 글자만 있습니다.
    assert!(everything.contains(SESSION));

    // 다시 실행해도 같습니다. 행은 누계라 덮어쓰기만 합니다.
    let (ok, again, _) = backfill(&sandbox, &[], Some(&config));
    assert!(ok, "{again}");
    assert_eq!(again, stdout);
    assert_eq!(dump(), stored);
    // 더 넓은 기간을 채우면 오래된 세션의 묶음이 더해집니다(덮어쓰지 않습니다).
    let (ok, wider, _) = backfill(&sandbox, &["--since", "60d"], Some(&config));
    assert!(ok, "{wider}");
    assert_eq!(scalar(&db, "SELECT COUNT(*) FROM usage"), 4);
    let after = dump();
    assert!(
        stored.iter().all(|row| after.contains(row)),
        "the earlier rows are kept: {after:?}"
    );

    // 토큰 파일이 없으면 보내기 전에 실패합니다. 경고는 stderr에만 적습니다.
    std::fs::remove_file(&token_path).expect("remove the token");
    let (ok, stdout, stderr) = backfill(&sandbox, &[], Some(&config));
    assert!(!ok, "without a token the rows cannot be sent");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("token"), "{stderr}");
    assert_no_secrets(&stderr, "the error output");
    hub.stop().await.expect("a graceful stop");
}

#[test]
fn backfill_needs_a_hub_url_only_when_sending() {
    let sandbox = Sandbox::new();
    plant(&sandbox);
    // `[agent]` 표가 없는 설정입니다.
    let config = sandbox.root().join("device.toml");
    std::fs::write(&config, format!("host = '{HOST}'\n")).expect("the device config");
    let (ok, stdout, stderr) = backfill(&sandbox, &["--dry-run"], Some(&config));
    assert!(ok, "{stderr}");
    assert!(stdout.contains("rows=3"), "{stdout}");
    let (ok, stdout, stderr) = backfill(&sandbox, &[], Some(&config));
    assert!(!ok);
    assert!(stdout.is_empty());
    assert!(stderr.contains("hub_url"), "{stderr}");
}
