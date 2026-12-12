//! `ccwatch hook`이 토큰 사용량 수집(M8)을 위해 기록 파일 경로를 남기는 일의 통합
//! 테스트. 실제 바이너리를 띄웁니다.
//!
//! - 켜져 있으면(기본값) `transcript_path`를 `<state>/usage/paths/<세션 id>`에 한 줄로
//!   적습니다. 봉투(spool 줄)에는 여전히 들어가지 않습니다.
//! - 같은 경로면 다시 쓰지 않습니다. 경로가 달라지면 덮어씁니다.
//! - 끄면(`[agent] usage = false`) 쓰지 않습니다.
//! - 쓸 수 없는 모양(상대 경로, `.jsonl`이 아님, 서브에이전트 파일, 세션 id 모양이
//!   아님)은 받지 않습니다.
//! - 못 써도 hook 규칙은 그대로입니다. exit 0, 출력 없음, spool 줄은 쓰입니다.
//!
//! 설정 파일과 state 디렉터리는 모두 임시 디렉터리입니다.

mod common;

use common::Sandbox;
use common::assert_silent;
use common::run_hook;
use common::text;
use serde_json::json;

const SESSION: &str = "caafa479-2eb5-46ea-a355-7cb7625fe2e2";
const TRANSCRIPT: &str =
    "/Users/alice/.claude/projects/-Users-alice-work/caafa479-2eb5-46ea-a355-7cb7625fe2e2.jsonl";

/// hook 페이로드입니다. `transcript_path`는 `Some`일 때만 들어갑니다.
fn payload(session: &str, transcript_path: Option<&str>) -> String {
    let mut payload = json!({
        "session_id": session,
        "cwd": "/Users/alice/working/apps/project-a",
        "hook_event_name": "Stop",
        "permission_mode": "default",
    });
    if let Some(path) = transcript_path {
        payload["transcript_path"] = json!(path);
    }
    payload.to_string()
}

/// hook이 적어 둔 세션의 기록 파일 경로입니다. 없으면 `None`입니다.
fn recorded(sandbox: &Sandbox, session: &str) -> Option<String> {
    std::fs::read_to_string(sandbox.state().join("usage").join("paths").join(session)).ok()
}

/// `usage` 아래의 항목 이름입니다(재귀적으로, `/`로 이어 붙임). 없으면 빈 목록입니다.
fn usage_tree(sandbox: &Sandbox) -> Vec<String> {
    fn walk(dir: &std::path::Path, prefix: &str, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = format!("{prefix}{name}");
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                walk(&entry.path(), &format!("{path}/"), out);
            } else {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(&sandbox.state().join("usage"), "", &mut out);
    out.sort();
    out
}

#[test]
fn a_valid_transcript_path_is_recorded_inside_the_state_dir_only() {
    let sandbox = Sandbox::new();
    let output = run_hook(&sandbox, payload(SESSION, Some(TRANSCRIPT)).as_bytes());
    assert_silent(&output);

    // 경로 한 줄(끝에 개행)만 `usage/paths/<세션 id>`에 있습니다.
    assert_eq!(
        recorded(&sandbox, SESSION).as_deref(),
        Some(format!("{TRANSCRIPT}\n").as_str())
    );
    assert_eq!(
        usage_tree(&sandbox),
        Vec::from([format!("paths/{SESSION}")])
    );

    // 봉투(spool 줄)에는 들어가지 않습니다. 오류 로그도 비어 있습니다.
    let envelopes = sandbox.envelopes();
    assert_eq!(envelopes.len(), 1);
    assert_eq!(envelopes[0].session_id, SESSION);
    let (_, line) = sandbox.spool_lines().pop().expect("one line");
    for secret in [
        "transcript_path",
        "caafa479-2eb5-46ea-a355-7cb7625fe2e2.jsonl",
        "-Users-alice-work",
    ] {
        assert!(!line.contains(secret), "{secret} leaked: {line}");
    }
    assert!(sandbox.error_log().is_empty(), "{}", sandbox.error_log());
}

#[test]
fn the_same_path_is_not_rewritten_and_a_new_one_replaces_it() {
    let sandbox = Sandbox::new();
    assert_silent(&run_hook(
        &sandbox,
        payload(SESSION, Some(TRANSCRIPT)).as_bytes(),
    ));
    let file = sandbox.state().join("usage/paths").join(SESSION);
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    std::fs::File::options()
        .write(true)
        .open(&file)
        .expect("open")
        .set_modified(old)
        .expect("set an old mtime");

    // 같은 경로의 hook이 몇 번 더 불려도 파일은 그대로입니다(수정 시각 불변).
    for _ in 0..3 {
        assert_silent(&run_hook(
            &sandbox,
            payload(SESSION, Some(TRANSCRIPT)).as_bytes(),
        ));
    }
    assert_eq!(
        std::fs::metadata(&file)
            .expect("meta")
            .modified()
            .expect("mtime"),
        old,
        "an unchanged path must not be rewritten"
    );

    // 경로가 달라지면 원자적으로 덮어씁니다. 임시 파일은 남지 않습니다.
    let moved = "/Users/alice/.claude/projects/-Users-alice-work/other.jsonl";
    assert_silent(&run_hook(
        &sandbox,
        payload(SESSION, Some(moved)).as_bytes(),
    ));
    assert_eq!(
        recorded(&sandbox, SESSION).as_deref(),
        Some(format!("{moved}\n").as_str())
    );
    assert_eq!(
        usage_tree(&sandbox),
        Vec::from([format!("paths/{SESSION}")])
    );
    assert!(sandbox.error_log().is_empty(), "{}", sandbox.error_log());
}

#[test]
fn usage_off_or_an_unusable_path_writes_nothing() {
    // 끄면 hook은 경로를 쓰지 않습니다. 디렉터리도 만들지 않습니다.
    let sandbox = Sandbox::new();
    sandbox.write_config("[agent]\nusage = false\n");
    assert_silent(&run_hook(
        &sandbox,
        payload(SESSION, Some(TRANSCRIPT)).as_bytes(),
    ));
    assert!(!sandbox.state().join("usage").exists());
    assert_eq!(sandbox.envelopes().len(), 1, "spool 줄은 그대로 씁니다");
    assert!(sandbox.error_log().is_empty());

    // 쓸 수 없는 모양들입니다. 조용히 받지 않을 뿐 오류도 아닙니다.
    let sandbox = Sandbox::new();
    for (session, path) in [
        (SESSION, Some("relative/dir/session.jsonl")),
        (SESSION, Some("~/claude/session.jsonl")),
        (SESSION, Some("/tmp/transcript.json")),
        (SESSION, Some("/tmp/transcript.jsonl.bak")),
        (SESSION, Some("/tmp/p/subagents/agent-a1.jsonl")),
        (SESSION, Some("/tmp/transcript.jsonl\n")),
        (SESSION, Some("/tmp/transcript.jsonl\u{1b}[0m")),
        (SESSION, None),
        ("s-1", Some(TRANSCRIPT)),
        ("../escape", Some("/tmp/a.jsonl")),
        ("", Some("/tmp/a.jsonl")),
    ] {
        assert_silent(&run_hook(&sandbox, payload(session, path).as_bytes()));
    }
    assert!(
        !sandbox.state().join("usage").exists(),
        "{:?}",
        usage_tree(&sandbox)
    );
    // spool 줄은 모두 쓰였습니다(빈 세션 id 열한 번째 한 줄만 거절).
    assert_eq!(sandbox.envelopes().len(), 10);
}

#[test]
fn a_blocked_usage_dir_does_not_break_the_hook() {
    let sandbox = Sandbox::new();
    // `usage` 자리에 파일이 있어 `usage/paths`를 만들 수 없습니다.
    std::fs::create_dir_all(sandbox.state()).expect("state dir");
    std::fs::write(sandbox.state().join("usage"), "not a dir").expect("plant a file");
    let output = run_hook(&sandbox, payload(SESSION, Some(TRANSCRIPT)).as_bytes());
    assert_silent(&output);

    // hook의 본 일(spool 줄)은 그대로 했고, 못 한 일은 오류 로그에만 남았습니다.
    assert_eq!(sandbox.envelopes().len(), 1);
    let log = sandbox.error_log();
    assert!(log.contains("usage"), "{log}");
    assert_eq!(log.lines().count(), 1, "{log}");
    // 로그에는 기록 파일 경로의 내용(작업 디렉터리)이 적히지 않습니다. 오류는 우리
    // state 디렉터리 쪽 경로에 붙기 때문입니다.
    assert!(!log.contains("-Users-alice-work"), "{log}");
    assert_eq!(text(&output.stderr), "");
}
