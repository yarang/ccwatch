//! `ccwatch usage backfill` (docs/tasks/m8.md §1.3): 지난 기간의 기록 파일을 한 번에
//! 읽어 허브로 보냅니다.
//!
//! 수집기가 올라가기 전의 사용량을 채우는 명령입니다. 하는 일은 수집기와 같습니다.
//! 기록 파일의 응답을 `message.id`로 한 번만 세어 모델·1시간 묶음으로 더합니다.
//! 다른 점은 상태 파일을 쓰지 않고 매번 파일을 처음부터 읽는 것입니다.
//!
//! - **찾는 파일**: `<CLAUDE_CONFIG_DIR 또는 ~/.claude>/projects/*/<세션 id>.jsonl`과
//!   그 옆의 `<세션 id>/subagents/*.jsonl` 가운데 `--since` 안에 수정된 것. 세션 id는
//!   파일 이름에서 얻고 세션 id 모양(`is_uuid_form`)이어야 합니다.
//! - **허브에 없는 세션**: 허브는 세션을 모르는 행도 저장합니다. 화면은 그런 세션을
//!   "(hub에 없는 세션)"으로 묶어 보입니다(2단계).
//! - **다시 실행해도 같습니다.** 행은 누계라 허브는 덮어쓰기만 합니다.
//! - **경로와 내용은 출력하지 않습니다.** [`Report`]에는 숫자만 있습니다.
//!   `--dry-run`은 읽기만 하고 보내지 않습니다(토큰도 허브 주소도 필요 없습니다).
//!
//! 읽지 못한 파일 하나가 명령 전체를 막지는 않습니다. 그 파일은 건너뛰고
//! [`Report::unreadable`]에 셉니다.

use std::path::Path;
use std::path::PathBuf;
use std::time::SystemTime;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::UsageCounters;
use ccwatch_core::wire::UsageRow;
use ccwatch_core::wire::is_uuid_form;
use ccwatch_core::wire::usage_batch_len;
use ccwatch_core::wire::usage_body;
use time::Duration;

use super::collect::transcript_files;
use super::tally::Tally;
use super::transcript;
use crate::client::HubClient;
use crate::error::AgentError;

/// 무엇을 읽을지 정합니다.
#[derive(Debug, Clone)]
pub struct Options {
    /// Claude Code의 `projects` 디렉터리입니다. `CLAUDE_CONFIG_DIR`이 있으면 그
    /// 아래, 아니면 `~/.claude/projects`입니다.
    pub projects_dir: PathBuf,
    /// 이 기간 안에 수정된 기록 파일만 읽습니다(기본 30일).
    pub since: Duration,
}

/// 읽은 것과 보낸 것을 세는 숫자들입니다. 경로·내용은 들어 있지 않습니다.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    /// 읽은 세션의 수입니다.
    pub sessions: usize,
    /// 읽은 기록 파일의 수입니다(본문과 서브에이전트 파일).
    pub files: usize,
    /// 만든 행(묶음)의 수입니다.
    pub rows: usize,
    /// 읽은 응답 줄의 수입니다(같은 응답의 반복 줄 포함).
    pub responses: usize,
    /// 건너뛴 줄의 수입니다(응답이 아닌 줄, 깨진 줄).
    pub skipped: usize,
    /// 읽지 못한 파일의 수입니다.
    pub unreadable: usize,
    /// 허브로 보낸 요청의 수입니다. 보내지 않았으면 0입니다.
    pub batches: usize,
    /// 보냈는지입니다. `--dry-run`이면 거짓입니다.
    pub sent: bool,
    /// 모든 행을 더한 누계입니다.
    pub counters: UsageCounters,
}

/// [`scan`]의 결과입니다. 보낼 행과 그 숫자들입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gathered {
    /// 묶음별 행입니다. 세션 id → 모델 → 출처 → 시각 차례입니다.
    pub rows: Vec<UsageRow>,
    /// 숫자들입니다. 보내기 전이라 `batches`는 0이고 `sent`는 거짓입니다.
    pub report: Report,
}

/// [`scan`]과 [`send`]를 한 번에 합니다. `ccwatch usage backfill`이 보내기까지 할 때
/// 부르는 끝점입니다.
///
/// 자신의 tokio 런타임을 만듭니다. 이 명령은 한 번뿐이라 가벼운 현재 스레드 런타임으로
/// 충분합니다. 읽기([`scan`])는 그 앞에서 그냥 돌립니다.
pub fn run(client: &HubClient, host: &str, options: Options) -> Result<Report, AgentError> {
    let gathered = scan(options)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(AgentError::Runtime)?;
    runtime.block_on(send(client, host, gathered))
}

/// 지난 기간의 기록 파일을 읽어 행을 만듭니다. 파일을 읽기만 하고 네트워크는 쓰지
/// 않습니다. 오래 걸릴 수 있어 호출자는 블로킹 풀에서 부릅니다.
pub fn scan(options: Options) -> Result<Gathered, AgentError> {
    let cutoff = SystemTime::now()
        .checked_sub(options.since.unsigned_abs())
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let mut gathered = Gathered {
        rows: Vec::new(),
        report: Report::default(),
    };
    let now = Timestamp::now();
    for (session_id, main) in candidates(&options.projects_dir)? {
        let files = transcript_files(&main)?;
        let mut recent = false;
        for (_, file) in &files {
            if modified(file)?.is_some_and(|at| at >= cutoff) {
                recent = true;
                break;
            }
        }
        if !recent {
            continue;
        }
        gathered.report.sessions += 1;
        let mut tally = Tally::default();
        for (_, file) in &files {
            match transcript::read(file, 0, now, &mut tally) {
                Ok(read) => {
                    gathered.report.files += 1;
                    gathered.report.responses += read.responses;
                    gathered.report.skipped += read.skipped;
                }
                Err(_) => gathered.report.unreadable += 1,
            }
        }
        for (bucket, counters) in tally.iter() {
            if let Ok(row) = UsageRow::new(
                session_id.as_str(),
                &bucket.model,
                bucket.source,
                &bucket.bucket,
                *counters,
            ) {
                gathered.report.counters = gathered.report.counters.saturating_add(*counters);
                gathered.report.rows += 1;
                gathered.rows.push(row);
            }
        }
    }
    Ok(gathered)
}

/// [`scan`]이 만든 행을 허브로 보냅니다. 한 번에 상한까지씩 나누어 보냅니다.
///
/// 보내다 실패하면 그때까지 보낸 것은 허브에 남고 `Err`입니다. 다시 실행하면
/// 같은 행을 다시 보내므로(덮어쓰기) 이어서 채워집니다.
pub async fn send(
    client: &HubClient,
    host: &str,
    gathered: Gathered,
) -> Result<Report, AgentError> {
    let Gathered { rows, mut report } = gathered;
    report.rows = rows.len();
    let mut rest = rows.as_slice();
    while !rest.is_empty() {
        let len = usage_batch_len(rest);
        let (batch, left) = rest.split_at(len);
        let body = usage_body(host, batch)?;
        client.usage(body).await?;
        report.batches += 1;
        rest = left;
    }
    report.sent = true;
    Ok(report)
}

/// 읽을 세션들입니다: (세션 id, 본문 기록 파일). 차례는 정해져 있어 다시 실행해도
/// 같습니다.
///
/// `projects/` 아래의 각 디렉터리에서 `.jsonl`으로 끝나는 보통 파일 가운데 이름이
/// 세션 id 모양인 것만입니다. `projects/`가 없으면 빈 목록입니다(아직 Claude Code를
/// 한 번도 돌리지 않은 기기의 정상적인 모습입니다).
fn candidates(projects_dir: &Path) -> Result<Vec<(String, PathBuf)>, AgentError> {
    let entries = match std::fs::read_dir(projects_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(AgentError::fs(
                "list the Claude Code projects dir",
                projects_dir,
                err,
            ));
        }
    };
    let mut found = Vec::new();
    let mut names: Vec<PathBuf> = entries
        .map(|entry| {
            entry.map(|entry| entry.path()).map_err(|err| {
                AgentError::fs("list the Claude Code projects dir", projects_dir, err)
            })
        })
        .collect::<Result<_, _>>()?;
    names.sort();
    for project in names {
        if !project.is_dir() {
            continue;
        }
        let entries = std::fs::read_dir(&project)
            .map_err(|err| AgentError::fs("list the Claude Code project dir", &project, err))?;
        let mut mains: Vec<PathBuf> = entries
            .map(|entry| {
                entry.map(|entry| entry.path()).map_err(|err| {
                    AgentError::fs("list the Claude Code project dir", &project, err)
                })
            })
            .collect::<Result<_, _>>()?;
        mains.sort();
        for main in mains {
            if !main.is_file() || main.extension().is_none_or(|ext| ext != "jsonl") {
                continue;
            }
            if let Some(session_id) = main.file_stem().and_then(|stem| stem.to_str())
                && is_uuid_form(session_id)
            {
                found.push((session_id.to_owned(), main));
            }
        }
    }
    Ok(found)
}

/// 파일의 수정 시각입니다. 읽을 수 없으면 `None`입니다.
fn modified(path: &Path) -> Result<Option<SystemTime>, AgentError> {
    match std::fs::metadata(path) {
        Ok(meta) => Ok(meta.modified().ok()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(AgentError::fs("read the mtime of", path, err)),
    }
}
