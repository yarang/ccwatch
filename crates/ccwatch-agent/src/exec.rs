//! 실행 파일 찾기: `PATH` 위의 실행 파일과 "실행 가능한 보통 파일" 판정.
//!
//! 원격 조작(M3)이 무엇을 실행할지 정할 때 씁니다. tmux과 `claude`를 찾는 규칙이
//! 같아 한 곳에 둡니다. 하트비트의 tmux 유무 판정도 같은 판정을 씁니다.

use std::ffi::OsStr;
use std::path::Path;
use std::path::PathBuf;

/// `path`가 실행 가능한 보통 파일인지 알려 줍니다.
///
/// 심볼릭 링크는 따라갑니다(`metadata`가 따라갑니다). `~/.local/bin/claude`가
/// `~/.local/share/claude/versions/<버전>`의 심볼릭 링크이기 때문입니다.
#[cfg(unix)]
pub fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// `path`가 보통 파일인지 알려 줍니다. 권한 비트가 없는 플랫폼용입니다.
#[cfg(not(unix))]
pub fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

/// `PATH` 위에서 `name`이라는 실행 파일을 찾습니다. 가장 앞선 디렉터리의 것입니다.
///
/// 빈 `PATH` 항목은 현재 디렉터리를 뜻하므로 건너뜁니다. 작업 디렉터리에 우연히 있는
/// 파일을 tmux이나 claude로 셀 수는 없습니다. `path_env`가 없거나 비어 있으면 `None`입니다.
pub fn find_on_path(name: &str, path_env: Option<&OsStr>) -> Option<PathBuf> {
    let path_env = path_env?;
    std::env::split_paths(path_env)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable_file(candidate))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn executable(dir: &Path, name: &str) -> PathBuf {
        std::fs::create_dir_all(dir).expect("dir");
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\n").expect("file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        path
    }

    #[test]
    fn the_first_match_on_path_wins() {
        let dir = tempfile::tempdir().expect("temp dir");
        let first = executable(&dir.path().join("first"), "tmux");
        let second = executable(&dir.path().join("second"), "tmux");
        let paths =
            std::env::join_paths([first.parent().expect("dir"), second.parent().expect("dir")])
                .expect("join");
        assert_eq!(
            find_on_path("tmux", Some(paths.as_os_str())),
            Some(first.clone())
        );
        let reversed =
            std::env::join_paths([second.parent().expect("dir"), first.parent().expect("dir")])
                .expect("join");
        assert_eq!(
            find_on_path("tmux", Some(reversed.as_os_str())),
            Some(second)
        );
    }

    #[test]
    fn only_executable_regular_files_count() {
        let dir = tempfile::tempdir().expect("temp dir");
        // 디렉터리 하나와 실행 비트 없는 파일 하나가 "tmux"라는 이름을 쓰고 있습니다.
        std::fs::create_dir_all(dir.path().join("a/tmux")).expect("a dir named tmux");
        let plain = dir.path().join("plain");
        std::fs::create_dir_all(&plain).expect("plain dir");
        std::fs::write(plain.join("tmux"), "not executable").expect("file");
        let bin = dir.path().join("bin");
        executable(&bin, "screen");
        let joined =
            std::env::join_paths([dir.path().join("a"), plain.clone(), bin.clone()]).expect("join");
        assert_eq!(
            find_on_path("tmux", Some(joined.as_os_str())),
            None,
            "a directory and a non-executable file are not programs"
        );
        assert_eq!(
            find_on_path("screen", Some(joined.as_os_str())),
            Some(bin.join("screen"))
        );
        assert_eq!(find_on_path("tmux", Some(plain.as_os_str())), None);
        assert!(!is_executable_file(&dir.path().join("a/tmux")));
        assert!(is_executable_file(&bin.join("screen")));
        assert!(!is_executable_file(&dir.path().join("nothing")));
    }

    #[test]
    fn empty_path_entries_and_a_missing_path_find_nothing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = executable(&dir.path().join("bin"), "claude");
        assert_eq!(find_on_path("claude", None), None, "no PATH");
        assert_eq!(
            find_on_path("claude", Some(OsStr::new(""))),
            None,
            "an empty PATH"
        );
        // 빈 항목은 현재 디렉터리라 건너뜁니다. 있어도 결과는 같습니다.
        let with_empty =
            std::env::join_paths([PathBuf::new(), path.parent().expect("dir").to_path_buf()])
                .expect("join");
        assert_eq!(
            find_on_path("claude", Some(with_empty.as_os_str())),
            Some(path)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_to_an_executable_is_executable() {
        let dir = tempfile::tempdir().expect("temp dir");
        let real = executable(&dir.path().join("versions"), "2.1.329");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).expect("bin");
        std::os::unix::fs::symlink(&real, bin.join("claude")).expect("symlink");
        assert!(is_executable_file(&bin.join("claude")));
        assert_eq!(
            find_on_path("claude", Some(bin.as_os_str())),
            Some(bin.join("claude"))
        );
        // 끊어진 심볼릭 링크는 파일이 아닙니다.
        std::fs::remove_file(&real).expect("remove");
        assert!(!is_executable_file(&bin.join("claude")));
    }
}
