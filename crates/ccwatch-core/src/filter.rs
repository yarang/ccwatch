//! §5.1 허용 목록. hook 페이로드에서 `data`에 남길 필드만 골라냅니다.
//!
//! `tool_input`, `tool_response`, `last_assistant_message`는 크기도 크고 비밀값이
//! 섞이기 쉬워서 버립니다(§4). 사람이 쓴 글에서 나올 수 있는 글자 필드
//! (`prompt_excerpt`, `message`, `title`, `session_title`)는 가림 처리를 거칩니다.
//! 식별자 성격의 필드(`tool_name`, `notification_type` 등)은 상태 판정이 값을
//! 그대로 비교하므로 건드리지 않습니다.
//!
//! UserPromptSubmit은 사람이 입력한 글에만 오지 않습니다. Claude Code는 하네스가
//! 주입하는 메시지(`<task-notification>`, `<system-reminder>` 따위)에도 같은 hook을
//! 발생시킵니다. 그런 메시지는 사람이 쓴 글이 아니므로 `prompt_excerpt`를 만들지
//! 않고 [`PROMPT_KIND_SYSTEM`]만 남깁니다.

use serde_json::Map;
use serde_json::Value;

use crate::redact;

/// `prompt_excerpt`의 최대 길이입니다. 유니코드 스칼라 값 개수입니다(§4.1).
pub const PROMPT_EXCERPT_CHARS: usize = 200;

/// 하네스가 주입한 메시지임을 나타내는 `data.prompt_kind` 값입니다.
///
/// 사람이 입력한 프롬프트에는 `prompt_kind`가 없습니다.
pub const PROMPT_KIND_SYSTEM: &str = "system";

/// Notification `message`의 최대 길이입니다. 유니코드 스칼라 값 개수입니다(§5.1).
pub const MESSAGE_CHARS: usize = 80;

/// 모든 이벤트가 남기는 공통 필드입니다.
const COMMON_FIELDS: [&str; 2] = ["permission_mode", "prompt_id"];

/// `tool_name`만 남기는 이벤트입니다.
const TOOL_EVENTS: [&str; 5] = [
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionRequest",
    "PermissionDenied",
];

/// `agent_type`만 남기는 이벤트입니다.
const SUBAGENT_EVENTS: [&str; 2] = ["SubagentStart", "SubagentStop"];

/// 앞의 `n`개 유니코드 스칼라 값으로 이루어진 접두사입니다.
///
/// `n`이 길이보다 크거나 같으면 문자열 전체입니다. char를 쪼개지 않습니다.
pub fn truncate_chars(text: &str, n: usize) -> &str {
    match text.char_indices().nth(n) {
        Some((boundary, _)) => &text[..boundary],
        None => text,
    }
}

/// 값이 있고 `null`이 아니면 `data`에 같은 이름으로 복사합니다.
fn copy_if_present(raw: &Value, key: &str, data: &mut Map<String, Value>) {
    if let Some(value) = raw.get(key)
        && !value.is_null()
    {
        data.insert(key.to_owned(), value.clone());
    }
}

/// 문자열 필드를 가림 처리한 뒤 `target` 이름으로 `data`에 넣습니다.
///
/// `max_chars`가 있으면 가림 처리 **다음에** 그 길이로 자릅니다. 순서가 중요합니다.
/// 먼저 자르면 잘린 비밀값의 앞부분이 가려지지 않고 남습니다.
fn copy_redacted(
    raw: &Value,
    key: &str,
    target: &str,
    max_chars: Option<usize>,
    data: &mut Map<String, Value>,
) {
    let Some(text) = raw.get(key).and_then(Value::as_str) else {
        return;
    };
    let redacted = redact::redact(text);
    let value = match max_chars {
        Some(n) => truncate_redacted(&redacted, n).to_owned(),
        None => redacted,
    };
    data.insert(target.to_owned(), Value::String(value));
}

/// 가림 처리된 글을 `n`자로 자릅니다.
///
/// 자리가 표식 `[REDACTED]` 한가운데에 걸리면 표식을 통째로 뺍니다. 잘린
/// `[REDA` 같은 어긋난 표식을 화면에 보이지 않게 하기 위해서입니다.
fn truncate_redacted(redacted: &str, n: usize) -> &str {
    let boundary = truncate_chars(redacted, n).len();
    let cut_into_mask = redacted
        .match_indices(redact::MASK)
        .find(|(start, mask)| *start < boundary && boundary < start + mask.len());
    match cut_into_mask {
        Some((start, _)) => &redacted[..start],
        None => &redacted[..boundary],
    }
}

/// UserPromptSubmit의 `prompt`를 `data`에 넣습니다.
///
/// 하네스가 주입한 메시지([`is_harness_message`])면 글은 버리고 종류만
/// `prompt_kind`로 남깁니다. 아니면 가림 처리한 앞부분을 `prompt_excerpt`로
/// 넣습니다.
fn copy_prompt(raw: &Value, data: &mut Map<String, Value>) {
    let harness_message = raw
        .get("prompt")
        .and_then(Value::as_str)
        .is_some_and(is_harness_message);
    if harness_message {
        data.insert(
            "prompt_kind".to_owned(),
            Value::String(PROMPT_KIND_SYSTEM.to_owned()),
        );
        return;
    }
    copy_redacted(
        raw,
        "prompt",
        "prompt_excerpt",
        Some(PROMPT_EXCERPT_CHARS),
        data,
    );
}

/// UserPromptSubmit의 `prompt`가 하네스가 주입한 메시지로 시작하는지 알려 줍니다.
///
/// 사람이 입력한 프롬프트뿐 아니라 하네스가 주입하는 메시지에도 UserPromptSubmit
/// hook이 발생합니다. 그런 메시지는 XML 비슷한 태그로 시작합니다:
/// `<task-notification>`, `<system-reminder>`, `<side-sessions-event>`,
/// `<ci-monitor-event>`, `<command-name>`. 태그에 속성이 붙기도 합니다:
/// `<cross-session-message from="local_9f07087c-fac3">`,
/// `<cross-session-message from="bridge:session_01…">`.
///
/// 앞의 공백을 뗀 글이 첫 줄 안에서 `^<[a-z][a-z0-9_-]*(>|\s[^>]*)>`와 맞으면
/// 하네스 메시지입니다. 처음 여는 태그 하나만 봅니다. 태그 이름의 첫 글자는
/// 소문자여야 하고, 이름 바로 뒤에 `>`가 오거나 공백 뒤에 속성이 오고 `>`로
/// 닫혀야 합니다. 속성 자리의 내용은 보지 않으므로 `<task notification>`도
/// 하네스 메시지로 분류됩니다. 글 중간에 있는 `<b>`는 보지 않습니다. 태그
/// 이름이 뭐인지는 가리지 않으므로 `<div>`처럼 태그로 시작하는 사람의 글도
/// 하네스 메시지로 분류됩니다.
fn is_harness_message(prompt: &str) -> bool {
    let Some(tag) = prompt.trim_start().strip_prefix('<') else {
        return false;
    };
    // 여는 태그는 첫 줄 안에서 닫혀야 합니다.
    let first_line = tag.split(['\r', '\n']).next().unwrap_or("");
    let Some((head, _body)) = first_line.split_once('>') else {
        return false;
    };
    // 속성이 있으면 이름과 속성 사이의 공백에서 자랍니다.
    let (name, _attributes) = head.split_once(char::is_whitespace).unwrap_or((head, ""));
    let mut chars = name.chars();
    chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// 이벤트 이름과 hook 페이로드로 `data` 객체를 만듭니다.
///
/// - 공통 필드(`permission_mode`, `prompt_id`)는 모든 이벤트가 남깁니다.
/// - 이벤트별 필드는 설계 §5.1 표를 그대로 따릅니다.
/// - `CwdChanged`와 알 수 없는 이벤트는 공통 필드만 남깁니다. `CwdChanged`의 새
///   `cwd`는 `data`에 되풀이하지 않고 봉투의 `cwd`에만 들어갑니다.
/// - `capture_prompts`가 거짓이면 프롬프트에서 나오는 것(`prompt_excerpt`,
///   `prompt_kind`)을 만들지 않습니다. 프롬프트를 아예 읽지 않습니다.
pub fn data_for(event: &str, raw: &Value, capture_prompts: bool) -> Map<String, Value> {
    let mut data = Map::new();
    for key in COMMON_FIELDS {
        copy_if_present(raw, key, &mut data);
    }

    match event {
        "SessionStart" => {
            for key in ["source", "model", "agent_type"] {
                copy_if_present(raw, key, &mut data);
            }
            copy_redacted(raw, "session_title", "session_title", None, &mut data);
        }
        "SessionEnd" => copy_if_present(raw, "reason", &mut data),
        "UserPromptSubmit" if capture_prompts => copy_prompt(raw, &mut data),
        "Notification" => {
            copy_if_present(raw, "notification_type", &mut data);
            copy_redacted(raw, "title", "title", None, &mut data);
            copy_redacted(raw, "message", "message", Some(MESSAGE_CHARS), &mut data);
        }
        "StopFailure" => copy_if_present(raw, "error", &mut data),
        other if TOOL_EVENTS.contains(&other) => copy_if_present(raw, "tool_name", &mut data),
        other if SUBAGENT_EVENTS.contains(&other) => {
            copy_if_present(raw, "agent_type", &mut data);
        }
        _ => {}
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 버려야 하는 페이로드 필드입니다. 어떤 이벤트에서도 `data`에 나오면 안 됩니다.
    const DROPPED_MARKERS: [&str; 5] = [
        "tool_input",
        "tool_response",
        "last_assistant_message",
        "transcript_path",
        "SECRET-COMMAND",
    ];

    /// `data`의 키를 정렬해서 돌려줍니다.
    fn keys(data: &Map<String, Value>) -> Vec<&str> {
        let mut keys: Vec<&str> = data.keys().map(String::as_str).collect();
        keys.sort_unstable();
        keys
    }

    /// 허용 목록 안팎의 필드를 두루 넣은 페이로드입니다.
    fn payload(event: &str) -> Value {
        json!({
            "hook_event_name": event,
            "session_id": "s-1",
            "transcript_path": "/tmp/transcript.jsonl",
            "cwd": "/work",
            "permission_mode": "default",
            "prompt_id": "p-1",
            "source": "startup",
            "model": "claude-sonnet-5-5",
            "agent_type": "general-purpose",
            "session_title": "제목",
            "reason": "exit",
            "prompt": "프롬프트",
            "notification_type": "permission_prompt",
            "title": "제목",
            "message": "메시지",
            "tool_name": "Bash",
            "tool_input": {"command": "SECRET-COMMAND"},
            "tool_response": {"out": "SECRET-RESPONSE"},
            "error": "api_error",
            "last_assistant_message": "SECRET-ASSISTANT",
        })
    }

    #[test]
    fn allowlist_per_event() {
        let common: &[&str] = &["permission_mode", "prompt_id"];
        let tool: &[&str] = &["permission_mode", "prompt_id", "tool_name"];
        let subagent: &[&str] = &["agent_type", "permission_mode", "prompt_id"];
        let cases: &[(&str, &[&str])] = &[
            (
                "SessionStart",
                &[
                    "agent_type",
                    "model",
                    "permission_mode",
                    "prompt_id",
                    "session_title",
                    "source",
                ],
            ),
            ("SessionEnd", &["permission_mode", "prompt_id", "reason"]),
            (
                "UserPromptSubmit",
                &["permission_mode", "prompt_excerpt", "prompt_id"],
            ),
            (
                "Notification",
                &[
                    "message",
                    "notification_type",
                    "permission_mode",
                    "prompt_id",
                    "title",
                ],
            ),
            ("PreToolUse", tool),
            ("PostToolUse", tool),
            ("PostToolUseFailure", tool),
            ("PermissionRequest", tool),
            ("PermissionDenied", tool),
            ("StopFailure", &["error", "permission_mode", "prompt_id"]),
            ("SubagentStart", subagent),
            ("SubagentStop", subagent),
            ("CwdChanged", common),
            ("Stop", common),
            ("PreCompact", common),
            ("PostCompact", common),
            ("SomeFutureEvent", common),
        ];
        for (event, expected) in cases {
            assert_eq!(keys(&data_for(event, &payload(event), true)), *expected);
        }
    }

    #[test]
    fn dropped_fields_never_appear_in_any_event() {
        let events = [
            "SessionStart",
            "SessionEnd",
            "UserPromptSubmit",
            "Notification",
            "PreToolUse",
            "PostToolUse",
            "PostToolUseFailure",
            "PermissionRequest",
            "PermissionDenied",
            "StopFailure",
            "SubagentStart",
            "SubagentStop",
            "CwdChanged",
            "Stop",
            "PreCompact",
            "PostCompact",
            "Unknown",
        ];
        for event in events {
            let data = data_for(event, &payload(event), true);
            let text = serde_json::to_string(&data).expect("data is serializable");
            for marker in DROPPED_MARKERS {
                assert!(!text.contains(marker), "{event}: {marker} leaked in {text}");
            }
        }
    }

    #[test]
    fn common_fields_are_copied_only_when_present() {
        let raw = json!({"hook_event_name": "Stop", "prompt_id": null});
        assert_eq!(keys(&data_for("Stop", &raw, true)), Vec::<&str>::new());

        let raw = json!({"hook_event_name": "Stop", "permission_mode": "plan", "prompt_id": "p"});
        assert_eq!(
            keys(&data_for("Stop", &raw, true)),
            ["permission_mode", "prompt_id"]
        );
    }

    #[test]
    fn prompt_excerpt_is_first_200_chars_of_prompt() {
        let prompt = "가".repeat(250);
        let data = data_for("UserPromptSubmit", &json!({"prompt": prompt}), true);
        let excerpt = data["prompt_excerpt"]
            .as_str()
            .expect("excerpt is a string");
        assert_eq!(excerpt.chars().count(), PROMPT_EXCERPT_CHARS);
        assert!(prompt.starts_with(excerpt));
    }

    #[test]
    fn harness_messages_are_marked_system_and_never_captured() {
        for prompt in [
            // 하네스가 주입하는 메시지의 실제 모양입니다.
            "<task-notification>\n<task-id>agent-1</task-id>\n</task-notification>",
            "<task-notification> <task-id>agent-1</task-id> <status>completed</status>",
            "<system-reminder>할 일 목록이 비어 있습니다.</system-reminder>",
            "<side-sessions-event>{\"open\":2}</side-sessions-event>",
            "<ci-monitor-event><run>1234</run></ci-monitor-event>",
            "<command-name>/clear</command-name>",
            // 태그에 속성이 붙은 실제 모양입니다.
            "<cross-session-message from=\"local_9f07087c-fac3\">\n<content>다른 세션에서 온 메시지</content>\n</cross-session-message>",
            "<cross-session-message from=\"bridge:session_01HCM5tZkFqWb3xYv0123456789\">다른 세션으로부터 온 메시지</cross-session-message>",
            // 태그 이름은 가리지 않습니다. 알려진 오판: 태그로 시작하는 사람의 글도
            // 하네스 메시지로 분류됩니다.
            "<b>굵은 글만 있는 프롬프트</b>",
            // 이름 뒤의 공백은 속성의 시작으로 봅니다. 알려진 오판입니다.
            "<task notification>이름에 공백",
            // 앞의 공백은 보지 않습니다.
            "  <system-reminder>배경 정보</system-reminder>",
            "\n\t<task-notification>\n<task-id>a</task-id>\n</task-notification>",
            "  \n<cross-session-message from=\"local_9f07087c-fac3\">앞에 공백</cross-session-message>",
        ] {
            let data = data_for("UserPromptSubmit", &json!({"prompt": prompt}), true);
            assert_eq!(data["prompt_kind"], "system", "{prompt:?}");
            assert!(
                data.get("prompt_excerpt").is_none(),
                "{prompt:?} must not be captured: {data:?}"
            );
        }
    }

    #[test]
    fn human_prompts_are_captured_without_a_kind() {
        for prompt in [
            "빌드해 줘",
            // 태그가 글 중간에 있을 뿐이면 사람이 쓴 글입니다.
            "이 문서의 <b>굵은 글</b>을 설명해 줘",
            "방금 <task-notification> <task-id>a</task-id>가 떴는데 무슨 뜻이야?",
            "1 < 2이고 3 > 2입니다",
            // `<`로 시작해도 태그가 아닙니다.
            "<- 이 화살표부터 시작하는 글",
            "<3",
            "<3 love it",
            "< tag>",
            "< 5 items",
            "<>",
            "<1abc>",
            // 태그 꼴이어도 패턴과 다릅니다. 첫 글자가 소문자가 아닙니다.
            "<Task-notification>대문자",
            "<taskNotification>중간에 대문자",
        ] {
            let data = data_for("UserPromptSubmit", &json!({"prompt": prompt}), true);
            assert!(data.get("prompt_kind").is_none(), "{prompt:?}: {data:?}");
            assert_eq!(data["prompt_excerpt"], prompt);
        }
    }

    #[test]
    fn opening_tag_may_have_attributes_but_must_close_on_the_first_line() {
        // 속성 자리의 내용은 보지 않습니다.
        for prompt in [
            "<task-notification id=\"a1\">속성",
            "<task id='a1' priority=2 hidden>여러 속성",
            "<task\tnotification>이름과 속성 사이는 공백이면 됩니다",
            "<task data-x=\"a>b\">속성 값의 `>`에서 태그가 닫힙니다",
        ] {
            let data = data_for("UserPromptSubmit", &json!({"prompt": prompt}), true);
            assert_eq!(data["prompt_kind"], "system", "{prompt:?}");
            assert!(
                data.get("prompt_excerpt").is_none(),
                "{prompt:?} must not be captured: {data:?}"
            );
        }
        // 여는 태그가 첫 줄 안에서 닫히지 않으면 사람이 쓴 글로 둡니다.
        for prompt in [
            "<task id=\"a1\"\n>다음 줄에서 닫힘",
            "<task\nnotification>다음 줄에 속성",
        ] {
            let data = data_for("UserPromptSubmit", &json!({"prompt": prompt}), true);
            assert!(data.get("prompt_kind").is_none(), "{prompt:?}: {data:?}");
            assert_eq!(data["prompt_excerpt"], prompt);
        }
    }

    #[test]
    fn truncation_counts_scalar_values_on_multi_byte_text() {
        // 한글(3바이트), 이모지(4바이트, 단일 스칼라 값), 결합 문자가 섞인 글입니다.
        let unit = "한글👍e\u{301}";
        assert_eq!(unit.chars().count(), 5);
        let prompt = unit.repeat(60); // 300 scalar values, 540 bytes
        let data = data_for("UserPromptSubmit", &json!({"prompt": prompt}), true);
        let excerpt = data["prompt_excerpt"]
            .as_str()
            .expect("excerpt is a string");
        assert_eq!(excerpt.chars().count(), 200);
        // 정확히 40번째 묶음 끝에서 잘립니다. char를 쪼개지 않습니다.
        assert_eq!(excerpt, unit.repeat(40));

        let message = unit.repeat(30); // 150 scalar values
        let data = data_for("Notification", &json!({"message": message}), true);
        let kept = data["message"].as_str().expect("message is a string");
        assert_eq!(kept.chars().count(), MESSAGE_CHARS);
        assert_eq!(kept, unit.repeat(16));
    }

    #[test]
    fn truncate_chars_edge_cases() {
        assert_eq!(truncate_chars("abc", 0), "");
        assert_eq!(truncate_chars("abc", 2), "ab");
        assert_eq!(truncate_chars("abc", 3), "abc");
        assert_eq!(truncate_chars("abc", 99), "abc");
        assert_eq!(truncate_chars("", 3), "");
        // 결합 문자 앞에서 자르면 글자가 어그러지지 않게 접두사만 돌려줍니다.
        assert_eq!(truncate_chars("e\u{301}x", 1), "e");
    }

    #[test]
    fn prompt_is_redacted_before_truncation() {
        // 비밀값이 200자 경계에 걸쳐 있어도 통째로 가려집니다.
        // 채움은 한글입니다. 영숫자 40자 이상은 그 자체로 base64 덩어리로 가려지기 때문입니다.
        let secret = "sk-abcdefghijklmnopqrstuvwxyz0123";
        let prompt = format!("가{}{secret}", "가".repeat(194));
        let data = data_for("UserPromptSubmit", &json!({"prompt": prompt}), true);
        let excerpt = data["prompt_excerpt"]
            .as_str()
            .expect("excerpt is a string");
        assert!(!excerpt.contains("sk-"), "{excerpt}");
        assert!(!excerpt.contains("abcdefgh"), "{excerpt}");
        // 표식 한가운데에서 잘렸으므로 어긋난 표식 없이 `가` 195자만 남습니다.
        assert_eq!(excerpt, "가".repeat(195));
    }

    #[test]
    fn mask_cut_in_the_middle_is_dropped_entirely() {
        let secret = "sk-abcdefghijklmnopqrstuvwxyz0123";
        for filler in 195..200 {
            let prompt = format!("{}{secret}", "가".repeat(filler));
            let data = data_for("UserPromptSubmit", &json!({"prompt": prompt}), true);
            let excerpt = data["prompt_excerpt"].as_str().expect("excerpt");
            // 표식이 경계에 걸리면 채움만 남고 표식은 통째로 빠집니다.
            assert_eq!(excerpt, "가".repeat(filler), "filler {filler}");
        }
        // 표식이 통째로 들어가는 자리에서 잘리면 표식이 그대로 남습니다.
        let prompt = format!("{}{secret}", "가".repeat(190));
        let data = data_for("UserPromptSubmit", &json!({"prompt": prompt}), true);
        assert_eq!(
            data["prompt_excerpt"],
            format!("{}{}", "가".repeat(190), redact::MASK)
        );
    }

    #[test]
    fn plain_bracket_at_cut_is_kept() {
        // 표식이 아닌 `[` 글자가 경계에 있어도 그대로 둡니다.
        let prompt = format!("{}[다음]", "가".repeat(199));
        let data = data_for("UserPromptSubmit", &json!({"prompt": prompt}), true);
        assert_eq!(data["prompt_excerpt"], format!("{}[", "가".repeat(199)));
    }

    #[test]
    fn notification_text_is_redacted() {
        let raw = json!({
            "notification_type": "permission_prompt",
            "title": "Run password=hunter2topsecret now",
            "message": "Bearer abc.def.ghi 저장함",
        });
        let data = data_for("Notification", &raw, true);
        let text = serde_json::to_string(&data).expect("data is serializable");
        assert!(!text.contains("hunter2topsecret"));
        assert!(!text.contains("abc.def.ghi"));
    }

    #[test]
    fn session_title_is_redacted() {
        let raw = json!({"session_title": "키 sk-abcdefghijklmnopqrstuvwxyz0123 정리"});
        let data = data_for("SessionStart", &raw, true);
        assert_eq!(data["session_title"], "키 [REDACTED] 정리");
    }

    #[test]
    fn capture_prompts_off_drops_prompt_excerpt() {
        let raw = json!({"prompt": "hello", "permission_mode": "default"});
        assert_eq!(
            keys(&data_for("UserPromptSubmit", &raw, false)),
            ["permission_mode"]
        );
        assert_eq!(
            keys(&data_for("UserPromptSubmit", &raw, true)),
            ["permission_mode", "prompt_excerpt"]
        );
        // 하네스 메시지의 종류 표시도 프롬프트에서 나온 것이라 만들지 않습니다.
        let harness = json!({"prompt": "<system-reminder>배경 정보</system-reminder>"});
        assert_eq!(
            keys(&data_for("UserPromptSubmit", &harness, false)),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn non_string_free_text_is_skipped() {
        let raw = json!({"prompt": 42, "message": ["not", "a", "string"], "title": null});
        assert!(keys(&data_for("UserPromptSubmit", &raw, true)).is_empty());
        assert!(keys(&data_for("Notification", &raw, true)).is_empty());
    }
}
