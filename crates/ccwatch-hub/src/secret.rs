//! 비밀 파일 읽기: 권한을 **먼저** 확인하고 그 뒤에 내용을 읽습니다.
//!
//! 알림의 webhook 주소와 ntfy 토큰([`crate::notify::config`]), Mattermost 슬래시
//! 명령 토큰과 고정 상태 글의 봇 토큰([`crate::mattermost::config`])이 같은 규칙을
//! 씁니다. 허브는 시작할 때 한 번만 읽습니다.
//!
//! - 권한은 정확히 `0600`(소유자만)이나 `0640`(소유자와 그룹)이어야 합니다. 느슨한
//!   파일은 내용을 읽지도 않고 거절합니다.
//! - 보통 파일이어야 하고, 앞뒤 공백·개행을 뗀 한 줄이어야 하며 비어 있으면 안 됩니다.
//! - 제어 문자가 섞이면 거절합니다. 비밀은 HTTP 헤더와 주소에 들어가므로 줄바꿈이
//!   섞이면 요청이 깨지거나 머리글이 주입될 수 있습니다.
//!
//! 오류 메시지에는 경로와 권한, 이유만 들어가고 내용은 들어가지 않습니다.
//! [`read_secret`]이 돌려준 문자열은 로그에 적지 마십시오.

use std::path::Path;

use crate::error::HubConfigError;

/// 읽을 수 있는 비밀 파일의 권한입니다: 소유자만(`0600`) 또는 소유자와 그룹(`0640`).
#[cfg(unix)]
const ALLOWED_MODES: [u32; 2] = [0o600, 0o640];

/// 비밀 파일을 읽습니다. 앞뒤 공백·개행을 뗀 한 줄을 돌려줍니다.
///
/// 파일이 없거나 읽을 수 없거나, 권한이 `0600`·`0640`이 아니거나, 비어 있으면
/// 오류입니다. 허브는 시작할 때 한 번 부릅니다.
#[cfg(unix)]
pub(crate) fn read_secret(path: &Path) -> Result<String, HubConfigError> {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let unusable = |reason: &'static str| HubConfigError::SecretUnusable {
        path: path.to_path_buf(),
        reason,
    };
    let metadata = fs::metadata(path).map_err(|source| HubConfigError::SecretUnreadable {
        path: path.to_path_buf(),
        source,
    })?;
    if !metadata.is_file() {
        return Err(unusable("is not a regular file"));
    }
    let mode = metadata.permissions().mode() & 0o777;
    if !ALLOWED_MODES.contains(&mode) {
        return Err(HubConfigError::SecretMode {
            path: path.to_path_buf(),
            mode,
        });
    }
    let text = fs::read_to_string(path).map_err(|source| HubConfigError::SecretUnreadable {
        path: path.to_path_buf(),
        source,
    })?;
    let secret = text.trim();
    if secret.is_empty() {
        return Err(HubConfigError::SecretEmpty {
            path: path.to_path_buf(),
        });
    }
    if secret.chars().any(char::is_control) {
        return Err(unusable("must be a single line without control characters"));
    }
    Ok(secret.to_owned())
}

/// 권한 비트를 읽을 수 없는 플랫폼에서는 "확인했다"고 말할 수 없습니다.
#[cfg(not(unix))]
pub(crate) fn read_secret(path: &Path) -> Result<String, HubConfigError> {
    Err(HubConfigError::SecretUnusable {
        path: path.to_path_buf(),
        reason: "cannot be checked: this platform has no POSIX file modes",
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// 앞 차례가 쓰기 권한을 걷었을 수 있으니 파일을 새로 만듭니다.
    fn write_secret(path: &Path, text: &str, mode: u32) {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => panic!("remove the old secret: {err}"),
        }
        std::fs::write(path, text).expect("write the secret");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
    }

    #[test]
    fn a_private_single_line_file_is_read_without_its_padding() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("secret");
        for mode in ALLOWED_MODES {
            write_secret(&file, "  tk_SECRET-VALUE\n\n", mode);
            assert_eq!(
                read_secret(&file).ok().as_deref(),
                Some("tk_SECRET-VALUE"),
                "{mode:04o}"
            );
        }
        assert_eq!(ALLOWED_MODES, [0o600, 0o640]);
    }

    #[test]
    fn every_error_names_the_path_and_the_cause_but_never_the_content() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("secret");
        /// 오류의 글과 `Debug` 출력 어디에도 내용이 없어야 합니다.
        fn shows_no_secret(err: &HubConfigError) {
            for shown in [err.to_string(), format!("{err:?}")] {
                assert!(!shown.contains("SECRET"), "{shown}");
            }
        }

        // 느슨한 권한은 내용을 읽기 전에 거절합니다.
        write_secret(&file, "SECRET-0644", 0o644);
        let err = read_secret(&file).expect_err("0644");
        assert!(
            matches!(
                &err,
                HubConfigError::SecretMode {
                    mode: 0o644,
                    path
                } if path == &file
            ),
            "{err:?}"
        );
        shows_no_secret(&err);

        write_secret(&file, "SECRET-EMPTY", 0o000);
        assert!(
            matches!(
                read_secret(&file).expect_err("0000"),
                HubConfigError::SecretMode { mode: 0, .. }
            ),
            "the content is not read at all"
        );

        write_secret(&file, "", 0o600);
        let err = read_secret(&file).expect_err("empty");
        assert!(
            matches!(
                &err,
                HubConfigError::SecretEmpty { path } if path == &file
            ),
            "{err:?}"
        );
        shows_no_secret(&err);

        // 둘째 줄은 제어 문자라 거절되고, 그 줄의 글은 오류에 되풀이되지 않습니다.
        write_secret(&file, "SECRET-FIRST\nSECRET-SECOND", 0o600);
        let err = read_secret(&file).expect_err("two lines");
        assert!(
            matches!(
                &err,
                HubConfigError::SecretUnusable {
                    path,
                    reason: "must be a single line without control characters"
                } if path == &file
            ),
            "{err:?}"
        );
        shows_no_secret(&err);

        // 디렉터리는 파일이 아닙니다.
        let err = read_secret(dir.path()).expect_err("a directory");
        assert!(
            matches!(
                &err,
                HubConfigError::SecretUnusable {
                    reason: "is not a regular file",
                    ..
                }
            ),
            "{err:?}"
        );

        let err = read_secret(&dir.path().join("missing")).expect_err("missing");
        assert!(
            matches!(err, HubConfigError::SecretUnreadable { .. }),
            "{err:?}"
        );
    }
}
