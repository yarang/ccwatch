//! Claude Code 기록 파일(JSONL)에서 응답의 토큰 수를 읽습니다.
//!
//! 한 줄이 JSON 객체 하나입니다. 셀 것은 **응답** 한 종류뿐입니다: `type`이
//! `"assistant"`이고 `message.id`와 `message.usage`가 있는 줄입니다.
//!
//! ```json
//! {"type":"assistant","isSidechain":false,"timestamp":"2026-12-11T03:12:33.120Z",
//!  "message":{"id":"msg_…","model":"claude-opus-5-5",
//!    "usage":{"input_tokens":2,"cache_creation_input_tokens":49033,
//!             "cache_read_input_tokens":41736,"output_tokens":341,
//!             "output_tokens_details":{"thinking_tokens":284}, …}}}
//! ```
//!
//! - 읽는 키는 다섯 개뿐입니다: `input_tokens`, `output_tokens`,
//!   `cache_creation_input_tokens`, `cache_read_input_tokens`,
//!   `output_tokens_details.thinking_tokens`(없으면 0). 그 밖의 키(`cache_creation`,
//!   `server_tool_use`, `service_tier`, `inference_geo`, `iterations`,
//!   `fallback_credit` 따위)는 읽지 않습니다. 모르는 키가 생겨도 실패하지 않습니다.
//! - 응답이 아닌 줄, `message.id`가 없는 줄, `usage`가 없는 줄, JSON으로 읽을 수 없는
//!   줄은 건너뜁니다.
//! - 줄의 나머지(도구 결과, 대화 내용)는 해석하지도 복사하지도 않습니다. 있는 키만
//!   찾고 모르는 키의 값은 건너뜁니다. 그 글은 어디에도 옮겨 적히지 않습니다.
//!
//! 같은 응답이 여러 줄에 반복되는 것(내용 블록마다 한 줄)은 여기서 보지 않습니다.
//! `message.id`로 한 번만 세는 일은 [`Tally`](super::tally::Tally)가 합니다.

use std::fs::File;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::path::Path;
use std::path::PathBuf;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::UsageCounters;
use ccwatch_core::wire::UsageSource;
use ccwatch_core::wire::is_usage_model;
use ccwatch_core::wire::usage_bucket;
use serde::Deserialize;
use serde::Deserializer;
use serde_json::Value;

use super::tally::Bucket;
use super::tally::Tally;
use crate::error::AgentError;

/// `message.model`이 줄에 없거나 쓸 수 없는 모양일 때 묶음에 쓰는 모델 이름입니다.
///
/// 괄호가 있어 실제 모델 이름과 겹칠 수 없습니다. 응답을 빼놓지 않고 모아 두려고
/// 따로 묶는 것입니다.
pub const UNKNOWN_MODEL: &str = "(unknown)";

/// `message.id`의 길이 상한(글자 수)입니다. 실제 id는 30글자 안팎입니다. 이보다 긴
/// id는 제대로 된 응답이 아니라 보고 그 줄을 건너뜁니다.
const MAX_ID_CHARS: usize = 200;

/// 한 번에 읽는 줄의 상한(바이트)입니다.
///
/// 기록 파일의 줄은 도구 결과나 그림 때문에 커질 수 있습니다. 이보다 커고 개행이
/// 없는 부분은 깨진 것으로 보고 다음 개행까지 버립니다. 메모리를 끝없이 쓰지
/// 않기 위한 안전판입니다.
pub const MAX_LINE_BYTES: u64 = 32 * 1024 * 1024;

/// 너무 긴 줄을 버릴 때 한 번에 읽는 크기(바이트)입니다.
const DISCARD_CHUNK: u64 = 64 * 1024;

/// 셀 응답 한 번분입니다. 한 응답이 여러 줄에 반복되면 줄마다 하나씩 나옵니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// `message.id`입니다. 같은 응답의 반복 줄은 같은 id입니다.
    pub id: String,
    /// `message.model`입니다. 없거나 쓸 수 없는 모양이면 [`UNKNOWN_MODEL`]입니다.
    pub model: String,
    /// `isSidechain`이 `true`입니다. 서브에이전트가 만든 응답이라는 뜻입니다.
    pub subagent: bool,
    /// 줄의 `timestamp`입니다. 없거나 읽을 수 없으면 `None`입니다(묶음에는 읽은
    /// 시각을 씁니다).
    pub at: Option<Timestamp>,
    /// 토큰 다섯 가지와 응답 수 1입니다.
    pub tokens: UsageCounters,
}

/// 줄 하나를 읽은 결과입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    /// 셀 응답입니다.
    Response(Response),
    /// 셀 것이 없는 줄입니다. 응답이 아니거나, `message.id`나 `usage`가 없거나, JSON으로
    /// 읽을 수 없는 줄입니다(쓰는 중인 마지막 줄 포함).
    Nothing,
}

/// 기록 파일의 줄 하나를 읽습니다.
pub fn parse(line: &str) -> Parsed {
    let line = line.trim_end_matches('\r');
    let Ok(fields) = serde_json::from_str::<Fields<'_>>(line) else {
        return Parsed::Nothing;
    };
    if fields.kind != Some("assistant") {
        return Parsed::Nothing;
    }
    let Some(message) = fields.message else {
        return Parsed::Nothing;
    };
    let Some(id) = message
        .id
        .filter(|id| !id.is_empty() && id.chars().count() <= MAX_ID_CHARS)
    else {
        return Parsed::Nothing;
    };
    let Some(usage) = message.usage else {
        return Parsed::Nothing;
    };
    Parsed::Response(Response {
        id: id.to_owned(),
        model: model_of(message.model.as_deref()),
        subagent: fields.sidechain.as_ref() == Some(&Value::Bool(true)),
        at: fields
            .timestamp
            .as_deref()
            .and_then(|text| Timestamp::parse(text).ok()),
        tokens: UsageCounters {
            input: usage.input.unwrap_or_default(),
            output: usage.output.unwrap_or_default(),
            cache_creation: usage.cache_creation.unwrap_or_default(),
            cache_read: usage.cache_read.unwrap_or_default(),
            thinking: usage
                .details
                .as_ref()
                .and_then(|details| details.get("thinking_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or_default(),
            messages: 1,
        },
    })
}

/// `message.model`을 묶음에 쓸 이름으로 바꿉니다.
///
/// 앞뒤 공백을 뗀 이름이 허브의 규칙에 맞으면 그대로입니다. 비어 있거나, 100글자를
/// 넘거나, 제어 문자가 있으면 [`UNKNOWN_MODEL`]입니다. 허브가 거절하는 행을 기기가
/// 만들지 않게 하기 위해서입니다.
fn model_of(model: Option<&str>) -> String {
    let model = model.unwrap_or_default().trim();
    if is_usage_model(model) {
        model.to_owned()
    } else {
        UNKNOWN_MODEL.to_owned()
    }
}

// ---- 줄의 JSON 해석 ----
//
// 필수가 아닌 필드는 너그럽게 읽습니다(`text`·`count`·`any`). 글이어야 하는 자리에
// 다른 값이 와도 줄 전체를 버리지 않고 "없음"으로 둡니다. 모르는 키는 serde가
// 건너뛰는데, 값들을 만들지 않고 문법만 훑어 지나갑니다.

/// 어떤 JSON 값이든 읽습니다.
fn any<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: Deserializer<'de>,
{
    Value::deserialize(deserializer).map(Some)
}

/// 어떤 JSON 값이든 읽어 글자일 때만 돌려줍니다.
fn text<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(value.as_str().map(str::to_owned))
}

/// 어떤 JSON 값이든 읽어 음수가 아닌 정수일 때만 돌려줍니다.
fn count<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(value.as_u64())
}

/// 기록 파일의 줄 가운데 읽는 필드입니다.
#[derive(Deserialize)]
struct Fields<'a> {
    #[serde(rename = "type")]
    kind: Option<&'a str>,
    #[serde(rename = "isSidechain", default, deserialize_with = "any")]
    sidechain: Option<Value>,
    #[serde(default, deserialize_with = "text")]
    timestamp: Option<String>,
    message: Option<Message<'a>>,
}

#[derive(Deserialize)]
struct Message<'a> {
    id: Option<&'a str>,
    #[serde(default, deserialize_with = "text")]
    model: Option<String>,
    usage: Option<Usage>,
}

#[derive(Deserialize, Default)]
struct Usage {
    #[serde(default, rename = "input_tokens", deserialize_with = "count")]
    input: Option<u64>,
    #[serde(default, rename = "output_tokens", deserialize_with = "count")]
    output: Option<u64>,
    #[serde(
        default,
        rename = "cache_creation_input_tokens",
        deserialize_with = "count"
    )]
    cache_creation: Option<u64>,
    #[serde(
        default,
        rename = "cache_read_input_tokens",
        deserialize_with = "count"
    )]
    cache_read: Option<u64>,
    #[serde(default, rename = "output_tokens_details", deserialize_with = "any")]
    details: Option<Value>,
}

// ---- 파일 읽기 ----

/// 한 차례 읽기의 결과입니다.
#[derive(Debug, Clone)]
pub struct ReadOutcome {
    /// 다음에 읽을 바이트 위치입니다. 온전한 줄의 끝이나, 쓰는 중인 마지막 줄의
    /// 앞입니다.
    pub position: u64,
    /// 열 때의 파일 길이입니다. 이 뒤로 쓰인 부분은 다음 차례에 읽습니다.
    pub end: u64,
    /// 바뀐 묶음입니다. 응답이 더해진 묶음과, 값이 바뀐 응답이 빠진 묶음입니다.
    pub changed: Vec<Bucket>,
    /// 셀 응답의 수입니다(반복 줄 포함).
    pub responses: usize,
    /// 건너뛴 줄의 수입니다. 응답이 아닌 줄과 깨진 줄입니다.
    pub skipped: usize,
}

/// `path`를 `from` 바이트부터 끝까지(열 때 기준) 읽어 응답을 `tally`에 더합니다.
///
/// 개행으로 끝난 온전한 줄만 읽습니다. 마지막 줄이 줄바꿈으로 끝나지 않으면 아직
/// 쓰는 중인 줄이므로 세지 않고 읽기 위치를 그 앞에 둡니다. `now`는 `timestamp`가 없는
/// 줄의 묶음에 쓰는 시각입니다.
pub fn read(
    path: &Path,
    from: u64,
    now: Timestamp,
    tally: &mut Tally,
) -> Result<ReadOutcome, AgentError> {
    let mut lines = Lines::open(path, from)?;
    let mut buffer = Vec::with_capacity(4096);
    let mut read = ReadOutcome {
        position: from,
        end: lines.end(),
        changed: Vec::new(),
        responses: 0,
        skipped: 0,
    };
    loop {
        let line = match lines.next(&mut buffer)? {
            Step::Line(bytes) => bytes,
            Step::TooLong => {
                read.skipped += 1;
                continue;
            }
            Step::End => break,
        };
        let Some(line) = std::str::from_utf8(line).ok() else {
            read.skipped += 1;
            continue;
        };
        match parse(line) {
            Parsed::Response(response) => {
                read.changed
                    .extend(tally.add(&response, now).changed().cloned());
                read.responses += 1;
            }
            Parsed::Nothing => read.skipped += 1,
        }
    }
    read.position = lines.position();
    Ok(read)
}

/// 기록 파일의 열린 손잡이와 읽는 위치입니다.
struct Lines {
    /// 오류 메시지에 적을 경로입니다.
    path: PathBuf,
    reader: BufReader<File>,
    position: u64,
    end: u64,
    /// 너무 긴 줄을 버릴 때 쓰는 버퍼입니다. 줄마다 만들지 않기 위해 들고 있습니다.
    scratch: Vec<u8>,
}

/// [`Lines::next`]의 결과입니다.
enum Step<'a> {
    /// 개행으로 끝난 줄입니다. 개행과 그 앞의 `\r`은 떼어 있습니다.
    Line(&'a [u8]),
    /// 상한([`MAX_LINE_BYTES`]) 안에 개행이 없던 줄입니다. 다음 개행까지 버렸습니다.
    TooLong,
    /// 읽을 온전한 줄이 더 없습니다.
    End,
}

impl Lines {
    /// `path`를 `from`부터 읽는 판독기를 만듭니다. `from`이 파일 길이를 넘으면 끝에서
    /// 시작합니다.
    fn open(path: &Path, from: u64) -> Result<Self, AgentError> {
        let file = File::open(path).map_err(|err| AgentError::fs("open transcript", path, err))?;
        let end = file
            .metadata()
            .map_err(|err| AgentError::fs("read the size of", path, err))?
            .len();
        let from = from.min(end);
        let mut reader = BufReader::new(file);
        reader
            .seek(SeekFrom::Start(from))
            .map_err(|err| AgentError::fs("seek in transcript", path, err))?;
        Ok(Self {
            path: path.to_path_buf(),
            reader,
            position: from,
            end,
            scratch: Vec::new(),
        })
    }

    /// 열 때의 파일 길이입니다.
    fn end(&self) -> u64 {
        self.end
    }

    /// 다음에 읽을 바이트 위치입니다.
    fn position(&self) -> u64 {
        self.position
    }

    fn io(&self, action: &'static str, err: std::io::Error) -> AgentError {
        AgentError::fs(action, &self.path, err)
    }

    /// 다음 줄을 `out`에 읽습니다. 돌려준 [`Step::Line`]의 조각은 `out`을 가리키므로
    /// 다음 호출 전까지만 유효합니다.
    fn next<'a>(&mut self, out: &'a mut Vec<u8>) -> Result<Step<'a>, AgentError> {
        out.clear();
        let started = self.position;
        if started >= self.end {
            return Ok(Step::End);
        }
        let cap = MAX_LINE_BYTES.min(self.end - started);
        let read = (&mut self.reader)
            .take(cap)
            .read_until(b'\n', out)
            .map_err(|err| self.io("read transcript", err))?;
        self.position += u64::try_from(read).unwrap_or(u64::MAX);
        if read == 0 {
            // 열린 뒤에 파일이 줄었습니다. 다음 차례에 처음부터 다시 봅니다.
            return Ok(Step::End);
        }
        if out.last() == Some(&b'\n') {
            out.pop();
            if out.last() == Some(&b'\r') {
                out.pop();
            }
            return Ok(Step::Line(out));
        }
        if u64::try_from(read).unwrap_or(u64::MAX) < cap {
            // 파일 끝에서 개행 없이 멈췄습니다. 아직 쓰는 중인 줄입니다.
            self.rewind(started)?;
            return Ok(Step::End);
        }
        // 상한 안에 개행이 없습니다. 깨진 부분으로 보고 다음 개행까지 버립니다.
        loop {
            self.scratch.clear();
            if self.position >= self.end {
                self.rewind(started)?;
                return Ok(Step::End);
            }
            let left = self.end - self.position;
            let read = (&mut self.reader)
                .take(left.min(DISCARD_CHUNK))
                .read_until(b'\n', &mut self.scratch)
                .map_err(|err| self.io("read transcript", err))?;
            if read == 0 {
                self.rewind(started)?;
                return Ok(Step::End);
            }
            self.position += u64::try_from(read).unwrap_or(u64::MAX);
            if self.scratch.last() == Some(&b'\n') {
                return Ok(Step::TooLong);
            }
        }
    }

    /// 읽기 위치를 `position`으로 되돌립니다.
    fn rewind(&mut self, position: u64) -> Result<(), AgentError> {
        self.reader
            .seek(SeekFrom::Start(position))
            .map_err(|err| self.io("seek in transcript", err))?;
        self.position = position;
        Ok(())
    }
}

/// `offset` 바이트 앞이 줄 경계인지(바로 앞 글자가 개행인지) 알려 줍니다.
///
/// 수집기는 저장해 둔 위치에서 읽기를 이어갑니다. 파일이 그 사이에 다른 내용으로
/// 바뀌었다면 그 위치는 줄 가운데일 수 있습니다. 그러면 처음부터 다시 읽어야 합니다.
pub fn preceded_by_newline(path: &Path, offset: u64) -> Result<bool, AgentError> {
    if offset == 0 {
        return Ok(true);
    }
    let mut file = File::open(path).map_err(|err| AgentError::fs("open transcript", path, err))?;
    file.seek(SeekFrom::Start(offset - 1))
        .map_err(|err| AgentError::fs("seek in transcript", path, err))?;
    let mut byte = [0_u8; 1];
    let read = file
        .read(&mut byte)
        .map_err(|err| AgentError::fs("read transcript", path, err))?;
    Ok(read == 1 && byte[0] == b'\n')
}

/// 응답 하나가 속한 묶음의 열쇠를 만듭니다. 줄에 시각이 없으면 `now`의 묶음입니다.
///
/// 시각이 표현할 수 없는 범위라 묶음 이름을 쓸 수 없으면 `None`입니다.
pub(super) fn bucket_of(response: &Response, now: Timestamp) -> Option<Bucket> {
    let bucket = usage_bucket(response.at.unwrap_or(now));
    (!bucket.is_empty()).then(|| Bucket {
        model: response.model.clone(),
        source: if response.subagent {
            UsageSource::Subagent
        } else {
            UsageSource::Main
        },
        bucket,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Timestamp = Timestamp::UNIX_EPOCH;

    /// 응답 줄 조각입니다. `id`와 `usage`는 `None`이면 빠집니다. 내용 블록에는
    /// 대화 글이 있지만 읽지 않습니다.
    fn assistant(id: Option<&str>, usage: Option<&str>) -> String {
        let id = id.map_or(String::new(), |id| format!("\"id\":\"{id}\","));
        let usage = usage.map_or(String::new(), |usage| format!("\"usage\":{usage},"));
        format!(
            r#"{{"type":"assistant","message":{{{id}"model":"claude-opus-5-5",{usage}"content":[{{"type":"text","text":"SECRET-CONVERSATION-TEXT"}}]}}}}"#
        )
    }

    const USAGE: &str = "{\"input_tokens\":2,\"cache_creation_input_tokens\":49033,\
         \"cache_read_input_tokens\":41736,\"output_tokens\":341,\
         \"output_tokens_details\":{\"thinking_tokens\":284}}";

    fn response(id: &str) -> Response {
        Response {
            id: id.to_owned(),
            model: "claude-opus-5-5".to_owned(),
            subagent: false,
            at: None,
            tokens: UsageCounters {
                input: 2,
                output: 341,
                cache_creation: 49_033,
                cache_read: 41_736,
                thinking: 284,
                messages: 1,
            },
        }
    }

    #[test]
    fn a_response_line_yields_id_model_time_and_five_kinds_of_tokens() {
        let line = concat!(
            r#"{"parentUuid":"x","isSidechain":false,"userType":"external","#,
            r#""cwd":"/Users/alice/secret-project","sessionId":"s","#,
            r#""timestamp":"2026-12-11T03:12:33.120Z","type":"assistant","#,
            r#""message":{"id":"msg_1","model":"claude-opus-5-5","role":"assistant","#,
            r#""content":[{"type":"tool_use","input":{"command":"rm -rf /"}}],"#,
            r#""usage":{"input_tokens":2,"cache_creation_input_tokens":49033,"#,
            r#""cache_read_input_tokens":41736,"output_tokens":341,"#,
            r#""output_tokens_details":{"thinking_tokens":284}}},"uuid":"u"}"#
        );
        let Parsed::Response(found) = parse(line) else {
            panic!("not a response: {line}");
        };
        assert_eq!(found.id, "msg_1");
        assert_eq!(found.model, "claude-opus-5-5");
        assert!(!found.subagent);
        assert_eq!(found.at, Timestamp::parse("2026-12-11T03:12:33.120Z").ok());
        assert_eq!(found.tokens.input, 2);
        assert_eq!(found.tokens.output, 341);
        assert_eq!(found.tokens.cache_creation, 49_033);
        assert_eq!(found.tokens.cache_read, 41_736);
        assert_eq!(found.tokens.thinking, 284);
        assert_eq!(found.tokens.messages, 1);
        assert_eq!(
            bucket_of(&found, NOW).expect("a bucket").bucket,
            "2026-12-11T03:00:00Z"
        );
        assert_eq!(
            bucket_of(&found, NOW).expect("a bucket").source,
            UsageSource::Main
        );
    }

    #[test]
    fn unknown_keys_never_fail_and_are_never_read() {
        // 실측(2026-12-11)에서 `usage` 옆에 있던 키들입니다. 그 밖에 어떤 키가 와도
        // 같습니다.
        let usage = concat!(
            r#"{"input_tokens":2,"cache_creation_input_tokens":49033,"#,
            r#""cache_read_input_tokens":41736,"output_tokens":341,"#,
            r#""output_tokens_details":{"thinking_tokens":284,"future":{"a":[1,2,3]}},"#,
            r#""cache_creation":{"ephemeral_5m_input_tokens":49033,"ephemeral_1h_input_tokens":0},"#,
            r#""server_tool_use":{"web_search_requests":0,"web_fetch_requests":0},"#,
            r#""service_tier":"standard","inference_geo":"us","iterations":[],"#,
            r#""fallback_credit":null,"speed":"standard"}"#
        );
        let Parsed::Response(found) = parse(&assistant(Some("msg_1"), Some(usage))) else {
            panic!("not a response");
        };
        assert_eq!(found, response("msg_1"));
        // `thinking_tokens`가 없으면 0입니다.
        let no_thinking = "{\"input_tokens\":5,\"output_tokens\":7}";
        let Parsed::Response(found) = parse(&assistant(Some("msg_2"), Some(no_thinking))) else {
            panic!("not a response");
        };
        assert_eq!(found.tokens.thinking, 0);
        assert_eq!(found.tokens.input, 5);
        assert_eq!(found.tokens.cache_read, 0);
        // 꼭대기의 모르는 키, `message` 안의 모르는 키, 깊이가 아주 깊은 값도 넘어갑니다.
        let deep = format!("{}{}", "{\"a\":[".repeat(200), "]}".repeat(200));
        let mut line = assistant(Some("msg_3"), Some(USAGE));
        line.pop();
        line.push_str(&format!(",\"deep\":{deep}}}"));
        assert!(matches!(parse(&line), Parsed::Response(_)), "{line}");
    }

    #[test]
    fn lines_without_an_id_or_usage_or_with_a_broken_shape_are_skipped() {
        let cases = [
            // `message.id`가 없습니다.
            assistant(None, Some(USAGE)),
            assistant(Some(""), Some(USAGE)),
            // `usage`가 없습니다.
            assistant(Some("msg_1"), None),
            assistant(Some("msg_1"), Some("null")),
            // 응답이 아닌 종류입니다.
            format!("{{\"type\":\"user\",\"message\":{{\"id\":\"msg_1\",\"usage\":{USAGE}}}}}"),
            format!("{{\"type\":\"system\",\"message\":{{\"id\":\"msg_1\",\"usage\":{USAGE}}}}}"),
            format!("{{\"message\":{{\"id\":\"msg_1\",\"usage\":{USAGE}}}}}"),
            // JSON으로 읽을 수 없습니다(쓰는 중인 마지막 줄).
            assistant(Some("msg_1"), Some(USAGE))
                .trim_end_matches('}')
                .to_owned(),
            "not json".to_owned(),
            "".to_owned(),
            // id가 너무 깁니다.
            assistant(Some(&"m".repeat(MAX_ID_CHARS + 1)), Some(USAGE)),
        ];
        for case in cases {
            assert_eq!(parse(&case), Parsed::Nothing, "{case}");
        }
        // 길이의 경계는 받습니다.
        assert!(matches!(
            parse(&assistant(Some(&"m".repeat(MAX_ID_CHARS)), Some(USAGE))),
            Parsed::Response(_)
        ));
    }

    #[test]
    fn known_keys_with_odd_values_do_not_lose_the_response() {
        // 꼭 필요한 것은 `type`, `message.id`, `usage`뿐입니다. 그 밖의 필드에 다른
        // 자료형이 와도 응답은 살리고 그 값은 없는 것으로 둡니다.
        let line = concat!(
            r#"{"type":"assistant","isSidechain":"yes","timestamp":1762835553,"#,
            r#""message":{"id":"msg_1","model":7,"#,
            r#""usage":{"input_tokens":"2","output_tokens":-3,"cache_creation_input_tokens":1.5,"#,
            r#""cache_read_input_tokens":null,"output_tokens_details":[1]}}}"#
        );
        let Parsed::Response(found) = parse(line) else {
            panic!("the response survives: {line}");
        };
        assert_eq!(found.model, UNKNOWN_MODEL);
        assert!(!found.subagent);
        assert_eq!(
            found.at, None,
            "a numeric timestamp is the same as a missing one"
        );
        assert_eq!(
            found.tokens,
            UsageCounters {
                messages: 1,
                ..UsageCounters::default()
            }
        );
        // 줄 끝의 `\r\n`과 `\n`은 같습니다.
        let plain = assistant(Some("msg_1"), Some(USAGE));
        assert_eq!(parse(&format!("{plain}\r")), parse(&plain));
    }

    #[test]
    fn a_model_that_the_hub_would_refuse_is_grouped_as_unknown() {
        let with_model = |model: &str| {
            let line = format!(
                "{{\"type\":\"assistant\",\"message\":{{\"id\":\"m\",\"model\":{model},\"usage\":{USAGE}}}}}"
            );
            match parse(&line) {
                Parsed::Response(found) => found.model,
                Parsed::Nothing => panic!("a response: {line}"),
            }
        };
        assert_eq!(with_model("\"glm-5.4\""), "glm-5.4");
        assert_eq!(with_model("\"  claude-opus-5-5 \""), "claude-opus-5-5");
        assert_eq!(
            with_model("\"[1m]claude-sonnet-5-5\""),
            "[1m]claude-sonnet-5-5"
        );
        // 모델 이름은 그대로 나뉘어 보입니다. 모으는 쪽이 이름의 뜻을 가리지 않습니다.
        assert_eq!(with_model("null"), UNKNOWN_MODEL);
        assert_eq!(with_model("\"\""), UNKNOWN_MODEL);
        assert_eq!(with_model("\"   \""), UNKNOWN_MODEL);
        assert_eq!(with_model("42"), UNKNOWN_MODEL);
        assert_eq!(with_model("\"model\\nname\""), UNKNOWN_MODEL);
        assert_eq!(
            with_model(&format!("\"{}\"", "m".repeat(101))),
            UNKNOWN_MODEL
        );
        assert_eq!(
            with_model(&format!("\"{}\"", "모".repeat(100))),
            "모".repeat(100)
        );
    }

    #[test]
    fn a_sidechain_response_is_a_subagent_response() {
        let mut line = assistant(Some("msg_1"), Some(USAGE));
        line.insert(1, ' ');
        let line = line.replacen("{ ", "{\"isSidechain\":true,", 1);
        let Parsed::Response(found) = parse(&line) else {
            panic!("a response: {line}");
        };
        assert!(found.subagent);
        assert_eq!(
            bucket_of(&found, NOW).expect("a bucket").source,
            UsageSource::Subagent
        );
    }

    #[test]
    fn a_line_time_decides_the_bucket_and_a_missing_one_uses_now() {
        let now = Timestamp::parse("2026-12-11T05:59:59.000Z").expect("valid");
        let at = |text: Option<&str>| {
            let mut response = response("msg_1");
            response.at = text.and_then(|text| Timestamp::parse(text).ok());
            bucket_of(&response, now).expect("a bucket").bucket
        };
        assert_eq!(at(Some("2026-12-11T03:59:59.999Z")), "2026-12-11T03:00:00Z");
        assert_eq!(
            at(Some("2026-12-11T12:00:00+09:00")),
            "2026-12-11T03:00:00Z"
        );
        assert_eq!(at(None), "2026-12-11T05:00:00Z");
        assert_eq!(at(Some("garbage")), "2026-12-11T05:00:00Z");
    }

    /// 쓸 파일 하나를 만듭니다. (임시 공간, 경로)입니다.
    fn tmp_file(name: &str, contents: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join(name);
        std::fs::write(&path, contents).expect("write");
        (dir, path)
    }

    #[test]
    fn reading_counts_whole_lines_and_waits_for_the_torn_last_one() {
        let one = format!("{}\n", assistant(Some("msg_1"), Some(USAGE)));
        let two = format!("{}\n", assistant(Some("msg_2"), Some(USAGE)));
        let torn = assistant(Some("msg_3"), Some(USAGE));
        let bytes = format!("not json\n{one}{two}{}", &torn[..torn.len() / 2]);
        let (_dir, path) = tmp_file("t.jsonl", bytes.as_bytes());

        let mut tally = Tally::default();
        let read = super::read(&path, 0, NOW, &mut tally).expect("read");
        assert_eq!(read.responses, 2, "the torn line is not read yet");
        assert_eq!(read.skipped, 1, "not json");
        assert_eq!(read.end, bytes.len() as u64);
        assert_eq!(
            read.position,
            (bytes.len() - torn.len() / 2) as u64,
            "the position sits in front of the torn line"
        );
        assert_eq!(read.changed.len(), 2);
        // 이 시험의 줄에는 시각이 없어 모두 `now`의 한 묶음에 듭니다.
        assert_eq!(tally.total().messages, 2);

        // 조각이 온전한 줄로 끝난 파일입니다. 앞의 두 줄은 건너뛰고(앞서 읽은 위치에서)
        // 그 줄만 셉니다.
        let torn_at = (bytes.len() - torn.len() / 2) as u64;
        let mut complete = bytes.clone();
        complete.push_str(&torn[torn.len() / 2..]);
        complete.push('\n');
        let (_dir, path) = tmp_file("t.jsonl", complete.as_bytes());
        let mut tally = Tally::default();
        super::read(&path, 0, NOW, &mut tally).expect("the first two lines");
        let second = super::read(&path, torn_at, NOW, &mut tally).expect("read again");
        assert_eq!(second.responses, 1);
        assert_eq!(second.skipped, 0, "only the new bytes are looked at");
        assert_eq!(second.position, complete.len() as u64);
        assert_eq!(second.end, complete.len() as u64);
        let total: UsageCounters = tally
            .iter()
            .map(|(_, counters)| *counters)
            .fold(UsageCounters::default(), UsageCounters::saturating_add);
        assert_eq!(total.messages, 3);
        // 더 읽을 것이 없습니다.
        let third = super::read(&path, second.position, NOW, &mut tally).expect("read again");
        assert_eq!(
            (third.responses, third.skipped, third.position),
            (0, 0, complete.len() as u64)
        );
        // 위치가 파일 길이를 넘으면(줄어든 파일) 끝에서 시작합니다.
        let fourth = super::read(&path, u64::MAX, NOW, &mut tally).expect("read again");
        assert_eq!(fourth.position, complete.len() as u64);
    }

    #[test]
    fn crlf_ends_a_line_and_offsets_sit_on_line_boundaries() {
        let one = format!("{}\r\n", assistant(Some("msg_1"), Some(USAGE)));
        let last = format!("{}\n", assistant(Some("msg_2"), Some(USAGE)));
        let bytes = format!("{one}{last}");
        let (_dir, path) = tmp_file("t.jsonl", bytes.as_bytes());
        let mut tally = Tally::default();
        let read = super::read(&path, 0, NOW, &mut tally).expect("read");
        assert_eq!(read.responses, 2, "`\\r\\n` and `\\n` both end a line");
        assert_eq!(read.skipped, 0, "the `\\r` is not part of the JSON");
        assert_eq!(read.position, bytes.len() as u64);
        // 읽기 위치의 바로 앞은 늘 개행입니다. 그래야 다음 차례가 줄 경계에서 시작합니다.
        assert!(preceded_by_newline(&path, read.position).expect("check"));
        assert!(!preceded_by_newline(&path, read.position - 1).expect("check"));
        assert!(preceded_by_newline(&path, one.len() as u64).expect("check"));
        assert!(preceded_by_newline(&path, 0).expect("check"));
        // 열린 뒤 줄이 더 붙어도 열 때의 길이까지만 읽습니다(두 번째 파일).
        let mut more = bytes.clone();
        more.push_str(&format!("{}\n", assistant(Some("msg_3"), Some(USAGE))));
        let (_dir, path) = tmp_file("t.jsonl", more.as_bytes());
        let read = super::read(&path, 0, NOW, &mut Tally::default()).expect("read");
        assert_eq!(read.responses, 3);
        assert_eq!(read.position, more.len() as u64);
    }

    #[test]
    fn a_huge_line_without_a_newline_is_discarded_and_reading_goes_on() {
        // 상한을 넘는 개행 없는 부분 다음에 온전한 줄이 있어도 그 줄은 셉니다.
        let mut bytes = vec![b'x'; usize::try_from(MAX_LINE_BYTES).expect("fits") + 10];
        bytes.push(b'\n');
        let line = format!("{}\n", assistant(Some("msg_1"), Some(USAGE)));
        bytes.extend_from_slice(line.as_bytes());
        let (_dir, path) = tmp_file("big.jsonl", &bytes);
        let mut tally = Tally::default();
        let read = super::read(&path, 0, NOW, &mut tally).expect("read");
        assert_eq!((read.responses, read.skipped), (1, 1));
        assert_eq!(read.position, bytes.len() as u64);
    }

    #[test]
    fn invalid_utf8_lines_are_skipped_not_fatal() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"\xff\xfe broken utf8\n");
        bytes.extend_from_slice(assistant(Some("msg_1"), Some(USAGE)).as_bytes());
        bytes.push(b'\n');
        let (_dir, path) = tmp_file("t.jsonl", &bytes);
        let mut tally = Tally::default();
        let read = super::read(&path, 0, NOW, &mut tally).expect("read");
        assert_eq!((read.responses, read.skipped), (1, 1));
        assert_eq!(read.position, bytes.len() as u64);
    }
}
