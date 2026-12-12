//! `ccwatch hook`과 기기 설정의 통합 테스트.
//!
//! 설정 파일은 항상 임시 디렉터리에 둡니다(`CCWATCH_CONFIG`). 실제
//! `~/.config/ccwatch/config.toml`은 읽지 않습니다.

mod common;

use ccwatch_core::envelope::Envelope;
use common::Sandbox;
use common::assert_silent;
use common::run_hook;
use serde_json::json;

const SESSION: &str = "0f0f0f0f-1111-2222-3333-444444444444";

fn user_prompt(cwd: &str, prompt: &str) -> String {
    json!({
        "session_id": SESSION,
        "cwd": cwd,
        "hook_event_name": "UserPromptSubmit",
        "permission_mode": "default",
        "prompt": prompt,
    })
    .to_string()
}

/// hook을 한 번 실행하고 봉투를 돌려줍니다.
fn run_once(sandbox: &Sandbox, cwd: &str, prompt: &str) -> Envelope {
    let output = run_hook(sandbox, user_prompt(cwd, prompt).as_bytes());
    assert_silent(&output);
    let envelopes = sandbox.envelopes();
    assert_eq!(envelopes.len(), 1, "{}", sandbox.error_log());
    envelopes.into_iter().next().expect("one envelope")
}

#[test]
fn missing_config_uses_defaults() {
    let sandbox = Sandbox::new();
    let envelope = run_once(&sandbox, "/work", "빌드해 줘");
    assert_eq!(envelope.data["prompt_excerpt"], "빌드해 줘");
    assert_eq!(envelope.cwd, "/work");
    assert!(!envelope.host.is_empty());
}

#[test]
fn host_comes_from_config() {
    let sandbox = Sandbox::new();
    sandbox.write_config("host = \"mac-b\"\n");
    let envelope = run_once(&sandbox, "/work", "x");
    assert_eq!(envelope.host, "mac-b");
}

#[test]
fn capture_prompts_off_drops_prompt_excerpt() {
    let sandbox = Sandbox::new();
    sandbox.write_config("capture_prompts = false\n");
    let envelope = run_once(&sandbox, "/work", "비밀 프로젝트 이야기");
    assert!(
        envelope.data.get("prompt_excerpt").is_none(),
        "{:?}",
        envelope.data
    );
    // 공통 필드와 이벤트 자체는 그대로 남습니다.
    assert_eq!(envelope.data["permission_mode"], "default");
    assert_eq!(envelope.event, "UserPromptSubmit");
}

#[test]
fn harness_message_is_spooled_as_system_without_its_text() {
    // Claude Code는 하네스가 주입한 메시지에도 UserPromptSubmit hook을 발생시킵니다.
    // 글은 spool에 나가지 않고 종류만 남습니다.
    let notification = "<task-notification>\n<task-id>agent-1</task-id>\n<status>completed</status>\n</task-notification>";
    let sandbox = Sandbox::new();
    let envelope = run_once(&sandbox, "/work", notification);
    assert_eq!(envelope.data["prompt_kind"], "system");
    assert!(
        envelope.data.get("prompt_excerpt").is_none(),
        "{:?}",
        envelope.data
    );
    let (_, line) = sandbox.spool_lines().pop().expect("one line");
    assert!(!line.contains("task-notification"), "{line}");
    assert!(!line.contains("agent-1"), "{line}");

    // 종류 표시도 프롬프트에서 나온 것입니다. 수집을 끄면 나가지 않습니다.
    let sandbox = Sandbox::new();
    sandbox.write_config("capture_prompts = false\n");
    let envelope = run_once(&sandbox, "/work", notification);
    assert!(
        envelope.data.get("prompt_kind").is_none(),
        "{:?}",
        envelope.data
    );

    // 가린 경로에서도 같습니다.
    let sandbox = Sandbox::new();
    sandbox.write_config("redact_paths = ['/Users/bob/secret/**']\n");
    let envelope = run_once(&sandbox, "/Users/bob/secret/ax/report", notification);
    assert!(
        envelope.data.get("prompt_kind").is_none(),
        "{:?}",
        envelope.data
    );
    assert_eq!(envelope.cwd, "/Users/bob");
}

#[test]
fn redact_paths_drops_prompt_and_shortens_cwd() {
    let sandbox = Sandbox::new();
    sandbox.write_config("redact_paths = ['/Users/bob/secret/**']\n");
    let envelope = run_once(
        &sandbox,
        "/Users/bob/secret/client-x/report",
        "여기 내용은 보내지 마",
    );
    assert!(
        envelope.data.get("prompt_excerpt").is_none(),
        "{:?}",
        envelope.data
    );
    // 홈이 아닌 경로는 절대 경로의 앞 두 단계만 남습니다.
    assert_eq!(envelope.cwd, "/Users/bob");

    // 걸리지 않는 경로는 그대로입니다.
    let sandbox = Sandbox::new();
    sandbox.write_config("redact_paths = ['/Users/bob/secret/**']\n");
    let envelope = run_once(&sandbox, "/Users/bob/public/project", "공개 프로젝트");
    assert_eq!(envelope.data["prompt_excerpt"], "공개 프로젝트");
    assert_eq!(envelope.cwd, "/Users/bob/public/project");
}

#[test]
fn tilde_in_redact_paths_expands_to_the_home_dir() {
    let home = std::env::home_dir().expect("home dir");
    let sandbox = Sandbox::new();
    sandbox.write_config("redact_paths = ['~/ccwatch-private-project/**']\n");
    let cwd = home.join("ccwatch-private-project").join("sub");
    let envelope = run_once(&sandbox, &cwd.to_string_lossy(), "가려야 하는 프롬프트");
    assert!(
        envelope.data.get("prompt_excerpt").is_none(),
        "{:?}",
        envelope.data
    );
    // 홈 뒤 두 단계까지만 남습니다.
    assert_eq!(envelope.cwd, "~/ccwatch-private-project/sub");
}

#[test]
fn malformed_config_fails_closed() {
    let sandbox = Sandbox::new();
    for bad in [
        "host = ",
        "capture_prompts = 'no'",
        "capture_prompt = false",
        "redact_paths = ['[oops'",
    ] {
        sandbox.write_config(bad);
        let output = run_hook(&sandbox, user_prompt("/work", "프롬프트").as_bytes());
        assert_silent(&output);
    }
    // 프라이버시 스위치를 해석할 수 없으면 프롬프트가 든 이벤트를 쓰지 않습니다.
    assert!(sandbox.spool_lines().is_empty());
    let log = sandbox.error_log();
    assert_eq!(log.lines().count(), 4, "{log}");
    assert!(log.contains("config"), "{log}");
    assert!(
        !log.contains("프롬프트"),
        "payload text must not reach the log: {log}"
    );
}

#[test]
fn event_sequence_is_spooled_with_allowlisted_data_only() {
    let sandbox = Sandbox::new();
    let events = [
        (
            "SessionStart",
            json!({"source": "startup", "model": "claude-opus-5-5"}),
        ),
        (
            "PreToolUse",
            json!({"tool_name": "Edit", "tool_input": {"file_path": "/x"}}),
        ),
        ("PermissionRequest", json!({"tool_name": "Bash"})),
        ("PostToolUse", json!({"tool_name": "Bash"})),
        ("Stop", json!({})),
    ];
    for (event, mut data) in events {
        data["hook_event_name"] = json!(event);
        data["session_id"] = json!(SESSION);
        data["cwd"] = json!("/work");
        data["permission_mode"] = json!("default");
        let output = run_hook(&sandbox, data.to_string().as_bytes());
        assert_silent(&output);
    }
    let envelopes = sandbox.envelopes();
    let names: Vec<&str> = envelopes.iter().map(|e| e.event.as_str()).collect();
    assert_eq!(
        names,
        [
            "SessionStart",
            "PreToolUse",
            "PermissionRequest",
            "PostToolUse",
            "Stop"
        ]
    );
    assert!(envelopes.iter().all(|e| e.data.get("tool_input").is_none()));
    assert!(envelopes.iter().all(|e| e.session_id == SESSION));
}

/// `redact_paths`는 `cwd` 그대로와 `cwd`의 실제 경로(심볼릭 링크를 푼 경로) 둘 다에
/// 맞습니다(M2 §6). `~/working`이 다른 볼륨으로 연결된 경우입니다.
#[cfg(unix)]
#[test]
fn redact_paths_match_a_cwd_through_a_symlink_in_both_directions() {
    use ccwatch_core::config::shorten_cwd;

    let home = std::env::home_dir().expect("home dir");
    let dir = tempfile::tempdir().expect("temp dir");
    let data = dir.path().join("data");
    std::fs::create_dir_all(data.join("secret/ax/report")).expect("dirs");
    std::fs::create_dir_all(data.join("public/x")).expect("dirs");
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&data, &link).expect("symlink");
    // 임시 디렉터리 자체도 심볼릭 링크일 수 있습니다(macOS의 `/var`).
    let physical = std::fs::canonicalize(&data).expect("the physical path");
    let text = |path: &std::path::Path| path.to_string_lossy().into_owned();
    // 설정마다 hook을 한 번만 돌립니다(`run_once`는 봉투가 정확히 하나일 때만
    // 돌려줍니다).
    let once = |pattern: &str, cwd: &std::path::Path, prompt: &str| {
        let sandbox = Sandbox::new();
        sandbox.write_config(&format!("redact_paths = ['{pattern}']\n"));
        let envelope = run_once(&sandbox, &text(cwd), prompt);
        let log = sandbox.error_log();
        (envelope, log)
    };

    // 1) 링크 경로로 적은 패턴에 실제 경로의 `cwd`가 걸립니다.
    let pattern = format!("{}/secret/**", link.display());
    let cwd = physical.join("secret/ax/report");
    let (envelope, log) = once(&pattern, &cwd, "가려야 하는 프롬프트");
    assert!(
        envelope.data.get("prompt_excerpt").is_none(),
        "pattern {pattern:?} cwd {}: {:?} log {log}",
        text(&cwd),
        envelope.data
    );
    // 홈이 아닌 경로는 절대 경로의 앞 두 단계만 남습니다(M0 규칙 그대로).
    assert_eq!(envelope.cwd, shorten_cwd(&text(&cwd), &home));
    // 걸리지 않는 이웃 경로는 그대로입니다.
    let public = physical.join("public/x");
    let (envelope, _) = once(&pattern, &public, "공개 프롬프트");
    assert_eq!(envelope.data["prompt_excerpt"], "공개 프롬프트");
    assert_eq!(envelope.cwd, text(&public));

    // 2) 실제 경로로 적은 패턴에 링크 경로의 `cwd`가 걸립니다.
    let pattern = format!("{}/**", physical.join("secret").display());
    let via_link = link.join("secret/ax/report");
    let (envelope, log) = once(&pattern, &via_link, "가려야 하는 프롬프트");
    assert!(
        envelope.data.get("prompt_excerpt").is_none(),
        "pattern {pattern:?} cwd {} real {:?} log {log}",
        text(&via_link),
        std::fs::canonicalize(&via_link).ok(),
    );
    assert_eq!(envelope.cwd, shorten_cwd(&text(&via_link), &home));
    let via_link_public = link.join("public/x");
    let (envelope, _) = once(&pattern, &via_link_public, "공개 프롬프트");
    assert_eq!(envelope.data["prompt_excerpt"], "공개 프롬프트");
    assert_eq!(envelope.cwd, text(&via_link_public));
    // 3) 링크 경로로 적은 패턴에 링크 경로의 `cwd`(M0 동작)도 그대로 걸립니다.
    let pattern = format!("{}/secret/**", link.display());
    let (envelope, _) = once(&pattern, &via_link, "가려야 하는 프롬프트");
    assert!(envelope.data.get("prompt_excerpt").is_none());
}
