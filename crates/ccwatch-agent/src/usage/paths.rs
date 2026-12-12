//! hook이 기록 파일 경로를 에이전트에게 넘기는 파일 (`<state>/usage/paths/<세션 id>`).
//!
//! `ccwatch hook`은 페이로드의 `transcript_path`를 봉투에 넣지 않습니다(설계 §4,
//! `ccwatch_core::filter`의 버리는 필드). 대신 이 파일에 경로 한 줄을 적고, 에이전트의
//! 수집기([`super::collect`])가 그 경로의 기록 파일을 읽습니다.
//!
//! - 내용은 경로 한 줄(끝에 개행)뿐입니다. **기기 안에만 있습니다.** 경로에는 작업
//!   디렉터리가 들어 있어 허브로 가는 일이 없습니다. 허브로 가는 것은 묶음별 누계
//!   행뿐이고 거기에는 세션 id·모델·출처·묶음 시각·정수만 있습니다.
//! - hook 규칙은 그대로입니다. 네트워크도 자식 프로세스도 쓰지 않습니다. 쓰다가
//!   실패하면 그 사실만 오류로 알리고, hook은 어떤 경우에도 exit 0입니다.
//! - 쓰기는 원자적입니다(임시 파일에 쓴 뒤 이름 바꾸기). 이미 같은 내용이면 쓰지
//!   않습니다. hook은 같은 세션에서 수없이 불리기 때문입니다.

use std::path::Path;

use ccwatch_core::wire::is_uuid_form;

use crate::atomic;
use crate::error::AgentError;
use crate::layout;

/// 경로의 길이 상한(글자 수)입니다. 운영 체제의 경로 상한(PATH_MAX 4096)과 같습니다.
const MAX_PATH_CHARS: usize = 4096;

/// 서브에이전트 기록 파일이 든 디렉터리의 이름입니다.
pub(crate) const SUBAGENTS_DIR: &str = "subagents";

/// 원자적 쓰기의 각 단계가 실패했을 때 오류에 적을 일입니다.
const LABELS: atomic::Labels = atomic::Labels {
    create: "create the temp usage path",
    write: "write the temp usage path",
    sync: "sync the temp usage path",
    replace: "replace the usage path with",
};

/// hook이 넘길 수 있는 기록 파일 경로인지 알려 줍니다 (docs/tasks/m8.md §1.1).
///
/// - 비어 있지 않고 4096글자 이내입니다.
/// - 절대 경로이고 `.jsonl`으로 끝납니다.
/// - 제어 문자(개행 포함)가 없습니다. 한 줄로 적는 파일이기 때문입니다.
/// - 부모 디렉터리의 이름이 `subagents`가 아닙니다. 본문 기록 파일만 받습니다.
///   서브에이전트 기록 파일은 수집기가 본문 파일 옆의 `<세션>/subagents/`에서
///   직접 찾습니다.
pub fn valid_transcript_path(text: &str) -> bool {
    if text.is_empty()
        || text.chars().count() > MAX_PATH_CHARS
        || text.chars().any(char::is_control)
    {
        return false;
    }
    let path = Path::new(text);
    path.is_absolute()
        && path.extension().is_some_and(|ext| ext == "jsonl")
        && path
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            != Some(SUBAGENTS_DIR)
}

/// hook이 세션의 기록 파일 경로를 적습니다. 내용이 달라졌을 때만 씁니다.
///
/// 썼으면 `true`입니다. 다음은 쓰지 않고 `false`입니다: 세션 id가 세션 id 모양이
/// 아닐 때([`is_uuid_form`] — 그대로 파일 이름이 되기 때문입니다), 경로가
/// [`valid_transcript_path`]에 맞지 않을 때, 이미 같은 경로가 적혀 있을 때.
///
/// `session_id`를 검사하는 것은 파일 이름을 정하는 일이라, 이 함수를 부르는 쪽이
/// 하지 않습니다.
pub fn record(
    state_dir: &Path,
    session_id: &str,
    transcript_path: &str,
) -> Result<bool, AgentError> {
    if !is_uuid_form(session_id) || !valid_transcript_path(transcript_path) {
        return Ok(false);
    }
    let path = layout::usage_path_file(state_dir, session_id);
    let contents = format!("{transcript_path}\n");
    if recorded_contents(&path)?.as_deref() == Some(contents.as_str()) {
        return Ok(false);
    }
    let dir = layout::usage_paths_dir(state_dir);
    std::fs::create_dir_all(&dir)
        .map_err(|err| AgentError::fs("create the usage paths dir", dir, err))?;
    atomic::replace_file(&path, contents.as_bytes(), LABELS)?;
    Ok(true)
}

/// 수집기가 세션의 기록 파일 경로를 읽습니다.
///
/// 파일이 없거나, 읽을 수 없거나, 내용이 [`valid_transcript_path`]에 맞지 않으면
/// `None`입니다. 읽기를 못한 것은 수집기에서 "할 일 없음"입니다. 다음 hook이 다시
/// 쓰기 때문입니다.
pub fn recorded(state_dir: &Path, session_id: &str) -> Option<String> {
    if !is_uuid_form(session_id) {
        return None;
    }
    let text = recorded_contents(&layout::usage_path_file(state_dir, session_id)).ok()??;
    let path = text.trim_end();
    valid_transcript_path(path).then(|| path.to_owned())
}

/// 경로 파일의 내용입니다. 파일이 없으면 `None`입니다.
fn recorded_contents(path: &Path) -> Result<Option<String>, AgentError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(AgentError::fs("read the usage path file", path, err)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = "caafa479-2eb5-46ea-a355-7cb7625fe2e2";

    #[test]
    fn only_absolute_jsonl_paths_are_taken() {
        for good in [
            "/Users/alice/.claude/projects/-Users-alice-work/caafa479-2eb5-46ea-a355-7cb7625fe2e2.jsonl",
            "/Volumes/ExtDisk2/프로젝트/s.jsonl",
            "/a b/c.jsonl",
            "/x/JSONL.jsonl",
        ] {
            assert!(valid_transcript_path(good), "{good:?}");
        }
        for bad in [
            "",
            "relative/dir/s.jsonl",
            "~/claude/s.jsonl",
            "/tmp/transcript.jsonl.bak",
            "/tmp/transcript.json",
            "/tmp/JSONL",
            "/tmp/subagents/agent-1.jsonl",
            "/tmp/s.jsonl\n",
            "/tmp/s.jsonl\u{0}",
            "/tmp/s.jsonl\u{1b}[0m",
            "/tmp/s jsonl",
            &format!("/tmp/{}.jsonl", "a".repeat(MAX_PATH_CHARS)),
        ] {
            assert!(!valid_transcript_path(bad), "{bad:?}");
        }
        // 길이의 경계는 받습니다.
        let edge: String = format!("/tmp/{}.jsonl", "a".repeat(MAX_PATH_CHARS - 11));
        assert_eq!(edge.chars().count(), MAX_PATH_CHARS);
        assert!(valid_transcript_path(&edge));
    }

    #[test]
    fn recording_rewrites_only_when_the_path_changes() {
        let dir = tempfile::tempdir().expect("temp dir");
        let state = dir.path().join("state");

        // 세션 id 모양이 아니면 파일 이름으로 쓸 수 없어 받지 않습니다.
        assert!(!record(&state, "../../etc/passwd", "/tmp/a.jsonl").expect("skipped"));
        assert!(!record(&state, "s-1", "/tmp/a.jsonl").expect("skipped"));
        assert!(!state.exists(), "nothing is created for an unusable id");

        assert!(record(&state, SESSION, "/tmp/a.jsonl").expect("write"));
        let file = layout::usage_path_file(&state, SESSION);
        assert_eq!(
            std::fs::read_to_string(&file).expect("read"),
            "/tmp/a.jsonl\n"
        );
        assert_eq!(recorded(&state, SESSION).as_deref(), Some("/tmp/a.jsonl"));

        // 같은 내용이면 쓰지 않습니다. 수정 시각이 그대로인지로 확인합니다.
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        std::fs::File::options()
            .write(true)
            .open(&file)
            .expect("open")
            .set_modified(old)
            .expect("set mtime");
        assert!(!record(&state, SESSION, "/tmp/a.jsonl").expect("same"));
        assert_eq!(
            std::fs::metadata(&file)
                .expect("meta")
                .modified()
                .expect("mtime"),
            old,
            "an unchanged path is not rewritten"
        );

        // 경로가 달라지면 덮어씁니다. 임시 파일은 남지 않습니다.
        assert!(record(&state, SESSION, "/tmp/b.jsonl").expect("rewrite"));
        assert_eq!(
            std::fs::read_to_string(&file).expect("read"),
            "/tmp/b.jsonl\n"
        );
        let mut names = std::fs::read_dir(layout::usage_paths_dir(&state))
            .expect("list")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, [SESSION.to_owned()]);
    }

    #[test]
    fn what_is_recorded_is_read_back_only_when_usable() {
        let dir = tempfile::tempdir().expect("temp dir");
        let state = dir.path().join("state");
        // 아직 아무것도 없습니다.
        assert_eq!(recorded(&state, SESSION), None);
        assert_eq!(recorded(&state, "s-1"), None, "not a session id shape");
        assert_eq!(recorded(&state, "../../x"), None);
        // hook이 쓰지 않는 모양이 들어 있으면 없는 것으로 봅니다.
        let file = layout::usage_path_file(&state, SESSION);
        std::fs::create_dir_all(file.parent().expect("parent")).expect("dirs");
        for bad in ["", "relative.jsonl\n", "/tmp/a.json", "/tmp/a.jsonl\u{0}\n"] {
            std::fs::write(&file, bad).expect("write");
            assert_eq!(recorded(&state, SESSION), None, "{bad:?}");
        }
        std::fs::write(&file, "/tmp/a.jsonl\n").expect("write");
        assert_eq!(recorded(&state, SESSION).as_deref(), Some("/tmp/a.jsonl"));
    }
}
