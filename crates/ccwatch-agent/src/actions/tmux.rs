//! tmux 버전 보기와 resume에 쓸 tmux 찾기 (docs/tasks/m3.md §6–§7).
//!
//! 원격 resume은 tmux 3.3 이상이 있어야 합니다. 3.2에 `new-session -e`가 들어왔고,
//! ccwatch는 그것으로 resume된 세션의 `PATH`를 정하기 때문입니다. "있는가"만이
//! 아니라 "쓸 수 있는가"를 정하는 코드가 여기 있습니다.
//!
//! - [`parse_version`]: `tmux -V`의 출력을 버전으로 읽습니다.
//! - [`probe`]: 실행 파일에 `-V`를 물어봅니다.
//! - [`find`]: `PATH`에서 쓸 수 있는 tmux을 찾습니다.
//! - [`new_session_name`]: `ccw-<8자 16진수>` 세션 이름을 만듭니다.

use std::ffi::OsStr;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use ccwatch_core::wire::TMUX_MIN_VERSION;
use ccwatch_core::wire::TMUX_SESSION_PREFIX;
use ccwatch_core::wire::lower_hex;

use crate::error::AgentError;
use crate::exec;

/// tmux 버전입니다. 자릿점 뒤의 글자(`3.3a`의 `a`)는 수정 배포판을 가리킬 뿐이라
/// 세지 않습니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TmuxVersion {
    /// 주 버전입니다.
    pub major: u32,
    /// 부 버전입니다.
    pub minor: u32,
}

impl TmuxVersion {
    /// resume에 쓸 수 있는 버전인지 알려 줍니다(3.3 이상).
    pub fn is_usable(self) -> bool {
        self.major > TMUX_MIN_VERSION.0
            || (self.major == TMUX_MIN_VERSION.0 && self.minor >= TMUX_MIN_VERSION.1)
    }
}

/// `tmux -V`의 출력을 버전으로 읽습니다. 읽을 수 없으면 `None`입니다.
///
/// 실제로 본 모양은 `tmux 3.8`, `tmux 3.3a`, `tmux next-3.4`입니다. 개발 버전
/// (`tmux master`)이나 알 수 없는 모양은 버전을 단정할 수 없어 없는 것으로 봅니다.
pub fn parse_version(output: &str) -> Option<TmuxVersion> {
    let text = output.trim();
    let text = text.strip_prefix("tmux").or(Some(text))?.trim_start();
    // 개발 버전은 `next-3.4`처럼 앞에 붙습니다.
    let text = text.strip_prefix("next-").unwrap_or(text);
    let digits = |slice: &str| slice.chars().take_while(char::is_ascii_digit).count();
    let major_len = digits(text);
    if major_len == 0 {
        return None;
    }
    let major: u32 = text[..major_len].parse().ok()?;
    let rest = &text[major_len..];
    let minor = match rest.strip_prefix('.') {
        Some(after) => {
            let minor_len = digits(after);
            if minor_len == 0 {
                return None;
            }
            after[..minor_len].parse().ok()?
        }
        None => 0,
    };
    Some(TmuxVersion { major, minor })
}

/// 실행 파일에 `-V`를 물어 버전을 읽습니다. 못 묻거나 읽을 수 없으면 `None`입니다.
pub fn probe(path: &Path) -> Option<TmuxVersion> {
    let output = Command::new(path)
        .arg("-V")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    parse_version(&stdout).or_else(|| parse_version(&stderr))
}

/// resume에 쓸 수 있는 tmux입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxInstall {
    /// 실행 파일의 경로입니다. 절대 경로입니다.
    pub path: PathBuf,
    /// `-V`가 말한 버전입니다.
    pub version: TmuxVersion,
}

/// `PATH`에서 resume에 쓸 수 있는 tmux을 찾습니다.
///
/// `PATH`에서 가장 앞선 tmux가 이 기기의 tmux입니다(사용자가 셸에서 얻는 것과
/// 같습니다). 그것이 버전을 읽을 수 없거나 3.3 미만이면 `None`입니다. 뒤의
/// 디렉터리에서 다른 tmux을 더 찾지 않습니다. 있는 것과 쓸 수 있는 것을 가리는 일이
/// 여기 한 곳에 있으므로, 능력 목록의 `tmux`와 실제 실행이 어긋나지 않습니다.
pub fn find(path_env: Option<&OsStr>) -> Option<TmuxInstall> {
    let path = exec::find_on_path("tmux", path_env)?;
    let version = probe(&path).filter(|version| version.is_usable())?;
    Some(TmuxInstall { path, version })
}

/// 운영 체제의 난수로 `bytes`를 채웁니다.
///
/// tmux 세션 이름에만 쓰입니다. 난수원이 실패하면 다른 수로 대신 만들지 않습니다.
/// 이름을 맞힐 수 있는 수로 만들면 다른 사람의 세션 이름을 겨누는 일이 생길 수
/// 있기 때문입니다. 부르는 쪽은 그 조작을 실패로 처리합니다.
pub(crate) fn random_bytes<const N: usize>(bytes: &mut [u8; N]) -> Result<(), AgentError> {
    use rand::TryRng;

    rand::rngs::SysRng
        .try_fill_bytes(bytes)
        .map_err(|err| AgentError::Entropy(format!("{err:?}")))
}

/// 새 tmux 세션 이름을 만듭니다: `ccw-`와 8자 소문자 16진수.
///
/// 이름은 에이전트가 만들고, 쓰기 전에 [`ccwatch_core::wire::is_tmux_session_name`]으로
/// 한 번 더 검사합니다(§8.3).
pub fn new_session_name() -> Result<String, AgentError> {
    let mut bytes = [0_u8; 4];
    random_bytes(&mut bytes)?;
    Ok(format!("{TMUX_SESSION_PREFIX}{}", lower_hex(&bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_tmux_version_strings_are_read() {
        // 세 기기에서 실제로 본 출력입니다.
        for (text, version) in [
            ("tmux 3.8\n", Some(TmuxVersion { major: 3, minor: 8 })),
            ("tmux 3.8", Some(TmuxVersion { major: 3, minor: 8 })),
            ("tmux 3.3a", Some(TmuxVersion { major: 3, minor: 3 })),
            ("tmux next-3.4", Some(TmuxVersion { major: 3, minor: 4 })),
            // 수정 배포판 글자와 뒤에 붙은 글은 무시합니다.
            ("tmux 3.5a-rc1", Some(TmuxVersion { major: 3, minor: 5 })),
            ("tmux 3.0c", Some(TmuxVersion { major: 3, minor: 0 })),
            ("tmux 4", Some(TmuxVersion { major: 4, minor: 0 })),
            ("  tmux  3.6  ", Some(TmuxVersion { major: 3, minor: 6 })),
            ("3.4", Some(TmuxVersion { major: 3, minor: 4 })),
        ] {
            assert_eq!(parse_version(text), version, "{text:?}");
        }
    }

    #[test]
    fn unparsable_output_is_no_version() {
        // 개발 버전이나 알 수 없는 모양은 버전을 단정할 수 없어 "없음"으로 봅니다.
        for text in [
            "",
            "tmux master",
            "tmux",
            "tmux next-master",
            "tmux openbsd-7.5",
            "tmux v3.3",
            "tmux three.three",
            "tmux 3.",
            "tmux .3",
            "tmux -1",
            "command not found",
            "tmux x.y",
        ] {
            assert_eq!(parse_version(text), None, "{text:?}");
        }
    }

    #[test]
    fn tmux_3_3_or_newer_is_usable() {
        assert!(!TmuxVersion { major: 3, minor: 2 }.is_usable());
        assert!(!TmuxVersion { major: 3, minor: 0 }.is_usable());
        assert!(!TmuxVersion { major: 2, minor: 9 }.is_usable());
        assert!(TmuxVersion { major: 3, minor: 3 }.is_usable());
        assert!(TmuxVersion { major: 3, minor: 8 }.is_usable());
        assert!(TmuxVersion { major: 4, minor: 0 }.is_usable());
        // 정렬 순서도 (주, 부) 순입니다.
        assert!(
            TmuxVersion { major: 3, minor: 9 }
                < TmuxVersion {
                    major: 3,
                    minor: 10
                }
        );
    }

    /// `version`을 말하는 가짜 tmux 실행 파일을 만듭니다(`-V`에만 답합니다).
    fn fake_tmux(dir: &Path, version: &str) -> PathBuf {
        std::fs::create_dir_all(dir).expect("dir for the fake tmux");
        let path = dir.join("tmux");
        std::fs::write(&path, format!("#!/bin/sh\necho '{version}'\n")).expect("fake tmux");
        executable(&path);
        path
    }

    #[cfg(unix)]
    fn executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    #[cfg(not(unix))]
    fn executable(_path: &Path) {}

    #[test]
    fn probe_asks_the_binary_for_its_version() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = fake_tmux(dir.path(), "tmux 3.3a");
        assert_eq!(probe(&path), Some(TmuxVersion { major: 3, minor: 3 }));
        let path = fake_tmux(dir.path(), "tmux next-3.4");
        assert_eq!(probe(&path), Some(TmuxVersion { major: 3, minor: 4 }));
        // 읽을 수 없는 출력과 없는 파일은 `None`입니다.
        let path = fake_tmux(dir.path(), "tmux master");
        assert_eq!(probe(&path), None);
        assert_eq!(probe(&dir.path().join("missing")), None);
        // 실행할 수 없는 대본은 버전이 없습니다. 인터프리터를 찾지 못해 실행 자체가
        // 실패합니다.
        let broken = dir.path().join("broken");
        std::fs::write(&broken, "#!/nonexistent/interpreter\ntmux 3.8\n").expect("broken");
        executable(&broken);
        assert_eq!(
            probe(&broken),
            None,
            "a script that cannot run has no version"
        );
    }

    #[test]
    fn find_takes_only_a_usable_tmux_on_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let new = dir.path().join("new");
        let old = dir.path().join("old");
        let dev = dir.path().join("dev");
        let plain = dir.path().join("plain");
        std::fs::create_dir_all(&plain).expect("plain");
        std::fs::write(plain.join("tmux"), "tmux 3.8\n").expect("not executable");
        fake_tmux(&new, "tmux 3.8");
        fake_tmux(&old, "tmux 3.2a");
        fake_tmux(&dev, "tmux master");
        let installed = |dir: &Path, minor: u32| TmuxInstall {
            path: dir.join("tmux"),
            version: TmuxVersion { major: 3, minor },
        };

        assert_eq!(find(None), None, "no PATH");
        assert_eq!(find(Some(plain.as_os_str())), None, "not executable");
        assert_eq!(find(Some(old.as_os_str())), None, "too old");
        assert_eq!(find(Some(dev.as_os_str())), None, "unparsable version");
        assert_eq!(find(Some(new.as_os_str())), Some(installed(&new, 8)));
        // `PATH`에서 가장 앞선 tmux가 이 기기의 tmux입니다. 그것이 너무 오래되면
        // 뒤의 디렉터리에서 다른 tmux을 찾지 않고 "없음"으로 봅니다.
        let paths = std::env::join_paths([&old, &new]).expect("join");
        assert_eq!(
            find(Some(paths.as_os_str())),
            None,
            "the first one is too old"
        );
        let paths = std::env::join_paths([&new, &old]).expect("join");
        assert_eq!(find(Some(paths.as_os_str())), Some(installed(&new, 8)));
    }

    #[test]
    fn session_names_are_the_prefix_and_eight_lowercase_hex() {
        use ccwatch_core::wire::is_tmux_session_name;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..64 {
            let name = new_session_name().expect("the OS random source works");
            assert!(is_tmux_session_name(&name), "{name}");
            assert!(name.starts_with("ccw-"), "{name}");
            assert_eq!(name.len(), 12, "{name}");
            assert!(
                seen.insert(name.clone()),
                "names must not repeat in 64 tries: {name}"
            );
        }
    }
}
