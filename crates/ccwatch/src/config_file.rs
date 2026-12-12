//! 기기 설정 파일(`config.toml`) 읽기.
//!
//! `ccwatch hook`과 `ccwatch agent`가 같은 규칙으로 같은 파일을 읽습니다.
//!
//! - 파일이 없으면 기본값입니다.
//! - 파일이 있는데 해석할 수 없으면 오류입니다. `capture_prompts`와 `redact_paths`는
//!   프라이버시 스위치라서, 사용자의 뜻을 모르는 채로 이벤트를 쓰지 않습니다.

use std::path::Path;

use anyhow::Context;
use anyhow::Result;
use ccwatch_core::config::Config;

/// `path`의 설정 파일을 읽습니다. 파일이 없으면 기본값입니다.
///
/// `default_host`는 파일에 `host`가 없을 때 쓰는 기기 이름입니다. `home_dir`은 `~`
/// 확장의 기준입니다.
pub(crate) fn load(path: &Path, default_host: &str, home_dir: &Path) -> Result<Config> {
    let src = match std::fs::read_to_string(path) {
        Ok(src) => src,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Config::default_with(default_host, home_dir));
        }
        Err(err) => {
            return Err(err).with_context(|| format!("cannot read config {}", path.display()));
        }
    };
    Config::from_toml(&src, default_host, home_dir)
        .with_context(|| format!("cannot use config {}", path.display()))
}
