//! `ccwatch token init` / `ccwatch token show-hash` (docs/tasks/m4.md §1).
//!
//! 기기 토큰을 **기기 안에서** 만듭니다. 토큰 자체는 어디로도 나가지 않고, 허브가
//! `hub.toml`에 적어 둘 SHA-256 해시 블록만 stdout에 출력됩니다. 해시는 비밀이
//! 아니라서 사용자가 운영자에게 그대로 보낼 수 있습니다.
//!
//! ```text
//! 사용자(기기)                         운영자(허브)
//!   ccwatch token init
//!     ├─ 토큰 파일이 없으면 만든다 (0600)
//!     └─ [[hosts]] 블록을 출력 ──────▶ hub.toml에 붙여 넣고 허브를 재시작
//!                                      (허브에는 해시만 저장된다)
//! ```
//!
//! 토큰 생성, 해시, 블록 모양은 `ccwatch hub gen-token`과 같은 함수를 씁니다
//! (`ccwatch_hub::generate`·`sha256_hex`·`host_block`). 토큰 파일을 읽는 규칙도
//! 에이전트와 같습니다(`ccwatch_agent::token::load`: 권한이 정확히 `0600`이어야
//! 합니다). 그래서 `token init`이 통과한 파일은 에이전트도 받습니다.
//!
//! - `init`: 토큰 파일이 없으면 만들고, 있으면 **건드리지 않고** 그 토큰의 블록을
//!   출력합니다. 다시 실행해도 같은 블록입니다.
//! - `show-hash`: 있는 토큰 파일의 블록을 출력합니다.
//!
//! stdout에는 블록만 적힙니다. 토큰은 stdout·stderr·오류 메시지 어디에도 쓰지
//! 않습니다.

use std::io::Write;
use std::path::Path;
use std::path::PathBuf;

use anyhow::Context;
use anyhow::Result;
use anyhow::bail;
use ccwatch_agent::token as token_file;
use ccwatch_core::config::expand_tilde;
use ccwatch_hub::check_host_name;
use ccwatch_hub::generate;
use ccwatch_hub::host_block;
use ccwatch_hub::sha256_hex;

use crate::paths;

/// 어느 보조 동작인지입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    /// `token init`: 없으면 만들고 블록을 출력합니다.
    Init,
    /// `token show-hash`: 있는 파일의 블록을 출력합니다.
    ShowHash,
}

/// `token init`·`token show-hash`의 인자입니다.
#[derive(Debug, Clone)]
pub(crate) struct TokenArgs {
    /// 토큰 파일 경로입니다. `None`이면 설정의 `[agent] token_file`(기본값
    /// `~/.config/ccwatch/token`)입니다.
    pub(crate) token_file: Option<PathBuf>,
    /// 블록에 적을 기기 이름입니다. `None`이면 설정의 `host`(없으면 짧은 호스트
    /// 이름)입니다.
    pub(crate) host: Option<String>,
}

/// 토큰 파일과 그 상위 디렉터리를 처음 만들 때의 권한입니다.
#[cfg(unix)]
const FILE_MODE: u32 = 0o600;
#[cfg(unix)]
const DIR_MODE: u32 = 0o700;

/// 보조 동작을 수행합니다. 결과는 stdout에 블록 하나로 적힙니다.
pub(crate) fn run(action: Action, args: TokenArgs) -> Result<()> {
    // 두 값을 다 받았으면 설정을 읽을 이유가 없습니다. 설정이 깨져 있어도 따로
    // 지정한 경로와 이름으로는 토큰을 만들 수 있어야 합니다.
    let home = paths::home_dir()?;
    let TokenArgs { token_file, host } = args;
    let (path, host) = match (token_file, host) {
        (Some(path), Some(host)) => (expand_home(path, &home), host),
        (token_file, host) => {
            let config =
                crate::config_file::load(&paths::config_path()?, &paths::short_hostname(), &home)?;
            let path = token_file
                .map(|path| expand_home(path, &home))
                .unwrap_or(config.agent.token_file);
            (path, host.unwrap_or(config.host))
        }
    };

    // 이름을 먼저 검사합니다. 등록할 수 없는 이름인데 토큰부터 만들면, 허브가 받지
    // 않는 토큰 파일만 남습니다.
    check_host_name(&host).map_err(|reason| anyhow::anyhow!("device name {host:?}: {reason}"))?;

    let token = match action {
        Action::Init => init(&path)?,
        Action::ShowHash => token_file::load(&path)?,
    };
    print_block(&host, &token)
}

/// 토큰 파일이 없으면 만들고, 있으면 그대로 둡니다. 그 토큰을 돌려줍니다.
///
/// 있는 파일은 에이전트와 같은 규칙으로 읽습니다(`token_file::load`). 권한이
/// `0600`이 아니면 거절하고 **고치지도 덮어쓰지도 않습니다**. 사용자가 다른
/// 용도로 둔 파일일 수 있기 때문입니다.
fn init(path: &Path) -> Result<String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(token_file::load(path)?),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => create(path),
        Err(err) => Err(err).with_context(|| format!("cannot examine {}", path.display())),
    }
}

/// 새 토큰을 만들어 `path`에 권한 `0600`으로 씁니다. 상위 디렉터리가 없으면
/// 만들되 권한은 `0700`입니다.
///
/// 파일은 **처음부터** `0600`으로 만듭니다(`create_new`). 쓰고 나서 권한을
/// 좁히면 그 사이에 다른 사용자가 읽을 수 있습니다. 쓰다가 실패하면 반쪽짜리
/// 파일을 남기지 않습니다.
fn create(path: &Path) -> Result<String> {
    let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    else {
        bail!(
            "{} has no parent directory; pass --token-file <dir>/token",
            path.display()
        );
    };
    let created_dir = !parent.exists();
    if created_dir {
        create_private_dir(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }

    let token = generate();
    if let Err(failure) = write_new(path, &token) {
        match failure {
            // 내용이 다 들어가지 않은 토큰 파일은 에이전트가 "빈 토큰"으로 거절합니다.
            // 지금 우리가 만든 파일이라 지웠어도 다른 것이 사라지지는 않습니다.
            WriteFailure::Incomplete(err) => {
                return Err(err).with_context(|| format!("cannot write {}", path.display()));
            }
            // 파일을 만들지 못했습니다. 사이에 다른 프로세스가 토큰을 먼저 만들었을
            // 수 있습니다. 그 파일은 우리 것이 아니라 그대로 둡니다.
            WriteFailure::NotCreated(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                bail!(
                    "the token file {} appeared while it was being made; it is kept. \
                     Run `ccwatch token show-hash` to see its block",
                    path.display()
                );
            }
            WriteFailure::NotCreated(err) => {
                return Err(err).with_context(|| format!("cannot create {}", path.display()));
            }
        }
    }
    // umask가 소유자 비트를 걷는 드문 경우입니다. 파일은 우리가 방금 만든 것이므로
    // 권한을 되돌려 놓습니다.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)
            .with_context(|| format!("cannot examine {}", path.display()))?
            .permissions()
            .mode()
            & 0o777;
        if mode != FILE_MODE {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(FILE_MODE))
                .with_context(|| format!("cannot chmod {} to 0600", path.display()))?;
        }
    }
    Ok(token)
}

/// 새 토큰 파일 쓰기가 실패한 이유입니다.
#[derive(Debug)]
enum WriteFailure {
    /// 파일을 만들지 못했습니다(이미 있거나 권한이 없음). **이미 있던 파일은
    /// 건드리지 않았습니다.**
    NotCreated(std::io::Error),
    /// 파일은 만들었는데 내용을 다 쓰지 못했습니다. 반쪽짜리 파일은 지웠습니다.
    Incomplete(std::io::Error),
}

/// `path` 에 `token`(끝에 개행)을 **새 파일**로 씁니다. 권한은 `0600`입니다.
///
/// `create_new` 라 이미 있는 파일은 덮어쓰지 않습니다. 지우는 일은 이 함수가
/// 만든 파일에만, 그것도 내용을 다 쓰지 못했을 때만 합니다.
fn write_new(path: &Path, token: &str) -> Result<(), WriteFailure> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(FILE_MODE);
    }
    let mut file = options.open(path).map_err(WriteFailure::NotCreated)?;
    let outcome = file
        .write_all(token.as_bytes())
        .and_then(|()| file.write_all(b"\n"))
        .and_then(|()| file.sync_all());
    drop(file);
    if let Err(err) = outcome {
        let _ = std::fs::remove_file(path);
        return Err(WriteFailure::Incomplete(err));
    }
    Ok(())
}

/// `path`와 그 사이의 디렉터리들을 만듭니다. 권한은 `0700`입니다(소유자만).
#[cfg(unix)]
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::fs::PermissionsExt;

    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true).mode(DIR_MODE).create(path)?;
    // umask가 비트를 걷었으면 되돌립니다. 만든 디렉터리만 바꿉니다.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(DIR_MODE))
}

/// 권한 비트가 없는 플랫폼용입니다. 이 바이너리는 macOS·Linux에서만 도는 것으로
/// 에이전트가 검사합니다(`AgentError::UnsupportedPlatform`).
#[cfg(not(unix))]
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).create(path)
}

/// `~`로 시작하는 경로를 홈 디렉터리로 펼칩니다. UTF-8이 아닌 경로는 그대로입니다.
fn expand_home(path: PathBuf, home: &Path) -> PathBuf {
    match path.to_str() {
        Some(text) => PathBuf::from(expand_tilde(text, home)),
        None => path,
    }
}

/// 허브의 `hub.toml`에 붙여 넣을 `[[hosts]]` 블록을 출력합니다. 토큰은 쓰지 않습니다.
fn print_block(host: &str, token: &str) -> Result<()> {
    let block = host_block(host, &sha256_hex(token))
        .map_err(|err| anyhow::anyhow!("cannot make a hosts block: {err}"))?;
    // 블록은 줄바꿈으로 끝나므로 더 붙이지 않습니다.
    print!("{block}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tilde_path_is_expanded_and_others_are_left_alone() {
        let home = Path::new("/Users/alice");
        assert_eq!(
            expand_home(PathBuf::from("~/t"), home),
            PathBuf::from("/Users/alice/t")
        );
        assert_eq!(
            expand_home(PathBuf::from("/abs"), home),
            PathBuf::from("/abs")
        );
    }

    #[test]
    fn a_token_file_that_was_already_there_is_never_overwritten_or_removed() {
        // `token init` 은 "파일이 없음" 을 본 뒤에 만듭니다. 그 사이에 다른 프로세스가
        // 토큰을 먼저 만들 수 있습니다. 그 파일은 덮어쓰지도 지우지도 않습니다.
        let dir = tempfile::tempdir().expect("temp dir");
        let theirs = dir.path().join("token");
        std::fs::write(&theirs, "another-process-made-this\n").expect("the other token");
        assert!(
            matches!(write_new(&theirs, "ours"), Err(WriteFailure::NotCreated(_))),
            "an existing file is not touched"
        );
        assert_eq!(
            std::fs::read_to_string(&theirs).expect("read"),
            "another-process-made-this\n",
            "the other process's token survives"
        );

        // 새 파일은 끝에 개행이 붙고 권한은 0600 입니다. 없는 디렉터리는 만들지
        // 않습니다(만드는 일은 `create` 가 먼저 합니다).
        let ours = dir.path().join("fresh");
        write_new(&ours, "ours").expect("a fresh file is written");
        assert_eq!(std::fs::read_to_string(&ours).expect("read"), "ours\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&ours).expect("stat").permissions().mode() & 0o777;
            assert_eq!(mode, FILE_MODE);
        }
        assert!(matches!(
            write_new(&dir.path().join("no-such-dir/token"), "ours"),
            Err(WriteFailure::NotCreated(_))
        ));
    }
}
