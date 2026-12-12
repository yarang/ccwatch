//! `ccwatch hook`: stdin의 JSON 하나를 읽어 spool에 한 줄로 덧붙입니다.
//!
//! 반드시 지킬 것(설계 §4).
//!
//! - stdout이나 stderr에 **아무것도** 쓰지 않습니다. SessionStart·UserPromptSubmit
//!   hook의 stdout은 Claude 컨텍스트에 들어갑니다.
//! - 어떤 경우에도 exit 0입니다. 오류는 `<state>/hook-errors.log`에만 남깁니다.
//! - 자식 프로세스를 만들지 않고 네트워크도 쓰지 않습니다.
//!
//! 오류 로그에는 페이로드 내용을 적지 않습니다. 페이로드에는 비밀값이 섞일 수
//! 있기 때문입니다. 오류 종류와 위치만 적습니다.
//!
//! M8 1단계부터 hook은 페이로드의 `transcript_path`(기록 파일 경로)를
//! `<state>/usage/paths/<세션 id>`에 적습니다. 설정 `[agent] usage`가 켜져 있을 때만
//! 씁니다. 경로는 기기 안에만 남고 봉투에는 들어가지 않습니다. 에이전트의 수집기가
//! 그 경로의 기록 파일을 읽어 토큰 수의 누계만 허브로 보냅니다.
//!
//! M9 2단계부터 hook은 봉투에 이 세션을 띄운 세션의 프로세스와 진입점도 적습니다.
//! 부모 사슬을 올라가 가장 가까운 `claude`(자기 프로세스)를 찾은 뒤 더 올라가 다음으로
//! 만나는 `claude`의 pid와 시작 시각을 `parent_claude_pid`·`parent_proc_start`에 넣고
//! (`ccwatch_proc::find_claude_chain`), 환경 변수 `CLAUDE_CODE_ENTRYPOINT`에서 읽은
//! 짧은 식별자를 `entrypoint`에 넣습니다. 없으면 `null`입니다. 허브는 부모 프로세스로
//! 같은 기기의 부모 세션을 찾아 `sessions.parent_session_id`를 채우고, `entrypoint`로
//! 하트비트 전의 짧은 `claude -p`도 `headless`로 구분합니다. 기기 밖으로 나가는 새
//! 정보는 정수 하나, 시각 하나, 32자 이하의 짧은 식별자 하나뿐입니다.

use std::fs::File;
use std::fs::OpenOptions;
use std::io::IsTerminal;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;
use std::panic::set_hook;
use std::panic::take_hook;
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use anyhow::Result;
use anyhow::anyhow;
use anyhow::bail;
use ccwatch_core::config::Config;
use ccwatch_core::config::glob_literal_prefix;
use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::EnvelopeContext;
use ccwatch_core::envelope::MAX_LINE_BYTES;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::envelope::build_envelope;
use ccwatch_core::envelope::sanitize_entrypoint;
use ccwatch_proc::ClaudeChain;
use ccwatch_proc::ProcInfo;
use ccwatch_proc::find_claude_chain;
use serde_json::Value;

use crate::paths;

/// stdin으로 읽는 페이로드의 최대 크기입니다.
///
/// `tool_response`가 큰 PostToolUse 페이로드를 위해 넉넉히 잡았습니다. 이보다
/// 크면 끝없는 입력에 매달리지 않도록 오류로 처리합니다.
const MAX_STDIN_BYTES: usize = 64 * 1024 * 1024;

/// 오류 로그 한 줄의 최대 길이(유니코드 스칼라 값 개수)입니다.
const MAX_LOG_LINE_CHARS: usize = 400;

/// 오류 로그가 이 크기를 넘으면 `.1`로 돌립니다.
const MAX_LOG_BYTES: u64 = 1024 * 1024;

/// Claude Code가 hook 프로세스 환경에 넣어 주는 진입점 환경 변수입니다.
const ENTRYPOINT_ENV: &str = "CLAUDE_CODE_ENTRYPOINT";

/// `ccwatch hook`의 끝점입니다. 항상 exit 0입니다.
pub fn run() -> ExitCode {
    run_guarded(paths::state_dir(), process_one);
    ExitCode::SUCCESS
}

/// hook 로직을 실행하되, 오류와 panic을 삼키고 로그에만 남깁니다. 성공하면 `true`입니다.
///
/// `state_dir`을 못 정하면 로그도 못 남깁니다. 그래도 조용히 끝납니다.
///
/// panic이 나도 stderr에 글자를 쓰지 않도록, 실행 동안 panic hook을 기본 글자
/// 출력 대신 오류 로그로 보내는 hook으로 바꿉니다.
fn run_guarded(state_dir: Result<PathBuf>, logic: impl FnOnce(&Path) -> Result<()>) -> bool {
    let log_dir = state_dir.as_deref().ok();

    let previous = take_hook();
    let hook_log_dir = log_dir.map(Path::to_path_buf);
    set_hook(Box::new(move |info| {
        if let Some(dir) = &hook_log_dir {
            let _ = append_error_log(dir, &format!("panic: {info}"));
        }
    }));

    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let state_dir = state_dir
            .as_deref()
            .map_err(|err| anyhow!("cannot locate the state dir: {err:#}"))?;
        logic(state_dir)
    }));

    set_hook(previous);

    let failure = match &outcome {
        Ok(Ok(())) => return true,
        Ok(Err(err)) => format!("{err:#}"),
        // panic 메시지는 panic hook가 이미 로그에 썼습니다.
        Err(_) => return false,
    };
    if let Some(dir) = log_dir {
        let _ = append_error_log(dir, &failure);
    }
    false
}

/// 환경 변수 조회에서 `CLAUDE_CODE_ENTRYPOINT`를 읽어 봉투에 넣을 값으로 다듬습니다.
///
/// 앞뒤 공백을 떼고 비어 있거나 `[A-Za-z0-9._-]` 밖의 글자가 있으면 버리며, 32자를
/// 넘으면 앞 32자만 남깁니다([`sanitize_entrypoint`]). 조회 함수를 주입받아 실제
/// 프로세스 환경을 건드리지 않고 시험합니다.
fn entrypoint_from_env(lookup: impl FnOnce(&str) -> Option<String>) -> Option<String> {
    lookup(ENTRYPOINT_ENV).and_then(|value| sanitize_entrypoint(&value))
}

/// hook이 받은 페이로드·설정·프로세스 사슬·환경 변수 조회로 봉투 하나를 만듭니다.
///
/// 환경 변수 조회를 주입받아 실제 프로세스 환경을 건드리지 않고 시험합니다.
fn build_hook_envelope(
    raw: &Value,
    config: &Config,
    chain: Option<ClaudeChain>,
    lookup_env: impl FnOnce(&str) -> Option<String>,
) -> Result<Envelope> {
    // M9 2단계: 가장 가까운 `claude`(이 세션의 프로세스)와 그 위의 다음 `claude`(이 세션을
    // 띄운 세션의 프로세스)를 찾고, 환경 변수에서 진입점도 읽습니다. 기기 밖으로 나가는
    // 것은 pid, 시작 시각, 짧은 식별자뿐입니다. 못 찾은 것은 `null`입니다.
    let identify = |(pid, info): (i32, ProcInfo)| {
        (
            u32::try_from(pid).ok(),
            i64::try_from(info.start_unix_secs)
                .ok()
                .and_then(Timestamp::from_unix_secs),
        )
    };
    let ((claude_pid, proc_start), (parent_claude_pid, parent_proc_start)) = match chain {
        Some(chain) => (
            identify(chain.own),
            chain.parent.map_or((None, None), identify),
        ),
        None => ((None, None), (None, None)),
    };
    let entrypoint = entrypoint_from_env(lookup_env);

    // `cwd` 그대로가 `redact_paths`에 걸리는지를 먼저 봐 둡니다. 봉투를 만들면
    // 걸린 경우 `cwd`가 줄어들어 원래 경로를 잃습니다.
    let cwd = string_field_of(raw, "cwd").unwrap_or_default().to_owned();
    let given_cwd_is_private = config.is_private_cwd(&cwd);

    let mut envelope = build_envelope(
        raw,
        &EnvelopeContext {
            host: &config.host,
            // `seq`와 `ts`는 락 안에서 정해서 봉투에 덮어씁니다.
            seq: 0,
            ts: Timestamp::now(),
            claude_pid,
            proc_start,
            parent_claude_pid,
            parent_proc_start,
            entrypoint: entrypoint.as_deref(),
            config,
        },
    )?;
    // M2 §6: `cwd` 그대로는 걸리지 않아도 실제 경로가 걸리면 가립니다. `~/working`이
    // 다른 볼륨으로 연결된 Mac에서 설정을 실제 경로로 적었을 때입니다.
    if !given_cwd_is_private
        && let Some(real) = real_path(&cwd)
        && config.is_private_cwd(&real.to_string_lossy())
    {
        config.redact_envelope(&mut envelope);
    }
    Ok(envelope)
}

/// hook의 실제 작업입니다. `state/spool` 디렉터리가 없으면 만듭니다.
fn process_one(state_dir: &Path) -> Result<()> {
    let raw = read_stdin_json()?;
    let mut config = load_config()?;
    // M2 §6: 패턴을 실제 경로(심볼릭 링크를 푼 경로)로 하나 더 둡니다. Claude Code가
    // 보고하는 `cwd`가 실제 경로일 수 있기 때문입니다.
    add_real_path_patterns(&mut config)?;
    let spool_dir = paths::spool_dir(state_dir);
    std::fs::create_dir_all(&spool_dir)
        .with_context(|| format!("cannot create spool dir {}", spool_dir.display()))?;

    let mut envelope = build_hook_envelope(&raw, &config, find_claude_chain(), |name| {
        std::env::var(name).ok()
    })?;
    append_with_seq(state_dir, &spool_dir, &mut envelope)?;
    // M8: 토큰 사용량 수집이 켜져 있으면 기록 파일의 경로를 기기 안의 파일에만 남깁니다.
    if config.agent.usage {
        record_transcript_path(state_dir, &raw, &envelope)?;
    }
    Ok(())
}

/// 토큰 사용량 수집(M8)을 위해 기록 파일의 경로를 기기 안에만 남깁니다.
///
/// `transcript_path`는 **봉투에 들어가지 않습니다**(`ccwatch_core::filter`의 버리는
/// 필드 그대로). 대신 `<state>/usage/paths/<세션 id>`에 적어 에이전트의 수집기
/// (`ccwatch_agent::usage`)가 읽게 합니다. 파일을 만들고 바꾸는 일뿐이라 hook 규칙
/// (네트워크 없음, 자식 프로세스 없음, 출력 없음)을 그대로 지킵니다.
///
/// 쓸 수 있는 모양일 때만 씁니다. 경로는 절대 경로에 `.jsonl`로 끝나야 하고, 세션 id는
/// 세션 id 모양(`is_uuid_form`)이라 그대로 파일 이름이 됩니다. 이미 같은 경로가
/// 적혀 있으면 쓰지 않습니다.
fn record_transcript_path(state_dir: &Path, raw: &Value, envelope: &Envelope) -> Result<()> {
    let Some(path) = string_field_of(raw, "transcript_path") else {
        return Ok(());
    };
    ccwatch_agent::usage::paths::record(state_dir, &envelope.session_id, path)
        .map_err(anyhow::Error::new)?;
    Ok(())
}

/// 페이로드의 문자열 필드입니다. 없거나 문자열이 아니면 빈 글자입니다.
fn string_field_of<'a>(raw: &'a Value, key: &str) -> Option<&'a str> {
    raw.get(key).and_then(Value::as_str)
}

/// `path`의 실제 경로입니다. 심볼릭 링크를 풉니다. 비어 있거나 풀 수 없으면 `None`입니다.
///
/// 풀 수 없는 경우는 그냥 넘어갑니다. 세션의 `cwd`가 지워졌을 수도 있고, 이 일은
/// 가림 처리를 **더**하는 것이므로 못 하면 M0의 동작이 그대로 남습니다.
fn real_path(path: &str) -> Option<PathBuf> {
    if path.is_empty() {
        return None;
    }
    std::fs::canonicalize(path).ok()
}

/// `redact_paths`의 패턴 가운데 글자 그대로 적은 앞부분이 다른 곳을 가리키면
/// (심볼릭 링크) 실제 경로로 쓴 패턴을 더합니다(M2 §6).
///
/// 홈이나 `~/working`이 `/Volumes/ExtDisk2/…`처럼 외장 볼륨으로 연결돼 있으면, Claude Code가 보고하는
/// `cwd`가 실제 경로로 올 수 있습니다. `~/working/…`로 적은 패턴은 그대로는 그
/// 경로와 맞지 않아 가림 처리가 일어나지 않습니다. 패턴의 글자 그대로 앞부분을
/// `canonicalize`해 같은 패턴을 하나 더 두면 어느 쪽으로 적어도 걸립니다.
///
/// glob 글자는 건드리지 않습니다. 실제 경로에 glob 글자가 있으면 이스케이프합니다.
fn add_real_path_patterns(config: &mut Config) -> Result<()> {
    let mut extra = Vec::new();
    for pattern in config.redact_paths.clone() {
        let literal = glob_literal_prefix(&pattern);
        let rest = &pattern[literal.len()..];
        let trimmed = literal.trim_end_matches('/');
        let Some(real) = real_pattern_prefix(trimmed) else {
            continue;
        };
        if real == trimmed {
            continue;
        }
        // 글자 그대로의 부분이 `/`로 끝났으면 그 구분자를 되살립니다(`canonicalize`는
        // 끝의 `/`를 뗍니다). glob 부분은 그대로 이어 붙입니다. 글자 그대로의 부분이
        // 디렉터리라면 glob 부분은 그 뒤에 오고(`…/secret` + `/**`), 이름 가운데서
        // 잘렸다면 이름의 나머지로 시작합니다(`…/secret_` + `*/**`).
        let separator = if literal.ends_with('/') && real != "/" {
            "/"
        } else {
            ""
        };
        extra.push(format!("{}{separator}{}", escape_glob(&real), rest));
    }
    config
        .add_redact_patterns(extra)
        .context("cannot use redact_paths against the real path of the session cwd")
}

/// 글자 그대로의 앞부분 `trimmed`(끝의 `/`는 없습니다)이 가리키는 실제 경로입니다.
/// 끝에 `/`가 없습니다.
///
/// - `trimmed` 전체가 경로에 있으면(예: `…/secret`) 그것의 실제 경로입니다.
/// - glob 글자 앞에서 잘린 이름일 수 있습니다(예: `…/secret_`). 앞의 디렉터리를
///   풀고 잘린 이름을 다시 붙입니다.
/// - 비어 있거나(루트) 상대 경로이거나 풀 수 없으면 `None`입니다.
fn real_pattern_prefix(trimmed: &str) -> Option<String> {
    if trimmed.is_empty() {
        return None;
    }
    if let Some(real) = real_path(trimmed) {
        return Some(real.to_string_lossy().into_owned());
    }
    let (dir, tail) = trimmed.rsplit_once('/')?;
    let dir = if dir.is_empty() { "/" } else { dir };
    let real_dir = real_path(dir)?;
    Some(format!("{}/{}", real_dir.display(), tail))
}

/// glob 글자를 이스케이프합니다. 실제 경로의 이름에 `*` 따위가 들어 있어도 글자
/// 그대로 맞게 합니다.
fn escape_glob(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '*' | '?' | '[' | '\\') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// stdin 전체를 읽어 JSON으로 해석합니다.
fn read_stdin_json() -> Result<Value> {
    let stdin = std::io::stdin().lock();
    if stdin.is_terminal() {
        // 터미널에서 그냥 실행하면 EOF를 기다리며 매달립니다.
        bail!("no hook payload: stdin is a terminal (pipe JSON into `ccwatch hook`)");
    }
    let mut input = Vec::new();
    stdin
        .take(MAX_STDIN_BYTES as u64 + 1)
        .read_to_end(&mut input)
        .context("cannot read hook payload from stdin")?;
    if input.len() > MAX_STDIN_BYTES {
        bail!("hook payload exceeds {MAX_STDIN_BYTES} bytes");
    }
    serde_json::from_slice(&input).context("hook payload is not valid JSON")
}

/// 설정 파일을 읽습니다. `ccwatch agent`와 같은 규칙입니다([`crate::config_file`]).
fn load_config() -> Result<Config> {
    crate::config_file::load(
        &paths::config_path()?,
        &paths::short_hostname(),
        &paths::home_dir()?,
    )
}

/// `flock`으로 잠근 파일입니다. drop하면 잠금이 풀립니다.
struct Locked(File);

impl Locked {
    /// 파일을 여럿이 같이 쓸 때 쓰는 배타 잠금입니다.
    fn exclusive(file: File) -> Result<Self> {
        // SAFETY: `flock`에는 열린 fd가 필요하고 `file`이 그 fd입니다.
        let status = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        if status != 0 {
            return Err(anyhow::Error::new(std::io::Error::last_os_error()))
                .context("cannot lock the seq file");
        }
        Ok(Self(file))
    }

    /// 배정한 일련 번호를 락 안에서 파일에 반영합니다.
    fn write_counter(&mut self, seq: u64) -> Result<()> {
        self.0.seek(SeekFrom::Start(0))?;
        self.0.set_len(0)?;
        self.0.write_all(seq.to_string().as_bytes())?;
        Ok(())
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        // SAFETY: `flock`에는 열린 fd가 필요하고 `file`이 그 fd입니다.
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

/// 일련 번호를 배정하고 봉투를 spool에 한 줄로 덧붙입니다.
///
/// 순서가 중요합니다. 배정과 덧붙이기를 **같은 배타 잠금 안에서** 하면 spool의
/// 줄 순서가 `seq` 순서와 같아집니다. `ts`도 그 안에서 다시 재서 봉투에
/// 넣습니다. 그래야 자정을 걸친 두 hook이 날짜가 다른 파일에 `seq`와 반대로
/// 쓰이는 일이 없습니다.
///
/// - 일련 번호는 `<state>/seq`에서 받습니다. 1부터 시작합니다.
/// - spool 파일은 `<state>/spool/<YYYYMMDD UTC>.jsonl`입니다.
/// - `O_APPEND`로 열고 `write`를 **한 번**만 불러 줄 전체(개행 포함)를 씁니다.
fn append_with_seq(state_dir: &Path, spool_dir: &Path, envelope: &mut Envelope) -> Result<()> {
    let seq_path = state_dir.join("seq");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&seq_path)
        .with_context(|| format!("cannot open {}", seq_path.display()))?;
    let mut seq_file = Locked::exclusive(file)?;

    let mut current = String::new();
    seq_file.0.read_to_string(&mut current)?;
    let current = parse_counter(&current).with_context(|| {
        format!(
            "cannot read the seq counter from {}; delete the file to restart from 1",
            seq_path.display()
        )
    })?;
    let seq = current
        .checked_add(1)
        .context("the seq counter is exhausted")?;
    seq_file.write_counter(seq)?;

    envelope.seq = seq;
    envelope.ts = Timestamp::now();
    // 개행까지 더한 기록이 4 KiB **미만**이어야 하므로 본문은 그보다 한 바이트
    // 작아야 합니다.
    let line_limit = MAX_LINE_BYTES - 1;
    let line = envelope.fit_to_line(line_limit)?;
    if line.len() >= line_limit {
        bail!(
            "envelope line is {} bytes with the newline; limit is {}",
            line.len() + 1,
            MAX_LINE_BYTES
        );
    }
    let spool_path = spool_dir.join(format!("{}.jsonl", envelope.ts.utc_date_compact()));
    let mut spool = OpenOptions::new()
        .append(true)
        .create(true)
        .open(&spool_path)
        .with_context(|| format!("cannot open spool file {}", spool_path.display()))?;

    let mut record = line.into_bytes();
    record.push(b'\n');
    let written = spool.write(&record)?;
    if written != record.len() {
        bail!(
            "short write to {}: {} of {} bytes",
            spool_path.display(),
            written,
            record.len()
        );
    }
    Ok(())
}

/// seq 파일 내용을 숫자로 읽습니다. 빈 파일은 0입니다.
///
/// 숫자가 아닌 내용은 오류입니다. 거기서 1부터 다시 세면 예전 줄과 번호가 겹쳐
/// 나중에 허브가 진짜 이벤트를 중복으로 버릴 수 있습니다.
fn parse_counter(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return Some(0);
    }
    text.parse().ok()
}

/// `<state>/hook-errors.log`에 오류 한 줄을 덧붙입니다.
///
/// 줄은 `<RFC 3339 시각> <한 줄 메시지>`입니다. 최선을 다하는 작업이라 호출자는
/// 실패를 무시합니다.
fn append_error_log(state_dir: &Path, message: &str) -> Result<()> {
    std::fs::create_dir_all(state_dir)
        .with_context(|| format!("cannot create state dir {}", state_dir.display()))?;
    let path = paths::hook_errors_log(state_dir);
    rotate_if_large(&path)?;
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(&path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    let line: String = format!("{} {}", Timestamp::now(), flatten_line(message))
        .chars()
        .take(MAX_LOG_LINE_CHARS)
        .collect();
    writeln!(file, "{line}")?;
    Ok(())
}

/// 오류 로그가 [`MAX_LOG_BYTES`]를 넘었으면 `.1`로 이름을 바꿉니다.
///
/// 예전 로그 하나만 남깁니다. hook 오류는 원인을 고치면 그만이므로 긴 이력이
/// 필요하지 않습니다.
fn rotate_if_large(path: &Path) -> Result<()> {
    let size = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    if size < MAX_LOG_BYTES {
        return Ok(());
    }
    let rotated = PathBuf::from(format!("{}.1", path.display()));
    std::fs::rename(path, rotated)?;
    Ok(())
}

/// 줄바꿈과 탭을 공백으로 바꾸고 다른 제어 문자도 공백으로 바꿉니다.
///
/// 오류 메시지가 로그 한 줄에만 남게 하고, 터미널 제어 문자가 섞여 들어가지
/// 않게 합니다.
fn flatten_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// 이 환경 변수가 있으면 현재 프로세스가 "panic을 일으키는 자식"입니다.
    /// 값은 오류 로그를 받을 state 디렉터리입니다.
    const PANIC_CHILD_ENV: &str = "CCWATCH_TEST_PANIC_CHILD";

    /// panic hook은 프로세스 전역 상태입니다. `run_guarded`를 부르는 테스트끼리
    /// 서로의 hook을 밟지 않도록 돌아가며 실행합니다.
    static GUARD_LOCK: Mutex<()> = Mutex::new(());

    fn take_guard_lock() -> std::sync::MutexGuard<'static, ()> {
        GUARD_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn log_text(dir: &Path) -> String {
        std::fs::read_to_string(paths::hook_errors_log(dir)).expect("error log exists")
    }

    #[test]
    fn counter_parsing() {
        assert_eq!(parse_counter(""), Some(0));
        assert_eq!(parse_counter("  \n"), Some(0));
        assert_eq!(parse_counter("41\n"), Some(41));
        assert_eq!(parse_counter("18446744073709551615"), Some(u64::MAX));
        // 숫자가 아닌 내용은 거절합니다. 조용히 1부터 다시 세면 번호가 겹칩니다.
        assert_eq!(parse_counter("abc"), None);
        assert_eq!(parse_counter("-1"), None);
        assert_eq!(parse_counter("12 34"), None);
    }

    #[test]
    fn messages_become_one_line_without_control_characters() {
        assert_eq!(flatten_line("a\nb\tc\r\nd\u{1b}[0m"), "a b c  d [0m");
        assert_eq!(flatten_line("그대로"), "그대로");
    }

    #[test]
    fn guard_logs_errors_and_reports_failure() {
        let _serialized = take_guard_lock();
        let dir = tempfile::tempdir().expect("temp dir");
        let state = || Ok(dir.path().to_path_buf());

        assert!(!run_guarded(state(), |_| bail!("disk is full")));
        let log = log_text(dir.path());
        assert!(log.contains("disk is full"), "{log}");
        assert!(log.lines().count() == 1 && log.ends_with('\n'), "{log}");

        assert!(run_guarded(state(), |_| Ok(())));
        assert_eq!(
            log_text(dir.path()).lines().count(),
            1,
            "success must not log"
        );
    }

    #[test]
    fn guard_swallows_panics_and_logs_them() {
        let _serialized = take_guard_lock();
        let dir = tempfile::tempdir().expect("temp dir");
        let ok = run_guarded(Ok(dir.path().to_path_buf()), |_| {
            panic!("deliberate test panic")
        });
        assert!(!ok);
        let log = log_text(dir.path());
        assert!(
            log.contains("panic:") && log.contains("deliberate test panic"),
            "{log}"
        );
        assert_eq!(
            log.lines().count(),
            1,
            "panic must log exactly one line: {log}"
        );
    }

    #[test]
    fn guard_copes_with_unknown_state_dir() {
        let _serialized = take_guard_lock();
        let ok = run_guarded(Err(anyhow!("no home")), |_| panic!("must not run"));
        assert!(!ok);
    }

    /// panic이 나도 프로세스는 exit 0이고 stderr에 아무것도 쓰지 않는지 확인합니다.
    ///
    /// 같은 테스트 바이너리를 자식 프로세스로 띄워 확인합니다(`--nocapture`라 기본
    /// panic hook이라면 글자가 stderr에 나왔을 것입니다).
    #[test]
    fn panicking_hook_process_stays_silent() {
        if let Some(state) = std::env::var_os(PANIC_CHILD_ENV) {
            let ok = run_guarded(Ok(PathBuf::from(state)), |_| {
                panic!("deliberate child panic")
            });
            assert!(!ok);
            return;
        }

        let dir = tempfile::tempdir().expect("temp dir");
        let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "hook::tests::panicking_hook_process_stays_silent",
                "--nocapture",
            ])
            .env(PANIC_CHILD_ENV, dir.path())
            .output()
            .expect("spawn child");
        assert!(
            output.status.success(),
            "child must exit 0; stderr: {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.stderr.is_empty(),
            "stderr must stay empty: {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
        let log = log_text(dir.path());
        assert!(log.contains("deliberate child panic"), "{log}");
    }

    #[test]
    fn error_log_rotates_when_large() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = paths::hook_errors_log(dir.path());
        std::fs::write(&path, "x".repeat(16)).expect("seed log");
        assert!(rotate_if_large(&path).is_ok());
        assert!(path.exists(), "small log is kept");

        let big = "x".repeat(usize::try_from(MAX_LOG_BYTES).expect("fits") + 1);
        std::fs::write(&path, big).expect("seed big log");
        rotate_if_large(&path).expect("rotate");
        assert!(!path.exists(), "big log is rotated away");
        assert!(PathBuf::from(format!("{}.1", path.display())).exists());
    }

    #[test]
    fn glob_characters_in_a_real_path_are_escaped() {
        assert_eq!(escape_glob("/plain/path"), "/plain/path");
        // `]`는 짝이 없으면 글자 그대로라 이스케이프하지 않습니다.
        assert_eq!(escape_glob("/a[1]/b*c?d\\e"), "/a\\[1]/b\\*c\\?d\\\\e");
    }

    #[test]
    fn a_missing_or_relative_prefix_has_no_real_path() {
        assert_eq!(real_path(""), None);
        assert_eq!(real_path("/nonexistent/ccwatch-prefix/"), None);
        assert_eq!(real_pattern_prefix("relative/dir"), None);
        assert_eq!(real_pattern_prefix(""), None);
    }

    /// 심볼릭 링크를 낀 임시 디렉터리입니다. `link`가 `data`를 가리킵니다.
    #[cfg(unix)]
    fn linked_dir() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().expect("temp dir");
        let data = dir.path().join("data");
        std::fs::create_dir_all(data.join("secret/ax")).expect("secret dir");
        std::fs::create_dir_all(data.join("secret_x")).expect("sibling dir");
        std::fs::create_dir_all(data.join("public")).expect("public dir");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&data, &link).expect("symlink");
        let physical = std::fs::canonicalize(&data).expect("the physical path");
        (dir, link, physical)
    }

    #[cfg(unix)]
    #[test]
    fn real_path_patterns_follow_a_symlinked_directory() {
        let (dir, link, physical) = linked_dir();
        let mut config = Config::from_toml(
            &format!(
                "redact_paths = ['{}/link/secret/**', '{}/link/secret_*/**', '/nonexistent/ccwatch/**', 'relative/**', '{}']",
                dir.path().display(),
                dir.path().display(),
                link.display()
            ),
            "mac-a",
            "/nonexistent/home",
        )
        .expect("valid config");

        // 사용자가 적은 목록은 그대로입니다.
        assert_eq!(config.redact_paths.len(), 5);
        let text = |path: &Path| path.to_string_lossy().into_owned();
        // 링크로 적은 경로는 패턴을 더하기 전에도 걸립니다(M0 동작).
        let via_link = link.join("secret/ax/report");
        assert!(
            config.is_private_cwd(&text(&via_link)),
            "{}",
            via_link.display()
        );
        // 실제 경로로 온 `cwd`는 패턴을 더하기 전에는 걸리지 않습니다.
        let real_cwd = physical.join("secret/ax/report");
        assert!(
            !config.is_private_cwd(&text(&real_cwd)) || real_cwd.starts_with(&link),
            "{}",
            real_cwd.display()
        );
        add_real_path_patterns(&mut config).expect("the patterns stay valid");

        // 링크로 적은 경로도, 실제 경로로 온 `cwd`도 걸립니다.
        for cwd in [
            link.join("secret/ax/report"),
            physical.join("secret/ax/report"),
            physical.join("secret"),
            link.join("secret_x/one"),
            physical.join("secret_x/one"),
            physical.clone(),
        ] {
            assert!(config.is_private_cwd(&text(&cwd)), "{}", cwd.display());
        }
        // 걸리면 안 되는 곳입니다. (`secret_y`는 `secret_*`에 걸리는 이름이라 쓰지
        // 않습니다.)
        for cwd in [
            physical.join("public/x"),
            physical.join("other/x"),
            physical.join("secret-other"),
        ] {
            assert!(!config.is_private_cwd(&text(&cwd)), "{}", cwd.display());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_pattern_without_a_symlink_is_not_duplicated() {
        let (_dir, _link, physical) = linked_dir();
        let mut config = Config::from_toml(
            &format!(
                "redact_paths = ['{}/**']",
                physical.join("secret").display()
            ),
            "mac-a",
            "/nonexistent/home",
        )
        .expect("valid config");
        // 실제 경로로 적은 패턴은 더할 것이 없습니다. 풀어도 같기 때문입니다.
        let before = config.is_private_cwd(&physical.join("secret/ax").to_string_lossy());
        add_real_path_patterns(&mut config).expect("valid");
        assert_eq!(
            config.is_private_cwd(&physical.join("secret/ax").to_string_lossy()),
            before
        );
        assert!(!config.is_private_cwd(&physical.join("public").to_string_lossy()));
    }

    #[test]
    fn entrypoint_lookup_reads_and_sanitizes_without_touching_process_env() {
        let mut queried = None;
        let got = entrypoint_from_env(|name| {
            queried = Some(name.to_owned());
            Some("  sdk-cli \n".to_owned())
        });
        assert_eq!(queried.as_deref(), Some("CLAUDE_CODE_ENTRYPOINT"));
        assert_eq!(got.as_deref(), Some("sdk-cli"));

        for (raw, expected) in [
            (None, None),
            (Some(""), None),
            (Some("   \t"), None),
            (Some("claude-desktop"), Some("claude-desktop")),
            (Some("cli"), Some("cli")),
            (Some("claude-vscode"), Some("claude-vscode")),
            (Some("bad value"), None),
            (Some("bad/value"), None),
            (Some("한글"), None),
        ] {
            let value = entrypoint_from_env(|name| {
                assert_eq!(name, ENTRYPOINT_ENV);
                raw.map(str::to_owned)
            });
            assert_eq!(value.as_deref(), expected, "raw = {raw:?}");
        }

        let long = "a".repeat(40);
        let capped = entrypoint_from_env(|_| Some(long));
        assert_eq!(capped, Some("a".repeat(32)));
    }

    #[test]
    fn build_hook_envelope_fills_entrypoint_from_injected_env() {
        let config = Config::default_with("mac-b", "/Users/alice");
        let payload = serde_json::json!({
            "hook_event_name": "SessionStart",
            "session_id": "s-1",
            "cwd": "/Users/alice/work",
            "source": "startup",
        });

        let with_env = build_hook_envelope(&payload, &config, None, |name| {
            (name == ENTRYPOINT_ENV).then(|| " sdk-cli ".to_owned())
        })
        .expect("envelope");
        assert_eq!(with_env.entrypoint.as_deref(), Some("sdk-cli"));

        let without_env = build_hook_envelope(&payload, &config, None, |_| None).expect("envelope");
        assert_eq!(without_env.entrypoint, None);

        let invalid_env = build_hook_envelope(&payload, &config, None, |_| {
            Some("sdk-cli; rm -rf /".to_owned())
        })
        .expect("envelope");
        assert_eq!(invalid_env.entrypoint, None);

        // `redact_paths`에 걸린 경로라도 `entrypoint`는 유지됩니다.
        let private_config = Config::from_toml(
            "redact_paths = ['/Users/alice/secret/**']",
            "mac-b",
            "/Users/alice",
        )
        .expect("valid config");
        let private_payload = serde_json::json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "s-2",
            "cwd": "/Users/alice/secret/proj/sub",
            "prompt": "비밀 질문",
        });
        let redacted = build_hook_envelope(&private_payload, &private_config, None, |_| {
            Some("claude-desktop".to_owned())
        })
        .expect("envelope");
        assert_eq!(redacted.entrypoint.as_deref(), Some("claude-desktop"));
        assert!(redacted.data.get("prompt_excerpt").is_none());
    }
}
