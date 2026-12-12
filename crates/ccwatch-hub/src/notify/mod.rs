//! 알림 (M2, 설계 §7.3 · docs/tasks/m2.md §5).
//!
//! 알림이 켜져 있으면(`hub.toml`의 `[notify]` 표) 저장소는 상태가 바뀌는
//! **트랜잭션 안에서** 알림 행을 `notifications`표에 넣고 [`Wake`] 신호를 보냅니다.
//! 네트워크는 [`sender`]만 쓰므로 이벤트·하트비트를 받는 쪽은 네트워크를 기다리지
//! 않습니다.
//!
//! - [`config`]: `[notify]` 표와 비밀 파일(권한 `0600`·`0640`만 읽음)
//! - [`episode`]: 알림 종류와 에피소드 키(한 에피소드에 한 번만 보냄)
//! - [`message`]: 알림 글(첫 줄이 제목)
//! - [`sink`]: ntfy·webhook으로 보내는 HTTP. `mattermost_actions`를 켠 webhook은 본문에
//!   Mattermost 버튼을 담습니다(M5 3단계 docs/tasks/m5-3.md §3.2)
//! - [`sender`]: 보내는 작업자(다시 보내기·속도 제한·요약)
//! - [`selftest`]: `ccwatch hub notify-test`
//!
//! # 비밀
//!
//! webhook의 주소와 ntfy의 토큰은 이 모듈 밖으로 나가지 않습니다. 로그와 오류,
//! `Debug` 출력, 알림 기록 API에는 주소 대신 실패의 종류(`HTTP 500`, `timeout`…)만
//! 남습니다.
//!
//! # 임시 실행은 기본으로 조용합니다 (M9 2단계)
//!
//! `claude -p`로 띄운 임시 실행(`entrypoint == "sdk-cli"` 또는
//! `lineage_kind == "spawned"`)의 죽음·오류·승인 대기는
//! `[notify] headless`가 켜져 있을 때만 알립니다([`Notify::headless`]). 이 모듈의
//! 어느 sink도 그런 알림을 받지 않는데, 보내는 쪽에서 거르는 것이 아니라 **저장소가
//! 큐에 넣지 않기** 때문입니다(`Store::queue_alert`, `crate::store::alerts`). 세션
//! 알림은 모두 그 한 곳을 지나므로 ntfy·webhook(Mattermost용 webhook과 그 글의
//! 버튼 포함) 가림이 한 곳에서 됩니다.

pub mod config;
pub mod episode;
pub mod message;
pub mod selftest;
pub mod sender;
pub mod sink;

pub use config::Notify;
pub use config::NotifyConfig;
pub use episode::AlertKind;
pub use selftest::SinkReport;
pub use selftest::run_test as notify_test;
pub use sender::SendOptions;
pub use sink::SendFailure;
pub use sink::Sink;

/// 저장소가 보낼 알림 행을 넣었다는 신호입니다. 내용은 없습니다. 행은 데이터베이스에서
/// 읽으므로 신호는 "일이 있다"는 뜻만 전합니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wake;
