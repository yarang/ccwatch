//! `ccwatch hook` 통합 테스트. 실제 바이너리를 띄워 약속을 확인합니다.
//!
//! - 올바른 입력 → spool에 정확히 한 줄, stdout·stderr가 비어 있음, exit 0
//! - 쓰레기 입력 → exit 0, 출력 없음, `hook-errors.log`에 오류
//! - 두 번 실행 → `seq` 1, 2

mod common;

use std::time::Duration;
use std::time::Instant;

use ccwatch_core::envelope::ENVELOPE_VERSION;
use ccwatch_core::envelope::PROVIDER;
use ccwatch_core::envelope::Timestamp;
use common::Sandbox;
use common::assert_silent;
use common::run_hook;
use serde_json::Value;
use serde_json::json;

const SESSION: &str = "caafa479-2eb5-46ea-a355-7cb7625fe2e2";

/// `tool_input`·`tool_response`가 든 PreToolUse 페이로드입니다.
fn pre_tool_use() -> String {
    json!({
        "session_id": SESSION,
        "transcript_path": "/tmp/transcript.jsonl",
        "cwd": "/Users/alice/working/apps/project-a",
        "hook_event_name": "PreToolUse",
        "permission_mode": "default",
        "tool_name": "Bash",
        "tool_input": {"command": "SECRET-COMMAND", "timeout": 120},
        "tool_response": {"stdout": "SECRET-RESPONSE"},
    })
    .to_string()
}

#[test]
fn valid_input_writes_exactly_one_silent_spool_line() {
    let sandbox = Sandbox::new();
    let before = Timestamp::now().utc_date_compact();

    let output = run_hook(&sandbox, pre_tool_use().as_bytes());

    assert_silent(&output);
    let after = Timestamp::now().utc_date_compact();
    assert_eq!(
        listing_names(&sandbox),
        Vec::<String>::new(),
        "only the spool dir exists"
    );

    let files = common::listing(&sandbox.spool());
    assert_eq!(files.len(), 1, "exactly one spool file: {files:?}");
    assert!(
        files[0] == format!("{before}.jsonl") || files[0] == format!("{after}.jsonl"),
        "spool file is named by the UTC date: {}",
        files[0]
    );

    let raw = std::fs::read_to_string(sandbox.spool().join(&files[0])).expect("read spool");
    assert!(raw.ends_with('\n'), "the line is terminated: {raw:?}");
    assert_eq!(raw.lines().count(), 1, "exactly one line: {raw:?}");
    assert!(raw.len() < 4096, "line is under 4 KiB: {}", raw.len());

    let envelope: Value = serde_json::from_str(&raw).expect("line is JSON");
    assert_eq!(envelope["v"], ENVELOPE_VERSION);
    assert_eq!(envelope["provider"], PROVIDER);
    assert_eq!(envelope["seq"], 1);
    assert_eq!(envelope["event"], "PreToolUse");
    assert_eq!(envelope["session_id"], SESSION);
    assert_eq!(envelope["cwd"], "/Users/alice/working/apps/project-a");
    assert_eq!(
        envelope["data"],
        json!({"permission_mode": "default", "tool_name": "Bash"})
    );
    assert!(
        !raw.contains("SECRET"),
        "tool_input/response must be dropped: {raw}"
    );
    assert!(!raw.contains("transcript_path"), "{raw}");

    // `host`는 짧은 호스트 이름으로 채워집니다.
    let host = envelope["host"].as_str().expect("host is a string");
    assert!(!host.is_empty() && !host.contains('.'), "host {host:?}");

    // `ts`는 RFC 3339 UTC 문자열입니다.
    let ts = envelope["ts"].as_str().expect("ts is a string");
    assert!(ts.ends_with('Z'), "ts is UTC: {ts}");
    assert!(Timestamp::parse(ts).is_ok(), "ts parses: {ts}");

    // `claude_pid`·`proc_start`는 함께 있거나 함께 `null`입니다.
    // 테스트를 돌리는 환경에 따라 부모 사슬에 claude가 있을 수도 있습니다.
    match (
        envelope["claude_pid"].as_u64(),
        envelope["proc_start"].is_null(),
    ) {
        (Some(_pid), false) => {}
        (None, true) => assert!(envelope["claude_pid"].is_null(), "{envelope}"),
        _ => panic!("claude_pid and proc_start must be set together: {envelope}"),
    }
    // M9 2단계: `parent_claude_pid`·`parent_proc_start`도 늘 나가고(없으면 `null`)
    // 함께 있거나 함께 `null`입니다. 부모 프로세스가 있으려면 자기 프로세스가 있어야
    // 하고, 키는 `proc_start` 바로 뒤에 옵니다.
    match (
        envelope["parent_claude_pid"].as_u64(),
        envelope["parent_proc_start"].is_null(),
    ) {
        (Some(parent), false) => {
            assert!(envelope["claude_pid"].is_u64(), "{envelope}");
            assert_ne!(Some(parent), envelope["claude_pid"].as_u64(), "{envelope}");
        }
        (None, true) => assert!(envelope["parent_claude_pid"].is_null(), "{envelope}"),
        _ => panic!("parent_claude_pid and parent_proc_start must be set together: {envelope}"),
    }
    // `entrypoint`도 늘 나가고(없으면 `null`) `parent_proc_start` 바로 뒤에 옵니다.
    if let Some(entrypoint) = envelope["entrypoint"].as_str() {
        assert!(
            !entrypoint.is_empty() && entrypoint.len() <= 32,
            "{envelope}"
        );
        assert!(
            entrypoint
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')),
            "{envelope}"
        );
    } else {
        assert!(envelope["entrypoint"].is_null(), "{envelope}");
    }
    let key_at = |key: &str| {
        raw.find(&format!("\"{key}\":"))
            .unwrap_or_else(|| panic!("{key} is always written: {raw}"))
    };
    assert!(
        key_at("proc_start") < key_at("parent_claude_pid")
            && key_at("parent_claude_pid") < key_at("parent_proc_start")
            && key_at("parent_proc_start") < key_at("entrypoint")
            && key_at("entrypoint") < key_at("event"),
        "{raw}"
    );
    assert!(sandbox.error_log().is_empty(), "{}", sandbox.error_log());
}

#[test]
fn entrypoint_is_read_and_sanitized_from_env() {
    use std::io::Write;

    let run_with_env = |sandbox: &Sandbox, value: Option<&str>| {
        let mut command = sandbox.hook();
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        match value {
            Some(v) => {
                command.env("CLAUDE_CODE_ENTRYPOINT", v);
            }
            None => {
                command.env_remove("CLAUDE_CODE_ENTRYPOINT");
            }
        }
        let mut child = command.spawn().expect("spawn ccwatch hook");
        let _ = child
            .stdin
            .take()
            .expect("piped stdin")
            .write_all(pre_tool_use().as_bytes());
        assert_silent(&child.wait_with_output().expect("wait"));
    };

    let sandbox = Sandbox::new();
    let long = "a".repeat(40);
    let expected_long = "a".repeat(32);
    let cases: &[(Option<&str>, Option<&str>)] = &[
        (None, None),
        (Some("  sdk-cli \n"), Some("sdk-cli")),
        (Some("claude-desktop"), Some("claude-desktop")),
        (Some(long.as_str()), Some(expected_long.as_str())),
        (Some("bad/entry!"), None),
        (Some("   "), None),
    ];
    for (input, _) in cases {
        run_with_env(&sandbox, *input);
    }
    let envelopes = sandbox.envelopes();
    assert_eq!(envelopes.len(), cases.len(), "{}", sandbox.error_log());
    for (envelope, (input, expected)) in envelopes.iter().zip(cases) {
        assert_eq!(envelope.entrypoint.as_deref(), *expected, "env = {input:?}");
    }
    assert!(sandbox.error_log().is_empty(), "{}", sandbox.error_log());
}

/// state 디렉터리 바로 아래의 항목 이름입니다.
///
/// `spool`(hook의 본 일)과 `usage`(M8: 기록 파일 경로를 적는 디렉터리, `hook_usage_cli.rs`가
/// 따로 봅니다)는 빼고 돌려줍니다.
fn listing_names(sandbox: &Sandbox) -> Vec<String> {
    let mut names = common::listing(&sandbox.state());
    names.retain(|name| name != "spool" && name != "usage" && name != "seq");
    names
}

#[test]
fn garbage_stdin_exits_zero_silently_and_logs_the_error() {
    let sandbox = Sandbox::new();
    for garbage in [
        "not json at all",
        "",
        "{",
        "[1,2,3]",
        "\"a string\"",
        "null",
    ] {
        let output = run_hook(&sandbox, garbage.as_bytes());
        assert_silent(&output);
    }
    assert!(sandbox.spool_lines().is_empty(), "nothing is spooled");
    let log = sandbox.error_log();
    assert_eq!(log.lines().count(), 6, "{log}");
    assert!(log.contains("not valid JSON"), "{log}");
    // 페이로드 내용은 로그에 적지 않습니다.
    assert!(!log.contains("not json at all"), "{log}");
    assert!(!log.contains("a string"), "{log}");
}

#[test]
fn payload_without_required_fields_is_rejected_silently() {
    let sandbox = Sandbox::new();
    for payload in [
        json!({}).to_string(),
        json!({"hook_event_name": "Stop"}).to_string(),
        json!({"session_id": SESSION}).to_string(),
        json!({"hook_event_name": "Stop", "session_id": ""}).to_string(),
        json!({"hook_event_name": 42, "session_id": SESSION}).to_string(),
    ] {
        let output = run_hook(&sandbox, payload.as_bytes());
        assert_silent(&output);
    }
    assert!(sandbox.spool_lines().is_empty());
    let log = sandbox.error_log();
    assert_eq!(log.lines().count(), 5, "{log}");
    assert!(log.contains("missing or not a string"), "{log}");
    assert!(log.contains("empty"), "{log}");
}

#[test]
fn two_runs_get_seq_1_and_2() {
    let sandbox = Sandbox::new();
    for expected in 1..=2 {
        let output = run_hook(&sandbox, pre_tool_use().as_bytes());
        assert_silent(&output);
        let seqs: Vec<u64> = sandbox.envelopes().iter().map(|e| e.seq).collect();
        assert_eq!(seqs, (1..=expected).collect::<Vec<u64>>());
    }
    assert_eq!(sandbox.seq_counter().trim(), "2");
    // 두 줄은 같은 날짜 파일에 차례로 들어갑니다.
    let lines = sandbox.spool_lines();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].0, lines[1].0);
}

#[test]
fn prompt_is_redacted_and_truncated_before_spool() {
    let sandbox = Sandbox::new();
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123";
    let prompt = format!("이 키로 배포해 줘 {secret} 그리고 {}", "가".repeat(300));
    let payload = json!({
        "session_id": SESSION, "cwd": "/work", "hook_event_name": "UserPromptSubmit",
        "permission_mode": "default", "prompt": prompt,
    })
    .to_string();

    let output = run_hook(&sandbox, payload.as_bytes());
    assert_silent(&output);

    let envelopes = sandbox.envelopes();
    assert_eq!(envelopes.len(), 1);
    let excerpt = envelopes[0].data["prompt_excerpt"]
        .as_str()
        .expect("prompt_excerpt is captured by default");
    assert!(
        excerpt.starts_with("이 키로 배포해 줘 [REDACTED] 그리고 "),
        "{excerpt}"
    );
    assert!(
        excerpt.chars().count() <= 200,
        "{} chars",
        excerpt.chars().count()
    );
}

#[test]
fn long_line_drops_prompt_excerpt_to_fit_under_4k() {
    let sandbox = Sandbox::new();
    // 프롬프트 앞부분은 200자(한글이라 600바이트)까지 줄어들므로, 긴 `cwd`를 더해야
    // 4 KiB를 넘습니다.
    let payload = json!({
        "session_id": SESSION,
        "cwd": format!("/work/{}", "d".repeat(3_700)),
        "hook_event_name": "UserPromptSubmit",
        "permission_mode": "default",
        "prompt": "프롬프트".repeat(300),
    })
    .to_string();
    let output = run_hook(&sandbox, payload.as_bytes());
    assert_silent(&output);

    let (_, line) = sandbox.spool_lines().pop().expect("one line");
    assert!(line.len() < 4096, "{} bytes", line.len());
    let envelope: Value = serde_json::from_str(&line).expect("still valid JSON");
    assert_eq!(envelope["event"], "UserPromptSubmit");
    assert_eq!(envelope["session_id"], SESSION);
    // 상태 판정에 쓰는 필드는 남고 본문만 빠집니다.
    assert_eq!(envelope["data"]["permission_mode"], "default");
    assert_eq!(
        envelope["cwd"].as_str().expect("cwd"),
        format!("/work/{}", "d".repeat(3_700))
    );
    assert!(
        envelope["data"].get("prompt_excerpt").is_none(),
        "{envelope}"
    );
}

#[test]
fn long_line_drops_largest_free_text_fields_to_fit_under_4k() {
    let sandbox = Sandbox::new();
    // `title`은 길이 제한이 없는 글자 필드입니다. `message`와 `title`이 함께 나갑니다.
    let payload = json!({
        "session_id": SESSION,
        "cwd": "/work",
        "hook_event_name": "Notification",
        "permission_mode": "default",
        "notification_type": "permission_prompt",
        "title": "알림".repeat(2_000),
        "message": "메시지".repeat(40),
    })
    .to_string();
    let output = run_hook(&sandbox, payload.as_bytes());
    assert_silent(&output);

    let (_, line) = sandbox.spool_lines().pop().expect("one line");
    assert!(line.len() < 4096, "{} bytes", line.len());
    let envelope: Value = serde_json::from_str(&line).expect("still valid JSON");
    assert_eq!(envelope["event"], "Notification");
    assert_eq!(envelope["session_id"], SESSION);
    assert_eq!(envelope["data"]["notification_type"], "permission_prompt");
    assert_eq!(envelope["data"]["permission_mode"], "default");
    assert!(envelope["data"].get("title").is_none(), "{envelope}");
    assert!(envelope["data"].get("message").is_none(), "{envelope}");
}

#[test]
fn unwritable_state_dir_stays_silent() {
    let sandbox = Sandbox::new();
    // state 디렉터리 자리에 파일이 있어 디렉터리를 만들 수 없습니다.
    std::fs::write(sandbox.state(), "not a dir").expect("plant a file");
    let output = run_hook(&sandbox, pre_tool_use().as_bytes());
    assert!(output.status.success(), "{:?}", output.status);
    assert!(
        output.stdout.is_empty() && output.stderr.is_empty(),
        "{}",
        common::text(&output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.state()).unwrap_or_default(),
        "not a dir"
    );
}

#[test]
fn hook_is_fast() {
    let sandbox = Sandbox::new();
    // 첫 실행(페이지 캐시가 차오르는 실행)은 재지 않습니다.
    assert_silent(&run_hook(&sandbox, pre_tool_use().as_bytes()));

    let mut samples = Vec::new();
    for _ in 0..20 {
        let started = Instant::now();
        let output = run_hook(&sandbox, pre_tool_use().as_bytes());
        assert_silent(&output);
        samples.push(started.elapsed());
    }
    samples.sort();
    let median = samples[samples.len() / 2];
    eprintln!(
        "hook wall time: median {median:?}, p90 {:?}, max {:?}",
        samples[18], samples[19]
    );
    // 목표는 50 ms입니다(§4). 느린 장비에서도 튀지 않도록 상한은 넉넉히 둡니다.
    assert!(median < Duration::from_millis(500), "median {median:?}");
}

#[test]
fn concurrent_hooks_get_unique_increasing_seq_in_file_order() {
    use std::io::Write;

    let sandbox = Sandbox::new();
    let payload = pre_tool_use();
    let mut children = Vec::new();
    for _ in 0..16 {
        let mut command = sandbox.hook();
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = command.spawn().expect("spawn hook");
        child
            .stdin
            .take()
            .expect("piped stdin")
            .write_all(payload.as_bytes())
            .expect("feed stdin");
        children.push(child);
    }
    for child in children {
        assert_silent(&child.wait_with_output().expect("wait"));
    }

    let expected: Vec<u64> = (1..=16).collect();
    let in_file_order: Vec<u64> = sandbox
        .spool_lines()
        .iter()
        .map(|(_, line)| {
            serde_json::from_str::<ccwatch_core::envelope::Envelope>(line).expect("whole lines")
        })
        .map(|envelope| envelope.seq)
        .collect();
    assert_eq!(
        in_file_order, expected,
        "lines are whole, unique and ordered by seq"
    );
    assert_eq!(sandbox.seq_counter().trim(), "16");
    assert!(sandbox.error_log().is_empty(), "{}", sandbox.error_log());
}
