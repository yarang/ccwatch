//! `ccwatch agent`: spool 배송과 하트비트를 돌립니다 (M1).
//!
//! 경로와 설정을 해석해 [`AgentOptions`]를 만들고, 실행은 `ccwatch-agent`가
//! 맡습니다. 이 모듈은 파일 읽기 규칙(환경 변수 덮어쓰기, `~` 확장)만 압니다.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context;
use anyhow::Result;
use anyhow::bail;
use ccwatch_agent::AGENT_VERSION;
use ccwatch_agent::AgentOptions;
use ccwatch_agent::CheckReport;
use ccwatch_agent::run_until_signal;

use crate::paths;

/// spool을 살피는 주기(밀리초)를 덮어쓰는 환경 변수입니다.
///
/// 테스트 전용입니다. 운영에서는 설정할 필요가 없습니다(기본 1초).
const POLL_MS_ENV: &str = "CCWATCH_AGENT_POLL_MS";

/// 재시도 대기의 시작값(밀리초)을 덮어쓰는 환경 변수입니다.
///
/// 테스트 전용입니다. 운영에서는 설정할 필요가 없습니다(기본 1초 → 60초).
const BACKOFF_MS_ENV: &str = "CCWATCH_AGENT_BACKOFF_MS";

/// `ccwatch agent`의 인자입니다.
#[derive(Debug, Clone)]
pub(crate) struct AgentArgs {
    /// 기기 설정 파일 경로입니다. `None`이면 `$CCWATCH_CONFIG` 또는
    /// `~/.config/ccwatch/config.toml`입니다.
    pub(crate) config: Option<PathBuf>,
}

/// 에이전트를 SIGTERM·SIGINT까지 돌립니다.
pub(crate) fn run(args: AgentArgs) -> Result<()> {
    let options = options(args)?;
    tracing::info!(version = AGENT_VERSION, "ccwatch agent");
    run_until_signal(options).map_err(anyhow::Error::new)
}

/// `ccwatch agent --check`: 설정·토큰·허브 연결을 한 번 확인하고 끝냅니다 (M4 §3).
///
/// 결과는 stdout에 한 줄입니다. 통과하면 `OK host=… hub=… remote_actions=[…]
/// tmux=…`이고 exit 0, 실패하면 `FAIL <단계>: …`이고 exit 1입니다. 로그는 켜지
/// 않습니다. 설치 스크립트의 마지막 단계가 이 출력을 그대로 보여 줍니다.
///
/// 처음 설치한 직후에는 허브가 아직 이 기기 토큰의 해시를 모르므로 하트비트가
/// 401로 거절됩니다. 그것은 실패 줄에 "hash not in hub.toml yet"으로 적힙니다.
pub(crate) fn check(args: AgentArgs) -> ExitCode {
    let report = match options(args) {
        Ok(options) => match ccwatch_agent::check::run(&options) {
            Ok(report) => report,
            Err(err) => CheckReport::failed(ccwatch_agent::check::Step::Runtime, &err.to_string()),
        },
        // 설정 파일을 읽지 못했습니다(해석 오류, 읽기 권한).
        Err(err) => CheckReport::failed(ccwatch_agent::check::Step::Config, &format!("{err:#}")),
    };
    println!("{}", report.line);
    ExitCode::from(report.exit_code())
}

/// 인자와 환경 변수로 [`AgentOptions`]를 만듭니다.
fn options(args: AgentArgs) -> Result<AgentOptions> {
    let home = paths::home_dir()?;
    let config_path = match args.config {
        Some(path) => path,
        None => paths::config_path()?,
    };
    let config = crate::config_file::load(&config_path, &paths::short_hostname(), &home)?;
    let mut options =
        AgentOptions::from_config(paths::state_dir()?, config, paths::sessions_dir()?);

    if let Some(poll) = env_duration_ms(POLL_MS_ENV)? {
        options.poll_interval = poll;
    }
    if let Some(base) = env_duration_ms(BACKOFF_MS_ENV)? {
        options.backoff_base = base;
    }
    // 원격 resume이 transcript를 찾을 디렉터리입니다. Claude Code가 자기 설정을 두는
    // 곳과 같아야 합니다. 에이전트의 환경에 `CLAUDE_CONFIG_DIR`가 있으면 그 값이고,
    // 아니면 `~/.claude`입니다(설계 §8.3, docs/tasks/m3.md §7.2).
    options.claude_config_dir = Some(paths::claude_config_dir(&home));
    Ok(options)
}

/// 밀리초 단위의 환경 변수를 읽습니다. 없으면 `None`입니다. 쓸 수 없으면 오류입니다.
fn env_duration_ms(key: &str) -> Result<Option<Duration>> {
    let Some(raw) = std::env::var_os(key) else {
        return Ok(None);
    };
    let text = raw.to_string_lossy();
    let millis: u64 = text
        .trim()
        .parse()
        .with_context(|| format!("{key} must be a number of milliseconds, not {text:?}"))?;
    if millis == 0 {
        bail!("{key} must be at least 1");
    }
    Ok(Some(Duration::from_millis(millis)))
}
