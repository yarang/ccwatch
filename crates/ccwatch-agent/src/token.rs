//! 기기 토큰 파일 읽기 (설계 §9).
//!
//! 토큰은 `<token_file>`(기본 `~/.config/ccwatch/token`)에 한 줄로 들어 있습니다.
//! 토큰이 있으면 그 기기 이름으로 허브에 이벤트를 넣을 수 있으므로, 다른 사용자가
//! 읽을 수 있는 권한이면 시작하지 않습니다.

use std::fs;
use std::path::Path;

use crate::error::AgentError;

/// 토큰 파일이 가져야 할 권한입니다: 소유자만 읽고 쓰기.
#[cfg(unix)]
const OWNER_ONLY_MODE: u32 = 0o600;

/// 토큰 파일을 읽습니다. 앞뒤 공백·개행을 뗀 토큰을 돌려줍니다.
///
/// - 파일이 없거나 읽을 수 없으면 오류입니다.
/// - 권한이 정확히 `0600`이 아니면 오류입니다(명세: refuse to start). 내용은
///   읽기 전에 권한을 먼저 확인합니다.
/// - 내용이 비어 있으면 오류입니다.
///
/// 돌려준 문자열은 로그에 적지 않습니다. [`std::fmt::Debug`]로 다시 감싸지도
/// 않으니 호출자가 조심해야 합니다.
pub fn load(path: &Path) -> Result<String, AgentError> {
    #[cfg(not(unix))]
    {
        // 권한 비트를 읽을 수 없는 플랫폼에서는 "0600인지 확인했다"고 말할 수 없습니다.
        let _ = path;
        return Err(AgentError::UnsupportedPlatform);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let metadata = fs::metadata(path).map_err(|source| AgentError::TokenUnreadable {
            path: path.to_path_buf(),
            source,
        })?;
        let mode = metadata.permissions().mode() & 0o777;
        if mode != OWNER_ONLY_MODE {
            return Err(AgentError::TokenMode {
                path: path.to_path_buf(),
                mode,
            });
        }
        let text = fs::read_to_string(path).map_err(|source| AgentError::TokenUnreadable {
            path: path.to_path_buf(),
            source,
        })?;
        let token = text.trim();
        if token.is_empty() {
            return Err(AgentError::TokenEmpty {
                path: path.to_path_buf(),
            });
        }
        Ok(token.to_owned())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn reads_the_token_and_trims_surrounding_whitespace() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("token");
        write(&path, "  abc123\n\n");
        owner_only(&path);
        assert_eq!(load(&path).expect("token"), "abc123");
    }

    #[test]
    fn refuses_any_mode_other_than_0600() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("token");
        for mode in [
            0o644, 0o640, 0o664, 0o700, 0o400, 0o755, 0o777, 0o604, 0o660, 0o000,
        ] {
            // 앞 차례가 쓰기 권한을 걷었을 수 있으니 파일을 새로 만듭니다.
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => panic!("remove the old token: {err}"),
            }
            write(&path, "abc123");
            chmod(&path, mode);
            let err = load(&path).expect_err("must refuse");
            assert!(
                matches!(err, AgentError::TokenMode { mode: seen, .. } if seen == mode),
                "{mode:o} -> {err:?}"
            );
            // 거절 이유에 권한과 고치는 법이 들어 있습니다.
            let text = err.to_string();
            assert!(
                text.contains(&format!("{mode:04o}")) && text.contains("chmod 600"),
                "{text}"
            );
        }
        // 정확히 0600이면 받습니다.
        owner_only(&path);
        assert_eq!(load(&path).expect("token"), "abc123");
    }

    #[test]
    fn refuses_a_missing_or_empty_token() {
        let dir = tempfile::tempdir().expect("temp dir");
        let missing = dir.path().join("nope");
        let err = load(&missing).expect_err("missing");
        assert!(matches!(err, AgentError::TokenUnreadable { .. }), "{err:?}");
        assert!(err.to_string().contains("nope"), "{err}");

        let path = dir.path().join("token");
        for content in ["", "   \n", "\n"] {
            write(&path, content);
            owner_only(&path);
            let err = load(&path).expect_err("empty");
            assert!(matches!(err, AgentError::TokenEmpty { .. }), "{err:?}");
        }
    }

    #[test]
    fn the_error_message_never_contains_the_token() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("token");
        write(&path, "SECRETTOKENVALUE");
        // 0644로 두면 내용을 읽기 전에 거절하므로 토큰이 메시지에 나올 수 없습니다.
        let err = load(&path).expect_err("refuse");
        assert!(!err.to_string().contains("SECRETTOKENVALUE"), "{err}");
        assert!(!format!("{err:?}").contains("SECRETTOKENVALUE"), "{err:?}");
    }

    fn write(path: &Path, text: &str) {
        fs::write(path, text).expect("write token");
    }

    fn chmod(path: &Path, mode: u32) {
        fs::set_permissions(path, Permissions::from_mode(mode)).expect("chmod");
    }

    /// 파일을 0600으로 맞춥니다. `fs::write`는 0644로 만듭니다.
    fn owner_only(path: &Path) {
        chmod(path, 0o600);
    }
}
