//! `ccwatch ls` 통합 테스트. spool 파일을 직접 써 넣고 실제 바이너리로 읽습니다.

mod common;

use std::time::Duration;

use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::PROVIDER;
use ccwatch_core::envelope::Timestamp;
use common::Sandbox;
use common::text;
use serde_json::Value;
use serde_json::json;

/// 지금 이 테스트 프로세스의 pid입니다. 살아 있는 프로세스의 대표로 씁니다.
fn alive_pid() -> u32 {
    std::process::id()
}

/// 존재할 리 없는 pid입니다.
fn missing_pid() -> u32 {
    u32::try_from(i32::MAX - 1).expect("fits")
}

/// 테스트용 봉투를 만듭니다.
fn envelope(
    seq: u64,
    at: Timestamp,
    event: &str,
    data: Value,
    pid: Option<u32>,
    start: Option<i64>,
) -> Envelope {
    Envelope {
        v: 1,
        provider: PROVIDER.to_owned(),
        host: "mac-a".to_owned(),
        seq,
        ts: at,
        claude_pid: pid,
        proc_start: start.and_then(Timestamp::from_unix_secs),
        parent_claude_pid: None,
        parent_proc_start: None,
        entrypoint: None,
        event: event.to_owned(),
        session_id: "session".to_owned(),
        cwd: "/work".to_owned(),
        data: data.as_object().cloned().unwrap_or_default(),
    }
}

/// 봉투 목록을 spool 파일 하나에 순서대로 씁니다.
fn write_spool(sandbox: &Sandbox, file: &str, envelopes: &[Envelope]) {
    std::fs::create_dir_all(sandbox.spool()).expect("spool dir");
    let mut text = String::new();
    for envelope in envelopes {
        text.push_str(&envelope.to_json_line().expect("serializable"));
        text.push('\n');
    }
    std::fs::write(sandbox.spool().join(file), text).expect("write spool");
}

/// `at`(초 전)의 시각입니다.
fn secs_ago(secs: i64) -> Timestamp {
    let now = Timestamp::now().unix_timestamp();
    Timestamp::from_unix_secs(now - secs).expect("valid")
}

/// `ls`를 실행한 출력을 돌려줍니다.
fn ls(sandbox: &Sandbox, args: &[&str]) -> (String, String, bool) {
    let output = sandbox
        .command()
        .arg("ls")
        .args(args)
        .output()
        .expect("run ls");
    (
        text(&output.stdout),
        text(&output.stderr),
        output.status.success(),
    )
}

/// 각 행의 첫 열(상태)을 모읍니다.
fn states(table: &str) -> Vec<&str> {
    table
        .lines()
        .skip(1)
        .map(|line| line.split_whitespace().next().unwrap_or(""))
        .collect()
}

/// 주의할 것부터: 승인 대기, 오류, 죽음, 작업 중, 입력 대기, 유휴. 끝난 세션은 기본 출력에서 빠집니다.
#[test]
fn table_lists_sessions_in_priority_order() {
    let sandbox = Sandbox::new();
    let alive = Some(alive_pid());
    let dead = Some(missing_pid());
    let rows = [
        (
            "a-waiting",
            "Stop",
            json!({}),
            alive,
            None as Option<i64>,
            secs_ago(10),
        ),
        (
            "b-approval",
            "PermissionRequest",
            json!({"tool_name": "Bash"}),
            alive,
            None,
            secs_ago(20),
        ),
        (
            "c-dead",
            "PreToolUse",
            json!({"tool_name": "Write"}),
            dead,
            None,
            secs_ago(30),
        ),
        (
            "d-working",
            "PreToolUse",
            json!({"tool_name": "Read"}),
            alive,
            None,
            secs_ago(40),
        ),
        (
            "e-ended",
            "SessionEnd",
            json!({"reason": "exit"}),
            dead,
            None,
            secs_ago(50),
        ),
        ("f-idle", "Stop", json!({}), alive, None, secs_ago(3 * 3600)),
        // pid는 살아 있지만 시작 시각이 다릅니다(pid 재사용).
        ("g-reused", "Stop", json!({}), alive, Some(0), secs_ago(60)),
    ];
    let envelopes: Vec<Envelope> = rows
        .iter()
        .enumerate()
        .map(|(index, (session, event, data, pid, start, at))| {
            let mut e = envelope(index as u64 + 1, *at, event, data.clone(), *pid, *start);
            e.session_id = (*session).to_owned();
            e
        })
        .collect();
    write_spool(&sandbox, "20260101.jsonl", &envelopes);

    let (stdout, stderr, ok) = ls(&sandbox, &[]);
    assert!(ok, "{stderr}");
    assert_eq!(stderr, "", "no warnings for a clean spool");
    assert!(
        stdout.lines().next().expect("header").starts_with("STATE"),
        "{stdout}"
    );
    assert_eq!(
        states(&stdout),
        [
            "needs_approval",
            "dead",
            "dead",
            "working",
            "waiting_input",
            "idle"
        ]
    );
    // 끝난 세션은 `--all`로만 보이고, 프롬프트가 없으면 종료 사유를 보여 줍니다.
    let (all, _, _) = ls(&sandbox, &["--all"]);
    assert_eq!(
        states(&all),
        [
            "needs_approval",
            "dead",
            "dead",
            "working",
            "waiting_input",
            "idle",
            "ended"
        ]
    );
    assert!(all.contains("ended: exit"), "{all}");
    // 표에는 pid와 도구 이름이 보입니다.
    assert!(stdout.contains(&alive_pid().to_string()), "{stdout}");
    assert!(stdout.contains("Bash"), "{stdout}");
}

#[test]
fn idle_threshold_is_configurable() {
    let sandbox = Sandbox::new();
    let mut waiting = envelope(
        1,
        secs_ago(3 * 3600),
        "Stop",
        json!({}),
        Some(alive_pid()),
        None,
    );
    waiting.session_id = "waiting".to_owned();
    write_spool(&sandbox, "20260101.jsonl", &[waiting]);

    let (stdout, _, ok) = ls(&sandbox, &[]);
    assert!(ok);
    assert_eq!(states(&stdout), ["idle"]);
    let (stdout, _, ok) = ls(&sandbox, &["--idle-after", "4h"]);
    assert!(ok);
    assert_eq!(states(&stdout), ["waiting_input"]);
    let (stdout, _, ok) = ls(&sandbox, &["--idle-after", "90s"]);
    assert!(ok);
    assert_eq!(states(&stdout), ["idle"]);
}

#[test]
fn invalid_idle_after_is_rejected() {
    let sandbox = Sandbox::new();
    let (_, stderr, ok) = ls(&sandbox, &["--idle-after", "soon"]);
    assert!(!ok);
    assert!(stderr.contains("invalid duration"), "{stderr}");
}

#[test]
fn json_output_reports_session_views() {
    let sandbox = Sandbox::new();
    let mut dead = envelope(
        7,
        secs_ago(5),
        "PreToolUse",
        json!({"tool_name": "Write"}),
        Some(missing_pid()),
        None,
    );
    dead.session_id = "s-dead".to_owned();
    dead.claude_pid = Some(missing_pid());
    let mut ended = envelope(
        8,
        secs_ago(4),
        "SessionEnd",
        json!({"reason": "exit"}),
        Some(missing_pid()),
        None,
    );
    ended.session_id = "s-ended".to_owned();
    write_spool(&sandbox, "20260101.jsonl", &[dead, ended]);

    let (stdout, stderr, ok) = ls(&sandbox, &["--json"]);
    assert!(ok, "{stderr}");
    let views: Vec<Value> =
        serde_json::from_str(&stdout).expect("stdout is a JSON array: {stdout}");
    assert_eq!(views.len(), 1, "ended sessions are hidden without --all");
    assert_eq!(views[0]["session_id"], "s-dead");
    assert_eq!(views[0]["state"], "dead");
    assert_eq!(views[0]["last_tool"], "Write");
    assert_eq!(views[0]["claude_pid"], missing_pid());
    assert!(
        views[0]["state_since"]
            .as_str()
            .is_some_and(|s| s.ends_with('Z'))
    );

    let (stdout, _, _) = ls(&sandbox, &["--json", "--all"]);
    let views: Vec<Value> = serde_json::from_str(&stdout).expect("json");
    assert_eq!(views.len(), 2);
    assert_eq!(views[1]["state"], "ended");
    assert_eq!(views[1]["end_reason"], "exit");
    // 끝난 세션은 프로세스가 없어도 `dead`가 되지 않습니다.
    assert_ne!(views[1]["state"], "dead");
}

#[test]
fn empty_state_dir_prints_no_sessions() {
    let sandbox = Sandbox::new();
    let (stdout, stderr, ok) = ls(&sandbox, &[]);
    assert!(ok);
    assert_eq!(stdout, "no sessions\n");
    assert_eq!(stderr, "");
    let (stdout, _, ok) = ls(&sandbox, &["--json"]);
    assert!(ok);
    assert_eq!(stdout.trim(), "[]");
}

#[test]
fn malformed_lines_are_skipped_with_a_warning() {
    let sandbox = Sandbox::new();
    let mut good = envelope(2, secs_ago(1), "Stop", json!({}), Some(alive_pid()), None);
    good.session_id = "s-good".to_owned();
    write_spool(&sandbox, "20260101.jsonl", &[good]);
    let path = sandbox.spool().join("20260101.jsonl");
    let mut text = std::fs::read_to_string(&path).expect("read");
    text.insert_str(0, "this line is torn{\n");
    std::fs::write(&path, text).expect("write");

    let (stdout, stderr, ok) = ls(&sandbox, &["--json"]);
    assert!(ok, "{stderr}");
    assert!(stderr.contains("skipping a malformed line"), "{stderr}");
    let views: Vec<Value> = serde_json::from_str(&stdout).expect("json");
    assert_eq!(views.len(), 1);
    assert_eq!(views[0]["session_id"], "s-good");
}

#[test]
fn events_fold_across_files_in_file_then_seq_order() {
    let sandbox = Sandbox::new();
    let mut start = envelope(
        900,
        secs_ago(600),
        "SessionStart",
        json!({"source": "startup", "model": "m", "session_title": "project-a 정리"}),
        Some(missing_pid()),
        None,
    );
    start.session_id = "s-resumed".to_owned();
    write_spool(&sandbox, "20260101.jsonl", &[start]);
    // 하루 뒤 같은 세션을 살아 있는 프로세스가 이어 갑니다.
    let mut resume = envelope(
        901,
        secs_ago(300),
        "SessionStart",
        json!({"source": "resume"}),
        Some(alive_pid()),
        None,
    );
    resume.session_id = "s-resumed".to_owned();
    let mut prompt = envelope(
        902,
        secs_ago(200),
        "UserPromptSubmit",
        json!({"prompt_excerpt": "이어서 해 줘"}),
        Some(alive_pid()),
        None,
    );
    prompt.session_id = "s-resumed".to_owned();
    let mut stop = envelope(
        903,
        secs_ago(100),
        "Stop",
        json!({}),
        Some(alive_pid()),
        None,
    );
    stop.session_id = "s-resumed".to_owned();
    write_spool(&sandbox, "20260102.jsonl", &[stop, prompt, resume]);

    let (stdout, _, ok) = ls(&sandbox, &["--json"]);
    assert!(ok);
    let views: Vec<Value> = serde_json::from_str(&stdout).expect("json");
    assert_eq!(views.len(), 1);
    assert_eq!(views[0]["state"], "waiting_input");
    assert_eq!(views[0]["name"], "project-a 정리");
    assert_eq!(views[0]["model"], "m");
    assert_eq!(views[0]["last_prompt_excerpt"], "이어서 해 줘");
    // 마지막에 알아낸 프로세스 기준으로 삶을 판정합니다.
    assert_eq!(views[0]["claude_pid"], alive_pid());
}

#[test]
fn hook_error_log_is_surfaced_on_stderr() {
    let sandbox = Sandbox::new();
    std::fs::create_dir_all(sandbox.state()).expect("state dir");
    std::fs::write(
        sandbox.state().join("hook-errors.log"),
        "2026-12-04T05:12:33.120Z hook payload is not valid JSON: EOF while parsing\n",
    )
    .expect("log");

    let (stdout, stderr, ok) = ls(&sandbox, &["--json"]);
    assert!(ok);
    assert_eq!(stdout.trim(), "[]", "stdout stays machine-readable");
    assert!(stderr.contains("hooks reported errors"), "{stderr}");
    assert!(stderr.contains("EOF while parsing"), "{stderr}");
}

#[test]
fn ls_is_fast_enough_on_a_large_spool() {
    let sandbox = Sandbox::new();
    let envelopes: Vec<Envelope> = (0..5_000)
        .map(|n| {
            let mut e = envelope(
                n,
                secs_ago(10_000 - i64::try_from(n).expect("fits")),
                "PreToolUse",
                json!({"tool_name": "Bash"}),
                Some(alive_pid()),
                None,
            );
            e.session_id = format!("s-{:04}", n % 50);
            e
        })
        .collect();
    write_spool(&sandbox, "20260101.jsonl", &envelopes);

    let started = std::time::Instant::now();
    let (stdout, _, ok) = ls(&sandbox, &["--json"]);
    assert!(ok);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    let views: Vec<Value> = serde_json::from_str(&stdout).expect("json");
    assert_eq!(views.len(), 50);
}
