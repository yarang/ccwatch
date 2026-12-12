//! ccwatch 에이전트: spool 배송, 하트비트, 원격 조작, 설치 확인 (M1·M3·M4).
//!
//! 각 기기에서 상주하며, `ccwatch hook`이 spool에 쌓은 이벤트를 허브로 옮기고
//! 30초마다 살아 있는 `claude` 프로세스 목록을 보냅니다. hook과 반대로 네트워크를
//! 쓰지만, **기기 → 허브 한 방향**만 씁니다(설계 §3.1). 원격 조작(kill·resume)도
//! 같은 방향입니다. 허브가 밀어 보내지 않고 에이전트가 long-poll로 가져갑니다.
//!
//! - [`run`] — 에이전트를 돌립니다. 종료 신호는 호출자가 넘깁니다.
//! - [`run_until_signal`] — SIGTERM·SIGINT를 기다리며 돌립니다. 바이너리의 끝점입니다.
//! - [`AgentOptions`] — 경로·설정·주기입니다.
//! - [`actions`] — 원격 조작(M3, 설계 §8). 시작할 때의 준비, 공통 확인, 검증된 kill,
//!   tmux 안의 resume, long-poll 루프.
//! - [`check`] — `agent --check`(M4). 상주하지 않고 설정·토큰·허브 연결을 한 번
//!   확인하고 결과 한 줄을 돌려줍니다.
//! - [`spool`] — 커서 위치부터 온전한 줄만 묶습니다.
//! - [`cursor`] — 어디까지 보냈는지 (`<state>/agent-cursor.json`).
//! - [`client`] — 허브 HTTP 클라이언트. 토큰은 헤더에만 있습니다.
//! - [`heartbeat`] — 설계 §5.2의 하트비트 본문을 만듭니다.
//! - [`registry`] — `~/.claude/sessions/<pid>.json`을 읽습니다.
//! - [`prune`] — 확인이 끝난 오래된 spool 파일을 지웁니다.
//! - [`backoff`] — 실패 뒤의 대기 시간(1초 → 60초, 지터).
//! - [`token`] — 토큰 파일을 권한 `0600`에서만 읽습니다.
//! - [`atomic`]·[`exec`] — 임시 파일 뒤에 이름 바꾸기, `PATH` 위의 실행 파일 찾기.
//! - [`usage`] — 토큰 사용량 수집(M8): hook이 적어 둔 기록 파일 경로의 새 줄을 읽어
//!   `message.id`로 한 번만 세고 모델·1시간 묶음의 누계를 허브로 보냅니다.
//!   `ccwatch usage backfill`도 여기 있습니다.
//!
//! # 지키는 것
//!
//! - **유실 없음.** 커서는 허브가 2xx로 답한 뒤에만 앞으로 갑니다. 허브가 죽어도
//!   spool에 쌓이만 하고, 살아나면 이어서 보냅니다. 허브는 `(host, seq)`로
//!   중복을 버리므로 최소 한 번 전달이 안전합니다.
//! - **원격 조작의 최종 권한은 이 기기에 있습니다.** 허브가 보낸 조작은
//!   [`actions`]의 규칙(허용 목록·유효 시간·nonce·프로세스 확인)을 통과해야
//!   실행됩니다. 허브가 털려도 규칙 밖의 일은 일어나지 않습니다.
//! - **로그에 비밀 없음.** 토큰, 이벤트 `data`, 원격 조작의 nonce는 로그에 쓰지
//!   않습니다. 모든 로그는 `tracing`으로 나가며, 바이너리가 stderr로 보냅니다.
//! - **끝까지 끝내기.** 종료 신호를 받으면 진행 중인 요청을 마무리하고 커서를
//!   저장한 뒤 멈춥니다. 받아 둔 원격 조작도 끝까지 실행하고 보고합니다.
//! - **사용량은 숫자만 기기를 떠납니다(M8).** 토큰 사용량 행에는 세션 id·모델·
//!   출처·묶음 시각과 정수 누계만 있습니다. 대화 내용·기록 파일 경로·파일 이름·
//!   작업 디렉터리는 허브로 가는 일이 없습니다.

#![deny(unsafe_op_in_unsafe_fn)]

pub mod actions;
pub mod atomic;
pub mod backoff;
pub mod check;
pub mod client;
pub mod cursor;
pub mod error;
pub mod exec;
pub mod heartbeat;
pub mod layout;
pub mod prune;
pub mod registry;
pub mod run;
pub mod spool;
pub mod token;
pub mod usage;

pub use actions::ActionExecutor;
pub use actions::ActionTiming;
pub use actions::ExecutorOptions;
pub use actions::Identity;
pub use actions::Rejection;
pub use actions::Remote;
pub use actions::resolve;
pub use backoff::Backoff;
pub use check::CheckReport;
pub use client::HttpFailure;
pub use client::HubClient;
pub use cursor::Cursor;
pub use error::AgentError;
pub use run::AGENT_VERSION;
pub use run::AgentOptions;
pub use run::Prepared;
pub use run::connect;
pub use run::run;
pub use run::run_until_signal;
pub use spool::Batch;
pub use spool::Spool;
