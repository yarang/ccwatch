//! `ccwatch ls`: spool을 접어 로컬 세션 상태를 보여 줍니다.
//!
//! 1. `<state>/spool/*.jsonl`을 파일 이름 순서로 읽습니다(`YYYYMMDD`라 시간 순서).
//! 2. 줄을 봉투로 해석해 세션 id별로 감소기에 접습니다. 같은 파일 안에서는 `seq`
//!    순서로 접습니다.
//! 3. `waiting_input`이 오래된 세션을 `idle`로 보입니다.
//! 4. 끝나지 않은 세션 중 프로세스가 사라졌거나 pid가 재사용된 것을 `dead`로
//!    표시합니다.
//!
//! 상태 판정은 이 명령이 실행되는 순간의 프로세스 목록을 씁니다. 상주 에이전트와
//! 하트비트 대조는 M2의 일입니다.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Context;
use anyhow::Result;
use ccwatch_core::duration::format_age;
use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::state::SessionState;
use ccwatch_core::state::SessionView;
use ccwatch_core::state::apply;
use ccwatch_core::state::mark_dead;
use ccwatch_proc::proc_info;
use time::Duration;

use crate::paths;
use crate::table;

/// 표의 열 폭입니다. 마지막 `PROMPT` 열만 맞추지 않습니다.
///
/// 각 열은 가장 긴 값보다 한 글자 넓게 잡아 열 사이에 공백이 항상 남게 합니다.
const W_STATE: usize = 15;
const W_AGE: usize = 7;
const W_PID: usize = 7;
const W_NAME: usize = 44;
const W_TOOL: usize = 16;
const W_PROMPT: usize = 48;

/// 화면에 보이는 경고의 최대 줄 수입니다.
const MAX_WARNINGS: usize = 20;

/// `ls`의 선택지입니다.
#[derive(Debug, Clone, Copy)]
pub struct LsOptions {
    /// 끝난 세션도 보입니다.
    pub all: bool,
    /// `waiting_input`이 이 시간 이상 지나면 `idle`로 보입니다.
    pub idle_after: Duration,
    /// 세션 보기를 JSON 배열로 출력합니다.
    pub json: bool,
}

/// `pid`의 프로세스가 지금 있고, 시작 시각이 `proc_start`와 같은지 알려 줍니다.
///
/// 프로세스가 없거나 pid가 다른 프로세스에 재사용됐으면 `false`입니다.
fn is_same_process(pid: u32, proc_start: Option<Timestamp>) -> bool {
    let Some(info) = i32::try_from(pid).ok().and_then(proc_info) else {
        return false;
    };
    proc_start.is_none_or(|start| i64::try_from(info.start_unix_secs) == Ok(start.unix_timestamp()))
}

/// spool 디렉터리를 읽어 세션별 보기로 접습니다. 파일이 없으면 빈 결과입니다.
///
/// 해석하지 못하는 줄은 건너뛰고 경고로 남깁니다. 한 줄이 깨졌다고 나머지를
/// 버리지 않습니다.
fn load_sessions(spool_dir: &Path) -> Result<(BTreeMap<String, SessionView>, Vec<String>)> {
    let mut files: Vec<_> = match std::fs::read_dir(spool_dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
            .collect(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(err) => {
            return Err(err).with_context(|| format!("cannot list {}", spool_dir.display()));
        }
    };
    files.sort();

    let mut views = BTreeMap::new();
    let mut warnings = Vec::new();
    for file in &files {
        let text = std::fs::read_to_string(file)
            .with_context(|| format!("cannot read {}", file.display()))?;
        let mut envelopes = Vec::new();
        for (index, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Envelope>(line) {
                Ok(envelope) => envelopes.push(envelope),
                Err(err) => warnings.push(format!(
                    "{}:{}: skipping a malformed line ({err})",
                    file.display(),
                    index + 1
                )),
            }
        }
        envelopes.sort_by_key(|envelope| envelope.seq);
        for envelope in envelopes {
            let session_id = envelope.session_id.clone();
            let view = views
                .entry(session_id.clone())
                .or_insert_with(|| SessionView::new(session_id));
            apply(view, &envelope);
        }
    }
    Ok((views, warnings))
}

/// `hook-errors.log`의 마지막 줄을 알려 줍니다. 로그가 없거나 비어 있으면 `None`입니다.
fn last_hook_error(state_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(paths::hook_errors_log(state_dir)).ok()?;
    let last = text.lines().rev().find(|line| !line.trim().is_empty())?;
    Some(last.chars().take(200).collect())
}

/// `PROMPT` 열의 글입니다. 마지막 프롬프트 앞부분이고, 없으면 끝난 세션은 종료 사유입니다.
fn prompt_column(view: &SessionView) -> String {
    let text = match (&view.last_prompt_excerpt, &view.end_reason) {
        (Some(excerpt), _) => excerpt.clone(),
        (None, Some(reason)) => format!("ended: {reason}"),
        (None, None) => String::new(),
    };
    table::fit(&table::single_line(&text), W_PROMPT)
}

/// 표 한 행입니다.
fn row(view: &SessionView, now: Timestamp) -> String {
    let name_or_cwd = view
        .name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(&view.cwd);
    let age = now.as_offset_datetime() - view.last_event_at.as_offset_datetime();
    let pid = view.claude_pid.map(|pid| pid.to_string());
    format!(
        "{}{}{}{}{}{}",
        table::cell(Some(view.state.as_str()), W_STATE),
        table::cell(Some(&format_age(age)), W_AGE),
        table::cell(pid.as_deref(), W_PID),
        table::cell(Some(name_or_cwd), W_NAME),
        table::cell(view.last_tool.as_deref(), W_TOOL),
        prompt_column(view),
    )
}

fn print_table(rows: &[&SessionView], now: Timestamp) {
    if rows.is_empty() {
        println!("no sessions");
        return;
    }
    println!(
        "{}{}{}{}{}PROMPT",
        table::cell(Some("STATE"), W_STATE),
        table::cell(Some("AGE"), W_AGE),
        table::cell(Some("PID"), W_PID),
        table::cell(Some("NAME/CWD"), W_NAME),
        table::cell(Some("LAST TOOL"), W_TOOL),
    );
    for view in rows {
        println!("{}", row(view, now));
    }
}

fn print_json(rows: &[&SessionView]) -> Result<()> {
    let mut text = serde_json::to_string_pretty(rows).context("cannot serialize sessions")?;
    text.push('\n');
    print!("{text}");
    Ok(())
}

/// `ccwatch ls`의 본체입니다.
pub fn run(options: LsOptions) -> Result<()> {
    let state_dir = paths::state_dir()?;
    let (mut views, warnings) = load_sessions(&paths::spool_dir(&state_dir))?;
    let now = Timestamp::now();

    for view in views.values_mut() {
        // `idle`은 읽을 때 정합니다.
        view.state = view.effective_state(now, options.idle_after);
        // 끝나지 않은 세션 중 프로세스가 사라진 것을 `dead`로 표시합니다.
        if view.state != SessionState::Ended
            && let Some(pid) = view.claude_pid
            && !is_same_process(pid, view.proc_start)
        {
            mark_dead(view);
        }
    }

    let mut rows: Vec<&SessionView> = views
        .values()
        .filter(|view| options.all || view.state != SessionState::Ended)
        .collect();
    // 주의할 것부터: 상태 순서, 그 다음 최근 것부터.
    rows.sort_by(|a, b| {
        a.state
            .sort_rank()
            .cmp(&b.state.sort_rank())
            .then(b.last_event_at.cmp(&a.last_event_at))
            .then(a.session_id.cmp(&b.session_id))
    });

    for warning in warnings.iter().take(MAX_WARNINGS) {
        eprintln!("ccwatch: {warning}");
    }
    if warnings.len() > MAX_WARNINGS {
        eprintln!(
            "ccwatch: … and {} more warnings",
            warnings.len() - MAX_WARNINGS
        );
    }
    if let Some(last) = last_hook_error(&state_dir) {
        eprintln!("ccwatch: hooks reported errors; last one: {last}");
    }

    if options.json {
        print_json(&rows)
    } else {
        print_table(&rows, now);
        Ok(())
    }
}
