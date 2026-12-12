//! resume에 쓸 `claude` 실행 파일 찾기 (docs/tasks/m3.md §6).
//!
//! 찾는 순서는 정해져 있습니다.
//!
//! 1. 설정 `[agent] claude_path`. 있으면 **반드시** 실행 가능한 보통 파일이어야
//!    합니다. 아니면 에이전트가 시작하지 않습니다. 사용자가 직접 가리킨 파일이
//!    틀렸는데 조용히 다른 것을 쓰면, resume이 다른 `claude`로 열립니다.
//! 2. `PATH`의 `claude`.
//! 3. `~/.local/bin/claude`. Claude Code의 네이티브 설치가 두는 곳입니다. 에이전트가
//!    LaunchAgent로 뜰 때 `PATH`에 `~/.local/bin`이 없으므로 이 기본값이 필요합니다.
//!
//! 셋 다 없으면 `None`이고, 에이전트는 원격 resume을 할 수 없는 기기로 허브에
//! 알립니다([`super::resolve`]).

use std::ffi::OsStr;
use std::path::Path;
use std::path::PathBuf;

use crate::error::AgentError;
use crate::exec;

/// 설정의 `home_dir` 기준 `~/.local/bin/claude`입니다.
pub fn default_path(home_dir: &Path) -> PathBuf {
    home_dir.join(".local/bin/claude")
}

/// resume에 쓸 `claude` 실행 파일을 찾습니다.
///
/// 돌려주는 경로는 절대 경로입니다. resume은 tmux 안에서 다른 작업 디렉터리로
/// 실행되므로, 상대 경로는 가리키던 파일을 찾지 못합니다.
pub fn find(
    configured: Option<&Path>,
    path_env: Option<&OsStr>,
    home_dir: &Path,
) -> Result<Option<PathBuf>, AgentError> {
    if let Some(path) = configured {
        // `metadata`는 심볼릭 링크를 따라갑니다. `~/.local/bin/claude`는 네이티브
        // 설치의 버전 파일을 가리키는 심볼릭 링크입니다.
        let found = std::fs::metadata(path).is_ok_and(|meta| meta.is_file());
        if !found {
            return Err(AgentError::ClaudePath {
                path: path.to_path_buf(),
                reason: "does not exist or is not a regular file",
            });
        }
        if !exec::is_executable_file(path) {
            return Err(AgentError::ClaudePath {
                path: path.to_path_buf(),
                reason: "is not executable",
            });
        }
        return Ok(Some(absolute(path)));
    }
    let on_path = exec::find_on_path("claude", path_env);
    let fallback = default_path(home_dir);
    Ok(on_path
        .or_else(|| exec::is_executable_file(&fallback).then_some(fallback))
        .map(|path| absolute(&path)))
}

/// 절대 경로로 바꿉니다. 이미 절대 경로면 그대로입니다.
///
/// 상대 경로에만 현재 작업 디렉터리를 앞에 붙이고 `.`과 `..`를 글자 그대로만
/// 정리합니다(`std::path::absolute`는 `..`를 남겨 둡니다). 절대 경로를 정리하지 않는
/// 이유는 심볼릭 링크입니다. `link/../x`를 `x`로 바꾸면 다른 파일이 됩니다.
/// 실패하면(경로가 비어 있을 때) 들어온 그대로입니다.
fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut clean = PathBuf::new();
    for component in absolute.components() {
        let last_is_normal = clean
            .components()
            .next_back()
            .is_some_and(|last| matches!(last, std::path::Component::Normal(_)));
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir if last_is_normal => {
                clean.pop();
            }
            other => clean.push(other.as_os_str()),
        }
    }
    clean
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn executable(path: &Path) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    fn not_executable(path: &Path) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).expect("chmod 644");
    }

    fn program(dir: &Path) -> PathBuf {
        std::fs::create_dir_all(dir).expect("dir");
        let path = dir.join("claude");
        std::fs::write(&path, "#!/bin/sh\nexec sleep 300\n").expect("a fake claude");
        executable(&path);
        path
    }

    /// 설정 오류가 없을 때 찾은 결과만 돌려줍니다.
    fn found(configured: Option<&Path>, path_env: Option<&OsStr>, home: &Path) -> Option<PathBuf> {
        find(configured, path_env, home).expect("no config error")
    }

    fn dir_of(path: &Path) -> &OsStr {
        path.parent().expect("a parent").as_os_str()
    }

    #[test]
    fn a_configured_path_wins_and_must_be_an_executable_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let home = dir.path().join("home");
        let on_path = program(&dir.path().join("bin"));
        let chosen = dir.path().join("chosen");
        std::fs::create_dir_all(&chosen).expect("dir");
        let claude = chosen.join("claude");
        std::fs::write(&claude, "#!/bin/sh\n").expect("file");
        executable(&claude);
        // `PATH`에 다른 `claude`가 있어도 설정이 이깁니다.
        assert_eq!(
            found(Some(&claude), Some(dir_of(&on_path)), &home),
            Some(claude.clone())
        );

        // 실행 비트가 없으면 시작을 거절합니다.
        not_executable(&claude);
        let err = find(Some(&claude), None, &home).expect_err("not executable");
        assert!(
            matches!(err, AgentError::ClaudePath { ref path, reason: "is not executable" } if path == &claude),
            "{err:?}"
        );

        // 없는 파일과 디렉터리도 거절합니다. 조용히 `PATH`의 것을 쓰지 않습니다.
        let missing = dir.path().join("nowhere/claude");
        let err = find(Some(&missing), Some(dir_of(&on_path)), &home).expect_err("missing");
        assert!(
            matches!(err, AgentError::ClaudePath { ref path, reason: "does not exist or is not a regular file" } if path == &missing),
            "{err:?}"
        );
        assert!(err.to_string().contains("claude_path"), "{err}");
        let err = find(Some(&chosen), None, &home).expect_err("a directory");
        assert!(
            matches!(err, AgentError::ClaudePath { ref path, reason: "does not exist or is not a regular file" } if path == &chosen),
            "{err:?}"
        );
    }

    #[test]
    fn without_a_configured_path_path_then_the_home_fallback_are_tried() {
        let dir = tempfile::tempdir().expect("temp dir");
        let home = dir.path().join("home");
        let on_path = program(&dir.path().join("bin"));
        // 셋 다 없습니다.
        assert_eq!(found(None, None, &home), None);
        assert_eq!(found(None, Some(dir.path().as_os_str()), &home), None);
        // 홈의 기본 경로만 있습니다(LaunchAgent의 `PATH`에는 `~/.local/bin`이 없습니다).
        let fallback = program(&home.join(".local/bin"));
        assert_eq!(default_path(&home), fallback);
        assert_eq!(found(None, None, &home), Some(fallback.clone()));
        assert_eq!(
            found(None, Some(dir.path().as_os_str()), &home),
            Some(fallback.clone())
        );
        // `PATH`에 있으면 `PATH`가 홈보다 앞섭니다.
        assert_eq!(
            found(None, Some(dir_of(&on_path)), &home),
            Some(on_path.clone())
        );
        // 홈의 기본 경로가 있어도 실행 비트가 없으면 쓰지 않습니다.
        not_executable(&fallback);
        assert_eq!(found(None, None, &home), None);
    }

    #[test]
    fn a_relative_configured_path_is_made_absolute() {
        // resume은 tmux 안에서 다른 작업 디렉터리로 실행됩니다. 상대 경로는 거기서는
        // 다른 파일을 가리키므로 시작할 때 절대 경로로 정해 둡니다.
        let dir = tempfile::tempdir().expect("temp dir");
        let home = dir.path().join("home");
        let program = program(&dir.path().join("bin"));
        // 현재 작업 디렉터리 기준의 상대 경로를 만듭니다.
        let cwd = std::env::current_dir().expect("cwd");
        let relative = pathdiff_rel(&cwd, &program);
        assert!(relative.is_relative(), "{}", relative.display());
        let found = found(Some(&relative), None, &home).expect("found");
        assert!(found.is_absolute(), "{}", found.display());
        assert_eq!(found, program);
    }

    /// `base` 기준 `target`의 상대 경로입니다(`..`를 씁니다).
    fn pathdiff_rel(base: &Path, target: &Path) -> PathBuf {
        let base: Vec<_> = base.components().collect();
        let target: Vec<_> = target.components().collect();
        let shared = base.iter().zip(&target).take_while(|(a, b)| a == b).count();
        let mut out = PathBuf::new();
        for _ in &base[shared..] {
            out.push("..");
        }
        for part in &target[shared..] {
            out.push(part.as_os_str());
        }
        out
    }

    #[test]
    fn a_symlink_to_the_native_install_is_found_and_keeps_its_symlink_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let home = dir.path().join("home");
        let versions = home.join(".local/share/claude/versions");
        std::fs::create_dir_all(versions.join("2.1.329")).expect("dir");
        // 네이티브 설치: `~/.local/bin/claude`가 버전 파일을 가리킵니다.
        std::fs::create_dir_all(home.join(".local/bin")).expect("bin");
        let real = versions.join("2.1.329/claude");
        std::fs::write(&real, "#!/bin/sh\n").expect("the version file");
        executable(&real);
        let link = home.join(".local/bin/claude");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        assert_eq!(
            found(None, None, &home),
            Some(link.clone()),
            "the link, not the target"
        );
        assert_eq!(found(Some(&link), None, &home), Some(link.clone()));
        // 끊어진 심볼릭 링크는 실행 파일이 아닙니다. 설정이 가리키면 시작을 거절합니다.
        std::fs::remove_file(&real).expect("remove the target");
        assert_eq!(found(None, None, &home), None);
        assert!(matches!(
            find(Some(&link), None, &home),
            Err(AgentError::ClaudePath { .. })
        ));
    }
}
