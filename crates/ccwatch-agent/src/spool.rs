//! spool 읽기와 묶음 만들기 (M1 명세 "Shipping").
//!
//! 1. `<state>/spool/*.jsonl`을 **이름 순서**로 읽습니다. 파일 이름은 UTC 날짜라
//!    이름 순서가 시간 순서입니다.
//! 2. 커서 [`Cursor`]가 가리키는 파일·바이트 위치부터 읽습니다.
//! 3. 개행으로 끝난 **온전한 줄만** 묶습니다. 묶음은 500줄 또는 1 MiB에서 멈춥니다.
//! 4. 해석하지 못하는 줄(깨진 JSON, 다른 버전, 4 KiB 안에 개행이 없는 줄)은 세어 두고
//!    건너뜁니다. 내용은 로그에 쓰지 않습니다.
//!
//! 묶음과 함께 "이 묶음이 확인되면 옮겨 갈 커서"를 돌려줍니다. 커서를 실제로
//! 저장하는 일은 호출자가 하며, 허브가 2xx로 답한 뒤에만 합니다.
//!
//! # 유실을 막는 세 규칙
//!
//! - **최신 파일 끝의 미완성 줄은 기다립니다.** hook이 쓰는 중일 수 있습니다.
//! - **더 오래된 파일 끝의 미완성 줄은 건너뜁니다.** hook은 오늘 날짜의 파일에만
//!   쓰므로 그 조각은 영원히 완성되지 않습니다. 정전으로 찢긴 끝에 매달리면 그
//!   뒤의 모든 이벤트가 막히므로, 그 조각 하나를 포기하고 진행합니다.
//! - **커서 뒤에 나중에 쓰인 파일이 있으면 되감습니다.** 시계가 거꾸로 맞춰지면
//!   새 이벤트가 이름이 앞선 파일에 들어갈 수 있습니다. 커서 파일보다 나중에
//!   수정된 앞선 파일이 있으면 그 파일부터 다시 읽습니다. 허브가 `(host, seq)`로
//!   중복을 버리므로 다시 보내는 것은 안전합니다.

use std::fs::File;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::path::PathBuf;
use std::time::SystemTime;

use ccwatch_core::envelope::ENVELOPE_VERSION;
use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::MAX_LINE_BYTES;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::MAX_INGEST_BYTES;
use ccwatch_core::wire::MAX_INGEST_EVENTS;

use crate::cursor::Cursor;
use crate::error::AgentError;
use crate::usage::Trigger as UsageTrigger;

/// spool 디렉터리(`<state>/spool`)입니다.
#[derive(Debug, Clone)]
pub struct Spool {
    dir: PathBuf,
}

impl Spool {
    /// `dir`을 spool 디렉터리로 삼습니다.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// spool 디렉터리 경로입니다.
    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    /// spool 파일(`*.jsonl`)을 이름 순서로 돌려줍니다.
    ///
    /// 디렉터리가 없으면 빈 목록입니다. hook이 아직 한 번도 실행되지 않은 기기의
    /// 정상적인 모습입니다.
    pub fn list(&self) -> Result<Vec<SpoolFile>, AgentError> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(AgentError::fs("list the spool dir", &self.dir, err)),
        };
        let mut files = Vec::new();
        for entry in entries {
            let entry =
                entry.map_err(|err| AgentError::fs("list the spool dir", &self.dir, err))?;
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "jsonl") {
                files.push(SpoolFile {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    path,
                });
            }
        }
        files.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(files)
    }
}

/// spool 파일 하나입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpoolFile {
    /// 파일 이름입니다(예: `20261204.jsonl`). 커서는 이 이름을 가리킵니다.
    pub name: String,
    /// 전체 경로입니다.
    pub(crate) path: PathBuf,
}

impl SpoolFile {
    /// 마지막으로 수정된 시각입니다.
    pub(crate) fn modified(&self) -> Result<SystemTime, AgentError> {
        std::fs::metadata(&self.path)
            .and_then(|meta| meta.modified())
            .map_err(|err| AgentError::fs("read the mtime of", &self.path, err))
    }
}

/// 커서를 되감은 이유입니다. 경고 로그에 쓰기 위한 것입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rewind {
    /// 커서가 가리키던 파일이 없습니다. 맨 앞부터 다시 읽습니다.
    FileGone {
        /// 없어진 파일의 이름입니다.
        missing: String,
    },
    /// 커서가 가리키던 파일이 줄어들었습니다. 그 파일의 처음부터 다시 읽습니다.
    FileShrank {
        /// 줄어든 파일의 이름입니다.
        file: String,
        /// 커서가 가리키던 오프셋입니다.
        offset: u64,
        /// 파일의 지금 길이입니다.
        len: u64,
    },
    /// 커서 뒤의 파일이 커서 저장 뒤에 수정되었습니다. 그 파일부터 다시 읽습니다.
    WrittenBehind {
        /// 수정된 파일의 이름입니다.
        file: String,
    },
}

/// [`collect`]의 결과입니다.
#[derive(Debug)]
pub struct Collected {
    /// 보낼 묶음입니다. 온전한 줄이 없고 커서도 움직일 것이 없으면 `None`입니다.
    pub batch: Option<Batch>,
    /// 커서를 되감은 이유입니다. 되감지 않았으면 `None`입니다.
    pub rewound: Option<Rewind>,
}

/// 다음에 보낼 묶음입니다.
#[derive(Debug)]
pub struct Batch {
    /// `POST /api/v1/ingest`의 본문입니다: `{"host":"…","events":[…]}`.
    pub body: String,
    /// 묶음에 든 이벤트 수입니다.
    pub events: usize,
    /// 건너뛴 줄 수입니다. 해석하지 못했거나 찢긴 줄입니다.
    pub skipped: usize,
    /// 이 기기 이름으로 바꿔 적은 줄 수입니다(다른 기기 이름으로 남은 옛 줄).
    pub restamped: usize,
    /// 이 묶음이 확인되면 옮겨 갈 커서입니다.
    pub next: Cursor,
    /// 묶음에 든 봉투 가운데 프로세스를 알려 주는 것의 `(pid, 시작 시각, 세션 id)`입니다.
    /// 묶음 순서(`seq` 순서)대로입니다. 원격 kill(M3)이 "그 프로세스의 세션"을
    /// 레지스트리에서 모를 때 이 목록을 봅니다.
    pub processes: Vec<ProcessRef>,
    /// 묶음에 든 트리거 봉투(`Stop`·`SubagentStop`·`SessionEnd`·`PreCompact`)가 수집기에
    /// 넘기는 신호입니다. 묶음 순서대로입니다. 토큰 사용량 수집(M8,
    /// [`crate::usage`])이 이 묶음을 보낸 직후 그 세션의 기록 파일을 읽습니다.
    pub usage_triggers: Vec<UsageTrigger>,
}

/// 봉투 하나가 말하는 프로세스입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessRef {
    /// `claude_pid`입니다.
    pub pid: u32,
    /// 그 프로세스의 시작 시각입니다. 모르면 `None`입니다.
    pub proc_start: Option<Timestamp>,
    /// 봉투의 세션 id입니다.
    pub session_id: String,
}

/// 커서 위치부터 읽어 다음 묶음을 만듭니다.
///
/// - `host`: 이 기기의 이름입니다. 요청 본문의 `host`이며, 다른 기기 이름으로 남은
///   옛 줄의 `host`도 이 이름으로 바꿉니다. hook과 에이전트는 같은 설정 파일을
///   쓰므로 이 spool의 줄은 모두 이 기기의 것입니다. 바꾸지 않으면 기기 이름을
///   고친 뒤에 옛 줄 하나가 403 때문에 배송 전체를 막습니다.
/// - `cursor_saved`: 커서 파일의 마지막 수정 시각입니다. 커서 파일이 없으면
///   `None`입니다. "커서 뒤에 쓰인 파일"을 가려내는 데 씁니다.
///
/// 건너뛴 줄만 있으면 이벤트 0개의 묶음을 돌려주므로, 호출자는 보내지 않고
/// 커서만 앞으로 가면 됩니다.
pub fn collect(
    spool: &Spool,
    host: &str,
    cursor: &Cursor,
    cursor_saved: Option<SystemTime>,
) -> Result<Collected, AgentError> {
    let files = spool.list()?;
    let (mut index, mut offset, mut rewound) = locate(&files, cursor, cursor_saved)?;
    let newest = files.len().checked_sub(1);
    let mut builder = BatchBuilder::new(host)?;
    let mut skipped = 0usize;
    // 커서가 실제로 움직였는지입니다. 움직이지 않았고 줄도 없으면 보낼 것이 없습니다.
    let mut advanced = false;

    while let Some(file) = files.get(index) {
        let mut started = offset;
        let mut reader = SpoolReader::open(file, offset)?;
        if offset > reader.len() {
            // 파일이 줄어들었습니다(내용이 바뀜). 오프셋은 더 이상 뜻이 없습니다.
            rewound = Some(Rewind::FileShrank {
                file: file.name.clone(),
                offset,
                len: reader.len(),
            });
            reader = SpoolReader::open(file, 0)?;
            started = 0;
            advanced = true;
        }
        loop {
            let line_start = reader.position();
            match reader.next_line()? {
                Line::Complete(bytes) => match parse_line(&bytes, host) {
                    Ok(line) if builder.would_fit(&line.json) => builder.push(line),
                    Ok(line) if builder.is_empty() => {
                        return Err(AgentError::LineTooLarge {
                            path: file.path.clone(),
                            offset: line_start,
                            bytes: line.json.len(),
                        });
                    }
                    Ok(_) => {
                        // 묶음이 찼습니다. 이 줄은 다음 묶음으로 미룹니다.
                        return Ok(Collected {
                            batch: Some(
                                builder.finish(Cursor::at(&file.name, line_start), skipped),
                            ),
                            rewound,
                        });
                    }
                    Err(()) => skipped += 1,
                },
                Line::TooLong => skipped += 1,
                Line::Eof => break,
                Line::Partial if Some(index) == newest => break,
                Line::Partial => {
                    // 더 오래된 파일의 찢긴 끝입니다. 영원히 완성되지 않으므로 건너뜁니다.
                    reader.skip_to_end();
                    skipped += 1;
                    break;
                }
            }
        }
        advanced |= reader.position() > started;
        index += 1;
        if index >= files.len() {
            // 마지막 파일입니다. 커서는 이 파일의 지금 위치를 가리킵니다.
            offset = reader.position();
            break;
        }
        // 다음 파일이 있으면 커서는 그 파일의 0바이트를 가리킵니다. 그래야 방금 다
        // 보낸 파일이 "커서보다 전부 앞선" 파일이 되어 정리 대상이 됩니다.
        advanced = true;
        offset = 0;
    }

    let batch = if advanced || !builder.is_empty() {
        let (file, at) = match files.get(index) {
            Some(next) => (next.name.as_str(), 0),
            None if !files.is_empty() => (files[files.len() - 1].name.as_str(), offset),
            None => (cursor.file.as_str(), cursor.offset),
        };
        Some(builder.finish(Cursor::at(file, at), skipped))
    } else {
        None
    };
    Ok(Collected { batch, rewound })
}

/// 커서가 가리키는 읽기 시작점을 정합니다.
fn locate(
    files: &[SpoolFile],
    cursor: &Cursor,
    cursor_saved: Option<SystemTime>,
) -> Result<(usize, u64, Option<Rewind>), AgentError> {
    if cursor.is_start() {
        return Ok((0, 0, None));
    }
    let Some(index) = files.iter().position(|file| file.name == cursor.file) else {
        // 커서의 파일이 없습니다. 어디까지 보냈는지 알 수 없으므로 맨 앞부터 다시
        // 읽습니다. 허브가 중복을 버리므로 안전합니다.
        return Ok((
            0,
            0,
            Some(Rewind::FileGone {
                missing: cursor.file.clone(),
            }),
        ));
    };
    if let Some(saved) = cursor_saved {
        for (behind, file) in files.iter().enumerate().take(index) {
            if file.modified()? > saved {
                return Ok((
                    behind,
                    0,
                    Some(Rewind::WrittenBehind {
                        file: file.name.clone(),
                    }),
                ));
            }
        }
    }
    Ok((index, cursor.offset, None))
}

/// 해석한 줄입니다.
struct ParsedLine {
    /// 다시 직렬화한 JSON 한 줄입니다(개행 없음).
    json: String,
    /// 기기 이름을 바꿔 적었는지입니다.
    restamped: bool,
    /// 봉투가 말하는 프로세스입니다. 프로세스를 모르는 봉투는 `None`입니다.
    process: Option<ProcessRef>,
    /// 봉투가 트리거 이벤트라면 수집기에 넘길 신호입니다.
    usage_trigger: Option<UsageTrigger>,
}

/// 줄 하나를 해석하여 보낼 JSON 한 줄로 만듭니다.
///
/// 깨진 JSON, UTF-8이 아닌 줄, 다른 버전의 봉투는 `Err(())`입니다(건너뜁니다).
fn parse_line(bytes: &[u8], host: &str) -> Result<ParsedLine, ()> {
    let text = std::str::from_utf8(bytes).map_err(|_| ())?;
    let mut envelope: Envelope = serde_json::from_str(text).map_err(|_| ())?;
    if envelope.v != ENVELOPE_VERSION {
        return Err(());
    }
    let restamped = envelope.host != host;
    envelope.host = host.to_owned();
    let process = envelope.claude_pid.map(|pid| ProcessRef {
        pid,
        proc_start: envelope.proc_start,
        session_id: envelope.session_id.clone(),
    });
    let usage_trigger = UsageTrigger::of(&envelope);
    Ok(ParsedLine {
        json: envelope.to_json_line().map_err(|_| ())?,
        restamped,
        process,
        usage_trigger,
    })
}

/// 묶음의 본문을 만듭니다. 크기 상한은 여기에서만 다룹니다.
struct BatchBuilder {
    /// 본문의 앞부분입니다: `{"host":"…","events":[`.
    prefix: String,
    /// 줄을 더하기 전의 본문 길이입니다(접두사와 `]}`).
    overhead: usize,
    lines: Vec<String>,
    /// 줄과 쉼표가 차지한 바이트 수입니다.
    body_len: usize,
    restamped: usize,
    /// 봉투가 말하는 프로세스입니다(줄 순서대로).
    processes: Vec<ProcessRef>,
    /// 트리거 봉투의 신호입니다(줄 순서대로).
    usage_triggers: Vec<UsageTrigger>,
}

impl BatchBuilder {
    /// `host` 기기의 빈 묶음을 만듭니다.
    fn new(host: &str) -> Result<Self, AgentError> {
        let host_json =
            serde_json::to_string(host).map_err(|source| AgentError::json("<host>", source))?;
        let prefix = format!("{{\"host\":{host_json},\"events\":[");
        let overhead = prefix.len() + "]}".len();
        // 기기 이름이 길어서 한 줄(4 KiB 미만)도 못 담으면 영원히 보낼 수 없습니다.
        if overhead >= MAX_INGEST_BYTES.saturating_sub(MAX_LINE_BYTES) {
            return Err(AgentError::HostTooLong {
                bytes: host_json.len(),
            });
        }
        Ok(Self {
            prefix,
            overhead,
            lines: Vec::new(),
            body_len: 0,
            restamped: 0,
            processes: Vec::new(),
            usage_triggers: Vec::new(),
        })
    }

    fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// `line`을 더했을 때 상한 안에 드는지 알려 줍니다.
    fn would_fit(&self, line: &str) -> bool {
        if self.lines.len() >= MAX_INGEST_EVENTS {
            return false;
        }
        let extra = line.len() + usize::from(!self.lines.is_empty());
        self.overhead + self.body_len + extra <= MAX_INGEST_BYTES
    }

    fn push(&mut self, line: ParsedLine) {
        self.body_len += line.json.len() + usize::from(!self.lines.is_empty());
        self.restamped += usize::from(line.restamped);
        if let Some(process) = line.process {
            self.processes.push(process);
        }
        if let Some(trigger) = line.usage_trigger {
            self.usage_triggers.push(trigger);
        }
        self.lines.push(line.json);
    }

    /// 묶음을 마무리합니다. `next`는 이 묶음이 확인되면 옮겨 갈 커서입니다.
    fn finish(self, next: Cursor, skipped: usize) -> Batch {
        let events = self.lines.len();
        Batch {
            // `}}`는 글자 그대로의 `}`입니다(JSON 객체의 닫는 괄호).
            body: format!("{}{}]}}", self.prefix, self.lines.join(",")),
            events,
            skipped,
            restamped: self.restamped,
            next,
            processes: self.processes,
            usage_triggers: self.usage_triggers,
        }
    }
}

/// 한 줄 읽기의 결과입니다.
enum Line {
    /// 개행으로 끝난 줄입니다. 개행은 떼어 있습니다.
    Complete(Vec<u8>),
    /// 4 KiB 안에 개행을 만나지 못한 줄입니다. hook이 쓴 줄이 아닙니다.
    TooLong,
    /// 파일 끝에 개행 없는 조각이 있습니다. 읽기 위치는 조각 앞에 남아 있습니다.
    Partial,
    /// 읽을 것이 없습니다.
    Eof,
}

/// 깨진 줄을 건너뛸 때 한 번에 읽어 버리는 크기(바이트)입니다.
const DISCARD_CHUNK: u64 = 64 * 1024;

/// 한 번에 읽는 줄의 상한(바이트)입니다. hook의 한 줄은 개행 포함
/// [`MAX_LINE_BYTES`] **미만**이라 이 안에서 개행을 만나야 합니다.
fn line_limit() -> u64 {
    u64::try_from(MAX_LINE_BYTES).unwrap_or(u64::MAX)
}

/// 열린 spool 파일과 지금 읽는 바이트 위치입니다.
struct SpoolReader {
    path: PathBuf,
    reader: BufReader<File>,
    position: u64,
    len: u64,
}

impl SpoolReader {
    /// `file`을 `offset`부터 읽는 판독기를 만듭니다.
    fn open(file: &SpoolFile, offset: u64) -> Result<Self, AgentError> {
        let handle = File::open(&file.path)
            .map_err(|err| AgentError::fs("open spool file", &file.path, err))?;
        let len = handle
            .metadata()
            .map_err(|err| AgentError::fs("read the size of", &file.path, err))?
            .len();
        let mut reader = BufReader::new(handle);
        reader
            .seek(SeekFrom::Start(offset))
            .map_err(|err| AgentError::fs("seek in spool file", &file.path, err))?;
        Ok(Self {
            path: file.path.clone(),
            reader,
            position: offset,
            len,
        })
    }

    /// 파일을 열 때의 길이(바이트)입니다.
    fn len(&self) -> u64 {
        self.len
    }

    /// 다음에 읽을 바이트 위치입니다.
    fn position(&self) -> u64 {
        self.position
    }

    /// 파일 끝으로 갑니다.
    fn skip_to_end(&mut self) {
        self.position = self.len;
    }

    fn io(&self, action: &'static str, err: std::io::Error) -> AgentError {
        AgentError::fs(action, &self.path, err)
    }

    /// 다음 줄을 읽습니다.
    fn next_line(&mut self) -> Result<Line, AgentError> {
        let start = self.position;
        let mut bytes = Vec::with_capacity(512);
        // hook이 쓰는 한 줄은 개행 포함 4 KiB 미만입니다. 그만큼만 읽어서, 개행
        // 없이 길게 이어진 깨진 부분을 메모리에 통째로 들이지 않게 합니다.
        let limit = line_limit();
        let read = u64::try_from(self.read_line(&mut bytes, limit)?).unwrap_or(u64::MAX);
        if read == 0 {
            return Ok(Line::Eof);
        }
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
            return Ok(Line::Complete(bytes));
        }
        if read < limit {
            // 파일 끝에서 개행 없이 멈췄습니다. 조각은 아직 온전하지 않으므로 읽기
            // 위치를 조각 앞으로 되돌리고 다음 차례를 기다립니다.
            self.seek(start)?;
            return Ok(Line::Partial);
        }
        // 4 KiB 안에 개행이 없습니다. hook이 쓴 줄이 아닙니다. 다음 개행까지 버립니다.
        loop {
            bytes.clear();
            let read = self.read_line(&mut bytes, DISCARD_CHUNK)?;
            match (read, bytes.last()) {
                (0, _) => {
                    self.seek(start)?;
                    return Ok(Line::Partial);
                }
                (_, Some(b'\n')) => return Ok(Line::TooLong),
                _ => {}
            }
        }
    }

    /// 최대 `limit`바이트 안에서 개행까지 읽어 `out`에 덧붙입니다. 읽은 바이트 수입니다.
    fn read_line(&mut self, out: &mut Vec<u8>, limit: u64) -> Result<usize, AgentError> {
        let read = (&mut self.reader)
            .take(limit)
            .read_until(b'\n', out)
            .map_err(|err| self.io("read spool file", err))?;
        self.position += u64::try_from(read).unwrap_or(u64::MAX);
        Ok(read)
    }

    /// 읽기 위치를 `position`으로 옮깁니다.
    fn seek(&mut self, position: u64) -> Result<(), AgentError> {
        self.reader
            .seek(SeekFrom::Start(position))
            .map_err(|err| self.io("seek in spool file", err))?;
        self.position = position;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccwatch_core::envelope::PROVIDER;
    use ccwatch_core::envelope::Timestamp;
    use serde_json::Value;

    const HOST: &str = "mac-b";

    /// spool 디렉터리가 있는 임시 공간입니다.
    struct Fixture {
        _dir: tempfile::TempDir,
        spool: Spool,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().expect("temp dir");
        let spool_dir = dir.path().join("spool");
        std::fs::create_dir_all(&spool_dir).expect("spool dir");
        Fixture {
            _dir: dir,
            spool: Spool::new(spool_dir),
        }
    }

    /// `seq`번 봉투 한 줄(개행 포함)입니다. `padding`은 줄을 길게 만드는 `cwd`입니다.
    fn line(seq: u64, padding: usize) -> String {
        let mut envelope = Envelope {
            v: ENVELOPE_VERSION,
            provider: PROVIDER.to_owned(),
            host: HOST.to_owned(),
            seq,
            ts: Timestamp::from_unix_secs(1_700_000_000 + i64::try_from(seq).expect("fits"))
                .expect("valid"),
            claude_pid: Some(22_380),
            proc_start: Timestamp::from_unix_secs(1_700_000_000),
            parent_claude_pid: None,
            parent_proc_start: None,
            entrypoint: None,
            event: "PreToolUse".to_owned(),
            session_id: "s-1".to_owned(),
            cwd: format!("/work/{}", "p".repeat(padding)),
            data: serde_json::Map::new(),
        };
        envelope
            .data
            .insert("tool_name".to_owned(), Value::from("Bash"));
        let mut text = envelope.to_json_line().expect("serializable");
        text.push('\n');
        text
    }

    fn write(spool: &Spool, name: &str, contents: impl AsRef<[u8]>) {
        std::fs::write(spool.dir().join(name), contents).expect("write spool file");
    }

    /// 묶음 본문을 해석한 JSON입니다.
    fn body(batch: &Batch) -> Value {
        serde_json::from_str(&batch.body).expect("the body is JSON")
    }

    /// 묶음에 든 봉투의 `seq` 목록입니다.
    fn seqs(batch: &Batch) -> Vec<u64> {
        body(batch)["events"]
            .as_array()
            .expect("events array")
            .iter()
            .map(|event| event["seq"].as_u64().expect("seq"))
            .collect()
    }

    /// 확인이 끝날 때마다 커서를 옮기며 spool을 다 비웁니다.
    /// (seq 목록, 마지막 커서, 건너뛴 줄 수)를 돌려줍니다.
    fn drain(spool: &Spool, cursor: Cursor) -> (Vec<u64>, Cursor, usize) {
        let mut cursor = cursor;
        let mut all = Vec::new();
        let mut skipped = 0;
        for _ in 0..10_000 {
            let collected = collect(spool, HOST, &cursor, None).expect("collect");
            let Some(batch) = collected.batch else {
                return (all, cursor, skipped);
            };
            assert!(
                batch.events > 0 || batch.skipped > 0,
                "an empty batch must not move the cursor"
            );
            all.extend(seqs(&batch));
            skipped += batch.skipped;
            assert_ne!(batch.next, cursor, "the cursor must move: {:?}", batch.next);
            cursor = batch.next;
        }
        panic!("the spool never drains");
    }

    #[test]
    fn a_partial_last_line_is_not_sent() {
        let fx = fixture();
        let third = line(3, 0);
        let (head, tail) = third.split_at(third.len() / 2);
        let complete = format!("{}{}", line(1, 0), line(2, 0));
        // 마지막 줄은 hook이 쓰다 만 조각입니다(개행 없음).
        write(&fx.spool, "20260101.jsonl", format!("{complete}{head}"));
        let sent = complete.len();

        let collected = collect(&fx.spool, HOST, &Cursor::start(), None).expect("collect");
        let batch = collected.batch.expect("two complete lines");
        assert_eq!(seqs(&batch), [1, 2]);
        assert_eq!(batch.skipped, 0);
        // 커서는 조각 앞에서 멈춥니다. 조각으로 들어가지 않습니다.
        assert_eq!(batch.next, Cursor::at("20260101.jsonl", sent as u64));
        assert_eq!(collected.rewound, None);

        // 다시 읽어도 보낼 것이 없습니다. 최신 파일의 조각은 완성을 기다립니다.
        let again = collect(&fx.spool, HOST, &batch.next, None).expect("collect");
        assert!(again.batch.is_none(), "a partial line is never sent");

        // 조각이 온전한 줄로 완성되면 그때 보냅니다.
        write(
            &fx.spool,
            "20260101.jsonl",
            format!("{complete}{head}{tail}"),
        );
        let collected = collect(&fx.spool, HOST, &batch.next, None).expect("collect");
        let batch = collected.batch.expect("the completed line");
        assert_eq!(seqs(&batch), [3]);
        assert_eq!(
            batch.next,
            Cursor::at("20260101.jsonl", third.len() as u64 + sent as u64)
        );
    }

    #[test]
    fn a_torn_tail_in_an_older_file_does_not_block_later_files() {
        let fx = fixture();
        write(
            &fx.spool,
            "20260101.jsonl",
            format!("{}{}", line(1, 0), "{\"v\":1"),
        );
        let second = line(2, 0);
        write(&fx.spool, "20260102.jsonl", &second);

        let collected = collect(&fx.spool, HOST, &Cursor::start(), None).expect("collect");
        let batch = collected.batch.expect("a batch");
        assert_eq!(
            seqs(&batch),
            [1, 2],
            "the torn tail costs one fragment, not the next day"
        );
        assert_eq!(batch.skipped, 1);
        assert_eq!(
            batch.next,
            Cursor::at("20260102.jsonl", second.len() as u64)
        );
    }

    #[test]
    fn batches_stop_at_500_events() {
        let fx = fixture();
        let text: String = (1..=1_001).map(|seq| line(seq, 0)).collect();
        write(&fx.spool, "20260101.jsonl", &text);

        let first = collect(&fx.spool, HOST, &Cursor::start(), None)
            .expect("collect")
            .batch
            .expect("batch");
        assert_eq!(first.events, MAX_INGEST_EVENTS);
        assert_eq!(seqs(&first), (1..=500).collect::<Vec<_>>());
        let second = collect(&fx.spool, HOST, &first.next, None)
            .expect("collect")
            .batch
            .expect("batch");
        assert_eq!(second.events, MAX_INGEST_EVENTS);
        assert_eq!(seqs(&second), (501..=1_000).collect::<Vec<_>>());
        let third = collect(&fx.spool, HOST, &second.next, None)
            .expect("collect")
            .batch
            .expect("batch");
        assert_eq!(seqs(&third), [1_001]);
        assert!(
            collect(&fx.spool, HOST, &third.next, None)
                .expect("collect")
                .batch
                .is_none()
        );
    }

    #[test]
    fn batches_stop_at_one_mebibyte() {
        let fx = fixture();
        // 한 줄은 약 3 KiB입니다. 400줄은 1 MiB를 넘으므로 묶음이 나뉘어야 합니다.
        let text: String = (1..=400).map(|seq| line(seq, 3_000)).collect();
        write(&fx.spool, "20260101.jsonl", &text);

        let mut cursor = Cursor::start();
        let mut seen = Vec::new();
        let mut bodies = 0;
        while let Some(batch) = collect(&fx.spool, HOST, &cursor, None)
            .expect("collect")
            .batch
        {
            assert!(batch.events > 0);
            assert!(
                batch.body.len() <= MAX_INGEST_BYTES,
                "{} bytes with {} events",
                batch.body.len(),
                batch.events
            );
            seen.extend(seqs(&batch));
            bodies += 1;
            cursor = batch.next;
        }
        assert_eq!(
            seen,
            (1..=400).collect::<Vec<_>>(),
            "nothing is lost or repeated"
        );
        assert!(bodies >= 2, "{bodies} batches");
    }

    #[test]
    fn unparseable_lines_are_skipped_and_the_cursor_moves_past_them() {
        let fx = fixture();
        let mut text = String::new();
        text.push_str("this line is torn{\n");
        text.push_str(&line(1, 0));
        text.push_str(&line(2, 0).replace(r#""v":1"#, r#""v":2"#));
        text.push_str("not json at all\n");
        // 4 KiB 안에 개행이 없는 줄입니다.
        text.push_str(&"x".repeat(9_000));
        text.push('\n');
        text.push_str(&line(3, 0));
        let mut bytes = text.into_bytes();
        bytes.extend_from_slice(b"\xff\xfe not utf8\n");
        let good = line(4, 0);
        bytes.extend_from_slice(good.as_bytes());
        write(&fx.spool, "20260101.jsonl", &bytes);

        let collected = collect(&fx.spool, HOST, &Cursor::start(), None).expect("collect");
        let batch = collected.batch.expect("a batch");
        assert_eq!(seqs(&batch), [1, 3, 4], "seq 2 carries v=2 and is skipped");
        assert_eq!(
            batch.skipped, 5,
            "torn, wrong version, not json, too long, not utf8"
        );
        assert_eq!(batch.next, Cursor::at("20260101.jsonl", bytes.len() as u64));
        assert!(
            collect(&fx.spool, HOST, &batch.next, None)
                .expect("collect")
                .batch
                .is_none(),
            "the skipped lines do not come back"
        );
    }

    #[test]
    fn a_file_of_only_garbage_is_acked_without_sending() {
        let fx = fixture();
        let text = "garbage 1\n{ broken\ngarbage 2\n";
        write(&fx.spool, "20260101.jsonl", text);

        let collected = collect(&fx.spool, HOST, &Cursor::start(), None).expect("collect");
        let batch = collected.batch.expect("an empty batch to acknowledge");
        assert_eq!(batch.events, 0);
        assert_eq!(batch.skipped, 3);
        assert_eq!(body(&batch)["events"], serde_json::json!([]));
        assert_eq!(batch.next, Cursor::at("20260101.jsonl", text.len() as u64));
        assert!(
            collect(&fx.spool, HOST, &batch.next, None)
                .expect("collect")
                .batch
                .is_none()
        );
    }

    #[test]
    fn restart_resumes_from_the_saved_cursor() {
        let fx = fixture();
        let mut text: String = (1..=3).map(|seq| line(seq, 0)).collect();
        write(&fx.spool, "20260101.jsonl", &text);

        let (seen, cursor, skipped) = drain(&fx.spool, Cursor::start());
        assert_eq!(seen, [1, 2, 3]);
        assert_eq!(skipped, 0);

        // 허브가 멈춘 동안 줄이 더 쌓였습니다. 재시작 뒤에는 새 줄만 보냅니다.
        let more: String = (4..=5).map(|seq| line(seq, 0)).collect();
        text.push_str(&more);
        write(&fx.spool, "20260101.jsonl", &text);
        let collected = collect(&fx.spool, HOST, &cursor, None).expect("collect");
        let batch = collected.batch.expect("the new lines");
        assert_eq!(seqs(&batch), [4, 5]);
        assert_eq!(batch.next, Cursor::at("20260101.jsonl", text.len() as u64));

        // 커서 파일을 잃으면 맨 앞부터 다시 보냅니다. 허브가 중복을 버립니다.
        let (again, _, _) = drain(&fx.spool, Cursor::start());
        assert_eq!(again, [1, 2, 3, 4, 5]);
    }

    #[test]
    fn reading_crosses_files_in_name_order() {
        let fx = fixture();
        // 디스크에는 뒤 날짜 파일이 먼저 생겼습니다. 읽는 순서는 이름 순서입니다.
        let late = line(3, 0);
        write(&fx.spool, "20260102.jsonl", &late);
        let early = format!("{}{}", line(1, 0), line(2, 0));
        write(&fx.spool, "20260101.jsonl", &early);

        let collected = collect(&fx.spool, HOST, &Cursor::start(), None).expect("collect");
        let batch = collected.batch.expect("a batch");
        assert_eq!(seqs(&batch), [1, 2, 3]);
        // 다 읽은 파일은 커서보다 앞서므로 정리 대상이 됩니다.
        assert_eq!(batch.next, Cursor::at("20260102.jsonl", late.len() as u64));
    }

    #[test]
    fn a_missing_cursor_file_restarts_from_the_beginning() {
        let fx = fixture();
        let text: String = (1..=2).map(|seq| line(seq, 0)).collect();
        write(&fx.spool, "20260101.jsonl", &text);

        let cursor = Cursor::at("20251231.jsonl", 4096);
        let collected = collect(&fx.spool, HOST, &cursor, None).expect("collect");
        assert_eq!(
            collected.rewound,
            Some(Rewind::FileGone {
                missing: "20251231.jsonl".to_owned()
            })
        );
        let batch = collected.batch.expect("everything is resent");
        assert_eq!(seqs(&batch), [1, 2]);
    }

    #[test]
    fn a_shrunken_cursor_file_is_reread_from_its_start() {
        let fx = fixture();
        let original: String = (1..=2).map(|seq| line(seq, 0)).collect();
        write(&fx.spool, "20260101.jsonl", &original);
        let cursor = Cursor::at("20260101.jsonl", original.len() as u64);

        // 파일이 더 짧은 내용으로 바뀌었습니다.
        let replacement = line(9, 0);
        write(&fx.spool, "20260101.jsonl", &replacement);
        let collected = collect(&fx.spool, HOST, &cursor, None).expect("collect");
        assert_eq!(
            collected.rewound,
            Some(Rewind::FileShrank {
                file: "20260101.jsonl".to_owned(),
                offset: original.len() as u64,
                len: replacement.len() as u64,
            })
        );
        let batch = collected.batch.expect("the new content");
        assert_eq!(seqs(&batch), [9]);
    }

    #[test]
    fn a_file_written_behind_the_cursor_is_reread() {
        let fx = fixture();
        write(&fx.spool, "20260101.jsonl", line(1, 0));
        let late = line(2, 0);
        write(&fx.spool, "20260102.jsonl", &late);
        let (_, cursor, _) = drain(&fx.spool, Cursor::start());
        assert_eq!(cursor, Cursor::at("20260102.jsonl", late.len() as u64));

        // 커서를 저장한 뒤에(시계가 거꾸로 맞춰져) 앞선 파일에 줄이 생겼습니다.
        let saved = SystemTime::now();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut early = line(1, 0);
        early.push_str(&line(3, 0));
        write(&fx.spool, "20260101.jsonl", &early);

        let collected = collect(&fx.spool, HOST, &cursor, Some(saved)).expect("collect");
        assert_eq!(
            collected.rewound,
            Some(Rewind::WrittenBehind {
                file: "20260101.jsonl".to_owned()
            })
        );
        let batch = collected.batch.expect("the older file is read again");
        // 앞선 파일부터 다시 읽어 뒤의 파일까지 이어 갑니다. seq 2는 다시 보내지지만
        // 허브가 중복으로 버립니다.
        assert_eq!(seqs(&batch), [1, 3, 2]);
        assert_eq!(batch.next, Cursor::at("20260102.jsonl", late.len() as u64));

        // 수정 시각이 커서 저장보다 앞서면 되감지 않습니다.
        let later = SystemTime::now();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let untouched = collect(&fx.spool, HOST, &cursor, Some(later)).expect("collect");
        assert_eq!(untouched.rewound, None);
        // 커서 파일이 아직 없으면(`None`) 비교할 기준이 없으므로 되감지 않습니다.
        assert_eq!(
            collect(&fx.spool, HOST, &cursor, None)
                .expect("collect")
                .rewound,
            None
        );
    }

    #[test]
    fn lines_from_another_host_are_restamped() {
        let fx = fixture();
        let old = line(1, 0).replace(r#""host":"mac-b""#, r#""host":"old-name""#);
        write(&fx.spool, "20260101.jsonl", format!("{old}{}", line(2, 0)));

        let collected = collect(&fx.spool, HOST, &Cursor::start(), None).expect("collect");
        let batch = collected.batch.expect("a batch");
        assert_eq!(batch.restamped, 1);
        let json = body(&batch);
        assert_eq!(json["host"], "mac-b");
        assert_eq!(json["events"][0]["host"], "mac-b");
        assert_eq!(json["events"][0]["seq"], 1);
        assert_eq!(json["events"][1]["host"], "mac-b");
    }

    #[test]
    fn the_body_is_the_wire_shape() {
        let fx = fixture();
        let first: String = (1..=2).map(|seq| line(seq, 0)).collect();
        write(&fx.spool, "20260101.jsonl", &first);

        let collected = collect(&fx.spool, HOST, &Cursor::start(), None).expect("collect");
        let batch = collected.batch.expect("a batch");
        assert_eq!(batch.events, 2);
        assert!(
            batch.body.starts_with(r#"{"host":"mac-b","events":["#),
            "{}",
            batch.body
        );
        assert!(batch.body.ends_with("]}"));
        let json = body(&batch);
        assert_eq!(json["events"][0]["provider"], PROVIDER);
        assert_eq!(json["events"][0]["data"]["tool_name"], "Bash");
        assert_eq!(json["events"][0]["claude_pid"], 22_380);
    }

    #[test]
    fn only_jsonl_files_are_spool_files() {
        let fx = fixture();
        write(&fx.spool, "notes.txt", line(1, 0));
        write(&fx.spool, "20260101.jsonl.bak", line(2, 0));
        write(&fx.spool, "20260101.jsonl", line(3, 0));
        let names: Vec<String> = fx
            .spool
            .list()
            .expect("list")
            .into_iter()
            .map(|file| file.name)
            .collect();
        assert_eq!(names, ["20260101.jsonl"]);
        let (seen, _, _) = drain(&fx.spool, Cursor::start());
        assert_eq!(seen, [3]);
    }

    #[test]
    fn the_batch_lists_the_process_each_envelope_names() {
        // 원격 kill은 레지스트리가 비었을 때 이 목록으로 "그 프로세스의 세션"을
        // 찾습니다. 프로세스를 모르는 봉투(`claude_pid`가 null)는 목록에 없습니다.
        let fx = fixture();
        let mut seq = 0;
        let mut text = String::new();
        let mut expected = Vec::new();
        for (pid, start, session) in [
            (
                Some(22_380),
                Some(1_700_000_000),
                "caafa479-1111-4222-8333-444444444444",
            ),
            (None, None, "blind"),
            (Some(501), None, "no-start"),
            (
                Some(22_380),
                Some(1_700_000_000),
                "bbbfb000-1111-4222-8333-444444444444",
            ),
        ] {
            seq += 1;
            let mut envelope =
                serde_json::from_str::<Envelope>(line(seq, 0).trim_end()).expect("an envelope");
            envelope.claude_pid = pid;
            envelope.proc_start = start.map(|secs| Timestamp::from_unix_secs(secs).expect("valid"));
            envelope.session_id = session.to_owned();
            text.push_str(&envelope.to_json_line().expect("serializable"));
            text.push('\n');
            if let Some(pid) = pid {
                expected.push(ProcessRef {
                    pid,
                    proc_start: envelope.proc_start,
                    session_id: session.to_owned(),
                });
            }
        }
        write(&fx.spool, "20260101.jsonl", &text);
        let batch = collect(&fx.spool, HOST, &Cursor::start(), None)
            .expect("collect")
            .batch
            .expect("a batch");
        assert_eq!(batch.events, 4);
        assert_eq!(batch.processes, expected);
    }

    #[test]
    fn the_batch_names_the_sessions_of_trigger_envelopes() {
        // 토큰 사용량 수집(M8)은 Stop·SubagentStop·SessionEnd·PreCompact 봉투를 보낸
        // 직후 그 세션을 읽습니다. 묶음은 그 네 종류의 봉투에서 나온 신호만 담습니다.
        let fx = fixture();
        let mut seq = 0;
        let mut text = String::new();
        let mut expected = Vec::new();
        for (event, session) in [
            ("Stop", "s-1"),
            ("PreToolUse", "s-1"),
            ("SessionEnd", "s-2"),
            ("PreCompact", "s-3"),
            ("SubagentStop", "s-4"),
            ("PostCompact", "s-4"),
        ] {
            seq += 1;
            let mut envelope =
                serde_json::from_str::<Envelope>(line(seq, 0).trim_end()).expect("an envelope");
            envelope.event = event.to_owned();
            envelope.session_id = session.to_owned();
            text.push_str(&envelope.to_json_line().expect("serializable"));
            text.push('\n');
            if let Some(trigger) = UsageTrigger::of(&envelope) {
                expected.push(trigger);
            }
        }
        write(&fx.spool, "20260101.jsonl", &text);
        let batch = collect(&fx.spool, HOST, &Cursor::start(), None)
            .expect("collect")
            .batch
            .expect("a batch");
        assert_eq!(batch.events, 6);
        assert_eq!(batch.usage_triggers, expected);
        let named: Vec<(&str, bool)> = batch
            .usage_triggers
            .iter()
            .map(|trigger| (trigger.session_id.as_str(), trigger.ended_at.is_some()))
            .collect();
        assert_eq!(
            named,
            [
                ("s-1", false),
                ("s-2", true),
                ("s-3", false),
                ("s-4", false)
            ],
            "SessionEnd만 끝난 시각을 싣습니다"
        );
        // 신호는 본문에 들어가지 않습니다. 본문은 봉투만입니다.
        assert!(!batch.body.contains("trigger"), "{}", batch.body);
        // 트리거가 없는 묶음은 빈 목록입니다.
        write(&fx.spool, "20260101.jsonl", line(1, 0));
        let batch = collect(&fx.spool, HOST, &Cursor::start(), None)
            .expect("collect")
            .batch
            .expect("a batch");
        assert!(batch.usage_triggers.is_empty());
    }

    #[test]
    fn a_missing_spool_dir_is_empty_not_an_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        let spool = Spool::new(dir.path().join("spool"));
        let collected = collect(&spool, HOST, &Cursor::start(), None).expect("collect");
        assert!(collected.batch.is_none());
        assert_eq!(collected.rewound, None);
        assert!(spool.list().expect("list").is_empty());
    }

    #[test]
    fn an_empty_spool_dir_has_nothing_to_send() {
        let fx = fixture();
        let collected = collect(&fx.spool, HOST, &Cursor::start(), None).expect("collect");
        assert!(collected.batch.is_none());
        assert_eq!(collected.rewound, None);
    }

    #[test]
    fn an_absurdly_long_host_name_is_an_error() {
        let fx = fixture();
        write(&fx.spool, "20260101.jsonl", line(1, 0));
        let host = "h".repeat(MAX_INGEST_BYTES);
        let err =
            collect(&fx.spool, &host, &Cursor::start(), None).expect_err("cannot fit one line");
        assert!(matches!(err, AgentError::HostTooLong { .. }), "{err:?}");
    }

    #[test]
    fn any_hook_line_fits_in_an_empty_batch() {
        // `LineTooLarge`가 일어나지 않는 이유입니다. 판독기가 내놓는 줄은 개행을
        // 뗀 뒤 4 KiB 미만이고, 생성자가 받는 가장 긴 기기 이름에서도 그런 줄은
        // 빈 묶음에 항상 들어갑니다.
        let longest_line = "x".repeat(MAX_LINE_BYTES - 1);
        // 생성자는 `overhead >= limit - 4 KiB`면 거절합니다. overhead는 접두사
        // `{"host":` + 따옴표 둘 + `,"events":[` + `]}` = 기기 이름 길이 + 23입니다.
        // 그래서 받는 가장 긴 기기 이름은 `limit - 4 KiB - 24`바이트입니다.
        let overhead_without_host = r#"{"host":"","events":["#.len() + "]}".len();
        assert_eq!(overhead_without_host, 23);
        let host = "h".repeat(MAX_INGEST_BYTES - MAX_LINE_BYTES - overhead_without_host - 1);
        let edge = BatchBuilder::new(&host).expect("still accepted");
        assert!(
            edge.would_fit(&longest_line),
            "the longest hook line still fits"
        );
        assert!(
            !edge.would_fit(&"x".repeat(MAX_INGEST_BYTES)),
            "but not a line as large as the whole limit"
        );

        let longer = "h".repeat(host.len() + 1);
        let Err(err) = BatchBuilder::new(&longer) else {
            panic!("one byte more must leave no room for a line");
        };
        assert!(matches!(err, AgentError::HostTooLong { .. }), "{err:?}");
        // 토큰 파일처럼 짧은 이름은 아주 여유가 있습니다.
        let plain = BatchBuilder::new("mac-b").expect("builder");
        assert!(plain.would_fit(&longest_line));
    }

    #[test]
    fn every_line_is_sent_exactly_once_in_order() {
        // 묶음 경계(499/500/501) 주변을 포함해 여러 크기로 확인합니다.
        for count in [0_u64, 1, 2, 499, 500, 501, 1_000, 1_001, 2_501] {
            let fx = fixture();
            let text: String = (1..=count)
                .map(|seq| line(seq, usize::try_from(seq % 7).expect("small") * 200))
                .collect();
            write(&fx.spool, "20260101.jsonl", &text);
            let (seen, cursor, skipped) = drain(&fx.spool, Cursor::start());
            assert_eq!(seen, (1..=count).collect::<Vec<_>>(), "{count} lines");
            assert_eq!(skipped, 0);
            if count > 0 {
                assert_eq!(cursor, Cursor::at("20260101.jsonl", text.len() as u64));
            } else {
                assert_eq!(
                    cursor,
                    Cursor::start(),
                    "an empty spool has no cursor to save"
                );
            }
        }
    }
}
