//! 허브와 에이전트 사이의 통신 계약 (M1 명세 "Wire protocol (v1)", 설계 §5.2, §8).
//!
//! - [`Heartbeat`]: `POST /api/v1/heartbeat`의 본문입니다.
//! - [`IngestBody`]: `POST /api/v1/ingest`의 본문입니다.
//! - [`IngestResponse`]·[`HeartbeatResponse`]: 허브의 응답입니다.
//! - [`AgentAction`]·[`ActionResult`]·[`OperatorAction`]: 원격 조작(M3, 설계 §8)입니다.
//! - [`UsageBody`]·[`UsageRow`]·[`UsageCounters`]: 토큰 사용량(M8 1단계, 설계 §1.2·§1.4)입니다.
//!   행에는 세션 id·모델·출처·묶음 시각과 정수 누계만 들어갑니다. 대화 내용, 기록 파일
//!   경로, 파일 이름, 작업 디렉터리는 어느 필드에도 들어가지 않습니다.
//!
//! 에이전트는 만들고(`Serialize`), 허브는 읽습니다(`Deserialize`). 양쪽이 같은
//! 정의를 쓰지 않면 필드 이름이 어긋나므로 여기 한 곳에 둡니다.
//!
//! 읽을 때는 모르는 필드를 넘깁니다. 허브가 먼저 바뀌어도 옛 에이전트가 깨지지
//! 않게 하기 위해서입니다. 쓰기 쪽이 빼면 안 되는 필드(`v`, `host`, `ts`,
//! `agent_version`)에는 기본값이 없어서 빠진 요청은 거절됩니다.

use std::fmt;

use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

use crate::envelope::Envelope;
use crate::envelope::Timestamp;
use crate::envelope::serialize_proc_start;
use crate::filter::truncate_chars;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// 하트비트 형식 버전입니다.
pub const HEARTBEAT_VERSION: u32 = 1;

/// 한 요청에 담을 수 있는 이벤트 수의 상한입니다.
pub const MAX_INGEST_EVENTS: usize = 500;

/// `POST /api/v1/ingest` 본문의 상한(바이트)입니다.
pub const MAX_INGEST_BYTES: usize = 1024 * 1024;

/// 기기가 할 수 있는 원격 조작과 준비물입니다.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    /// 허락된 원격 조작의 목록입니다(`kill`·`resume`). 기기 설정의 `[agent]
    /// remote_actions`이고, 쓸 준비가 안 된 것은 에이전트가 뺍니다. 기본값은 비어
    /// 있습니다. 그 기기에는 원격 조작을 요청할 수 없습니다.
    #[serde(default)]
    pub remote_actions: Vec<String>,
    /// tmux이 resume에 쓸 수 있는지 여부입니다(§8.3): `PATH`에 있고 3.3 이상입니다.
    #[serde(default)]
    pub tmux: bool,
}

/// 하트비트에 드는 프로세스 하나입니다(설계 §5.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Process {
    /// `claude` 프로세스의 pid입니다.
    pub pid: u32,
    /// 프로세스 시작 시각입니다. 봉투의 `proc_start`와 같은 초 단위입니다.
    #[serde(serialize_with = "serialize_proc_start")]
    pub proc_start: Option<Timestamp>,
    /// `claude-desktop` 또는 `claude`입니다.
    pub exe: String,
    /// 세션 레지스트리가 알려 준 세션 id입니다. 모르면 `null`입니다.
    #[serde(default)]
    pub session_id: Option<String>,
    /// 세션 레지스트리가 알려 준 세션 이름입니다.
    #[serde(default)]
    pub name: Option<String>,
    /// 세션 레지스트리의 `status`입니다(예: `idle`).
    #[serde(default)]
    pub registry_status: Option<String>,
    /// 세션 레지스트리가 알려 준 작업 디렉터리입니다.
    #[serde(default)]
    pub cwd: Option<String>,
    /// 진입점입니다(예: `claude-desktop`). CLI 세션은 보통 `null`입니다.
    #[serde(default)]
    pub entrypoint: Option<String>,
}

/// 하트비트 본문입니다(설계 §5.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Heartbeat {
    /// 형식 버전. [`HEARTBEAT_VERSION`]입니다.
    pub v: u32,
    /// 기기 이름입니다. 토큰이 가리키는 이름과 같아야 합니다.
    pub host: String,
    /// 하트비트를 만든 시각입니다.
    pub ts: Timestamp,
    /// 에이전트 실행 파일의 버전입니다.
    pub agent_version: String,
    /// 기기의 운영 체제입니다(`std::env::consts::OS`). 화면·운영 참고용입니다.
    #[serde(default)]
    pub os: Option<String>,
    /// 기기의 CPU 아키텍처입니다(`std::env::consts::ARCH`: 예 `aarch64`, `x86_64`).
    /// 옛 에이전트는 보내지 않으므로 기본값은 `None`입니다.
    #[serde(default)]
    pub arch: Option<String>,
    /// 기기가 할 수 있는 일입니다. 빠지면 "아무것도 없음"으로 읽습니다.
    #[serde(default)]
    pub capabilities: Capabilities,
    /// 지금 살아 있는 `claude` 프로세스 목록입니다.
    #[serde(default)]
    pub processes: Vec<Process>,
}

/// `POST /api/v1/ingest`의 본문입니다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IngestBody {
    /// 기기 이름입니다. 토큰이 가리키는 이름과 같아야 합니다.
    pub host: String,
    /// 봉투 목록입니다. [`MAX_INGEST_EVENTS`]개, [`MAX_INGEST_BYTES`]바이트 이하여야
    /// 합니다.
    pub events: Vec<Envelope>,
}

/// `POST /api/v1/ingest`의 응답입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestResponse {
    /// 새로 저장한 이벤트 수입니다.
    pub inserted: u64,
    /// 이미 있어서 건너뛴 이벤트 수입니다.
    pub duplicates: u64,
}

/// `POST /api/v1/heartbeat`의 응답입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeartbeatResponse {
    /// 허브의 시각입니다.
    pub server_time: Timestamp,
}

// ---- 원격 조작 (M3, 설계 §8, docs/tasks/m3.md §5) ----

/// 원격 조작 요청 본문의 상한(바이트)입니다.
pub const MAX_ACTION_REQUEST_BYTES: usize = 1024;

/// 원격 조작 결과 본문의 상한(바이트)입니다.
pub const MAX_ACTION_RESULT_BYTES: usize = 4096;

/// 결과 설명(`detail`)의 상한(글자 수)입니다. 허브는 더 긴 설명을 잘라 저장합니다.
pub const MAX_ACTION_DETAIL_CHARS: usize = 500;

/// 원격 조작이 유효한 시간(초)입니다(§8.1: 60초).
pub const ACTION_TTL_SECS: i64 = 60;

/// 허브와 기기 시계의 차이를 허용하는 폭(초)입니다(§8.2: 30초).
pub const ACTION_CLOCK_SKEW_SECS: i64 = 30;

/// nonce를 그 만료 시각 뒤로 더 기억하는 시간(초)입니다. 만료된 요청도 시계 차이
/// 만큼은 실행될 수 있으므로, 그 사이에 같은 nonce가 다시 오면 재사용입니다.
pub const NONCE_GRACE_SECS: i64 = 60;

/// 전달된 뒤 결과를 기다리는 시간(초)입니다. 이 시간 안에 보고가 없으면 실패입니다.
pub const ACTION_REPORT_GRACE_SECS: i64 = 120;

/// long-poll이 한 번에 기다리는 시간(초)의 기본값이자 최댓값입니다.
pub const ACTION_POLL_WAIT_SECS: u64 = 25;

/// 운영자가 창 하나 동안 요청할 수 있는 원격 조작의 수와 창의 길이(초)입니다(§8.1).
pub const ACTION_RATE_LIMIT: u32 = 10;
pub const ACTION_RATE_WINDOW_SECS: u64 = 60;

/// 세션 상세가 보여 주는 원격 조작 이력의 건수입니다.
pub const SESSION_ACTIONS_LIMIT: usize = 20;

/// nonce의 바이트 수입니다(128비트).
pub const NONCE_BYTES: usize = 16;

/// tmux 소켓 이름입니다(§8.3). 사용자가 평소 쓰는 tmux과 분리된 전용 소켓입니다.
pub const TMUX_SOCKET: &str = "ccwatch";

/// resume으로 여는 tmux 세션 이름의 접두사입니다.
pub const TMUX_SESSION_PREFIX: &str = "ccw-";

/// resume에 쓸 수 있는 가장 오래된 tmux 버전입니다.
pub const TMUX_MIN_VERSION: (u32, u32) = (3, 3);

/// 원격 조작의 종류입니다. JSON에서는 `kill`·`resume`입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    /// 세션의 `claude` 프로세스를 끝냅니다(§8.2).
    Kill,
    /// 죽었거나 끝난 세션을 tmux 안에서 다시 엽니다(§8.3).
    Resume,
}

impl ActionKind {
    /// 모든 종류입니다. 설정의 기본값 순서입니다.
    pub const ALL: [Self; 2] = [Self::Kill, Self::Resume];

    /// JSON·데이터베이스에 적는 이름입니다.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Kill => "kill",
            Self::Resume => "resume",
        }
    }

    /// 이름을 종류로 되읽습니다. 모르는 이름은 `None`입니다.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "kill" => Some(Self::Kill),
            "resume" => Some(Self::Resume),
            _ => None,
        }
    }
}

impl fmt::Display for ActionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 원격 조작의 상태입니다.
///
/// `pending`·`delivered`는 아직 진행 중이고, 나머지는 기기나 허브가 정한 끝 상태입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionStatus {
    /// 허브가 받았고 아직 기기에 전달하지 않았습니다.
    Pending,
    /// 기기가 가져갔고 결과를 기다리고 있습니다.
    Delivered,
    /// 기기가 실행했습니다.
    Succeeded,
    /// 기기가 규칙(§8.2·§8.3)에 따라 거절했습니다.
    Rejected,
    /// 기기가 실행했지만 끝내지 못했거나, 결과를 보고하지 않았습니다.
    Failed,
    /// 기기가 가져가기 전에 유효 시간이 지났습니다.
    Expired,
}

impl ActionStatus {
    /// JSON·데이터베이스에 적는 이름입니다.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Delivered => "delivered",
            Self::Succeeded => "succeeded",
            Self::Rejected => "rejected",
            Self::Failed => "failed",
            Self::Expired => "expired",
        }
    }

    /// 이름을 상태로 되읽습니다. 모르는 이름은 `None`입니다.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "pending" => Some(Self::Pending),
            "delivered" => Some(Self::Delivered),
            "succeeded" => Some(Self::Succeeded),
            "rejected" => Some(Self::Rejected),
            "failed" => Some(Self::Failed),
            "expired" => Some(Self::Expired),
            _ => None,
        }
    }

    /// 아직 끝나지 않은 상태입니다(`pending`·`delivered`).
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Pending | Self::Delivered)
    }
}

/// 기기가 허브에 보고하는 원격 조작의 끝 상태입니다.
///
/// 보고 본문의 `status`는 이 셋만 됩니다. `pending`·`delivered`를 보고하면 본문 해석
/// 단계에서 거절됩니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionOutcome {
    /// 실행했습니다.
    Succeeded,
    /// 규칙(§8.2·§8.3)에 따라 실행하지 않았습니다.
    Rejected,
    /// 실행하려 했지만 끝내지 못했습니다.
    Failed,
}

impl From<ActionOutcome> for ActionStatus {
    fn from(outcome: ActionOutcome) -> Self {
        match outcome {
            ActionOutcome::Succeeded => Self::Succeeded,
            ActionOutcome::Rejected => Self::Rejected,
            ActionOutcome::Failed => Self::Failed,
        }
    }
}

/// 운영자가 보내는 원격 조작 요청입니다(`POST /api/v1/sessions/{id}/actions`의 본문).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionRequest {
    /// 원격 조작의 종류입니다.
    pub kind: ActionKind,
    /// 세션 id의 앞 8자입니다. 오클릭 방지입니다(§8.1).
    pub confirm: String,
}

/// 허브가 에이전트에게 건내는 원격 조작입니다(`GET /api/v1/actions/next`의 응답).
///
/// `pid`·`proc_start`·`cwd`는 허브가 **요청을 받은 때**의 세션 행에서 베껴 적은
/// 것입니다. 에이전트는 그때의 프로세스가 지금도 같은지 검사합니다(§8.2).
///
/// [`fmt::Debug`]는 nonce를 가립니다. 로그에 nonce를 적지 않기 위해서입니다.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAction {
    /// 원격 조작의 id입니다(UUID v4). 결과를 보고할 때 씁니다.
    pub action_id: String,
    /// 종류입니다.
    pub kind: ActionKind,
    /// 대상 세션의 id입니다.
    pub session_id: String,
    /// 세션을 돌리던 `claude` 프로세스의 pid입니다. 모르면 `null`입니다.
    #[serde(default)]
    pub pid: Option<u32>,
    /// 그 프로세스의 시작 시각입니다. 모르면 `null`입니다.
    #[serde(default, serialize_with = "serialize_proc_start")]
    pub proc_start: Option<Timestamp>,
    /// 세션의 작업 디렉터리입니다. 모르면 빈 문자열입니다.
    #[serde(default)]
    pub cwd: String,
    /// 한 번만 쓸 수 있는 난수입니다. 에이전트는 같은 nonce를 두 번 실행하지 않습니다.
    pub nonce: String,
    /// 허브가 이 조작을 만든 시각입니다.
    pub issued_at: Timestamp,
    /// 이 시각까지 유효합니다.
    pub expires_at: Timestamp,
}

impl fmt::Debug for AgentAction {
    /// nonce는 보여 주지 않습니다.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentAction")
            .field("action_id", &self.action_id)
            .field("kind", &self.kind)
            .field("session_id", &self.session_id)
            .field("pid", &self.pid)
            .field("proc_start", &self.proc_start)
            .field("cwd", &self.cwd)
            .field("nonce", &"<redacted>")
            .field("issued_at", &self.issued_at)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

impl AgentAction {
    /// 요청의 id가 결과를 보고할 주소에 써도 되는 모양인지 알려 줍니다.
    ///
    /// 허브가 만드는 id는 UUID(16진수와 `-` 36자)입니다. 그 밖의 값이 오면 허브가
    /// 아니거나 깨진 응답이므로 주소를 만들 때 쓰지 않습니다.
    pub fn has_safe_action_id(&self) -> bool {
        is_uuid_form(&self.action_id)
    }
}

/// 에이전트가 허브에 보내는 원격 조작의 결과입니다(`POST /api/v1/actions/{id}/result`의
/// 본문).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionResult {
    /// 끝 상태입니다.
    pub status: ActionOutcome,
    /// 짧은 설명입니다(500자 이내). 긴 것은 허브가 잘라 둡니다.
    #[serde(default)]
    pub detail: Option<String>,
    /// 성공한 resume이 연 tmux 세션 이름입니다. 그 밖의 경우에는 없습니다.
    #[serde(default)]
    pub tmux_session: Option<String>,
}

impl ActionResult {
    /// 성공입니다.
    pub fn succeeded(detail: impl Into<String>) -> Self {
        Self {
            status: ActionOutcome::Succeeded,
            detail: Some(detail.into()),
            tmux_session: None,
        }
    }

    /// 거절입니다. `detail`은 거절 이유의 짧은 영어 설명입니다.
    pub fn rejected(detail: impl Into<String>) -> Self {
        Self {
            status: ActionOutcome::Rejected,
            detail: Some(detail.into()),
            tmux_session: None,
        }
    }

    /// 실패입니다.
    pub fn failed(detail: impl Into<String>) -> Self {
        Self {
            status: ActionOutcome::Failed,
            detail: Some(detail.into()),
            tmux_session: None,
        }
    }
}

/// 허브가 화면에 보내는 원격 조작 하나입니다.
///
/// **nonce는 들어 있지 않습니다.** 운영자 쪽 어느 응답에도 nonce가 나가면 안 됩니다.
/// 필드가 아예 없으니 실수로라도 직렬화될 수 없습니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorAction {
    /// 원격 조작의 id입니다.
    pub action_id: String,
    /// 대상 세션의 id입니다.
    pub session_id: String,
    /// 기기 이름입니다.
    pub host: String,
    /// 종류입니다.
    pub kind: ActionKind,
    /// 상태입니다.
    pub status: ActionStatus,
    /// 허브가 요청을 받은 시각입니다.
    pub requested_at: Timestamp,
    /// 요청한 곳입니다. `ui@<피어 주소>`입니다.
    pub requested_by: String,
    /// 이 시각까지 유효합니다.
    pub expires_at: Timestamp,
    /// 끝난 시각입니다. 진행 중이면 `null`입니다.
    pub completed_at: Option<Timestamp>,
    /// 결과 설명입니다. 아직 없으면 `null`입니다.
    pub result_detail: Option<String>,
    /// 성공한 resume이 연 tmux 세션 이름입니다. 그 밖의 경우에는 `null`입니다.
    pub tmux_session: Option<String>,
}

/// 세션 id가 UUID 모양(`^[0-9a-fA-F-]{36}$`)인지 알려 줍니다.
///
/// 에이전트는 이 모양만 프로세스에 넘깁니다(§7). 글자가 16진수와 `-`뿐이라 경로
/// 구분자나 셸에서 특별한 뜻인 글자가 들어 있을 수 없습니다.
pub fn is_uuid_form(text: &str) -> bool {
    text.len() == 36
        && text
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
}

/// 운영자가 직접 입력해야 하는 세션 id의 앞 8자입니다(§8.1).
pub fn short_id(session_id: &str) -> &str {
    truncate_chars(session_id, 8)
}

/// tmux 세션 이름(`^ccw-[0-9a-f]{8}$`)인지 알려 줍니다(§8.3).
pub fn is_tmux_session_name(name: &str) -> bool {
    name.strip_prefix(TMUX_SESSION_PREFIX).is_some_and(|hex| {
        hex.len() == 8
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

/// 16바이트를 UUID v4 글자로 바꿉니다(예: `caafa479-2eb5-4aea-a355-7cb7625fe2e2`).
///
/// 6번째 바이트의 위 4비트와 8번째 바이트의 위 2비트를 버전·변종 자리로 덮어씁니다.
/// 나머지 122비트는 그대로 `bytes`에서 옵니다.
pub fn uuid_v4_from(mut bytes: [u8; 16]) -> String {
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = lower_hex(&bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// 바이트를 소문자 16진수로 씁니다.
pub fn lower_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // `write!`는 `String`에 쓸 때 실패하지 않습니다.
        let _ = write!(text, "{byte:02x}");
    }
    text
}

// ---- 토큰 사용량 (M8 1단계, docs/tasks/m8.md §1.2·§1.4) ----

/// 한 요청에 담을 수 있는 사용량 행의 상한입니다(§1.4: 2,000행).
pub const MAX_USAGE_ROWS: usize = 2_000;

/// `POST /api/v1/usage` 본문의 상한(바이트)입니다. 행 하나는 300바이트를 넘지 않아
/// 2,000행이 1 MiB에 한참 못 미칩니다.
pub const MAX_USAGE_BYTES: usize = 1024 * 1024;

/// 사용량 행의 `model`이 가질 수 있는 글자 수의 상한입니다(§1.4: 100자).
pub const MAX_USAGE_MODEL_CHARS: usize = 100;

/// 사용량 행의 `session_id`가 가질 수 있는 글자 수의 상한입니다. Claude Code의 세션 id는
/// 36글자(UUID)라 넉넉한 값입니다.
pub const MAX_USAGE_SESSION_ID_CHARS: usize = 100;

/// 사용량 행의 출처입니다(`source`). 본문 기록 파일에서 읽은 응답은 `main`, 그 세션의
/// 서브에이전트 기록 파일에서 읽은 응답은 `subagent`입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageSource {
    /// 본문 기록 파일(`<세션>.jsonl`)에서 읽었습니다.
    Main,
    /// 서브에이전트 기록 파일(`<세션>/subagents/*.jsonl`)에서 읽었습니다.
    Subagent,
}

impl UsageSource {
    /// 모든 출처입니다. 정렬 차례이기도 합니다.
    pub const ALL: [Self; 2] = [Self::Main, Self::Subagent];

    /// 본문·데이터베이스에 적는 이름입니다.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Subagent => "subagent",
        }
    }

    /// 이름을 출처로 되읽습니다. 모르는 이름은 `None`입니다.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "main" => Some(Self::Main),
            "subagent" => Some(Self::Subagent),
            _ => None,
        }
    }
}

/// 묶음 하나의 누계 여섯 가지입니다. 모두 음수가 아닌 정수입니다.
///
/// `thinking`은 `output` 가운데 사고에 쓰인 양이라([`UsageCounters::total`]에는 더하지
/// 않습니다), 나머지 다섯은 서로 겹치지 않습니다.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageCounters {
    /// 입력 토큰입니다(`usage.input_tokens`). 캐시 생성·캐시 읽기와 겹치지 않습니다.
    pub input: u64,
    /// 출력 토큰입니다(`usage.output_tokens`). 사고 토큰을 포함합니다.
    pub output: u64,
    /// 캐시를 만드는 데 쓴 입력 토큰입니다(`usage.cache_creation_input_tokens`).
    pub cache_creation: u64,
    /// 캐시에서 읽은 입력 토큰입니다(`usage.cache_read_input_tokens`).
    pub cache_read: u64,
    /// 출력 가운데 사고에 쓰인 토큰입니다(`usage.output_tokens_details.thinking_tokens`).
    pub thinking: u64,
    /// 묶음에 든 응답 수입니다(`message.id`로 한 번만 셉니다).
    pub messages: u64,
}

impl UsageCounters {
    /// 입력·캐시 생성·캐시 읽기·출력의 합입니다. 사고 토큰은 출력의 일부라 더하지 않습니다.
    /// 넘치면 [`u64::MAX`]입니다.
    pub fn total(self) -> u64 {
        self.input
            .saturating_add(self.cache_creation)
            .saturating_add(self.cache_read)
            .saturating_add(self.output)
    }

    /// 여섯 가지가 모두 0인지 알려 줍니다.
    pub fn is_zero(self) -> bool {
        self == Self::default()
    }

    /// 다른 누계를 더합니다. 넘치면 그 값에서 멈춥니다.
    pub fn saturating_add(self, other: Self) -> Self {
        Self {
            input: self.input.saturating_add(other.input),
            output: self.output.saturating_add(other.output),
            cache_creation: self.cache_creation.saturating_add(other.cache_creation),
            cache_read: self.cache_read.saturating_add(other.cache_read),
            thinking: self.thinking.saturating_add(other.thinking),
            messages: self.messages.saturating_add(other.messages),
        }
    }

    /// 다른 누계를 뺍니다. 부족하면 0에서 멈춥니다.
    pub fn saturating_sub(self, other: Self) -> Self {
        Self {
            input: self.input.saturating_sub(other.input),
            output: self.output.saturating_sub(other.output),
            cache_creation: self.cache_creation.saturating_sub(other.cache_creation),
            cache_read: self.cache_read.saturating_sub(other.cache_read),
            thinking: self.thinking.saturating_sub(other.thinking),
            messages: self.messages.saturating_sub(other.messages),
        }
    }

    /// SQLite의 64비트 부호 있는 정수에 들어가는지 알려 줍니다.
    fn fits_sqlite(self) -> bool {
        [
            self.input,
            self.output,
            self.cache_creation,
            self.cache_read,
            self.thinking,
            self.messages,
        ]
        .into_iter()
        .all(|value| i64::try_from(value).is_ok())
    }
}

/// 사용량 행 검사가 실패한 이유입니다.
///
/// 모두 400이고 응답 본문은 `{"error": "<코드>"}`입니다. 코드는 [`UsageError::code`]입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageError {
    /// 한 번에 보낼 수 있는 행([`MAX_USAGE_ROWS`])을 넘었습니다.
    TooManyRows,
    /// 본문의 모양이 맞지 않습니다(필수 필드 누락, 다른 자료형, JSON 아님).
    InvalidBody,
    /// `session_id`가 비어 있거나 제어 문자가 들어 있거나 너무 깁니다.
    InvalidSessionId,
    /// `model`이 비어 있거나 제어 문자가 들어 있거나 100자를 넘습니다.
    InvalidModel,
    /// `source`가 `main`·`subagent`가 아닙니다.
    InvalidSource,
    /// `bucket`이 RFC 3339 시각이 아니거나 UTC 정시가 아닙니다.
    InvalidBucket,
    /// 누계가 음수이거나 정수가 아니거나 64비트 부호 있는 정수에 들어가지 않습니다.
    InvalidCounter,
}

impl UsageError {
    /// 모든 오류입니다.
    pub const ALL: [Self; 7] = [
        Self::TooManyRows,
        Self::InvalidBody,
        Self::InvalidSessionId,
        Self::InvalidModel,
        Self::InvalidSource,
        Self::InvalidBucket,
        Self::InvalidCounter,
    ];

    /// 응답 본문의 `error`에 드는 기계가 읽는 코드입니다.
    pub const fn code(self) -> &'static str {
        match self {
            Self::TooManyRows => "too_many_rows",
            Self::InvalidBody => "invalid_body",
            Self::InvalidSessionId => "invalid_session_id",
            Self::InvalidModel => "invalid_model",
            Self::InvalidSource => "invalid_source",
            Self::InvalidBucket => "invalid_bucket",
            Self::InvalidCounter => "invalid_counter",
        }
    }

    /// 코드로 되읽습니다. `rest`는 코드로 시작하면 그 뒤에 무엇이 와도 됩니다.
    fn starts(rest: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|error| rest.starts_with(error.code()))
    }
}

/// 오류 이름도 코드와 같습니다.
impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// 표준 오류입니다. 다른 오류에 [`From`]으로 담기 위한 것이라 하는 일이 없습니다.
impl std::error::Error for UsageError {}

/// 검사 코드를 serde의 오류 메시지에 싣는 표식입니다([`usage_body_code`] 참고).
const CODED_MARK: &str = "usage code:";

/// 코드를 serde 오류 메시지에 싣는 껍데기입니다.
struct Coded(UsageError);

impl fmt::Display for Coded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{CODED_MARK}{}", self.0.code())
    }
}

/// 본문 해석이 실패했을 때 그 이유입니다.
///
/// 누계 자리에 음수·소수·글자가 오면 serde가 [`UsageError::InvalidCounter`]를 싣고,
/// 그 밖의 모양 오류(필수 필드 누락, 다른 자료형, JSON 아님)는
/// [`UsageError::InvalidBody`]입니다. serde의 오류 메시지는 본문의 내용을 되풀이할 수 있어
/// 응답에 그대로 넘기지 않습니다. 코드만 넘깁니다.
pub fn usage_body_code(error: &serde_json::Error) -> UsageError {
    let text = error.to_string();
    text.split(CODED_MARK)
        .nth(1)
        .and_then(UsageError::starts)
        .unwrap_or(UsageError::InvalidBody)
}

/// 누계 하나를 읽습니다.
///
/// [`UsageError::InvalidCounter`]인 경우: 음수, 소수, 글자, `null`, 그리고 SQLite의
/// 64비트 부호 있는 정수에 들어가지 않는 값(`2^63` 이상).
fn counter<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    value
        .as_u64()
        .filter(|value| i64::try_from(*value).is_ok())
        .ok_or_else(|| serde::de::Error::custom(Coded(UsageError::InvalidCounter)))
}

/// `POST /api/v1/usage`의 행 하나입니다: 한 묶음 `(session_id, model, source, bucket)`의
/// 누계입니다.
///
/// 에이전트는 [`UsageRow::new`]로 만들고(검사를 통과한 행만 나옵니다), 허브는 본문에서
/// 읽은 뒤 [`UsageRow::check`]로 검사합니다. **어떤 필드에도 대화 내용·경로·파일 이름이
/// 들어가지 않습니다.** 이 행이 기기 밖으로 나가는 사용량 데이터의 전부입니다.
///
/// 누계 여섯 가지는 [`UsageCounters`]와 같은 값인데, 본문에서 읽을 때 잘못된 값을
/// 코드로 가려내기 위해([`usage_body_code`]) 필드로 펼쳐 두었습니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRow {
    /// Claude Code 세션 id입니다.
    pub session_id: String,
    /// 응답을 만든 모델의 이름입니다(`message.model`).
    pub model: String,
    /// 출처입니다. `main`·`subagent`여야 합니다. 모르는 값을 코드로 거절하기 위해
    /// [`UsageSource`]가 아니라 글로 읽습니다.
    pub source: String,
    /// 묶음의 시각입니다. UTC 정시(1시간)여야 합니다: `2026-12-11T03:00:00Z`.
    pub bucket: String,
    /// 입력 토큰의 누계입니다.
    #[serde(deserialize_with = "counter")]
    pub input: u64,
    /// 출력 토큰의 누계입니다(사고 토큰 포함).
    #[serde(deserialize_with = "counter")]
    pub output: u64,
    /// 캐시 생성 입력 토큰의 누계입니다.
    #[serde(deserialize_with = "counter")]
    pub cache_creation: u64,
    /// 캐시 읽기 입력 토큰의 누계입니다.
    #[serde(deserialize_with = "counter")]
    pub cache_read: u64,
    /// 사고 토큰의 누계입니다.
    #[serde(deserialize_with = "counter")]
    pub thinking: u64,
    /// 응답 수의 누계입니다.
    #[serde(deserialize_with = "counter")]
    pub messages: u64,
}

/// 식별자 성격의 글자열(세션 id·모델 이름)이 쓸 수 있는 모양인지 알려 줍니다.
///
/// 비어 있지 않고(공백만도 안 됩니다), `max_chars`자 이내이고, 제어 문자가 없어야
/// 합니다. 제어 문자를 막는 이유는 로그·표·SVG에 그대로 옮겨 적히는 글자이기
/// 때문입니다.
fn is_printable(text: &str, max_chars: usize) -> bool {
    !text.trim().is_empty()
        && text.chars().count() <= max_chars
        && !text.chars().any(char::is_control)
}

/// 모델 이름이 사용량 행의 `model`로 쓸 수 있는 모양인지 알려 줍니다.
///
/// [`UsageRow::check`]가 모델에 적용하는 규칙 그대로입니다. 기기는 기록 파일에서 읽은
/// 이름이 이 규칙에 맞지 않으면 보내지 않고 다른 이름으로 바꿉니다. 허브가 거절하는
/// 행을 기기가 만들지 않게 하기 위해서입니다.
pub fn is_usage_model(model: &str) -> bool {
    is_printable(model, MAX_USAGE_MODEL_CHARS)
}

/// `bucket`이 가리키는 시각입니다. RFC 3339 시각이고 분·초·밀리초가 0일 때(UTC 정시)만
/// `Some`입니다. 시간대가 있으면 UTC로 맞춘 뒤 봅니다.
pub fn usage_hour(text: &str) -> Option<Timestamp> {
    let at = Timestamp::parse(text).ok()?;
    let time = at.as_offset_datetime();
    (time.minute() == 0 && time.second() == 0 && time.millisecond() == 0).then_some(at)
}

/// 시각을 그 시각이 속한 1시간 묶음의 이름으로 씁니다: `2026-12-11T03:00:00Z`.
///
/// 내림입니다. `03:59:59`는 `03:00:00Z` 묶음입니다. 쓸 수 있는 시각([`Timestamp`]는 연도
/// `0000..=9999`)을 내리면 늘 쓸 수 있는 시각이라 실패할 수 없지만, 혹시 표현할 수
/// 없으면 빈 글자입니다([`UsageRow::check`]가 거절하는 모양입니다).
pub fn usage_bucket(at: Timestamp) -> String {
    const HOUR: i64 = 3_600;
    let hour = at.unix_timestamp().div_euclid(HOUR) * HOUR;
    OffsetDateTime::from_unix_timestamp(hour)
        .ok()
        .and_then(|hour| hour.format(&Rfc3339).ok())
        .unwrap_or_default()
}

impl UsageRow {
    /// 묶음 하나의 행을 만듭니다. 검사([`UsageRow::check`])를 통과하지 못하면 그 이유입니다.
    pub fn new(
        session_id: impl Into<String>,
        model: impl Into<String>,
        source: UsageSource,
        bucket: impl Into<String>,
        counters: UsageCounters,
    ) -> Result<Self, UsageError> {
        let mut row = Self {
            session_id: session_id.into(),
            model: model.into(),
            source: source.as_str().to_owned(),
            bucket: bucket.into(),
            input: 0,
            output: 0,
            cache_creation: 0,
            cache_read: 0,
            thinking: 0,
            messages: 0,
        };
        row.set_counters(counters);
        row.check()?;
        Ok(row)
    }

    /// 누계 여섯 가지입니다.
    pub fn counters(&self) -> UsageCounters {
        UsageCounters {
            input: self.input,
            output: self.output,
            cache_creation: self.cache_creation,
            cache_read: self.cache_read,
            thinking: self.thinking,
            messages: self.messages,
        }
    }

    /// 누계 여섯 가지를 바꿉니다.
    pub fn set_counters(&mut self, counters: UsageCounters) {
        self.input = counters.input;
        self.output = counters.output;
        self.cache_creation = counters.cache_creation;
        self.cache_read = counters.cache_read;
        self.thinking = counters.thinking;
        self.messages = counters.messages;
    }

    /// 행을 검사합니다(§1.4). 어긋나면 그 이유입니다.
    ///
    /// 순서는 세션 id → 모델 → 출처 → 묶음 시각 → 누계입니다. 여러 값이 어긋나면 앞의
    /// 것이 먼저 400이 됩니다.
    pub fn check(&self) -> Result<(), UsageError> {
        if !is_printable(&self.session_id, MAX_USAGE_SESSION_ID_CHARS) {
            return Err(UsageError::InvalidSessionId);
        }
        if !is_usage_model(&self.model) {
            return Err(UsageError::InvalidModel);
        }
        if UsageSource::parse(&self.source).is_none() {
            return Err(UsageError::InvalidSource);
        }
        if usage_hour(&self.bucket).is_none() {
            return Err(UsageError::InvalidBucket);
        }
        if !self.counters().fits_sqlite() {
            return Err(UsageError::InvalidCounter);
        }
        Ok(())
    }
}

/// `POST /api/v1/usage`의 본문입니다. 기기가 묶음별 누계를 보냅니다.
///
/// 행의 `host`는 본문의 `host` 하나뿐입니다. 토큰이 가리키는 기기 이름과 같아야 합니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageBody {
    /// 기기 이름입니다. 토큰이 가리키는 이름과 같아야 합니다.
    pub host: String,
    /// 묶음별 누계입니다. [`MAX_USAGE_ROWS`]행, [`MAX_USAGE_BYTES`]바이트 이하여야 합니다.
    pub rows: Vec<UsageRow>,
}

/// `POST /api/v1/usage`의 응답입니다.
///
/// 같은 묶음을 다시 보내면 허브는 덮어쓰기만 하므로(멱등) 에이전트는 이 응답을
/// "저장됐다"로만 읽습니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageResponse {
    /// 허브의 시각입니다.
    pub server_time: Timestamp,
    /// 저장한(덮어쓴) 행의 수입니다.
    pub upserted: usize,
}

/// 한 본문에서 행에 쓸 수 있는 바이트 수입니다. 본문 상한([`MAX_USAGE_BYTES`])에서
/// 머리(`{"host":…,"rows":[`, `]}`)와 쉼표의 여유를 뺀 것입니다.
const USAGE_ROWS_BUDGET: usize = MAX_USAGE_BYTES - 1024;

/// 행 목록의 앞에서 한 요청에 상한 안으로 들어가는 행의 수입니다.
///
/// 행 수([`MAX_USAGE_ROWS`])와 본문 크기([`MAX_USAGE_BYTES`]) 두 상한을 함께 봅니다.
/// 행이 하나라도 있으면 그 첫 행은 늘 들어갑니다. 에이전트가 묶음을 나누어 보낼 때
/// 씁니다(`usage_batch_len(&rows)`개를 보내고 나머지는 다음 요청에).
pub fn usage_batch_len(rows: &[UsageRow]) -> usize {
    let mut bytes = 0_usize;
    let mut len = 0_usize;
    for row in rows {
        let size = serde_json::to_string(row)
            .map(|text| text.len() + 1)
            .unwrap_or(usize::MAX);
        if len > 0 && (len >= MAX_USAGE_ROWS || bytes.saturating_add(size) > USAGE_ROWS_BUDGET) {
            break;
        }
        bytes = bytes.saturating_add(size);
        len += 1;
    }
    len
}

/// `POST /api/v1/usage`의 본문 글을 만듭니다.
///
/// 행 수와 본문 크기의 상한을 검사합니다. 행 하나하나의 검사는 [`UsageRow::check`]의
/// 일이라 여기서는 하지 않습니다(에이전트는 [`UsageRow::new`]로 이미 검사한 행만 갖습니다).
pub fn usage_body(host: &str, rows: &[UsageRow]) -> Result<String, UsageError> {
    if rows.len() > MAX_USAGE_ROWS {
        return Err(UsageError::TooManyRows);
    }
    let body = serde_json::to_string(&UsageBody {
        host: host.to_owned(),
        rows: rows.to_vec(),
    })
    .map_err(|_| UsageError::InvalidBody)?;
    if body.len() > MAX_USAGE_BYTES {
        return Err(UsageError::TooManyRows);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envelope::PROVIDER;
    use serde_json::Value;
    use serde_json::json;

    const SESSION: &str = "caafa479-2eb5-46ea-a355-7cb7625fe2e2";

    #[test]
    fn heartbeat_matches_the_design_section_5_2_example() {
        let heartbeat = Heartbeat {
            v: HEARTBEAT_VERSION,
            host: "mac-b".to_owned(),
            ts: Timestamp::parse("2026-12-04T05:12:33.120Z").expect("valid"),
            agent_version: "0.1.0".to_owned(),
            os: Some("macos".to_owned()),
            arch: Some("aarch64".to_owned()),
            capabilities: Capabilities {
                remote_actions: vec!["kill".to_owned(), "resume".to_owned()],
                tmux: true,
            },
            processes: vec![Process {
                pid: 22_380,
                proc_start: Timestamp::parse("2026-12-04T04:02:22Z").ok(),
                exe: "claude-desktop".to_owned(),
                session_id: Some(SESSION.to_owned()),
                name: Some("project-a 기능 정리".to_owned()),
                registry_status: Some("idle".to_owned()),
                cwd: Some("/Users/alice/working/apps/project-a".to_owned()),
                entrypoint: Some("claude-desktop".to_owned()),
            }],
        };
        let json = serde_json::to_value(&heartbeat).expect("serializable");
        assert_eq!(
            json,
            json!({
                "v": 1,
                "host": "mac-b",
                "ts": "2026-12-04T05:12:33.120Z",
                "agent_version": "0.1.0",
                "os": "macos",
                "arch": "aarch64",
                "capabilities": {"remote_actions": ["kill", "resume"], "tmux": true},
                "processes": [{
                    "pid": 22380,
                    "proc_start": "2026-12-04T04:02:22Z",
                    "exe": "claude-desktop",
                    "session_id": SESSION,
                    "name": "project-a 기능 정리",
                    "registry_status": "idle",
                    "cwd": "/Users/alice/working/apps/project-a",
                    "entrypoint": "claude-desktop"
                }]
            })
        );
        let back: Heartbeat = serde_json::from_value(json).expect("deserializable");
        assert_eq!(back, heartbeat, "round trip");
    }

    #[test]
    fn m1_capabilities_have_no_remote_actions() {
        let json = serde_json::to_value(Capabilities::default()).expect("serializable");
        assert_eq!(json, json!({"remote_actions": [], "tmux": false}));
    }

    #[test]
    fn heartbeat_tolerates_missing_optional_fields_and_unknown_ones() {
        // 설계 §5.2 예시와 옛 에이전트에는 `os`·`arch`가 없습니다. 모르는 필드와 빠진 선택 필드는 넘어갑니다.
        let minimal = json!({
            "v": 1, "host": "mac-b", "ts": "2026-12-04T05:12:33.120Z", "agent_version": "0.1.0",
            "future_field": {"x": 1},
            "processes": [{"pid": 7, "proc_start": null, "exe": "claude", "extra": true}]
        });
        let heartbeat: Heartbeat = serde_json::from_value(minimal).expect("deserializable");
        assert_eq!(heartbeat.v, 1);
        assert_eq!(heartbeat.os, None);
        assert_eq!(heartbeat.arch, None);
        assert_eq!(heartbeat.capabilities, Capabilities::default());
        assert_eq!(heartbeat.processes.len(), 1);
        assert_eq!(heartbeat.processes[0].proc_start, None);
        assert_eq!(heartbeat.processes[0].session_id, None);
        // 직렬화하면 선택 필드가 `null`·기본값으로 채워져 같은 뜻이 됩니다.
        let back: Heartbeat =
            serde_json::from_value(serde_json::to_value(&heartbeat).expect("serializable"))
                .expect("deserializable");
        assert_eq!(back, heartbeat);
    }

    #[test]
    fn heartbeat_arch_is_wire_compatible_in_both_directions() {
        // 1) 옛 에이전트(arch 없음) → 새 허브
        let old_agent_json = json!({
            "v": 1,
            "host": "linux-a",
            "ts": "2026-12-04T05:12:33.120Z",
            "agent_version": "0.1.0+old0000",
            "os": "linux",
            "capabilities": {"remote_actions": [], "tmux": false},
            "processes": []
        });
        let parsed: Heartbeat = serde_json::from_value(old_agent_json).expect("old agent parses");
        assert_eq!(parsed.os.as_deref(), Some("linux"));
        assert_eq!(parsed.arch, None);

        // 2) 새 에이전트(arch 있음) → 옛 허브(arch 필드 없음)
        #[derive(Debug, PartialEq, Eq, Deserialize)]
        struct LegacyHubHeartbeat {
            v: u32,
            host: String,
            ts: Timestamp,
            agent_version: String,
            #[serde(default)]
            os: Option<String>,
            #[serde(default)]
            capabilities: Capabilities,
            #[serde(default)]
            processes: Vec<Process>,
        }
        let new_agent = Heartbeat {
            v: HEARTBEAT_VERSION,
            host: "mac-a".to_owned(),
            ts: Timestamp::parse("2026-12-04T05:12:33.120Z").expect("valid"),
            agent_version: "0.1.0+new1234".to_owned(),
            os: Some("macos".to_owned()),
            arch: Some("aarch64".to_owned()),
            capabilities: Capabilities::default(),
            processes: Vec::new(),
        };
        let wire = serde_json::to_string(&new_agent).expect("serializable");
        assert!(wire.contains("\"arch\":\"aarch64\""), "{wire}");
        let legacy: LegacyHubHeartbeat =
            serde_json::from_str(&wire).expect("legacy hub ignores unknown arch");
        assert_eq!(legacy.v, HEARTBEAT_VERSION);
        assert_eq!(legacy.host, "mac-a");
        assert_eq!(legacy.agent_version, "0.1.0+new1234");
        assert_eq!(legacy.os.as_deref(), Some("macos"));
    }

    #[test]
    fn heartbeat_requires_v_host_ts_and_agent_version() {
        let full = json!({
            "v": 1, "host": "mac-b", "ts": "2026-12-04T05:12:33.120Z", "agent_version": "0.1.0"
        });
        for key in ["v", "host", "ts", "agent_version"] {
            let mut missing = full.clone();
            missing.as_object_mut().expect("object").remove(key);
            assert!(
                serde_json::from_value::<Heartbeat>(missing).is_err(),
                "{key} is required"
            );
        }
        let mut bad_pid = full.clone();
        bad_pid["processes"] = json!([{"pid": "seven", "exe": "claude"}]);
        assert!(serde_json::from_value::<Heartbeat>(bad_pid).is_err());
    }

    #[test]
    fn ingest_body_round_trips() {
        let body = IngestBody {
            host: "mac-b".to_owned(),
            events: vec![Envelope {
                v: 1,
                provider: PROVIDER.to_owned(),
                host: "mac-b".to_owned(),
                seq: 1,
                ts: Timestamp::parse("2026-12-04T05:12:33.120Z").expect("valid"),
                claude_pid: None,
                proc_start: None,
                parent_claude_pid: None,
                parent_proc_start: None,
                entrypoint: None,
                event: "Stop".to_owned(),
                session_id: SESSION.to_owned(),
                cwd: "/work".to_owned(),
                data: serde_json::Map::new(),
            }],
        };
        let text = serde_json::to_string(&body).expect("serializable");
        assert!(text.starts_with(r#"{"host":"mac-b","events":[{"#), "{text}");
        let back: IngestBody = serde_json::from_str(&text).expect("deserializable");
        assert_eq!(back, body);
    }

    #[test]
    fn responses_are_plain_objects() {
        let inserted = serde_json::to_value(IngestResponse {
            inserted: 3,
            duplicates: 1,
        })
        .expect("serializable");
        assert_eq!(inserted, json!({"inserted": 3, "duplicates": 1}));
        let heartbeat = serde_json::to_value(HeartbeatResponse {
            server_time: Timestamp::parse("2026-12-04T05:12:33.120Z").expect("valid"),
        })
        .expect("serializable");
        assert_eq!(
            heartbeat,
            json!({"server_time": "2026-12-04T05:12:33.120Z"})
        );
        assert_eq!(MAX_INGEST_EVENTS, 500);
        assert_eq!(MAX_INGEST_BYTES, 1024 * 1024);
    }

    // ---- 원격 조작 (M3 §5) ----

    const ACTION_ID: &str = "0f0f0f0f-1111-4222-8333-444444444444";
    const NONCE: &str = "0123456789abcdef0123456789abcdef";
    /// `2026-12-04T04:02:22Z`입니다(설계 §5.1 예시의 `proc_start`).
    const PROC_START: i64 = 1_796_356_942;
    /// `2026-12-04T06:20:00.000Z`입니다(`proc_start`에서 2시간 18분 뒤).
    const ISSUED_AT: i64 = PROC_START - 22 + 2 * 3_600 + 18 * 60;
    /// `issued_at`에서 60초 뒤입니다(`2026-12-04T06:21:00.000Z`).
    const EXPIRES_AT: i64 = ISSUED_AT + ACTION_TTL_SECS;

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid timestamp")
    }

    /// 설계 §5의 에이전트 JSON 예시와 같은 모양의 조작입니다.
    fn action() -> AgentAction {
        AgentAction {
            action_id: ACTION_ID.to_owned(),
            kind: ActionKind::Kill,
            session_id: SESSION.to_owned(),
            pid: Some(22_380),
            proc_start: Some(at(PROC_START)),
            cwd: "/Users/alice/working".to_owned(),
            nonce: NONCE.to_owned(),
            issued_at: at(ISSUED_AT),
            expires_at: at(EXPIRES_AT),
        }
    }

    #[test]
    fn agent_action_matches_the_m3_section_5_example() {
        let json = serde_json::to_value(action()).expect("serializable");
        assert_eq!(
            json,
            json!({
                "action_id": ACTION_ID,
                "kind": "kill",
                "session_id": SESSION,
                "pid": 22380,
                "proc_start": "2026-12-04T04:02:22Z",
                "cwd": "/Users/alice/working",
                "nonce": NONCE,
                "issued_at": "2026-12-04T06:20:00.000Z",
                "expires_at": "2026-12-04T06:21:00.000Z",
            })
        );
        // 에이전트는 같은 JSON을 읽습니다.
        let back: AgentAction = serde_json::from_value(json).expect("deserializable");
        assert_eq!(back, action());
    }

    #[test]
    fn agent_action_tolerates_a_session_without_a_known_process() {
        // resume 대상은 프로세스를 모를 수 있습니다(이벤트로만 알게 된 세션).
        let json = json!({
            "action_id": ACTION_ID,
            "kind": "resume",
            "session_id": SESSION,
            "nonce": NONCE,
            "issued_at": "2026-12-04T06:20:00.000Z",
            "expires_at": "2026-12-04T06:21:00.000Z",
        });
        let action: AgentAction = serde_json::from_value(json).expect("deserializable");
        assert_eq!(action.kind, ActionKind::Resume);
        assert_eq!(action.pid, None);
        assert_eq!(action.proc_start, None);
        assert_eq!(action.cwd, "");
        // 직렬화하면 `null`·빈 문자열로 채워져 같은 뜻입니다.
        let again = serde_json::to_value(&action).expect("serializable");
        assert_eq!(again["pid"], Value::Null);
        assert_eq!(again["proc_start"], Value::Null);
        assert_eq!(again["cwd"], "");
    }

    #[test]
    fn agent_action_requires_the_fields_it_cannot_work_without() {
        let full = serde_json::to_value(action()).expect("serializable");
        for key in [
            "action_id",
            "kind",
            "session_id",
            "nonce",
            "issued_at",
            "expires_at",
        ] {
            let mut missing = full.clone();
            missing.as_object_mut().expect("object").remove(key);
            assert!(
                serde_json::from_value::<AgentAction>(missing).is_err(),
                "{key} is required"
            );
        }
        let mut unknown_kind = full.clone();
        unknown_kind["kind"] = json!("restart");
        assert!(serde_json::from_value::<AgentAction>(unknown_kind).is_err());
        let mut future = full.clone();
        future["future_field"] = json!({"x": 1});
        assert!(serde_json::from_value::<AgentAction>(future).is_ok());
    }

    #[test]
    fn the_nonce_never_reaches_debug_output() {
        let debug = format!("{:?}", action());
        assert!(debug.contains("<redacted>"), "{debug}");
        assert!(debug.contains(ACTION_ID), "{debug}");
        assert!(!debug.contains(NONCE), "{debug}");
    }

    #[test]
    fn action_results_carry_only_the_reported_statuses() {
        let succeeded = ActionResult::succeeded("terminated by SIGTERM");
        assert_eq!(
            serde_json::to_value(&succeeded).expect("serializable"),
            json!({"status": "succeeded", "detail": "terminated by SIGTERM", "tmux_session": null})
        );
        let mut resumed = ActionResult::succeeded("tmux -L ccwatch attach -t ccw-0a1b2c3d");
        resumed.tmux_session = Some("ccw-0a1b2c3d".to_owned());
        let back: ActionResult = serde_json::to_value(&resumed)
            .and_then(serde_json::from_value)
            .expect("round trip");
        assert_eq!(back, resumed);
        // 설명과 tmux 세션은 빠져도 됩니다.
        let bare: ActionResult =
            serde_json::from_value(json!({"status": "rejected"})).expect("deserializable");
        assert_eq!(bare.detail, None);
        assert_eq!(bare.tmux_session, None);
        // 아직 끝나지 않은 상태은 보고할 수 없습니다.
        for status in ["pending", "delivered", "expired", "maybe"] {
            assert!(
                serde_json::from_value::<ActionResult>(json!({"status": status})).is_err(),
                "{status}"
            );
        }
        for (outcome, status) in [
            (ActionOutcome::Succeeded, ActionStatus::Succeeded),
            (ActionOutcome::Rejected, ActionStatus::Rejected),
            (ActionOutcome::Failed, ActionStatus::Failed),
        ] {
            assert_eq!(ActionStatus::from(outcome), status);
        }
    }

    #[test]
    fn the_operator_action_has_every_field_but_the_nonce() {
        let operator = OperatorAction {
            action_id: ACTION_ID.to_owned(),
            session_id: SESSION.to_owned(),
            host: "mac-b".to_owned(),
            kind: ActionKind::Resume,
            status: ActionStatus::Delivered,
            requested_at: at(ISSUED_AT),
            requested_by: "ui@100.64.0.11".to_owned(),
            expires_at: at(EXPIRES_AT),
            completed_at: None,
            result_detail: None,
            tmux_session: None,
        };
        let json = serde_json::to_value(&operator).expect("serializable");
        assert_eq!(
            json,
            json!({
                "action_id": ACTION_ID,
                "session_id": SESSION,
                "host": "mac-b",
                "kind": "resume",
                "status": "delivered",
                "requested_at": "2026-12-04T06:20:00.000Z",
                "requested_by": "ui@100.64.0.11",
                "expires_at": "2026-12-04T06:21:00.000Z",
                "completed_at": null,
                "result_detail": null,
                "tmux_session": null,
            })
        );
        let text = serde_json::to_string(&operator).expect("serializable");
        assert!(!text.contains("nonce"), "{text}");
        // 필드 순서는 명세 §5의 순서 그대로입니다.
        let keys: Vec<&str> = json
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "action_id",
                "session_id",
                "host",
                "kind",
                "status",
                "requested_at",
                "requested_by",
                "expires_at",
                "completed_at",
                "result_detail",
                "tmux_session",
            ]
        );
        let back: OperatorAction = serde_json::from_value(json).expect("deserializable");
        assert_eq!(back, operator);
    }

    #[test]
    fn action_requests_are_kind_and_confirm() {
        let request = ActionRequest {
            kind: ActionKind::Kill,
            confirm: "caafa479".to_owned(),
        };
        assert_eq!(
            serde_json::to_value(&request).expect("serializable"),
            json!({"kind": "kill", "confirm": "caafa479"})
        );
        let back: ActionRequest =
            serde_json::from_value(json!({"kind": "resume", "confirm": "caafa479"}))
                .expect("deserializable");
        assert_eq!(back.kind, ActionKind::Resume);
    }

    #[test]
    fn kind_and_status_names_round_trip() {
        assert_eq!(ActionKind::ALL.len(), 2);
        for kind in ActionKind::ALL {
            assert_eq!(ActionKind::parse(kind.as_str()), Some(kind));
            assert_eq!(
                serde_json::to_value(kind).expect("serializable"),
                json!(kind.as_str())
            );
            assert_eq!(kind.to_string(), kind.as_str());
        }
        assert_eq!(ActionKind::parse("Kill"), None);
        assert_eq!(ActionKind::parse(""), None);
        for status in [
            ActionStatus::Pending,
            ActionStatus::Delivered,
            ActionStatus::Succeeded,
            ActionStatus::Rejected,
            ActionStatus::Failed,
            ActionStatus::Expired,
        ] {
            assert_eq!(ActionStatus::parse(status.as_str()), Some(status));
            assert_eq!(
                serde_json::to_value(status).expect("serializable"),
                json!(status.as_str())
            );
        }
        assert_eq!(ActionStatus::parse("Pending"), None);
        assert!(ActionStatus::Pending.is_open());
        assert!(ActionStatus::Delivered.is_open());
        for done in [
            ActionStatus::Succeeded,
            ActionStatus::Rejected,
            ActionStatus::Failed,
            ActionStatus::Expired,
        ] {
            assert!(!done.is_open());
        }
    }

    #[test]
    fn session_ids_are_judged_by_shape() {
        assert!(is_uuid_form(SESSION));
        assert!(is_uuid_form("0F0F0F0F-1111-4222-8333-444444444444"));
        for bad in [
            "",
            "s-1",
            // 모양은 맞지만 길이가 다릅니다.
            "caafa479-2eb5-46ea-a355-7cb7625fe2e",
            "caafa479-2eb5-46ea-a355-7cb7625fe2e22",
            // 글자가 16진수와 `-`가 아닙니다.
            "caafa479-2eb5-46ea-a355-7cb7625fe2eg",
            "caafa479-2eb5-46ea-a355-7cb7625fe2e ",
            "../../etc/passwd-aaaaaaaaaaaaaaaaaaaaaaaaa",
            "caafa479_2eb5-46ea-a355-7cb7625fe2e2",
            "$(rm -rf /);aaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "세션-아이디입니다-여덟글자-이상의-한글입니다",
        ] {
            assert!(!is_uuid_form(bad), "{bad:?}");
        }
        assert_eq!(short_id(SESSION), "caafa479");
        assert_eq!(short_id("caafa479"), "caafa479");
        assert_eq!(short_id("s1"), "s1");
        assert_eq!(short_id(""), "");
    }

    #[test]
    fn tmux_session_names_are_prefix_and_eight_lowercase_hex() {
        assert!(is_tmux_session_name("ccw-0a1b2c3d"));
        assert!(is_tmux_session_name("ccw-00000000"));
        assert!(is_tmux_session_name("ccw-ffffffff"));
        for bad in [
            "",
            "ccw-",
            "ccw-0a1b2c3",
            "ccw-0a1b2c3dd",
            "ccw-0A1B2C3D",
            "ccw-0a1b2c3g",
            "ccw-0a1b2c3d;rm -rf /",
            "ccw-0a1b2c3d\n",
            " main",
            "0a1b2c3d",
            "-ccw-0a1b2c3d",
        ] {
            assert!(!is_tmux_session_name(bad), "{bad:?}");
        }
        assert_eq!(TMUX_SOCKET, "ccwatch");
        assert_eq!(TMUX_SESSION_PREFIX, "ccw-");
        assert_eq!(TMUX_MIN_VERSION, (3, 3));
    }

    #[test]
    fn uuids_are_version_4_with_the_variant_bits_set() {
        let uuid = uuid_v4_from([0xff; 16]);
        assert_eq!(uuid, "ffffffff-ffff-4fff-bfff-ffffffffffff");
        let uuid = uuid_v4_from([0; 16]);
        assert_eq!(uuid, "00000000-0000-4000-8000-000000000000");
        // 자리 수와 모양은 UUID입니다. 운영자·에이전트 쪽 검사와도 맞습니다.
        for byte in 0_u8..16 {
            let uuid = uuid_v4_from([byte; 16]);
            assert_eq!(uuid.len(), 36, "{uuid}");
            assert_eq!(uuid.chars().filter(|c| *c == '-').count(), 4, "{uuid}");
            assert!(is_uuid_form(&uuid), "{uuid}");
            assert_eq!(&uuid[14..15], "4", "version 4: {uuid}");
            assert!(
                matches!(&uuid[19..20], "8" | "9" | "a" | "b"),
                "RFC 4122 variant: {uuid}"
            );
        }
        assert_eq!(lower_hex(&[0, 15, 16, 255]), "000f10ff");
        assert_eq!(lower_hex(&[]), "");
    }

    #[test]
    fn the_action_action_id_guard_accepts_only_uuid_shapes() {
        assert!(action().has_safe_action_id());
        for bad in ["", "abc", "../../x", "0f0f0f0f-1111-4222-8333-44444444444"] {
            let mut action = action();
            action.action_id = bad.to_owned();
            assert!(!action.has_safe_action_id(), "{bad:?}");
        }
    }

    #[test]
    fn the_m3_limits_follow_the_spec() {
        assert_eq!(MAX_ACTION_REQUEST_BYTES, 1024);
        assert_eq!(MAX_ACTION_RESULT_BYTES, 4096);
        assert_eq!(MAX_ACTION_DETAIL_CHARS, 500);
        assert_eq!(ACTION_TTL_SECS, 60);
        assert_eq!(ACTION_CLOCK_SKEW_SECS, 30);
        assert_eq!(NONCE_GRACE_SECS, 60);
        assert_eq!(ACTION_REPORT_GRACE_SECS, 120);
        assert_eq!(ACTION_POLL_WAIT_SECS, 25);
        assert_eq!(ACTION_RATE_LIMIT, 10);
        assert_eq!(ACTION_RATE_WINDOW_SECS, 60);
        assert_eq!(SESSION_ACTIONS_LIMIT, 20);
        assert_eq!(NONCE_BYTES, 16);
    }

    // ---- 토큰 사용량 (M8 1단계, docs/tasks/m8.md §1.2·§1.4) ----

    /// §1.2의 본문 예시에 든 행의 누계입니다.
    const COUNTERS: UsageCounters = UsageCounters {
        input: 12,
        output: 3_401,
        cache_creation: 49_033,
        cache_read: 841_736,
        thinking: 2_840,
        messages: 17,
    };

    fn row(source: UsageSource, bucket: &str) -> UsageRow {
        UsageRow::new(SESSION, "claude-opus-5-5", source, bucket, COUNTERS).expect("a valid row")
    }

    #[test]
    fn usage_row_matches_the_m8_section_1_2_example() {
        let json = serde_json::to_value(row(UsageSource::Main, "2026-12-11T03:00:00Z"))
            .expect("serializable");
        assert_eq!(
            json,
            json!({
                "session_id": SESSION,
                "model": "claude-opus-5-5",
                "source": "main",
                "bucket": "2026-12-11T03:00:00Z",
                "input": 12,
                "output": 3401,
                "cache_creation": 49033,
                "cache_read": 841736,
                "thinking": 2840,
                "messages": 17,
            })
        );
        let back: UsageRow = serde_json::from_value(json).expect("deserializable");
        assert_eq!(back, row(UsageSource::Main, "2026-12-11T03:00:00Z"));
        // 본문은 기기 이름과 행의 목록입니다. 행에 기기 이름은 없습니다.
        let body = usage_body("mac-a", &[back]).expect("fits");
        assert!(
            body.starts_with(r#"{"host":"mac-a","rows":[{"session_id":"#),
            "{body}"
        );
        assert!(body.ends_with("}]}"), "{body}");
        let back: UsageBody = serde_json::from_str(&body).expect("deserializable");
        assert_eq!(back.host, "mac-a");
        assert_eq!(back.rows.len(), 1);
        // 다른 모델(`glm-5.4`)과 서브에이전트 출처도 같은 꼴입니다.
        let other = UsageRow::new(
            SESSION,
            "glm-5.4",
            UsageSource::Subagent,
            "2026-12-11T03:00:00Z",
            COUNTERS,
        )
        .expect("a valid row");
        assert_eq!(
            serde_json::to_value(&other).expect("serializable")["source"],
            json!("subagent")
        );
    }

    #[test]
    fn usage_row_rejects_what_the_spec_rejects() {
        let valid = row(UsageSource::Main, "2026-12-11T03:00:00Z");
        assert_eq!(valid.check(), Ok(()));
        let with = |change: fn(&mut UsageRow)| {
            let mut changed = valid.clone();
            change(&mut changed);
            changed
        };
        let cases = [
            (
                with(|r| r.session_id = String::new()),
                UsageError::InvalidSessionId,
            ),
            (
                with(|r| r.session_id = "a\nb".to_owned()),
                UsageError::InvalidSessionId,
            ),
            (
                with(|r| r.session_id = "s".repeat(MAX_USAGE_SESSION_ID_CHARS + 1)),
                UsageError::InvalidSessionId,
            ),
            (with(|r| r.model = String::new()), UsageError::InvalidModel),
            (
                with(|r| r.model = "   ".to_owned()),
                UsageError::InvalidModel,
            ),
            (
                with(|r| r.model = "m".repeat(MAX_USAGE_MODEL_CHARS + 1)),
                UsageError::InvalidModel,
            ),
            (
                with(|r| r.model = "claude\t\u{1b}[0m".to_owned()),
                UsageError::InvalidModel,
            ),
            (
                with(|r| r.source = "Main".to_owned()),
                UsageError::InvalidSource,
            ),
            (
                with(|r| r.source = "agent".to_owned()),
                UsageError::InvalidSource,
            ),
            (
                with(|r| r.source = String::new()),
                UsageError::InvalidSource,
            ),
            (
                with(|r| r.bucket = "2026-12-11T03:30:00Z".to_owned()),
                UsageError::InvalidBucket,
            ),
            (
                with(|r| r.bucket = "2026-12-11T03:00:01Z".to_owned()),
                UsageError::InvalidBucket,
            ),
            (
                with(|r| r.bucket = "2026-12-11T03:00:00.500Z".to_owned()),
                UsageError::InvalidBucket,
            ),
            (
                with(|r| r.bucket = "2026-12-11".to_owned()),
                UsageError::InvalidBucket,
            ),
            (
                with(|r| r.bucket = "soon".to_owned()),
                UsageError::InvalidBucket,
            ),
            (
                with(|r| r.bucket = String::new()),
                UsageError::InvalidBucket,
            ),
            (with(|r| r.messages = u64::MAX), UsageError::InvalidCounter),
            (
                with(|r| {
                    r.set_counters(UsageCounters {
                        cache_read: 1_u64 << 63,
                        ..COUNTERS
                    })
                }),
                UsageError::InvalidCounter,
            ),
        ];
        for (row, error) in cases {
            assert_eq!(row.check(), Err(error), "{row:?}");
        }
        // 길이의 경계는 받습니다. 한글은 글자 수로 셉니다.
        let edge = UsageRow {
            session_id: "s".repeat(MAX_USAGE_SESSION_ID_CHARS),
            model: "모".repeat(MAX_USAGE_MODEL_CHARS),
            ..valid.clone()
        };
        assert_eq!(edge.check(), Ok(()));
        assert_eq!(
            UsageRow::new("", "m", UsageSource::Main, "2026-12-11T03:00:00Z", COUNTERS),
            Err(UsageError::InvalidSessionId)
        );
        assert_eq!(
            UsageRow::new(
                SESSION,
                "m",
                UsageSource::Main,
                "2026-12-11T03:00:01Z",
                COUNTERS
            ),
            Err(UsageError::InvalidBucket)
        );
        for error in UsageError::ALL {
            assert_eq!(
                UsageError::starts(&format!("{error} at line 1 column 2")),
                Some(error)
            );
            assert_eq!(error.to_string(), error.code());
        }
        assert_eq!(
            UsageError::starts("invalid_cou"),
            None,
            "a prefix of a code is not a code"
        );
        assert_eq!(UsageError::starts("missing field `input`"), None);
    }

    #[test]
    fn a_bucket_is_a_whole_utc_hour_however_it_is_written() {
        // 밀리초 세 자리(hub의 열 꼴)와 초 단위(에이전트가 보내는 꼴)가 같은 묶음입니다.
        assert_eq!(
            usage_hour("2026-12-11T03:00:00Z"),
            usage_hour("2026-12-11T03:00:00.000Z")
        );
        // 시간대가 있으면 UTC로 맞춘 뒤 봅니다. `12:00+09:00`은 `03:00Z`입니다.
        assert_eq!(
            usage_hour("2026-12-11T12:00:00+09:00"),
            usage_hour("2026-12-11T03:00:00Z")
        );
        // 분이 0이 아니면 정시가 아닙니다. UTC로 맞춘 뒤에도 그렇습니다.
        assert_eq!(usage_hour("2026-12-11T12:30:00+09:00"), None);
        assert_eq!(
            usage_hour("1970-01-01T00:00:00Z"),
            Some(Timestamp::UNIX_EPOCH)
        );
        assert_eq!(usage_hour(""), None);
        assert_eq!(
            usage_hour("2026-12-11T03:00:00"),
            None,
            "a time without a zone is not RFC 3339"
        );
    }

    #[test]
    fn buckets_floor_the_line_time_to_the_utc_hour() {
        let bucket = |text: &str| usage_bucket(Timestamp::parse(text).expect("valid"));
        assert_eq!(bucket("2026-12-11T03:59:59.999Z"), "2026-12-11T03:00:00Z");
        assert_eq!(bucket("2026-12-11T03:00:00.000Z"), "2026-12-11T03:00:00Z");
        assert_eq!(bucket("2026-12-11T04:00:00.000Z"), "2026-12-11T04:00:00Z");
        // 시간대가 있으면 UTC 묶음입니다. `09:00+09:00`은 그날 자정입니다.
        assert_eq!(bucket("2026-12-11T09:00:00+09:00"), "2026-12-11T00:00:00Z");
        // 1970년 이전도 내림입니다(`div_euclid`는 음수에서도 내립니다).
        assert_eq!(bucket("1969-12-31T23:30:00Z"), "1969-12-31T23:00:00Z");
        assert_eq!(usage_bucket(Timestamp::UNIX_EPOCH), "1970-01-01T00:00:00Z");
        // 이름은 초 단위라(밀리초 없음) 길이가 늘 같습니다. 길이가 고정이어야 글자순
        // 정렬과 범위 비교가 시각순서가 됩니다.
        assert_eq!(
            usage_bucket(Timestamp::UNIX_EPOCH).len(),
            "2026-12-11T03:00:00Z".len()
        );
    }

    #[test]
    fn a_bad_counter_in_the_body_is_its_own_code() {
        // 누계 자리에 음수·소수·글자가 오면 그 사실만 코드로 남깁니다. serde의 메시지는
        // 본문의 값을 되풀이할 수 있어 응답에 넘기지 않습니다.
        let text = |value: Value| {
            format!(
                r#"{{"host":"mac-b","rows":[{{"session_id":"{SESSION}","model":"m","source":"main","bucket":"2026-12-11T03:00:00Z","input":{value},"output":1,"cache_creation":1,"cache_read":1,"thinking":1,"messages":1}}]}}"#
            )
        };
        for value in [
            json!(-1),
            json!(1.5),
            json!("12"),
            json!(null),
            // 2^63은 `u64`로는 읽히지만 SQLite 정수에 들어가지 않습니다.
            json!(1_u64 << 63),
            json!(u64::MAX),
        ] {
            let body = text(value);
            let err = serde_json::from_str::<UsageBody>(&body).expect_err("must be rejected");
            assert_eq!(usage_body_code(&err), UsageError::InvalidCounter, "{body}");
        }
        // 2^63 - 1은 받습니다.
        let body: UsageBody =
            serde_json::from_str(&text(json!(i64::MAX as u64))).expect("the largest counter");
        assert_eq!(body.rows[0].check(), Ok(()));
        // 모양이 다른 본문은 `invalid_body`입니다.
        let row = |session_id: &str| {
            format!(
                r#"{{"session_id":{session_id},"model":"m","source":"main","bucket":"2026-12-11T03:00:00Z","input":1,"output":1,"cache_creation":1,"cache_read":1,"thinking":1,"messages":1}}"#
            )
        };
        for bad in [
            "not json".to_owned(),
            r#"{"rows":[]}"#.to_owned(),
            r#"{"host":"mac-b"}"#.to_owned(),
            r#"{"host":"mac-b","rows":{}}"#.to_owned(),
            r#"{"host":"mac-b","rows":[{"session_id":"s"}]}"#.to_owned(),
            format!(r#"{{"host":"mac-b","rows":[{}]}}"#, row("7")),
        ] {
            let err = serde_json::from_str::<UsageBody>(&bad).expect_err("must be rejected");
            assert_eq!(usage_body_code(&err), UsageError::InvalidBody, "{bad}");
        }
    }

    #[test]
    fn the_total_is_four_kinds_and_never_counts_thinking_twice() {
        // 입력+캐시 생성+캐시 읽기+출력입니다(2단계의 "토큰" 열). 사고 토큰은 출력의
        // 일부라 더하지 않습니다.
        assert_eq!(COUNTERS.total(), 12 + 49_033 + 841_736 + 3_401);
        assert_eq!(UsageCounters::default().total(), 0);
        assert!(UsageCounters::default().is_zero());
        assert!(!COUNTERS.is_zero());
        let huge = UsageCounters {
            input: u64::MAX,
            output: u64::MAX,
            ..UsageCounters::default()
        };
        assert_eq!(huge.total(), u64::MAX, "saturates");
        assert_eq!(huge.saturating_add(COUNTERS).input, u64::MAX);
        assert_eq!(
            UsageCounters::default().saturating_sub(COUNTERS),
            UsageCounters::default()
        );
        let sum = UsageCounters::default()
            .saturating_add(COUNTERS)
            .saturating_add(COUNTERS);
        assert_eq!(sum.messages, 34);
        assert_eq!(sum.saturating_sub(COUNTERS), COUNTERS);
    }

    #[test]
    fn the_usage_limits_follow_the_spec() {
        assert_eq!(MAX_USAGE_ROWS, 2_000);
        assert_eq!(MAX_USAGE_BYTES, 1024 * 1024);
        assert_eq!(MAX_USAGE_MODEL_CHARS, 100);
        // 정확히 2,000행은 한 본문입니다. 하나 더면 `too_many_rows`입니다.
        let rows = vec![row(UsageSource::Main, "2026-12-11T03:00:00Z"); MAX_USAGE_ROWS];
        let body = usage_body("mac-b", &rows).expect("fits");
        assert!(body.len() < MAX_USAGE_BYTES, "{}", body.len());
        let back: UsageBody = serde_json::from_str(&body).expect("deserializable");
        assert_eq!(back.rows.len(), MAX_USAGE_ROWS);
        let too_many = vec![row(UsageSource::Main, "2026-12-11T03:00:00Z"); MAX_USAGE_ROWS + 1];
        assert_eq!(usage_body("mac-b", &too_many), Err(UsageError::TooManyRows));
        // 빈 목록도 본문입니다(저장할 것이 없다는 뜻).
        assert_eq!(
            usage_body("mac-b", &[]).expect("fits"),
            r#"{"host":"mac-b","rows":[]}"#
        );
        // 모르는 필드는 넘어가고, 응답은 평범한 객체입니다.
        let future: UsageBody = serde_json::from_value(json!({
            "host": "mac-b", "rows": [], "future": {"x": 1}
        }))
        .expect("unknown fields are ignored");
        assert!(future.rows.is_empty());
        assert_eq!(
            serde_json::to_value(UsageResponse {
                server_time: at(ISSUED_AT),
                upserted: 3,
            })
            .expect("serializable"),
            json!({"server_time": "2026-12-04T06:20:00.000Z", "upserted": 3})
        );
        for source in UsageSource::ALL {
            assert_eq!(UsageSource::parse(source.as_str()), Some(source));
            assert_eq!(
                serde_json::to_value(source).expect("serializable"),
                json!(source.as_str())
            );
        }
        assert_eq!(UsageSource::parse("Main"), None);
        assert_eq!(UsageSource::parse(""), None);
        // 출처의 정렬 차례는 `main`이 먼저입니다.
        assert!(UsageSource::Main < UsageSource::Subagent);
    }
}
