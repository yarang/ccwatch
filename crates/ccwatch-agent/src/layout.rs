//! state 디렉터리의 배치입니다.
//!
//! | 것 | 경로 |
//! |---|---|
//! | spool | `<state>/spool/<YYYYMMDD>.jsonl` (hook이 씁니다) |
//! | 배송 커서 | `<state>/agent-cursor.json` |
//! | nonce 기록 | `<state>/nonces.json` (원격 조작, M3) |
//! | 사용량 경로 | `<state>/usage/paths/<세션 id>` (hook이 씁니다, M8) |
//! | 사용량 커서 | `<state>/usage/cursor/<세션 id>.json` (에이전트가 씁니다, M8) |
//!
//! hook(`ccwatch hook`)과 에이전트(`ccwatch agent`)가 같은 배치를 써야 하므로
//! 여기 한 곳에서 정합니다. `ccwatch` 바이너리의 `paths::spool_dir`도 여기를 씁니다.
//!
//! 사용량(M8)의 두 디렉터리에는 **기록 파일의 경로**가 들어 있습니다. 대화 내용은
//! 없지만 경로만으로 작업 디렉터리를 알 수 있어, 둘 다 기기 안에만 있고 허브로
//! 가는 일은 없습니다([`crate::usage`]).

use std::path::Path;
use std::path::PathBuf;

/// spool 디렉터리의 이름입니다.
const SPOOL_DIR: &str = "spool";

/// 배송 커서 파일의 이름입니다.
const CURSOR_FILE: &str = "agent-cursor.json";

/// nonce 기록 파일의 이름입니다.
const NONCES_FILE: &str = "nonces.json";

/// 사용량(M8) 디렉터리의 이름입니다.
const USAGE_DIR: &str = "usage";

/// 사용량 경로 디렉터리의 이름입니다(hook이 씁니다).
const USAGE_PATHS_DIR: &str = "paths";

/// 사용량 커서 디렉터리의 이름입니다(에이전트가 씁니다).
const USAGE_CURSORS_DIR: &str = "cursor";

/// spool 디렉터리입니다: `<state>/spool`.
pub fn spool_dir(state_dir: &Path) -> PathBuf {
    state_dir.join(SPOOL_DIR)
}

/// 배송 커서 파일입니다: `<state>/agent-cursor.json`.
pub fn cursor_path(state_dir: &Path) -> PathBuf {
    state_dir.join(CURSOR_FILE)
}

/// nonce 기록 파일입니다: `<state>/nonces.json`.
///
/// 에이전트가 실행한 원격 조작의 nonce를 만료 시각과 함께 적어 둡니다. 에이전트를
/// 다시 시작해도 같은 요청을 두 번 실행하지 않기 위해서입니다(§8.2).
pub fn nonces_path(state_dir: &Path) -> PathBuf {
    state_dir.join(NONCES_FILE)
}

/// 사용량 디렉터리입니다: `<state>/usage`. 그 아래에 `paths/`와 `cursor/`가 있습니다.
pub fn usage_dir(state_dir: &Path) -> PathBuf {
    state_dir.join(USAGE_DIR)
}

/// hook이 기록 파일 경로를 적는 디렉터리입니다: `<state>/usage/paths`.
pub fn usage_paths_dir(state_dir: &Path) -> PathBuf {
    usage_dir(state_dir).join(USAGE_PATHS_DIR)
}

/// 에이전트가 세션별 읽기 위치를 적는 디렉터리입니다: `<state>/usage/cursor`.
pub fn usage_cursors_dir(state_dir: &Path) -> PathBuf {
    usage_dir(state_dir).join(USAGE_CURSORS_DIR)
}

/// 세션의 기록 파일 경로가 적힌 파일입니다: `<state>/usage/paths/<세션 id>`.
///
/// `session_id`는 호출자가 이미 세션 id 모양(`ccwatch_core::wire::is_uuid_form`)으로
/// 검사한 것이어야 합니다. 그대로 파일 이름이 되기 때문입니다.
pub fn usage_path_file(state_dir: &Path, session_id: &str) -> PathBuf {
    usage_paths_dir(state_dir).join(session_id)
}

/// 세션의 사용량 커서 파일입니다: `<state>/usage/cursor/<세션 id>.json`.
///
/// `session_id`는 [`usage_path_file`]과 같은 검사를 마친 것이어야 합니다.
pub fn usage_cursor_path(state_dir: &Path, session_id: &str) -> PathBuf {
    usage_cursors_dir(state_dir).join(format!("{session_id}.json"))
}
