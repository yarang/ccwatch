//! 토큰 사용량 수집 (M8 1단계, docs/tasks/m8.md §1.1–§1.3).
//!
//! Claude Code의 기록 파일에는 응답마다 토큰 수(`message.usage`)가 적혀 있습니다.
//! 그것을 **기기 안에서** 모델·1시간 묶음으로 더해 숫자만 허브로 보냅니다.
//!
//! ```text
//! ccwatch hook ──▶ <state>/usage/paths/<세션 id>      (기록 파일 경로 한 줄, 기기 안에만)
//!                        │
//!   60초마다, 그리고 Stop·SubagentStop·SessionEnd·PreCompact 봉투를 보낸 직후
//!                        ▼
//!              collect ──▶ <세션>.jsonl 과 <세션>/subagents/*.jsonl 의 새 줄을 읽음
//!                        │  (읽기 위치·id 꼬리·누계는 usage/cursor/<세션 id>.json)
//!                        ▼
//!   ship ── 바뀐 묶음만 ──▶ POST /api/v1/usage {"host","rows":[…]}
//!
//! ccwatch usage backfill ──▶ 지난 기간의 기록 파일을 처음부터 읽어 같은 꼴로 보냄
//! ```
//!
//! - [`paths`]: hook과 수집기 사이의 파일(경로 한 줄).
//! - [`transcript`]: 기록 파일의 줄을 읽습니다(읽는 키는 다섯 개뿐).
//! - [`tally`]: `message.id`로 한 번만 세어 묶음별 누계로 접습니다.
//! - [`collect`]: 세션마다 새 줄을 읽고 바뀐 묶음을 모읍니다. 상태 파일과 정리.
//! - [`ship`]: 모은 묶음을 허브로 보냅니다(별도 작업, 멱등).
//! - [`backfill`]: `ccwatch usage backfill`.
//!
//! # 지키는 것
//!
//! - **대화 내용·경로·파일 이름·작업 디렉터리는 기기를 떠나지 않습니다.** 허브로
//!   가는 행([`ccwatch_core::wire::UsageRow`])에는 세션 id·모델·출처·묶음 시각과
//!   정수 누계만 있습니다. 기록 파일에서 읽는 키도 다섯 개뿐이라 줄의 나머지는
//!   해석조차 하지 않습니다. 경로는 `usage/` 아래의 기기 안 파일에만 있습니다.
//! - **멱등.** 행은 묶음의 누계라서 같은 행을 다시 보내면 허브는 덮어쓰기만 합니다.
//!   보내기에 실패하면 다음 차례에 다시 보냅니다. 별도의 spool이 필요 없습니다.
//! - **유실 없음.** 누계와 읽기 위치는 한 파일에 함께 저장되고 원자적으로
//!   바뀝니다. 상태를 잃어도(지워도) 기록 파일만 있으면 처음부터 다시 셉니다.
//! - **로그에 경로 없음.** 수집기의 로그에는 세션 수·행 수 같은 숫자와 실패의 종류만
//!   적습니다. 파일 오류의 원래 메시지에는 경로가 들어 있지만 로그에는 그 형태를 쓰지
//!   않습니다(`ship`). `ccwatch usage backfill`의 출력에는 묶음 수와 합계만 있습니다.

pub mod backfill;
pub mod collect;
pub mod paths;
mod ship;
pub mod tally;
pub mod transcript;

use std::time::Duration;

use ccwatch_core::envelope::Envelope;
use ccwatch_core::envelope::Timestamp;

pub use collect::Collector;
pub use collect::END_GRACE;
pub use collect::ENDED_KEEP;
pub use collect::IDLE_KEEP;
pub use collect::Row;
pub use collect::Scan;
pub use ship::Options as ShipOptions;
pub use ship::run as ship;
pub use tally::ID_TAIL;

/// 수집기의 60초 살피기 기본 주기입니다(§1.2).
pub const DEFAULT_SCAN_INTERVAL: Duration = Duration::from_secs(60);

/// 트리거 신호가 수집기 작업에 쌓이는 한도입니다. 가득 차면 버립니다. 60초 살피기가
/// 이어서 받으므로 잃는 것이 없습니다.
pub const TRIGGER_CAPACITY: usize = 256;

/// 배송 루프가 그 세션을 바로 살피게 하는 봉투의 이벤트입니다(§1.2).
///
/// 응답이 끝났거나(`Stop`·`SubagentStop`), 세션이 끝났거나(`SessionEnd`), 대화를
/// 압축하기 직전(`PreCompact`)입니다.
pub const TRIGGER_EVENTS: [&str; 4] = ["Stop", "SubagentStop", "SessionEnd", "PreCompact"];

/// 배송 루프가 수집기에 넘기는 신호입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger {
    /// 살펴야 할 세션의 id입니다.
    pub session_id: String,
    /// 이 신호가 `SessionEnd` 때문이라면 그 봉투의 시각입니다. 수집기가 상태에
    /// 끝난 표시로 적습니다(정리 기준). 그 밖의 이벤트는 `None`입니다.
    pub ended_at: Option<Timestamp>,
}

impl Trigger {
    /// 봉투가 수집기를 깨울 이벤트라면 그 신호입니다([`TRIGGER_EVENTS`]). 아니면
    /// `None`입니다.
    pub fn of(envelope: &Envelope) -> Option<Self> {
        if !TRIGGER_EVENTS.contains(&envelope.event.as_str()) {
            return None;
        }
        Some(Self {
            session_id: envelope.session_id.clone(),
            ended_at: (envelope.event == "SessionEnd").then_some(envelope.ts),
        })
    }
}

#[cfg(test)]
mod tests;
