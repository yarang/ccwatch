//! `install-hooks`·`uninstall-hooks`의 순수 계획.
//!
//! 파일 읽기, 백업, 쓰기는 바이너리가 맡습니다. 여기서는 `settings.json`의 JSON
//! 값만 다룹니다.
//!
//! - 기존 hook 항목을 지우거나 순서를 바꾸지 않고 **덧붙입니다**(§4).
//! - 이벤트마다 `{"hooks":[{"type":"command","command":"<bin> hook"}]}` 항목 하나가
//!   `hooks.<Event>` 배열 끝에 들어갑니다.
//! - 다시 실행하면 아무것도 바꾸지 않습니다.
//! - 제거는 ccwatch의 `hook` 명령만 합니다. 그것 때문에 빈 항목과 이벤트 키만
//!   함께 지웁니다.
//!
//! 키 순서는 `serde_json`의 `preserve_order` 기능이 지켜 줍니다.

use std::path::Path;

use serde_json::Map;
use serde_json::Value;

/// 설계 §4의 16 이벤트입니다. 이 순서대로 `hooks` 키를 만듭니다.
pub const EVENTS: [&str; 16] = [
    "SessionStart",
    "SessionEnd",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionRequest",
    "PermissionDenied",
    "Notification",
    "Stop",
    "StopFailure",
    "SubagentStart",
    "SubagentStop",
    "PreCompact",
    "PostCompact",
    "CwdChanged",
];

/// ccwatch 실행 파일 이름입니다. 제거와 중복 판정의 기준입니다.
const PROGRAM_NAME: &str = "ccwatch";

/// 설정 병합 오류입니다.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum HookSettingsError {
    /// `settings.json`의 최상위 값이 객체가 아닙니다.
    #[error("settings JSON is not an object")]
    NotObject,
    /// `hooks`가 객체가 아닙니다.
    #[error("`hooks` must be an object, found {found}")]
    HooksNotObject { found: &'static str },
    /// `hooks.<Event>`가 배열이 아닙니다. 덧붙일 수 없습니다.
    #[error("`hooks.{event}` must be an array of entries, found {found}")]
    EventNotArray {
        /// 이벤트 이름입니다.
        event: String,
        /// 실제로 발견한 JSON 자료형입니다.
        found: &'static str,
    },
    /// `--bin`이 절대 경로가 아닙니다.
    #[error("--bin must be an absolute path, got {0:?}")]
    RelativeBin(String),
    /// `--bin`에 셸이 다르게 해석할 글자가 있습니다.
    #[error(
        "--bin {0:?} contains characters a shell would interpret; \
         use a path made only of letters, digits, and / . _ + -"
    )]
    UnsafeBin(String),
}

/// 같은 이름의 실행 파일이 다른 경로로 이미 등록되어 있어 덧붙이지 않은 이벤트입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// 이벤트 이름입니다.
    pub event: &'static str,
    /// 이미 등록된 ccwatch의 경로입니다.
    pub program: String,
}

/// 설치 계획입니다.
#[derive(Debug)]
pub struct InstallPlan {
    /// 설치한 뒤의 settings JSON입니다.
    pub settings: Value,
    /// 항목을 새로 넣은 이벤트입니다.
    pub added: Vec<&'static str>,
    /// 같은 명령이 이미 있던 이벤트입니다.
    pub already: Vec<&'static str>,
    /// 경로가 다른 ccwatch 항목이 이미 있어 덧붙이지 않은 이벤트입니다.
    pub conflicts: Vec<Conflict>,
}

impl InstallPlan {
    /// 바꿀 것이 없는지 알려 줍니다.
    pub fn is_noop(&self) -> bool {
        self.added.is_empty()
    }
}

/// 제거 계획입니다.
#[derive(Debug)]
pub struct UninstallPlan {
    /// 제거한 뒤의 settings JSON입니다.
    pub settings: Value,
    /// 지운 hook 명령의 수입니다.
    pub removed: usize,
    /// hook을 지운 이벤트 이름입니다.
    pub events: Vec<String>,
}

/// JSON 자료형 이름입니다. 오류 메시지에 씁니다.
fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// 경로의 마지막 이름 조각입니다.
fn base_name(path: &str) -> Option<&str> {
    Path::new(path).file_name().and_then(|name| name.to_str())
}

/// ccwatch의 `hook` 명령이면 그 프로그램 경로를 돌려줍니다.
///
/// 조건은 세 가지입니다(작업 명세의 제거 기준).
///
/// - `type`이 `command`입니다.
/// - 명령이 `<프로그램> hook`입니다. 인자는 정확히 `hook` 하나입니다.
/// - 프로그램의 파일 이름이 `ccwatch`입니다.
pub fn ccwatch_hook_program(hook: &Value) -> Option<&str> {
    if hook.get("type").and_then(Value::as_str) != Some("command") {
        return None;
    }
    let command = hook.get("command").and_then(Value::as_str)?.trim();
    let (program, args) = command.split_once(char::is_whitespace)?;
    if args.trim() != "hook" || base_name(program) != Some(PROGRAM_NAME) {
        return None;
    }
    Some(program)
}

/// hook 명령 문자열을 만듭니다: `<bin> hook`.
///
/// `bin`은 절대 경로여야 하고, 셸이 다르게 해석할 글자(공백, 따옴표, `$` 등)가
/// 없어야 합니다. hook 명령은 셸에서 실행되므로 그런 경로는 조용히 실패합니다.
pub fn hook_command(bin: &str) -> Result<String, HookSettingsError> {
    if !bin.starts_with('/') {
        return Err(HookSettingsError::RelativeBin(bin.to_owned()));
    }
    let shell_safe = bin
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"/._+-".contains(&b));
    if !shell_safe {
        return Err(HookSettingsError::UnsafeBin(bin.to_owned()));
    }
    Ok(format!("{bin} hook"))
}

/// 이벤트의 항목 목록에서 ccwatch의 `hook` 명령을 찾으면 그 프로그램 경로입니다.
///
/// `program_name`과 파일 이름이 같은 것만 셉니다. ccwatch 항목이 없으면 `None`입니다.
fn find_ours<'a>(entries: &'a [Value], program_name: Option<&str>) -> Option<&'a str> {
    entries
        .iter()
        .filter_map(|entry| entry.get("hooks"))
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(ccwatch_hook_program)
        .find(|program| base_name(program) == program_name)
}

/// ccwatch 항목 하나입니다.
fn new_entry(command: &str) -> Value {
    serde_json::json!({
        "hooks": [{"type": "command", "command": command}],
    })
}

/// 설치 계획을 세웁니다. 입력 `settings`는 바꾸지 않습니다.
///
/// 이벤트마다 세 경우가 있습니다.
///
/// - 같은 `<bin> hook`이 이미 있습니다 → 그대로 둡니다(`already`).
/// - 파일 이름은 같지만 경로가 다른 ccwatch 항목이 있습니다 → 덧붙이지 않습니다
///   (`conflicts`). 덧붙이면 이벤트마다 두 번씩 기록됩니다.
/// - 없습니다 → 배열 끝에 항목을 하나 넣습니다(`added`).
pub fn plan_install(settings: &Value, bin: &str) -> Result<InstallPlan, HookSettingsError> {
    let mut root = settings
        .as_object()
        .cloned()
        .ok_or(HookSettingsError::NotObject)?;
    let command = hook_command(bin)?;
    let program_name = base_name(bin);

    let mut added = Vec::new();
    let mut already = Vec::new();
    let mut conflicts = Vec::new();

    let slot = root
        .entry("hooks".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(hooks) = slot.as_object_mut() else {
        return Err(HookSettingsError::HooksNotObject {
            found: type_name(slot),
        });
    };

    for event in EVENTS {
        let slot = hooks
            .entry(event.to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        let Some(entries) = slot.as_array_mut() else {
            return Err(HookSettingsError::EventNotArray {
                event: event.to_owned(),
                found: type_name(slot),
            });
        };

        match find_ours(entries, program_name) {
            Some(program) if program == bin => already.push(event),
            Some(program) => conflicts.push(Conflict {
                event,
                program: program.to_owned(),
            }),
            None => {
                entries.push(new_entry(&command));
                added.push(event);
            }
        }
    }

    Ok(InstallPlan {
        settings: Value::Object(root),
        added,
        already,
        conflicts,
    })
}

/// 제거 계획을 세웁니다. 입력 `settings`는 바꾸지 않습니다.
///
/// [`ccwatch_hook_program`]에 걸리는 명령만 지웁니다. 그 결과 `hooks` 목록이 빈
/// 항목, 항목이 없는 이벤트 키, 이벤트가 없는 `hooks` 키를 함께 지웁니다. 그
/// 외의 값은 건드리지 않습니다. 모양이 다른 값(배열이 아닌 이벤트 등)은 건너뜁니다.
pub fn plan_uninstall(settings: &Value) -> Result<UninstallPlan, HookSettingsError> {
    let mut root = settings
        .as_object()
        .cloned()
        .ok_or(HookSettingsError::NotObject)?;
    let mut removed = 0usize;
    let mut events = Vec::new();

    if let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) {
        let keys: Vec<String> = hooks.keys().cloned().collect();
        for key in keys {
            let Some(entries) = hooks.get_mut(&key).and_then(Value::as_array_mut) else {
                continue;
            };
            let mut removed_here = 0usize;
            entries.retain_mut(|entry| {
                let Some(inner) = entry.get_mut("hooks").and_then(Value::as_array_mut) else {
                    return true;
                };
                let before = inner.len();
                inner.retain(|hook| ccwatch_hook_program(hook).is_none());
                removed_here += before - inner.len();
                !inner.is_empty()
            });
            if removed_here > 0 {
                removed += removed_here;
                events.push(key.clone());
            }
            if entries.is_empty() {
                hooks.remove(&key);
            }
        }
        if hooks.is_empty() {
            root.remove("hooks");
        }
    }

    Ok(UninstallPlan {
        settings: Value::Object(root),
        removed,
        events,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const BIN: &str = "/Users/alice/.local/bin/ccwatch";

    /// 16 이벤트 모두에 cc-status hook이 있고 관계없는 키가 섞인 settings입니다.
    fn fixture() -> Value {
        let mut hooks = Map::new();
        for event in EVENTS {
            hooks.insert(
                event.to_owned(),
                json!([
                    {"matcher": "Bash", "hooks": [{"type": "command", "command": "cc-status"}]},
                    {"hooks": [
                        {"type": "command", "command": "cc-status --all"},
                        {"type": "prompt", "prompt": "계속할까요?"}
                    ]},
                ]),
            );
        }
        json!({
            "model": "claude-sonnet-5-5",
            "permissions": {"allow": ["Bash(git diff:*)"], "deny": []},
            "env": {"DISABLE_AUTOUPDATER": "1"},
            "hooks": Value::Object(hooks),
            "statusLine": {"type": "command", "command": "cc-status"},
            "apiKeyHelper": "/bin/echo",
        })
    }

    fn keys_at<'a>(value: &'a Value, pointer: &str) -> Vec<&'a str> {
        value
            .pointer(pointer)
            .and_then(Value::as_object)
            .expect("object at pointer")
            .keys()
            .map(String::as_str)
            .collect()
    }

    /// 파일에 쓰는 것과 같은 꼴(들여쓰기 2칸, 끝에 개행)입니다.
    fn to_text(value: &Value) -> String {
        let mut text = serde_json::to_string_pretty(value).expect("serializable");
        text.push('\n');
        text
    }

    #[test]
    fn install_appends_after_cc_status_in_all_16_events() {
        let original = fixture();
        let plan = plan_install(&original, BIN).expect("plan");
        assert_eq!(plan.added, EVENTS);
        assert!(plan.already.is_empty());
        assert!(plan.conflicts.is_empty());

        let after = &plan.settings;
        // 최상위 키와 이벤트 키의 순서가 그대로입니다.
        assert_eq!(keys_at(after, ""), keys_at(&original, ""));
        assert_eq!(keys_at(after, "/hooks"), EVENTS);

        for event in EVENTS {
            let entries = after["hooks"][event].as_array().expect("entry array");
            assert_eq!(entries.len(), 3, "{event}");
            // cc-status가 앞에 그대로 있습니다.
            assert_eq!(entries[0], original["hooks"][event][0], "{event}");
            assert_eq!(entries[1], original["hooks"][event][1], "{event}");
            // ccwatch 항목이 맨 뒤에 하나 있습니다.
            assert_eq!(
                entries[2],
                json!({"hooks": [{"type": "command", "command": format!("{BIN} hook")}]})
            );
        }

        // hook과 상관없는 키는 건드리지 않습니다.
        for key in ["model", "permissions", "env", "statusLine", "apiKeyHelper"] {
            assert_eq!(after[key], original[key], "{key}");
        }
        // 입력은 바뀌지 않습니다.
        assert_eq!(original, fixture());
    }

    #[test]
    fn second_install_is_a_noop() {
        let once = plan_install(&fixture(), BIN).expect("plan").settings;
        let twice = plan_install(&once, BIN).expect("plan");
        assert!(twice.is_noop());
        assert_eq!(twice.already, EVENTS);
        assert_eq!(twice.settings, once);
    }

    #[test]
    fn uninstall_restores_the_original_exactly() {
        let original = fixture();
        let installed = plan_install(&original, BIN).expect("plan").settings;
        let plan = plan_uninstall(&installed).expect("plan");
        assert_eq!(plan.removed, 16);
        assert_eq!(plan.events.len(), 16);
        assert_eq!(plan.settings, original);
        assert_eq!(to_text(&plan.settings), to_text(&original));
    }

    #[test]
    fn install_on_a_fresh_file_then_clean_uninstall() {
        let installed = plan_install(&json!({}), BIN).expect("plan").settings;
        assert_eq!(keys_at(&installed, ""), ["hooks"]);
        assert_eq!(keys_at(&installed, "/hooks"), EVENTS);
        let plan = plan_uninstall(&installed).expect("plan");
        assert_eq!(plan.settings, json!({}));
    }

    #[test]
    fn uninstall_keeps_what_is_not_ours() {
        let settings = json!({
            "hooks": {
                "Stop": [{"hooks": [
                    {"type": "command", "command": "othertool hook"},
                    {"type": "command", "command": "/bin/ccwatch"},
                    {"type": "command", "command": "/bin/ccwatch hook --verbose"}
                ]}],
                "PreToolUse": [{"matcher": "Bash", "hooks": [
                    {"type": "command", "command": "/old/ccwatch hook"},
                    {"type": "command", "command": "cc-status"}
                ]}],
                "SessionEnd": [{"hooks": [
                    {"type": "command", "command": "/old/ccwatch hook"}
                ]}],
                "SessionStart": [
                    {"hooks": [{"type": "prompt", "prompt": "hook"}]},
                    {"hooks": [{"type": "command", "command": "/bin/myccwatch hook"}]}
                ],
                "Weird": "not an array",
                "PostToolUse": [{"hooks": "not an array"}]
            },
            "model": "m"
        });
        let plan = plan_uninstall(&settings).expect("plan");
        assert_eq!(plan.removed, 2);
        let expected = json!({
            "hooks": {
                "Stop": settings["hooks"]["Stop"].clone(),
                "PreToolUse": [{"matcher": "Bash", "hooks": [
                    {"type": "command", "command": "cc-status"}
                ]}],
                "SessionStart": settings["hooks"]["SessionStart"].clone(),
                "Weird": "not an array",
                "PostToolUse": [{"hooks": "not an array"}]
            },
            "model": "m"
        });
        assert_eq!(plan.settings, expected);
        assert_eq!(keys_at(&plan.settings, ""), ["hooks", "model"]);
    }

    #[test]
    fn different_ccwatch_path_is_reported_not_duplicated() {
        let settings = json!({"hooks": {"Stop": [
            {"hooks": [{"type": "command", "command": "/old/path/ccwatch hook"}]}
        ]}});
        let plan = plan_install(&settings, BIN).expect("plan");
        assert_eq!(
            plan.conflicts,
            [Conflict {
                event: "Stop",
                program: "/old/path/ccwatch".to_owned()
            }]
        );
        assert_eq!(plan.added.len(), 15);
        assert!(!plan.added.contains(&"Stop"));
        assert_eq!(plan.settings["hooks"]["Stop"], settings["hooks"]["Stop"]);
    }

    #[test]
    fn bin_must_be_absolute_and_shell_safe() {
        assert_eq!(
            hook_command(BIN).as_deref(),
            Ok(format!("{BIN} hook").as_str())
        );
        assert!(hook_command("/opt/tools/cc.w_1+2-x").is_ok());
        for bad in [
            "ccwatch",
            "./ccwatch",
            "",
            "/bin/cc watch",
            "/bin/cc'watch",
            "/bin/$x/ccwatch",
        ] {
            assert!(hook_command(bad).is_err(), "{bad:?} must be rejected");
        }
        assert!(matches!(
            hook_command("ccwatch"),
            Err(HookSettingsError::RelativeBin(_))
        ));
        assert!(matches!(
            hook_command("/a b/ccwatch"),
            Err(HookSettingsError::UnsafeBin(_))
        ));
    }

    #[test]
    fn rejects_shapes_it_cannot_merge() {
        assert!(matches!(
            plan_install(&json!([]), BIN),
            Err(HookSettingsError::NotObject)
        ));
        assert!(matches!(
            plan_install(&json!(null), BIN),
            Err(HookSettingsError::NotObject)
        ));
        assert!(matches!(
            plan_install(&json!({"hooks": []}), BIN),
            Err(HookSettingsError::HooksNotObject { found: "an array" })
        ));
        assert!(matches!(
            plan_install(&json!({"hooks": {"Stop": {}}}), BIN),
            Err(HookSettingsError::EventNotArray { event, found: "an object" }) if event == "Stop"
        ));
    }

    #[test]
    fn ccwatch_hook_program_matches_exactly() {
        let hook = |command: &str| json!({"type": "command", "command": command});
        assert_eq!(
            ccwatch_hook_program(&hook("/bin/ccwatch hook")),
            Some("/bin/ccwatch")
        );
        assert_eq!(ccwatch_hook_program(&hook("ccwatch hook")), Some("ccwatch"));
        assert_eq!(
            ccwatch_hook_program(&hook("  /bin/ccwatch  hook  ")),
            Some("/bin/ccwatch")
        );
        for not_ours in [
            "/bin/other hook",
            "/bin/ccwatch",
            "/bin/ccwatch hooks",
            "/bin/ccwatch hook --verbose",
            "/bin/myccwatch hook",
            "/bin/ccwatch.sh hook",
            "sudo /bin/ccwatch hook",
        ] {
            assert_eq!(ccwatch_hook_program(&hook(not_ours)), None, "{not_ours}");
        }
        assert_eq!(
            ccwatch_hook_program(&json!({"type": "prompt", "command": "/bin/ccwatch hook"})),
            None
        );
        assert_eq!(
            ccwatch_hook_program(&json!({"type": "command", "command": 42})),
            None
        );
    }

    #[test]
    fn events_list_matches_design_section_4() {
        assert_eq!(EVENTS.len(), 16);
        assert_eq!(EVENTS[0], "SessionStart");
        assert_eq!(EVENTS[15], "CwdChanged");
    }
}
