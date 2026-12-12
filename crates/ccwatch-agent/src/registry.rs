//! 세션 레지스트리 읽기: `~/.claude/sessions/<pid>.json` (설계 §2).
//!
//! Claude Code가 pid마다 하나씩 두는 내부 파일입니다. 문서화되지 않았고 형식이
//! 바뀔 수 있어서, **없어도 되는 보조 신호**로만 씁니다.
//!
//! - 모르는 필드는 무시하고, 형식이 달라진 필드는 `null`로 두고 나머지는 살립니다.
//! - 파일이 없거나 깨졌으면 [`Registry::read`]가 `None`일 뿐입니다. 하트비트는
//!   계속 나갑니다.
//! - 파일 안의 `pid`가 파일 이름의 pid와 다르면 쓰지 않습니다. 재사용된 pid에 옛
//!   파일이 남아 있을 수 있기 때문입니다.

use std::fs;
use std::path::PathBuf;

use serde_json::Map;
use serde_json::Value;

/// 레지스트리 파일 하나의 내용입니다. 모든 필드가 선택입니다.
///
/// 2026-12-04 실측(§2)에서 보인 필드입니다: `pid, sessionId, cwd, procStart, version,
/// kind, entrypoint("claude-desktop"), name, status("idle"), updatedAt`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegistryEntry {
    /// 이 파일이 설명하는 프로세스의 pid입니다. 파일 이름의 pid와 같습니다.
    pub pid: u32,
    /// Claude Code 세션 id입니다. 항상 있습니다(없으면 파일을 버립니다).
    pub session_id: String,
    /// 세션의 작업 디렉터리입니다.
    pub cwd: Option<String>,
    /// 프로세스 시작 시각입니다. 형식이 고정되어 있지 않아 문자열로만 둡니다.
    pub proc_start: Option<String>,
    /// Claude Code 버전입니다.
    pub version: Option<String>,
    /// 레지스트리가 적은 종류입니다.
    pub kind: Option<String>,
    /// 진입점입니다(예: `claude-desktop`).
    pub entrypoint: Option<String>,
    /// 세션 이름입니다.
    pub name: Option<String>,
    /// 레지스트리가 적은 상태입니다(예: `idle`).
    pub status: Option<String>,
    /// 마지막 갱신 시각입니다. 숫자인지 문자열인지 정해 두지 않았습니다.
    pub updated_at: Option<Value>,
}

/// 레지스트리 파일의 내용을 해석합니다. `pid`는 파일 이름의 pid입니다.
///
/// 쓸 수 있으려면 `pid`가 그 값과 같고 `sessionId`가 비어 있지 않아야 합니다.
/// 그 외 필드는 빠져도 되고 모르는 필드는 무시합니다. 문자열이어야 하는 필드의
/// 형식이 달라지면 그 필드만 `None`으로 둡니다. JSON이 아니거나 필수 조건이
/// 어긋나면 `None`입니다.
pub fn parse_registry(text: &str, pid: u32) -> Option<RegistryEntry> {
    let fields: Map<String, Value> = serde_json::from_str(text).ok()?;
    let text = |key: &str| {
        fields
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let recorded_pid = match fields.get("pid") {
        Some(Value::Number(number)) => number.as_u64().and_then(|pid| u32::try_from(pid).ok()),
        Some(Value::String(value)) => value.trim().parse().ok(),
        _ => None,
    };
    if recorded_pid != Some(pid) {
        return None;
    }
    let session_id = text("sessionId").filter(|id| !id.trim().is_empty())?;
    Some(RegistryEntry {
        pid,
        session_id,
        cwd: text("cwd"),
        proc_start: text("procStart"),
        version: text("version"),
        kind: text("kind"),
        entrypoint: text("entrypoint"),
        name: text("name"),
        status: text("status"),
        updated_at: fields.get("updatedAt").cloned(),
    })
}

/// 세션 레지스트리 디렉터리입니다.
///
/// 설정의 `use_session_registry`가 거짓이면 [`Registry::disabled`]를 쓰고, 그때는
/// 어떤 pid도 `None`입니다.
#[derive(Debug, Clone)]
pub struct Registry {
    dir: Option<PathBuf>,
}

impl Registry {
    /// `dir`(보통 `~/.claude/sessions`)을 읽는 레지스트리입니다.
    pub fn open(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: Some(dir.into()),
        }
    }

    /// 읽지 않는 레지스트리입니다. 모든 조회가 `None`입니다.
    pub fn disabled() -> Self {
        Self { dir: None }
    }

    /// `pid`의 레지스트리 항목을 읽습니다.
    ///
    /// 꺼져 있거나, 파일이 없거나, 읽을 수 없거나, 내용이 쓸 수 없으면 `None`입니다.
    /// 파일을 미리 캐시하지 않습니다. Claude Code가 언제든 파일을 고치기 때문입니다.
    pub fn read(&self, pid: u32) -> Option<RegistryEntry> {
        let dir = self.dir.as_deref()?;
        let path = dir.join(format!("{pid}.json"));
        let text = fs::read_to_string(path).ok()?;
        parse_registry(&text, pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-04 macOS 실측과 같은 모양의 레지스트리 파일입니다. 모르는 필드가
    /// 섞여 있습니다.
    const FIXTURE: &str = include_str!("../tests/fixtures/registry.json");

    #[test]
    fn parses_the_fixture_with_unknown_fields() {
        let entry = parse_registry(FIXTURE, 22_380).expect("the fixture is readable");
        assert_eq!(entry.pid, 22_380);
        assert_eq!(entry.session_id, "caafa479-2eb5-46ea-a355-7cb7625fe2e2");
        assert_eq!(
            entry.cwd.as_deref(),
            Some("/Users/alice/working/apps/project-a")
        );
        assert_eq!(
            entry.proc_start.as_deref(),
            Some("2026-12-04T04:02:22.000Z")
        );
        assert_eq!(entry.version.as_deref(), Some("2.1.335"));
        assert_eq!(entry.kind.as_deref(), Some("regular"));
        assert_eq!(entry.entrypoint.as_deref(), Some("claude-desktop"));
        assert_eq!(entry.name.as_deref(), Some("project-a 기능 정리"));
        assert_eq!(entry.status.as_deref(), Some("idle"));
        // `updatedAt`의 형식은 정해 두지 않았으니 그대로 들고 있기만 합니다.
        assert_eq!(entry.updated_at, Some(Value::from(1_733_084_753_120_u64)));
    }

    #[test]
    fn ignores_fields_it_does_not_know_and_allows_missing_ones() {
        let minimal = r#"{"pid": 7, "sessionId": "s-7"}"#;
        let entry = parse_registry(minimal, 7).expect("minimal entry");
        assert_eq!(entry.pid, 7);
        assert_eq!(entry.session_id, "s-7");
        assert_eq!(entry.cwd, None);
        assert_eq!(entry.name, None);
        assert_eq!(entry.entrypoint, None);
        assert_eq!(entry.status, None);
        assert_eq!(entry.updated_at, None);

        let extra =
            r#"{"pid": 7, "sessionId": "s-7", "workspaceRoot": "/x", "nested": {"a": [1]}}"#;
        let entry = parse_registry(extra, 7).expect("unknown fields are ignored");
        assert_eq!(entry.session_id, "s-7");
        assert_eq!(entry.cwd, None, "only known keys are read");
    }

    #[test]
    fn a_file_for_another_pid_is_not_used() {
        // pid가 재사용되면 옛 파일이 남아 있을 수 있습니다. 이름의 pid와 안의 pid가
        // 다르면 쓰지 않습니다.
        assert_eq!(parse_registry(FIXTURE, 22_381), None);
        assert_eq!(parse_registry(r#"{"sessionId": "s"}"#, 5), None);
        assert_eq!(parse_registry(r#"{"pid": -1, "sessionId": "s"}"#, 1), None);
        assert_eq!(
            parse_registry(r#"{"pid": 4294967296, "sessionId": "s"}"#, 0),
            None
        );
    }

    #[test]
    fn broken_files_are_none_not_errors() {
        for text in [
            "",
            "not json",
            "[1, 2]",
            "null",
            r#"{"pid": 1}"#,
            r#"{"pid": 1, "sessionId": ""}"#,
            r#"{"pid": 1, "sessionId": "   "}"#,
            r#"{"pid": 1, "sessionId": 42}"#,
        ] {
            assert_eq!(parse_registry(text, 1), None, "{text:?}");
        }
    }

    #[test]
    fn a_field_that_changed_shape_only_blanks_itself() {
        // `pid`가 문자열이고 `status`·`procStart`가 객체·숫자처럼, 형식이 바뀐 파일입니다.
        let changed = r#"{
            "pid": "42",
            "sessionId": "s-42",
            "cwd": "/work",
            "procStart": 1733082242,
            "entrypoint": "claude-desktop",
            "name": "이름",
            "status": {"state": "idle"},
            "updatedAt": "2026-12-04T05:12:33.120Z"
        }"#;
        let entry = parse_registry(changed, 42).expect("the readable fields survive");
        assert_eq!(entry.pid, 42);
        assert_eq!(entry.session_id, "s-42");
        assert_eq!(entry.cwd.as_deref(), Some("/work"));
        assert_eq!(entry.proc_start, None, "a number is not a string");
        assert_eq!(entry.entrypoint.as_deref(), Some("claude-desktop"));
        assert_eq!(entry.name.as_deref(), Some("이름"));
        assert_eq!(entry.status, None);
        assert_eq!(
            entry.updated_at,
            Some(Value::from("2026-12-04T05:12:33.120Z"))
        );
    }

    #[test]
    fn registry_reads_files_by_pid_and_tolerates_missing_or_broken_ones() {
        let dir = tempfile::tempdir().expect("temp dir");
        let registry = Registry::open(dir.path());
        assert!(registry.read(22_380).is_none(), "no file yet");

        fs::write(dir.path().join("22380.json"), FIXTURE).expect("fixture");
        let entry = registry.read(22_380).expect("read back");
        assert_eq!(entry.name.as_deref(), Some("project-a 기능 정리"));

        fs::write(dir.path().join("99.json"), "{ broken").expect("broken");
        assert!(
            registry.read(99).is_none(),
            "a broken file just leaves nulls"
        );

        // 파일은 미리 읽지 않습니다. 나중에 생기면 바로 보입니다.
        assert!(registry.read(7).is_none());
        fs::write(
            dir.path().join("7.json"),
            r#"{"pid": 7, "sessionId": "s-7"}"#,
        )
        .expect("late file");
        assert_eq!(registry.read(7).expect("late read").session_id, "s-7");

        let disabled = Registry::disabled();
        assert!(disabled.read(22_380).is_none(), "disabled reads nothing");
    }
}
