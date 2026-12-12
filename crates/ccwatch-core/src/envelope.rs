//! 이벤트 봉투 (설계 §5.1). hook → spool → hub로 전달되는 한 줄의 계약입니다.
//!
//! ```text
//! { "v": 1, "provider": "claude", "host": "mac-b", "seq": 18234,
//!   "ts": "2026-12-04T05:12:33.120Z", "claude_pid": 22380,
//!   "proc_start": "2026-12-04T04:02:22Z",
//!   "parent_claude_pid": 22300, "parent_proc_start": "2026-12-04T03:40:10Z",
//!   "entrypoint": "sdk-cli",
//!   "event": "PermissionRequest",
//!   "session_id": "…", "cwd": "…", "data": { … } }
//! ```
//!
//! `parent_claude_pid`·`parent_proc_start`·`entrypoint`는 M9 2단계에서 더한 선택
//! 필드입니다. 이 세션을 띄운 세션의 `claude` 프로세스가 있을 때만 부모 필드에 값이
//! 있고, `entrypoint`는 hook 환경 변수 `CLAUDE_CODE_ENTRYPOINT`의 짧은 식별자입니다
//! (없거나 형식이 맞지 않으면 `null`). 프로세스 경로·이름·인자는 들어가지 않습니다.

use std::fmt;

use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde_json::Map;
use serde_json::Value;
use time::Duration;
use time::OffsetDateTime;
use time::UtcOffset;
use time::format_description::FormatItem;
use time::format_description::well_known::Rfc3339;
use time::macros::format_description;

use crate::config::Config;
use crate::filter;

/// 봉투 형식 버전입니다.
pub const ENVELOPE_VERSION: u32 = 1;

/// 이벤트를 만든 도구입니다. 봉투에 `provider` 필드를 둔 이유는 §11에 있습니다.
pub const PROVIDER: &str = "claude";

/// spool 한 줄의 최대 길이입니다. 개행까지 포함해 이 값 **미만**이어야 합니다.
///
/// 설계 §4의 "4 KiB 미만"입니다.
pub const MAX_LINE_BYTES: usize = 4 * 1024;

/// 봉투 `entrypoint` 필드의 최대 길이(ASCII 글자 수)입니다.
pub const MAX_ENTRYPOINT_CHARS: usize = 32;

/// `CLAUDE_CODE_ENTRYPOINT` 값을 봉투·허브에 쓸 수 있는 모양으로 다듬습니다.
///
/// - 앞뒤 공백을 떼고, 비어 있으면 버립니다(`None`).
/// - `[A-Za-z0-9._-]` 밖의 글자가 하나라도 있으면 버립니다(`None`).
/// - [`MAX_ENTRYPOINT_CHARS`](32)자를 넘으면 앞 32자만 남깁니다.
pub fn sanitize_entrypoint(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return None;
    }
    let capped = &trimmed[..trimmed.len().min(MAX_ENTRYPOINT_CHARS)];
    Some(capped.to_owned())
}

/// `ts`를 JSON으로 쓰는 형식입니다: `2026-12-04T05:12:33.120Z`.
///
/// 소수부는 항상 세 자리입니다. 길이가 고정되어 글자순 정렬이 시각순서와 같습니다.
/// `time`의 기본 RFC 3339 출력은 `…33.12Z`처럼 영을 떼어내므로 쓰지 않습니다.
const RFC3339_MILLIS: &[FormatItem] =
    format_description!("[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z");

/// `proc_start`를 JSON으로 쓰는 형식입니다: `2026-12-04T04:02:22Z` (초 단위).
const RFC3339_SECS: &[FormatItem] =
    format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]Z");

/// 시각 처리 오류입니다.
#[derive(Debug, thiserror::Error)]
pub enum TimestampError {
    /// RFC 3339 문자열이 아닙니다.
    #[error("{0:?} is not an RFC 3339 timestamp")]
    Parse(String, #[source] time::error::Parse),
    /// 연도가 네 자리로 표현되지 않아 RFC 3339로 쓸 수 없습니다.
    #[error("year of {0:?} is outside the range 0000..=9999")]
    OutOfRange(String),
}

/// RFC 3339 UTC 문자열로 오가는 시각입니다.
///
/// JSON에서 `ts`는 `"2026-12-04T05:12:33.120Z"`(밀리초 세 자리 고정), `proc_start`는
/// `"2026-12-04T04:02:22Z"`(초 단위)입니다. 읽을 때는 어떤 정밀도의 RFC 3339든
/// 받아 UTC로 맞춥니다. 잘못된 시각 문자열은 역직렬화 단계에서 거부되므로 봉투에는
/// 유효한 시각만 들어 있습니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(OffsetDateTime);

impl Timestamp {
    /// 유닉스 epoch(`1970-01-01T00:00:00Z`)입니다.
    pub const UNIX_EPOCH: Self = Self(OffsetDateTime::UNIX_EPOCH);

    /// 지금(UTC)입니다.
    pub fn now() -> Self {
        Self::new(OffsetDateTime::now_utc()).unwrap_or(Self::UNIX_EPOCH)
    }

    /// 유닉스 시각(초)을 UTC 시각으로 바꿉니다.
    pub fn from_unix_secs(secs: i64) -> Option<Self> {
        Self::new(OffsetDateTime::from_unix_timestamp(secs).ok()?)
    }

    /// 시각을 UTC로 맞추고 밀리초 아래는 버립니다.
    ///
    /// 쓸 때 소수부가 세 자리까지만 나가므로, 여기서 맞춰 두면 읽은 것과 쓴 것이
    /// 항상 같습니다. 연도가 네 자리로 표현되지 않으면 `None`입니다.
    fn new(offset: OffsetDateTime) -> Option<Self> {
        let utc = offset.to_offset(UtcOffset::UTC);
        let millis = u32::from(utc.millisecond());
        let candidate = Self(utc.replace_nanosecond(millis * 1_000_000).ok()?);
        candidate
            .render()
            .is_some()
            .then_some(candidate)
            .filter(|candidate| candidate.to_seconds_string().is_some())
    }

    /// RFC 3339 문자열을 해석합니다. 시간대가 있으면 UTC로 바꿉니다.
    pub fn parse(text: &str) -> Result<Self, TimestampError> {
        let parsed = OffsetDateTime::parse(text, &Rfc3339)
            .map_err(|err| TimestampError::Parse(text.to_owned(), err))?;
        Self::new(parsed).ok_or_else(|| TimestampError::OutOfRange(text.to_owned()))
    }

    /// `ts` 꼴의 문자열입니다: `2026-12-04T05:12:33.120Z`.
    fn render(&self) -> Option<String> {
        self.0.format(RFC3339_MILLIS).ok()
    }

    /// `proc_start` 꼴의 문자열입니다: `2026-12-04T04:02:22Z`.
    fn to_seconds_string(self) -> Option<String> {
        self.0.format(RFC3339_SECS).ok()
    }

    /// 메모리 표현 그대로의 시각입니다.
    pub const fn as_offset_datetime(self) -> OffsetDateTime {
        self.0
    }

    /// 유닉스 시각(초)입니다.
    pub const fn unix_timestamp(self) -> i64 {
        self.0.unix_timestamp()
    }

    /// 일정 시간만큼 앞선 시각입니다. `time`이 범위 넘침으로 거절하면 `None`입니다.
    ///
    /// 원격 조작의 만료 시각처럼 "지금으로부터 N초 뒤"를 구할 때 씁니다.
    pub fn checked_add(self, duration: Duration) -> Option<Self> {
        self.0.checked_add(duration).and_then(Self::new)
    }

    /// 일정 시간만큼 뒤인 시각입니다. `time`이 범위 넘침으로 거절하면 `None`입니다.
    ///
    /// 보관 기한처럼 "지금으로부터 N일 전"을 구할 때 씁니다.
    pub fn checked_sub(self, duration: Duration) -> Option<Self> {
        self.0.checked_sub(duration).and_then(Self::new)
    }

    /// `YYYYMMDD`(UTC)입니다. spool 파일 이름에 씁니다.
    pub fn utc_date_compact(self) -> String {
        let t = self.0;
        format!("{:04}{:02}{:02}", t.year(), u8::from(t.month()), t.day())
    }

    /// `YYYYMMDD-HHMMSS`(UTC)입니다. 백업 파일 이름에 씁니다.
    pub fn utc_compact(self) -> String {
        let t = self.0;
        format!(
            "{}-{:02}{:02}{:02}",
            self.utc_date_compact(),
            t.hour(),
            t.minute(),
            t.second()
        )
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.render() {
            Some(text) => f.write_str(&text),
            None => f.write_str("<invalid timestamp>"),
        }
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.render() {
            Some(text) => serializer.serialize_str(&text),
            None => Err(serde::ser::Error::custom(
                "timestamp year is outside the range 0000..=9999",
            )),
        }
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TimestampVisitor;

        impl serde::de::Visitor<'_> for TimestampVisitor {
            type Value = Timestamp;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an RFC 3339 timestamp string")
            }

            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Self::Value, E> {
                Timestamp::parse(text).map_err(E::custom)
            }
        }

        deserializer.deserialize_str(TimestampVisitor)
    }
}

/// `proc_start`를 초 단위 문자열이나 `null`로 씁니다.
///
/// 봉투와 하트비트의 프로세스 목록이 같은 꼴을 씁니다. 허브는 이 함수로 열에도
/// 같은 꼴을 저장합니다.
pub fn serialize_proc_start<S: Serializer>(
    start: &Option<Timestamp>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match start.and_then(format_proc_start_seconds) {
        Some(text) => serializer.serialize_str(&text),
        None => serializer.serialize_none(),
    }
}

/// `proc_start`를 JSON에 쓰는 꼴 그대로의 초 단위 문자열로 돌려줍니다.
///
/// `2026-12-04T04:02:22.000Z`는 `2026-12-04T04:02:22Z`가 됩니다. 표현 범위를
/// 벗어나면 `None`입니다.
pub fn format_proc_start_seconds(start: Timestamp) -> Option<String> {
    start.to_seconds_string()
}

/// v1 이벤트 봉투입니다. 필드 이름이 JSON 키 그대로입니다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    /// 봉투 형식 버전. 항상 [`ENVELOPE_VERSION`]입니다.
    pub v: u32,
    /// 이벤트를 만든 도구. 항상 [`PROVIDER`]입니다.
    pub provider: String,
    /// 기기 이름(설정의 `host`).
    pub host: String,
    /// 기기별 일련 번호. 1부터 시작하고 기기 안에서 단조 증가합니다.
    pub seq: u64,
    /// hook이 실행된 시각입니다. 기기 시계이며 UTC입니다.
    pub ts: Timestamp,
    /// 이 hook을 실행하게 한 `claude` 프로세스의 pid입니다. 못 찾으면 `null`입니다.
    pub claude_pid: Option<u32>,
    /// `claude_pid` 프로세스의 시작 시각입니다. pid 재사용을 가리는 데 씁니다.
    ///
    /// JSON에서는 초 단위입니다(`2026-12-04T04:02:22Z`). 프로세스 시작 시각은 초
    /// 단위로만 알 수 있습니다.
    #[serde(serialize_with = "serialize_proc_start")]
    pub proc_start: Option<Timestamp>,
    /// 이 세션을 띄운 세션의 `claude` 프로세스의 pid입니다(M9 2단계). `claude_pid`에서
    /// 부모 사슬을 더 올라가 다음으로 만난 `claude` 프로세스입니다. 없으면 `null`입니다.
    ///
    /// 옛 봉투에는 이 키가 없습니다. 읽을 때는 없는 것을 `null`로 보고, 쓸 때는 항상
    /// 씁니다(`null` 포함). 옛 hub는 모르는 키를 넘겨 새 봉투를 그대로 읽습니다.
    #[serde(default)]
    pub parent_claude_pid: Option<u32>,
    /// `parent_claude_pid` 프로세스의 시작 시각입니다. pid 재사용을 가리는 데 씁니다.
    /// `proc_start`와 같은 초 단위입니다.
    #[serde(default, serialize_with = "serialize_proc_start")]
    pub parent_proc_start: Option<Timestamp>,
    /// 이 세션을 실행한 Claude Code의 진입점입니다(예: `claude-desktop`, `cli`,
    /// `sdk-cli`, `claude-vscode`). hook이 환경 변수 `CLAUDE_CODE_ENTRYPOINT`에서
    /// 읽습니다. 없거나 형식이 맞지 않으면 `null`입니다.
    ///
    /// 옛 봉투에는 이 키가 없습니다. 읽을 때는 없는 것을 `null`로 보고, 쓸 때는 항상
    /// 씁니다(`null` 포함). 옛 hub는 모르는 키를 넘겨 새 봉투를 그대로 읽습니다.
    #[serde(default)]
    pub entrypoint: Option<String>,
    /// hook 이벤트 이름입니다(예: `PermissionRequest`).
    pub event: String,
    /// Claude Code 세션 id입니다.
    pub session_id: String,
    /// 세션의 현재 작업 디렉터리입니다.
    pub cwd: String,
    /// §5.1 허용 목록에 있는 필드만 듭니다.
    #[serde(default)]
    pub data: Map<String, Value>,
}

/// 봉투를 만들 때 hook이 채워 넣는, 페이로드 바깥의 정보입니다.
#[derive(Debug, Clone, Copy)]
pub struct EnvelopeContext<'a> {
    /// 기기 이름입니다.
    pub host: &'a str,
    /// 이 봉투의 일련 번호입니다.
    pub seq: u64,
    /// hook이 실행된 시각입니다.
    pub ts: Timestamp,
    /// `claude` 프로세스의 pid입니다.
    pub claude_pid: Option<u32>,
    /// `claude_pid` 프로세스의 시작 시각입니다.
    pub proc_start: Option<Timestamp>,
    /// 이 세션을 띄운 세션의 `claude` 프로세스의 pid입니다(M9 2단계). 없으면 `None`입니다.
    pub parent_claude_pid: Option<u32>,
    /// `parent_claude_pid` 프로세스의 시작 시각입니다.
    pub parent_proc_start: Option<Timestamp>,
    /// hook 환경 변수 `CLAUDE_CODE_ENTRYPOINT`에서 읽은 진입점입니다. 없으면 `None`입니다.
    pub entrypoint: Option<&'a str>,
    /// 기기 설정입니다. 프롬프트 수집 여부와 `redact_paths`를 여기서 읽습니다.
    pub config: &'a Config,
}

/// 봉투 만들기 오류입니다.
#[derive(Debug, thiserror::Error)]
pub enum EnvelopeError {
    /// hook 페이로드가 JSON 객체가 아닙니다.
    #[error("hook payload is not a JSON object")]
    NotObject,
    /// hook 페이로드에 꼭 있어야 하는 필드가 없거나 문자열이 아닙니다.
    #[error("hook payload field {0:?} is missing or not a string")]
    MissingField(&'static str),
    /// hook 페이로드의 필수 필드가 빈 문자열입니다.
    #[error("hook payload field {0:?} is empty")]
    EmptyField(&'static str),
    /// 봉투를 JSON으로 쓰지 못했습니다.
    #[error("cannot serialize envelope")]
    Serialize(#[from] serde_json::Error),
}

/// 페이로드의 문자열 필드를 읽습니다. 없거나 문자열이 아니면 `None`입니다.
fn string_field<'a>(fields: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    fields.get(name).and_then(Value::as_str)
}

/// 필수 문자열 필드를 읽습니다. 없거나 비어 있으면 오류입니다.
fn required_field<'a>(
    fields: &'a Map<String, Value>,
    name: &'static str,
) -> Result<&'a str, EnvelopeError> {
    match string_field(fields, name) {
        Some("") => Err(EnvelopeError::EmptyField(name)),
        Some(value) => Ok(value),
        None => Err(EnvelopeError::MissingField(name)),
    }
}

/// hook 페이로드(JSON)와 기기 정보로 봉투 하나를 만듭니다.
///
/// 1. `hook_event_name`, `session_id`, `cwd`를 읽습니다.
/// 2. [`filter::data_for`]로 허용 목록에 맞는 `data`를 만듭니다.
/// 3. [`Config::apply_privacy`]로 `redact_paths` 규칙을 적용합니다.
///
/// 가림 처리는 2안에서, spool에 쓰기 전에 끝납니다(§4.1).
pub fn build_envelope(raw: &Value, ctx: &EnvelopeContext<'_>) -> Result<Envelope, EnvelopeError> {
    let fields = raw.as_object().ok_or(EnvelopeError::NotObject)?;
    let event = required_field(fields, "hook_event_name")?;
    let session_id = required_field(fields, "session_id")?;
    let cwd = string_field(fields, "cwd").unwrap_or_default();
    let data = filter::data_for(event, raw, ctx.config.capture_prompts);

    let mut envelope = Envelope {
        v: ENVELOPE_VERSION,
        provider: PROVIDER.to_owned(),
        host: ctx.host.to_owned(),
        seq: ctx.seq,
        ts: ctx.ts,
        claude_pid: ctx.claude_pid,
        proc_start: ctx.proc_start,
        parent_claude_pid: ctx.parent_claude_pid,
        parent_proc_start: ctx.parent_proc_start,
        entrypoint: ctx.entrypoint.and_then(sanitize_entrypoint),
        event: event.to_owned(),
        session_id: session_id.to_owned(),
        cwd: cwd.to_owned(),
        data,
    };
    ctx.config.apply_privacy(&mut envelope);
    Ok(envelope)
}

/// 줄이 너무 길 때 가장 먼저 덜어내는 본문 필드입니다.
const BODY_FIELDS: [&str; 2] = ["prompt_excerpt", "message"];

impl Envelope {
    /// 봉투를 JSON 한 줄(개행 없음)로 직렬화합니다.
    pub fn to_json_line(&self) -> Result<String, EnvelopeError> {
        Ok(serde_json::to_string(self)?)
    }

    /// 한 줄이 `limit` 바이트(개행 포함) **미만**이 되도록 덜어냅니다.
    ///
    /// 덜어내는 순서는 `prompt_excerpt` → `message` → `data`의 남은 필드(큰 것부터)
    /// → `cwd`입니다. 상태 판정에 쓰는 필드는 최대한 남깁니다.
    pub fn fit_to_line(&mut self, limit: usize) -> Result<String, EnvelopeError> {
        let mut line = self.to_json_line()?;
        for field in BODY_FIELDS {
            if line.len() < limit {
                return Ok(line);
            }
            self.data.remove(field);
            line = self.to_json_line()?;
        }
        while line.len() >= limit {
            let largest = self
                .data
                .iter()
                .max_by_key(|(_, value)| value.to_string().len())
                .map(|(key, _)| key.clone());
            match largest {
                Some(key) => {
                    self.data.remove(&key);
                }
                None => break,
            }
            line = self.to_json_line()?;
        }
        while line.len() >= limit && !self.cwd.is_empty() {
            let kept = self.cwd.chars().count() / 2;
            self.cwd = filter::truncate_chars(&self.cwd, kept).to_owned();
            line = self.to_json_line()?;
        }
        Ok(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::state::SessionState;
    use crate::state::SessionView;
    use crate::state::apply;
    use serde_json::json;

    const HOME: &str = "/Users/alice";

    /// 설계 §5.1 예시에 나오는 시각과 세션 id입니다.
    const TS: &str = "2026-12-04T05:12:33.120Z";
    const PROC_START: &str = "2026-12-04T04:02:22Z";
    const SESSION: &str = "caafa479-2eb5-46ea-a355-7cb7625fe2e2";

    /// 설계 §5.1 예시의 부모 시각입니다(M9 2단계). 자기 프로세스보다 먼저 시작했습니다.
    const PARENT_START: &str = "2026-12-04T03:40:10Z";
    const PARENT_PID: u32 = 22_300;

    /// 설계 §5.1 예시와 같은 모양의 한 줄입니다. M9 2단계가 더한 세 키
    /// (`parent_claude_pid`, `parent_proc_start`, `entrypoint`)는 `proc_start` 바로 뒤에
    /// 항상 나가고, 없으면 `null`입니다.
    const SAMPLE_LINE: &str = concat!(
        r#"{"v":1,"provider":"claude","host":"mac-b","seq":18234,"ts":"2026-12-04T05:12:33.120Z","#,
        r#""claude_pid":22380,"proc_start":"2026-12-04T04:02:22Z","#,
        r#""parent_claude_pid":null,"parent_proc_start":null,"entrypoint":null,"event":"PermissionRequest","#,
        r#""session_id":"caafa479-2eb5-46ea-a355-7cb7625fe2e2","#,
        r#""cwd":"/Users/alice/working/apps/project-a","#,
        r#""data":{"permission_mode":"default","tool_name":"Bash"}}"#
    );

    /// M9 2단계 이전 hook이 쓰던 줄입니다(부모 프로세스·진입점 키가 없습니다).
    const OLD_SAMPLE_LINE: &str = concat!(
        r#"{"v":1,"provider":"claude","host":"mac-b","seq":18234,"ts":"2026-12-04T05:12:33.120Z","#,
        r#""claude_pid":22380,"proc_start":"2026-12-04T04:02:22Z","event":"PermissionRequest","#,
        r#""session_id":"caafa479-2eb5-46ea-a355-7cb7625fe2e2","#,
        r#""cwd":"/Users/alice/working/apps/project-a","#,
        r#""data":{"permission_mode":"default","tool_name":"Bash"}}"#
    );

    /// M9 2단계 초기 hook이 쓰던 줄입니다(부모 프로세스 두 키는 있고 `entrypoint`는 없습니다).
    const PRE_ENTRYPOINT_SAMPLE_LINE: &str = concat!(
        r#"{"v":1,"provider":"claude","host":"mac-b","seq":18234,"ts":"2026-12-04T05:12:33.120Z","#,
        r#""claude_pid":22380,"proc_start":"2026-12-04T04:02:22Z","#,
        r#""parent_claude_pid":22300,"parent_proc_start":"2026-12-04T03:40:10Z","event":"PermissionRequest","#,
        r#""session_id":"caafa479-2eb5-46ea-a355-7cb7625fe2e2","#,
        r#""cwd":"/Users/alice/working/apps/project-a","#,
        r#""data":{"permission_mode":"default","tool_name":"Bash"}}"#
    );

    /// 설정(기본값)과 페이로드로 봉투를 만듭니다. 부모 프로세스와 진입점은 없습니다.
    fn build(raw: &Value, config: &Config) -> Result<Envelope, EnvelopeError> {
        build_with_parent_and_entrypoint(raw, config, None, None)
    }

    /// 설정(기본값)과 페이로드로 봉투를 만듭니다. `parent_pid`가 있으면 그 프로세스가
    /// 이 세션을 띄운 `claude`입니다(`PARENT_START`에 시작했습니다).
    fn build_with_parent(
        raw: &Value,
        config: &Config,
        parent_pid: Option<u32>,
    ) -> Result<Envelope, EnvelopeError> {
        build_with_parent_and_entrypoint(raw, config, parent_pid, None)
    }

    fn build_with_parent_and_entrypoint(
        raw: &Value,
        config: &Config,
        parent_pid: Option<u32>,
        entrypoint: Option<&str>,
    ) -> Result<Envelope, EnvelopeError> {
        build_envelope(
            raw,
            &EnvelopeContext {
                host: "mac-b",
                seq: 18_234,
                ts: Timestamp::parse(TS).expect("valid"),
                claude_pid: Some(22_380),
                proc_start: Timestamp::parse(PROC_START).ok(),
                parent_claude_pid: parent_pid,
                parent_proc_start: parent_pid.and_then(|_| Timestamp::parse(PARENT_START).ok()),
                entrypoint,
                config,
            },
        )
    }

    /// 설계 §5.1 예시의 페이로드입니다. `tool_input`은 허용 목록 밖이라 봉투에 들어가지
    /// 않습니다.
    fn sample_payload() -> Value {
        json!({
            "hook_event_name": "PermissionRequest",
            "session_id": SESSION,
            "cwd": "/Users/alice/working/apps/project-a",
            "permission_mode": "default",
            "tool_name": "Bash",
            "tool_input": {"command": "SECRET"},
        })
    }

    fn sample() -> Envelope {
        build(&sample_payload(), &Config::default_with("mac-b", HOME)).expect("valid payload")
    }

    #[test]
    fn envelope_matches_design_section_5_1_example() {
        let line = sample().to_json_line().expect("serializable");
        assert_eq!(line, SAMPLE_LINE);
    }

    #[test]
    fn process_fields_are_null_when_the_process_is_unknown() {
        let config = Config::default_with("mac-b", HOME);
        let envelope = build_envelope(
            &json!({"hook_event_name": "Stop", "session_id": "s", "cwd": "/work"}),
            &EnvelopeContext {
                host: "mac-b",
                seq: 1,
                ts: Timestamp::parse(TS).expect("valid"),
                claude_pid: None,
                proc_start: None,
                parent_claude_pid: None,
                parent_proc_start: None,
                entrypoint: None,
                config: &config,
            },
        )
        .expect("valid");
        let line = envelope.to_json_line().expect("serializable");
        assert!(
            line.contains(
                r#""claude_pid":null,"proc_start":null,"parent_claude_pid":null,"parent_proc_start":null,"entrypoint":null,"event":"Stop""#
            ),
            "{line}"
        );
        assert!(line.ends_with(r#""data":{}}"#), "{line}");
    }

    #[test]
    fn parent_process_fields_follow_proc_start_in_second_precision() {
        let config = Config::default_with("mac-b", HOME);
        let payload = json!({"hook_event_name": "Stop", "session_id": "s", "cwd": "/work"});
        let envelope = build_with_parent(&payload, &config, Some(PARENT_PID)).expect("valid");
        let line = envelope.to_json_line().expect("serializable");
        assert!(
            line.contains(&format!(
                r#""proc_start":"{PROC_START}","parent_claude_pid":{PARENT_PID},"parent_proc_start":"{PARENT_START}","entrypoint":null,"event":"Stop""#
            )),
            "{line}"
        );
        assert_eq!(envelope.parent_claude_pid, Some(PARENT_PID));
        assert_eq!(
            envelope.parent_proc_start,
            Timestamp::parse(PARENT_START).ok()
        );
        // 부모 값이 있는 줄을 다시 읽으면 같은 봉투입니다(값이 없는 줄의 왕복은
        // `envelope_deserializes_its_own_line`이 봅니다).
        let back: Envelope = serde_json::from_str(&line).expect("deserializable");
        assert_eq!(back, envelope);

        // 두 값은 함께 있거나 함께 `null`입니다. hook이 부모를 모르면 둘 다 비웁니다.
        let orphan = build_with_parent(&payload, &config, None).expect("valid");
        assert_eq!(
            (orphan.parent_claude_pid, orphan.parent_proc_start),
            (None, None)
        );
        let orphan_line = orphan.to_json_line().expect("serializable");
        assert!(orphan_line.contains(
            r#""parent_claude_pid":null,"parent_proc_start":null,"entrypoint":null,"event":"Stop""#
        ));
        let back: Envelope = serde_json::from_str(&orphan_line).expect("deserializable");
        assert_eq!(back, orphan);

        // 쓸 때 초 단위로 맞춥니다. 밀리초가 든 시각을 넣어도 줄에는 초까지만 남아,
        // 읽은 것과 쓴 것이 같습니다(`proc_start`와 같은 규칙).
        let mut precise = envelope.clone();
        precise.parent_proc_start = Timestamp::parse("2026-12-04T03:40:10.987Z").ok();
        assert!(
            precise
                .to_json_line()
                .expect("serializable")
                .contains(r#""parent_proc_start":"2026-12-04T03:40:10Z""#)
        );
        assert_ne!(precise, envelope, "the in-memory value keeps its precision");

        // 긴 줄에서 본문을 덜어낼 때 프로세스·진입점 열은 남습니다. 상태 판정·부모
        // 찾기·종류 판정이 쓰는 필드입니다.
        let mut long = build_with_parent_and_entrypoint(
            &json!({
                "hook_event_name": "UserPromptSubmit",
                "session_id": "s",
                "cwd": "/work",
                "permission_mode": "default",
                "prompt": "프롬프트".repeat(100),
            }),
            &config,
            Some(PARENT_PID),
            Some("sdk-cli"),
        )
        .expect("valid");
        let limit = line_len_with_only(&long, &["permission_mode"]) + 1;
        let line = long.fit_to_line(limit).expect("fits");
        assert!(line.len() < limit);
        assert!(long.data.get("prompt_excerpt").is_none(), "{line}");
        assert!(
            line.contains(&format!(
                r#""parent_claude_pid":{PARENT_PID},"parent_proc_start":"{PARENT_START}","entrypoint":"sdk-cli""#
            )),
            "{line}"
        );
    }

    #[test]
    fn sanitize_entrypoint_trims_caps_and_drops_invalid_values() {
        for (raw, expected) in [
            ("claude-desktop", Some("claude-desktop")),
            ("cli", Some("cli")),
            ("sdk-cli", Some("sdk-cli")),
            ("claude-vscode", Some("claude-vscode")),
            ("  sdk-cli \t\n", Some("sdk-cli")),
            ("A.b_0-9", Some("A.b_0-9")),
            ("", None),
            ("   \t\r\n ", None),
            ("sdk cli", None),
            ("sdk/cli", None),
            ("sdk:cli", None),
            ("sdk-cli!", None),
            ("sdk\ncli", None),
            ("sdk\0cli", None),
            ("클로드", None),
        ] {
            assert_eq!(
                sanitize_entrypoint(raw).as_deref(),
                expected,
                "raw = {raw:?}"
            );
        }
        let exact_32 = "a".repeat(MAX_ENTRYPOINT_CHARS);
        assert_eq!(sanitize_entrypoint(&exact_32), Some(exact_32.clone()));
        let over_32 = format!("  {}zzzz  ", exact_32);
        assert_eq!(sanitize_entrypoint(&over_32), Some(exact_32.clone()));
        // 32자 뒤에라도 허용 문자 밖의 글자가 있으면 통째로 버립니다.
        let invalid_after_32 = format!("{exact_32}!");
        assert_eq!(sanitize_entrypoint(&invalid_after_32), None);
    }

    #[test]
    fn entrypoint_follows_parent_proc_start_and_round_trips() {
        let config = Config::default_with("mac-b", HOME);
        let payload = json!({"hook_event_name": "Stop", "session_id": "s", "cwd": "/work"});
        let envelope = build_with_parent_and_entrypoint(
            &payload,
            &config,
            Some(PARENT_PID),
            Some("  sdk-cli "),
        )
        .expect("valid");
        assert_eq!(envelope.entrypoint.as_deref(), Some("sdk-cli"));
        let line = envelope.to_json_line().expect("serializable");
        assert!(
            line.contains(&format!(
                r#""parent_proc_start":"{PARENT_START}","entrypoint":"sdk-cli","event":"Stop""#
            )),
            "{line}"
        );
        let back: Envelope = serde_json::from_str(&line).expect("deserializable");
        assert_eq!(back, envelope);

        // 형식이 맞지 않는 값은 `null`로 떨어집니다.
        let bad = build_with_parent_and_entrypoint(&payload, &config, None, Some("bad/entry"))
            .expect("valid");
        assert_eq!(bad.entrypoint, None);
        assert!(
            bad.to_json_line()
                .expect("serializable")
                .contains(r#""parent_proc_start":null,"entrypoint":null,"event":"Stop""#)
        );
    }

    /// M9 2단계 이전의 봉투입니다. 부모 프로세스·진입점 필드가 **없습니다**(옛 hub·옛
    /// 에이전트가 읽던 모양).
    #[derive(Debug, Deserialize)]
    struct OldEnvelope {
        v: u32,
        provider: String,
        host: String,
        seq: u64,
        ts: Timestamp,
        claude_pid: Option<u32>,
        proc_start: Option<Timestamp>,
        event: String,
        session_id: String,
        cwd: String,
        #[serde(default)]
        data: Map<String, Value>,
    }

    /// M9 2단계 초기의 봉투입니다. 부모 프로세스 두 필드는 있고 `entrypoint`는 **없습니다**.
    #[derive(Debug, Deserialize)]
    struct PreEntrypointEnvelope {
        v: u32,
        seq: u64,
        #[serde(default)]
        parent_claude_pid: Option<u32>,
        #[serde(default)]
        parent_proc_start: Option<Timestamp>,
        event: String,
    }

    #[test]
    fn an_old_envelope_line_parses_without_the_parent_fields() {
        // 옛 에이전트 → 새 hub: 부모 프로세스·진입점 키가 없는 줄도 읽히고 모두 `None`입니다.
        let envelope: Envelope = serde_json::from_str(OLD_SAMPLE_LINE).expect("deserializable");
        assert_eq!(envelope.parent_claude_pid, None);
        assert_eq!(envelope.parent_proc_start, None);
        assert_eq!(envelope.entrypoint, None);
        assert_eq!(envelope.claude_pid, Some(22_380));
        assert_eq!(envelope.event, "PermissionRequest");
        assert_eq!(envelope.data["tool_name"], "Bash");
        // M9 2단계 초기 봉투(`entrypoint`만 빠진 줄)도 읽히고 `entrypoint`만 `None`입니다.
        let mid: Envelope =
            serde_json::from_str(PRE_ENTRYPOINT_SAMPLE_LINE).expect("deserializable");
        assert_eq!(mid.parent_claude_pid, Some(PARENT_PID));
        assert_eq!(mid.parent_proc_start, Timestamp::parse(PARENT_START).ok());
        assert_eq!(mid.entrypoint, None);
        // `null`로 적힌 줄도 같습니다.
        let envelope: Envelope = serde_json::from_str(SAMPLE_LINE).expect("deserializable");
        assert_eq!(
            (
                envelope.parent_claude_pid,
                envelope.parent_proc_start,
                envelope.entrypoint.as_deref()
            ),
            (None, None, None)
        );
        // 다시 쓰면 세 키가 늘 있습니다(없었던 줄도 새 모양이 됩니다).
        assert_eq!(
            envelope.to_json_line().expect("serializable"),
            SAMPLE_LINE,
            "the keys are always written"
        );
    }

    #[test]
    fn a_new_envelope_line_parses_in_the_old_shape() {
        // 새 에이전트 → 옛 hub: 부모 프로세스·진입점 키가 있어도 이전 정의로 읽힙니다.
        // 모르는 키는 넘어가고 나머지 필드는 그대로입니다.
        let config = Config::default_with("mac-b", HOME);
        let line = build_with_parent_and_entrypoint(
            &sample_payload(),
            &config,
            Some(PARENT_PID),
            Some("sdk-cli"),
        )
        .expect("valid")
        .to_json_line()
        .expect("serializable");
        assert!(line.contains(r#""parent_claude_pid":22300"#), "{line}");
        assert!(line.contains(r#""entrypoint":"sdk-cli""#), "{line}");
        let old: OldEnvelope = serde_json::from_str(&line).expect("the old definition reads it");
        assert_eq!(old.v, ENVELOPE_VERSION);
        assert_eq!(old.provider, PROVIDER);
        assert_eq!(old.host, "mac-b");
        assert_eq!(old.seq, 18_234);
        assert_eq!(old.ts, Timestamp::parse(TS).expect("valid"));
        assert_eq!(old.claude_pid, Some(22_380));
        assert_eq!(old.proc_start, Timestamp::parse(PROC_START).ok());
        assert_eq!(old.event, "PermissionRequest");
        assert_eq!(old.session_id, SESSION);
        assert_eq!(old.cwd, "/Users/alice/working/apps/project-a");
        assert_eq!(old.data["tool_name"], "Bash");
        // M9 2단계 초기 정의(`entrypoint` 없음)로도 읽힙니다.
        let mid: PreEntrypointEnvelope =
            serde_json::from_str(&line).expect("the pre-entrypoint definition reads it");
        assert_eq!(mid.v, ENVELOPE_VERSION);
        assert_eq!(mid.seq, 18_234);
        assert_eq!(mid.parent_claude_pid, Some(PARENT_PID));
        assert_eq!(mid.parent_proc_start, Timestamp::parse(PARENT_START).ok());
        assert_eq!(mid.event, "PermissionRequest");
        // 묶음(`POST /api/v1/ingest`)으로도 같습니다.
        let body = crate::wire::IngestBody {
            host: "mac-b".to_owned(),
            events: vec![serde_json::from_str(&line).expect("deserializable")],
        };
        #[derive(Deserialize)]
        struct OldBody {
            host: String,
            events: Vec<OldEnvelope>,
        }
        let old: OldBody = serde_json::from_str(&serde_json::to_string(&body).expect("json"))
            .expect("the old body definition reads it");
        assert_eq!(old.host, "mac-b");
        assert_eq!(old.events.len(), 1);
        assert_eq!(old.events[0].seq, 18_234);
        // 반대 방향(옛 정의로 쓴 줄을 새 정의로 읽기)은
        // `an_old_envelope_line_parses_without_the_parent_fields`가 봅니다.
    }

    #[test]
    fn timestamp_round_trips_through_json() {
        // 읽을 때는 어떤 정밀도든 받고, 쓸 때는 항상 밀리초 세 자리입니다.
        for (input, output) in [
            ("2026-12-04T05:12:33.120Z", "2026-12-04T05:12:33.120Z"),
            ("2026-12-04T05:12:33.12Z", "2026-12-04T05:12:33.120Z"),
            ("2026-12-04T05:12:33.1234Z", "2026-12-04T05:12:33.123Z"),
            ("2026-12-04T04:02:22Z", "2026-12-04T04:02:22.000Z"),
            ("1970-01-01T00:00:00Z", "1970-01-01T00:00:00.000Z"),
        ] {
            let parsed = Timestamp::parse(input).expect("valid");
            assert_eq!(parsed.to_string(), output, "input {input}");
            let json = serde_json::to_string(&parsed).expect("serializable");
            assert_eq!(json, format!("\"{output}\""));
            let back: Timestamp = serde_json::from_str(&json).expect("deserializable");
            assert_eq!(back, parsed);
        }
    }

    #[test]
    fn timestamp_text_sorts_in_time_order() {
        let whole = Timestamp::parse("2026-12-04T05:12:33Z").expect("valid");
        let millis = Timestamp::parse("2026-12-04T05:12:33.120Z").expect("valid");
        let next = Timestamp::parse("2026-12-04T05:12:34Z").expect("valid");
        assert!(whole < millis && millis < next);
        assert!(whole.to_string() < millis.to_string() && millis.to_string() < next.to_string());
        assert_eq!(whole.to_string().len(), millis.to_string().len());
    }

    #[test]
    fn timestamp_parse_normalises_offsets_and_rejects_garbage() {
        // 시간대가 있으면 같은 순간의 UTC 시각으로 바꿉니다.
        let offset = Timestamp::parse("2026-12-04T14:12:33+09:00").expect("valid");
        let utc = Timestamp::parse("2026-12-04T05:12:33Z").expect("valid");
        assert_eq!(offset, utc);
        assert_eq!(offset.to_string(), "2026-12-04T05:12:33.000Z");
        assert_eq!(Timestamp::from_unix_secs(utc.unix_timestamp()), Some(utc));

        // 앞선 시각을 구합니다.
        let later = Timestamp::parse("2026-12-04T05:12:33.120Z").expect("valid");
        assert_eq!(
            later.checked_sub(Duration::days(30)),
            Timestamp::parse("2026-11-04T05:12:33.120Z").ok()
        );
        assert_eq!(
            Timestamp::UNIX_EPOCH.checked_sub(Duration::seconds(1)),
            Some(Timestamp::from_unix_secs(-1).expect("valid"))
        );
        // 앞선 시각도 같은 방식으로 구합니다. 밀리초는 그대로 남습니다.
        assert_eq!(
            later.checked_add(Duration::seconds(60)),
            Timestamp::parse("2026-12-04T05:13:33.120Z").ok()
        );
        assert_eq!(
            later.checked_add(Duration::hours(24)),
            Timestamp::parse("2026-12-05T05:12:33.120Z").ok()
        );
        // 표현할 수 없는 범위는 `None`입니다(패닉하지 않습니다).
        assert_eq!(
            Timestamp::parse("9999-12-31T23:59:59.999Z")
                .expect("valid")
                .checked_add(Duration::seconds(1)),
            None
        );
        // 보관 기한처럼 큰 폭도 같은 방식으로 구합니다.
        assert_eq!(
            later.checked_sub(Duration::days(90)),
            Timestamp::parse("2026-09-05T05:12:33.120Z").ok()
        );
        for bad in [
            "",
            "not a time",
            "2026-12-04",
            "2026-12-04T05:12:33",
            "20261304T051233Z",
        ] {
            assert!(Timestamp::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn timestamp_helpers() {
        let ts = Timestamp::parse("2026-12-04T05:12:33.120Z").expect("valid");
        assert_eq!(ts.utc_date_compact(), "20261204");
        assert_eq!(ts.utc_compact(), "20261204-051233");
        assert_eq!(
            Timestamp::UNIX_EPOCH.to_string(),
            "1970-01-01T00:00:00.000Z"
        );
        let before_epoch = Timestamp::from_unix_secs(-1).expect("valid");
        assert_eq!(before_epoch.to_string(), "1969-12-31T23:59:59.000Z");

        let now = Timestamp::now();
        assert!(now.unix_timestamp() > 1_700_000_000);
        // 밀리초 아래는 버립니다.
        assert_eq!(now.as_offset_datetime().nanosecond() % 1_000_000, 0);
        assert_eq!(now.as_offset_datetime().offset(), UtcOffset::UTC);
    }

    #[test]
    fn build_rejects_payloads_it_cannot_use() {
        let config = Config::default_with("mac-b", HOME);
        for (raw, message) in [
            (json!(null), "not a JSON object"),
            (json!([1]), "not a JSON object"),
            (json!({}), "missing or not a string"),
            (
                json!({"hook_event_name": "Stop"}),
                "missing or not a string",
            ),
            (
                json!({"hook_event_name": "", "session_id": "s"}),
                "is empty",
            ),
            (
                json!({"hook_event_name": "Stop", "session_id": 7}),
                "missing or not a string",
            ),
        ] {
            let err = build(&raw, &config).expect_err("rejected");
            assert!(err.to_string().contains(message), "{err}");
        }
    }

    #[test]
    fn line_fits_without_changes_when_small() {
        let mut envelope = sample();
        let before = envelope.to_json_line().expect("serializable");
        let line = envelope.fit_to_line(before.len() + 1).expect("fits");
        assert_eq!(line, before);
        assert_eq!(envelope, sample(), "nothing is removed");
    }

    /// 봉투에서 `data` 키를 `keys`만 남겼을 때의 줄 길이(바이트)입니다.
    fn line_len_with_only(envelope: &Envelope, keys: &[&str]) -> usize {
        let mut copy = envelope.clone();
        copy.data.retain(|key, _| keys.contains(&key.as_str()));
        copy.to_json_line().expect("serializable").len()
    }

    #[test]
    fn line_drops_bodies_first_then_the_largest_fields() {
        let title = "제목".repeat(60);
        let message = "내용".repeat(20);
        let envelope = build(
            &json!({
                "hook_event_name": "Notification",
                "session_id": "s",
                "cwd": "/work",
                "permission_mode": "default",
                "notification_type": "permission_prompt",
                "title": title,
                "message": message,
            }),
            &Config::default_with("mac-b", HOME),
        )
        .expect("valid");
        let full = envelope.to_json_line().expect("serializable");

        // 여유가 충분하면 그대로입니다.
        let mut copy = envelope.clone();
        assert_eq!(copy.fit_to_line(full.len() + 1).expect("fits"), full);

        // 1단계: `message`를 빼면 맞는 폭. `title`은 남습니다.
        let mut copy = envelope.clone();
        let limit = line_len_with_only(
            &envelope,
            &["permission_mode", "notification_type", "title"],
        ) + 1;
        let line = copy.fit_to_line(limit).expect("fits");
        assert!(line.len() < limit, "{} !< {limit}", line.len());
        assert!(copy.data.get("message").is_none(), "{line}");
        assert_eq!(copy.data["title"], title);
        assert_eq!(copy.data["notification_type"], "permission_prompt");

        // 2단계: 더 좁으면 남은 `data` 필드를 큰 것부터 뺍니다.
        // `title`(360바이트) 다음은 `notification_type`, 마지막까지 남는 것은
        // 가장 짧은 `permission_mode`입니다.
        let mut copy = envelope.clone();
        let limit = line_len_with_only(&envelope, &["permission_mode"]) + 1;
        let line = copy.fit_to_line(limit).expect("fits");
        assert!(line.len() < limit, "{} !< {limit}", line.len());
        assert!(copy.data.get("message").is_none(), "{line}");
        assert!(copy.data.get("title").is_none(), "{line}");
        assert!(copy.data.get("notification_type").is_none(), "{line}");
        assert_eq!(copy.data["permission_mode"], "default");
    }

    #[test]
    fn prompt_excerpt_is_the_first_body_to_go() {
        let mut envelope = build(
            &json!({
                "hook_event_name": "UserPromptSubmit",
                "session_id": "s",
                "cwd": "/work",
                "permission_mode": "default",
                "prompt": "프롬프트".repeat(100),
            }),
            &Config::default_with("mac-b", HOME),
        )
        .expect("valid");
        assert!(envelope.data.contains_key("prompt_excerpt"));
        // `prompt_excerpt`만 뺀 길이에 1바이트 여유를 주면 그것만 빠집니다.
        let limit = line_len_with_only(&envelope, &["permission_mode"]) + 1;
        let line = envelope.fit_to_line(limit).expect("fits");
        assert!(line.len() < limit);
        assert!(envelope.data.get("prompt_excerpt").is_none(), "{line}");
        assert_eq!(envelope.data["permission_mode"], "default");
    }

    #[test]
    fn a_harness_message_leaves_only_its_kind_and_keeps_the_last_prompt() {
        let config = Config::default_with("mac-b", HOME);
        let payload = |prompt: &str| {
            json!({
                "hook_event_name": "UserPromptSubmit",
                "session_id": "s",
                "cwd": "/work",
                "permission_mode": "default",
                "prompt": prompt,
            })
        };
        let prompt = build(&payload("빌드해 줘"), &config).expect("valid");
        let harness = build(
            &payload("<task-notification>\n<task-id>agent-1</task-id>\n</task-notification>"),
            &config,
        )
        .expect("valid");

        // 봉투에는 글이 아니라 종류만 남습니다.
        let line = harness.to_json_line().expect("serializable");
        assert_eq!(harness.data["permission_mode"], "default");
        assert_eq!(harness.data["prompt_kind"], "system");
        assert!(harness.data.get("prompt_excerpt").is_none(), "{line}");
        assert!(!line.contains("task-notification"), "{line}");

        // 감소기는 앞선 프롬프트를 그대로 두고 상태만 작업 중으로 바꿉니다.
        let mut view = SessionView::new("s");
        apply(&mut view, &prompt);
        apply(&mut view, &harness);
        assert_eq!(view.last_prompt_excerpt.as_deref(), Some("빌드해 줘"));
        assert_eq!(view.state, SessionState::Working);
    }

    #[test]
    fn line_falls_back_to_shortening_cwd() {
        let mut envelope = sample();
        envelope.data.clear();
        let before = envelope.to_json_line().expect("serializable");
        // 어떤 데이터 필드도 없을 때는 `cwd`를 줄입니다.
        let line = envelope.fit_to_line(before.len() - 10).expect("fits");
        assert!(line.len() < before.len() - 10);
        assert!(envelope.cwd.len() < "/Users/alice/working/apps/project-a".len());
        assert_eq!(envelope.session_id, SESSION);
    }

    #[test]
    fn envelope_deserializes_its_own_line() {
        let line = sample().to_json_line().expect("serializable");
        let back: Envelope = serde_json::from_str(&line).expect("deserializable");
        assert_eq!(back, sample());
    }

    #[test]
    fn deserialization_rejects_a_bad_timestamp() {
        let line = SAMPLE_LINE.replace(TS, "yesterday");
        assert_ne!(line, SAMPLE_LINE);
        assert!(serde_json::from_str::<Envelope>(&line).is_err());
    }

    #[test]
    fn data_defaults_to_empty_when_missing() {
        let line = r#"{"v":1,"provider":"claude","host":"mac-b","seq":1,"ts":"2026-12-04T05:12:33.120Z","claude_pid":null,"proc_start":null,"event":"Stop","session_id":"s","cwd":"/work"}"#;
        let envelope: Envelope = serde_json::from_str(line).expect("deserializable");
        assert!(envelope.data.is_empty());
    }
}
