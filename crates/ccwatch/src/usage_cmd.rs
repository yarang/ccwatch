//! `ccwatch usage backfill` (M8 1단계, docs/tasks/m8.md §1.3).
//!
//! 과거 사용량을 한 번 채우는 명령입니다. 경로와 설정을 해석하는 일만 하고, 하는 일은
//! `ccwatch_agent::usage::backfill`에 있습니다.
//!
//! - `--since 30d`(기본 30일) 동안 바뀐 `~/.claude/projects/*/<세션 id>.jsonl`(와
//!   `*/subagents/*.jsonl`)를 읽어 묶음별 누계를 허브로 보냅니다. `CLAUDE_CONFIG_DIR`가
//!   있으면 그 아래를 봅니다.
//! - `--dry-run`은 읽기만 하고 보낼 묶음 수와 합계만 출력합니다. 파일 경로·파일
//!   이름·내용은 출력하지 않습니다. 허브 주소와 토큰도 필요 없습니다(네트워크를 쓰지
//!   않습니다).
//! - 다시 실행해도 결과가 같습니다. 허브는 같은 묶음을 덮어쓰기만 합니다.
//!
//! 출력은 stdout의 숫자 줄뿐입니다. 로그는 켜지 않습니다(`agent --check`와 같습니다).

use std::path::PathBuf;

use anyhow::Result;
use ccwatch_agent::usage::backfill;
use time::Duration;

use crate::paths;

/// `--since`의 기본 기간입니다(§1.3: 30일).
pub(crate) const DEFAULT_SINCE: &str = "30d";

/// `ccwatch usage backfill`의 인자입니다.
#[derive(Debug, Clone)]
pub(crate) struct BackfillArgs {
    /// 기기 설정 파일 경로입니다. `None`이면 `$CCWATCH_CONFIG` 또는
    /// `~/.config/ccwatch/config.toml`입니다.
    pub(crate) config: Option<PathBuf>,
    /// 이 기간 안에 수정된 기록 파일만 읽습니다.
    pub(crate) since: Duration,
    /// 보내지 않고 숫자만 출력합니다.
    pub(crate) dry_run: bool,
}

/// `--since`의 값을 읽습니다. `30d`, `12h`, `1w` 같은 시간 길이이고 0보다 커야 합니다.
pub(crate) fn parse_since(text: &str) -> Result<Duration, String> {
    let since = ccwatch_core::duration::parse_duration(text).map_err(|err| err.to_string())?;
    if since.is_zero() {
        return Err(format!(
            "--since must be longer than 0, not {text:?}; write it as 30d, 12h or 1w"
        ));
    }
    Ok(since)
}

/// `ccwatch usage backfill`. 결과는 stdout의 숫자 줄입니다.
pub(crate) fn backfill(args: BackfillArgs) -> Result<()> {
    let home = paths::home_dir()?;
    let config_path = match args.config {
        Some(path) => path,
        None => paths::config_path()?,
    };
    let config = crate::config_file::load(&config_path, &paths::short_hostname(), &home)?;
    let options = backfill::Options {
        projects_dir: paths::claude_config_dir(&home).join("projects"),
        since: args.since,
    };
    // `--dry-run`은 읽기만 합니다. 허브 주소와 토큰이 없어도 됩니다. 보내기까지 하려면
    // 그제야 둘이 필요합니다.
    let report = if args.dry_run {
        backfill::scan(options).map_err(anyhow::Error::new)?.report
    } else {
        let (host, client) = ccwatch_agent::connect(&config).map_err(anyhow::Error::new)?;
        backfill::run(&client, &host, options).map_err(anyhow::Error::new)?
    };
    print_report(&report);
    Ok(())
}

/// 숫자 줄을 출력합니다. 경로·파일 이름·내용은 없습니다.
fn print_report(report: &backfill::Report) {
    let counters = report.counters;
    println!(
        "sessions={} files={} rows={} responses={} skipped={} unreadable={}",
        report.sessions,
        report.files,
        report.rows,
        report.responses,
        report.skipped,
        report.unreadable
    );
    println!(
        "input={} output={} cache_creation={} cache_read={} thinking={} messages={} total={}",
        counters.input,
        counters.output,
        counters.cache_creation,
        counters.cache_read,
        counters.thinking,
        counters.messages,
        counters.total()
    );
    if report.sent {
        println!("sent batches={}", report.batches);
    } else {
        println!("dry-run: nothing was sent");
    }
}
