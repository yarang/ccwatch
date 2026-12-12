//! 경로와 기기 이름 결정.
//!
//! | 것 | 기본값 | 덮어쓰기 |
//! |---|---|---|
//! | state 디렉터리 | `~/.local/state/ccwatch` | `$CCWATCH_STATE_DIR` |
//! | 설정 파일 | `~/.config/ccwatch/config.toml` | `$CCWATCH_CONFIG` |
//! | 세션 레지스트리 | `~/.claude/sessions` | `$CCWATCH_SESSIONS_DIR` |
//! | `settings.json` | `~/.claude/settings.json` | `--settings` |
//! | Claude Code 설정 디렉터리 | `~/.claude` | `CLAUDE_CONFIG_DIR` |
//! | 기기 이름 | 짧은 호스트 이름 | 설정의 `host` |
//!
//! 환경 변수 덮어쓰기가 있는 이유는 테스트 때문입니다. 테스트는 절대 실제
//! `~/.claude`, `~/.config/ccwatch`, `~/.local/state/ccwatch`를 읽거나 쓰지
//! 않습니다.

use std::path::Path;
use std::path::PathBuf;

use anyhow::Context;
use anyhow::Result;

/// state 디렉터리를 덮어쓰는 환경 변수입니다.
pub const STATE_DIR_ENV: &str = "CCWATCH_STATE_DIR";

/// 설정 파일 경로를 덮어쓰는 환경 변수입니다.
pub const CONFIG_ENV: &str = "CCWATCH_CONFIG";

/// 세션 레지스트리 디렉터리를 덮어쓰는 환경 변수입니다.
pub const SESSIONS_DIR_ENV: &str = "CCWATCH_SESSIONS_DIR";

/// 호스트 이름을 알 수 없을 때 쓰는 기기 이름입니다.
const FALLBACK_HOST: &str = "localhost";

/// `key` 환경 변수가 비어 있지 않은 값이면 그 경로입니다.
fn env_path(key: &str) -> Option<PathBuf> {
    let value = std::env::var_os(key)?;
    (!value.is_empty()).then(|| PathBuf::from(value))
}

/// 홈 디렉터리입니다.
pub fn home_dir() -> Result<PathBuf> {
    std::env::home_dir().context("cannot determine the home directory")
}

/// state 디렉터리입니다: `$CCWATCH_STATE_DIR` 또는 `~/.local/state/ccwatch`.
pub fn state_dir() -> Result<PathBuf> {
    match env_path(STATE_DIR_ENV) {
        Some(dir) => Ok(dir),
        None => Ok(home_dir()?.join(".local/state/ccwatch")),
    }
}

/// 설정 파일 경로입니다: `$CCWATCH_CONFIG` 또는 `~/.config/ccwatch/config.toml`.
pub fn config_path() -> Result<PathBuf> {
    match env_path(CONFIG_ENV) {
        Some(path) => Ok(path),
        None => Ok(home_dir()?.join(".config/ccwatch/config.toml")),
    }
}

/// `install-hooks`의 기본 대상인 `~/.claude/settings.json`의 경로입니다.
///
/// 경로를 만들 뿐 파일을 읽지는 않습니다.
pub fn default_settings_path() -> Result<PathBuf> {
    Ok(home_dir()?.join(".claude/settings.json"))
}

/// 세션 레지스트리 디렉터리입니다: `$CCWATCH_SESSIONS_DIR` 또는 `~/.claude/sessions`.
///
/// 경로를 만들 뿐 읽지는 않습니다. `ccwatch agent`가 하트비트마다 읽습니다(§2).
pub fn sessions_dir() -> Result<PathBuf> {
    match env_path(SESSIONS_DIR_ENV) {
        Some(dir) => Ok(dir),
        None => Ok(home_dir()?.join(".claude/sessions")),
    }
}

/// Claude Code의 설정 디렉터리입니다. transcript(`projects/*/<id>.jsonl`)가 여기
/// 있습니다.
///
/// 환경에 `CLAUDE_CONFIG_DIR`가 비어 있지 않은 값으로 있으면 그 값입니다. 아니면
/// `<홈>/.claude`입니다. Claude Code 자신이 쓰는 변수라 ccwatch가 따로 정할 규칙이
/// 없습니다. 원격 resume(`ccwatch agent`, 설계 §8.3)과 `ccwatch usage backfill`(M8)이
/// 같은 곳을 봅니다.
pub fn claude_config_dir(home: &Path) -> PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => home.join(".claude"),
    }
}

/// spool 디렉터리입니다. hook이 쓰고 에이전트가 읽는 같은 디렉터리입니다.
///
/// 배치는 `ccwatch-agent`의 `layout`이 정한 하나뿐입니다. 여기 따로 두면 hook과
/// 에이전트가 다른 곳을 보게 될 수 있습니다.
pub fn spool_dir(state_dir: &Path) -> PathBuf {
    ccwatch_agent::layout::spool_dir(state_dir)
}

/// hook 오류 로그 파일입니다.
pub fn hook_errors_log(state_dir: &Path) -> PathBuf {
    state_dir.join("hook-errors.log")
}

/// 짧은 호스트 이름입니다. 첫 `.` 앞까지만 쓰고 소문자로 맞춥니다.
///
/// 알 수 없으면 `localhost`입니다.
pub fn short_hostname() -> String {
    let mut buffer = [0_u8; 256];
    // SAFETY: `buffer`는 호출 동안 유효한 256바이트 쓰기 가능 영역이고 길이도
    // 그대로 넘깁니다. `gethostname`은 성공 시 버퍼를 NUL로 끝냅니다.
    let status = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
    if status != 0 {
        return FALLBACK_HOST.to_owned();
    }
    let end = buffer
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(buffer.len());
    let host = String::from_utf8_lossy(&buffer[..end]);
    let short = host
        .split('.')
        .next()
        .unwrap_or(FALLBACK_HOST)
        .to_lowercase();
    if short.is_empty() {
        FALLBACK_HOST.to_owned()
    } else {
        short
    }
}
