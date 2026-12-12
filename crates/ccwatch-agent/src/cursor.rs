//! 배송 커서: spool을 어디까지 보냈는지 (`<state>/agent-cursor.json`).
//!
//! ```json
//! {"file": "20261204.jsonl", "offset": 48123}
//! ```
//!
//! - `file`은 spool 파일의 이름이고 `offset`은 그 파일에서 **다음에** 읽을 바이트
//!   위치입니다.
//! - 커서는 허브가 2xx로 답한 뒤에만 앞으로 가며, 임시 파일에 썼다가 이름을 바꿔
//!   반영합니다. 쓰다가 멈춰도 옛 커서가 남아 최악의 경우 같은 묶음을 다시 보냅니다.
//!   허브는 `(host, seq)`로 중복을 버리므로 그것은 안전합니다.
//! - 파일이 없으면 맨 처음(첫 spool 파일의 0바이트)입니다.

use std::fs;
use std::path::Path;

use serde::Deserialize;
use serde::Serialize;

use crate::atomic;
use crate::error::AgentError;

/// spool을 어디까지 보냈는지입니다.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    /// spool 파일 이름(예: `20261204.jsonl`)입니다. 맨 처음에는 빈 문자열입니다.
    pub file: String,
    /// `file`에서 다음에 읽을 바이트 위치입니다.
    pub offset: u64,
}

impl Cursor {
    /// 맨 처음의 위치입니다. 첫 spool 파일의 0바이트부터 읽습니다.
    pub fn start() -> Self {
        Self {
            file: String::new(),
            offset: 0,
        }
    }

    /// `file`의 `offset` 위치입니다.
    pub fn at(file: impl Into<String>, offset: u64) -> Self {
        Self {
            file: file.into(),
            offset,
        }
    }

    /// 커서가 아직 어떤 파일도 가리키지 않는지 알려 줍니다.
    pub fn is_start(&self) -> bool {
        self.file.is_empty()
    }
}

/// 커서 파일을 읽습니다. 파일이 없으면 맨 처음입니다.
///
/// 파일이 있는데 해석할 수 없으면 오류입니다. 커서를 모르는 채 건너뛰면 이벤트를
/// 잃을 수 있고, 처음부터 다시 보내는 것은 사용자가 정할 일입니다.
pub fn load(path: &Path) -> Result<Cursor, AgentError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Cursor::start()),
        Err(err) => return Err(AgentError::fs("read the cursor", path, err)),
    };
    let cursor: Cursor =
        serde_json::from_str(&text).map_err(|source| AgentError::json(path, source))?;
    if cursor.is_start() && cursor.offset != 0 {
        return Err(AgentError::CursorInvalid {
            path: path.to_path_buf(),
            reason: "an offset without a file",
        });
    }
    Ok(cursor)
}

/// 커서를 임시 파일에 쓴 뒤 이름을 바꿔 반영합니다.
///
/// 같은 디렉터리 안에서 이름을 바꾸므로 반영은 전부 되거나 전부 안 되거나 둘 중
/// 하나입니다([`crate::atomic`]). 실패하면 임시 파일을 지웁니다.
pub fn save(path: &Path, cursor: &Cursor) -> Result<(), AgentError> {
    let mut text =
        serde_json::to_string(cursor).map_err(|source| AgentError::json(path, source))?;
    text.push('\n');
    atomic::replace_file(
        path,
        text.as_bytes(),
        atomic::Labels {
            create: "create the temp cursor",
            write: "write the temp cursor",
            sync: "sync the temp cursor",
            replace: "replace the cursor with",
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn missing_cursor_file_is_the_start() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("agent-cursor.json");
        assert_eq!(load(&path).expect("no file yet"), Cursor::start());
        assert!(!path.exists(), "loading must not create the file");
    }

    #[test]
    fn cursor_round_trips_through_the_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("agent-cursor.json");
        save(&path, &Cursor::at("20261204.jsonl", 48_123)).expect("save");
        assert_eq!(
            load(&path).expect("load"),
            Cursor::at("20261204.jsonl", 48_123)
        );

        // 파일 모양은 명세의 `{"file": "...", "offset": <bytes>}`입니다.
        let text = fs::read_to_string(&path).expect("read");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).expect("json"),
            json!({"file": "20261204.jsonl", "offset": 48123})
        );

        // 덮어쓰면 앞선 값은 남지 않고 임시 파일도 남지 않습니다.
        save(&path, &Cursor::at("20261205.jsonl", 7)).expect("save again");
        assert_eq!(load(&path).expect("load"), Cursor::at("20261205.jsonl", 7));
        let names = fs::read_dir(dir.path())
            .expect("list")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect::<Vec<_>>();
        assert_eq!(names, ["agent-cursor.json"]);
    }

    #[test]
    fn a_corrupt_cursor_is_an_error_not_a_silent_restart() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("agent-cursor.json");
        for text in [
            "not json",
            "{}",
            r#"{"file":"a.jsonl","offset":-1}"#,
            r#"{"file":"a.jsonl","offset":"9"}"#,
            r#"{"offset":9}"#,
        ] {
            fs::write(&path, text).expect("write");
            let err = load(&path).expect_err("must be rejected");
            assert!(
                err.to_string().contains("agent-cursor.json"),
                "{text:?} -> {err}"
            );
        }
        // 파일 이름 없이 오프셋만 있는 것도 거절합니다.
        fs::write(&path, r#"{"file":"","offset":12}"#).expect("write");
        assert!(load(&path).is_err());
        // 파일 이름 없이 오프셋 0은 맨 처음과 같습니다.
        fs::write(&path, r#"{"file":"","offset":0}"#).expect("write");
        assert_eq!(load(&path).expect("valid"), Cursor::start());
    }

    #[test]
    fn saving_into_a_missing_directory_fails_without_leaving_a_temp_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("nope").join("agent-cursor.json");
        assert!(save(&path, &Cursor::start()).is_err());
        assert!(!path.parent().expect("parent").exists());
    }
}
