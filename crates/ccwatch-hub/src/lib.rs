//! ccwatch 허브 (M1·M2·M3·M4·M5): 여러 기기의 Claude Code 세션을 한곳에 모아 보여 줍니다.
//!
//! 각 기기의 `ccwatch agent`가 이벤트와 하트비트를 **기기 → 허브 한 방향**으로
//! 보냅니다(설계 §3.1). 허브는 그것을 SQLite에 쌓아 세션 상태로 접고, 화면은
//! 목록 API와 SSE로 읽습니다. 원격 조작(M3)도 같은 방향입니다. 화면이 허브에 요청을
//! 적어 두면 기기가 long-poll로 가져갑니다.
//!
//! - [`run`] — SIGTERM·SIGINT까지 돕니다. 바이너리의 끝점입니다.
//! - [`serve`] — 묶인 리스너에서 돌리고 [`HubHandle`]을 돌려줍니다. 테스트용.
//! - [`app`] — 라우터입니다. 테스트는 이것을 `oneshot`으로 부릅니다.
//! - `config` — `hub.toml`
//! - `dist` — 설치 스크립트와 실행 파일 내보내기(M4). 이름 허용 목록과 경로를
//!   만드는 곳이 여기 하나뿐입니다
//! - `token` — 기기 토큰 만들기와 상수 시간 비교
//! - `db` — SQLite 열기와 번호가 붙은 마이그레이션
//! - `store` — 이벤트 저장, 감소기 적용, 하트비트 대조, 계보, 죽음 판정, 확인함,
//!   세션 상세, 보관 기간
//! - `store::actions` — 원격 조작(M3): 요청 받기, 기기에 건네기, 결과 적기, 만료,
//!   이력. nonce는 기기에 건넬 때 한 번만 JSON으로 나갑니다
//! - `store::transitions` — 상태 전이(M6): 상태가 바뀐 순간을 상태 변화와 같은
//!   트랜잭션에 `transitions` 표에 적고, 보관 기간이 지운 뒤 남깁니다
//! - `notify` — 알림(M2): 큐에 넣은 행을 ntfy·webhook으로 보냅니다
//! - `mattermost` — Mattermost 연결(M5): 슬래시 명령 `/ccw`(설정, 폼·명령 해석,
//!   응답 글), 채널에 고정해 두는 "현재 세션" 글(2단계, 작업자), 글의 버튼과
//!   대화상자(3단계, 서명된 값), 사용자의 시간대(4단계, 프로필 조회와 캐시)
//! - `secret` — 비밀 파일 읽기. 알림과 Mattermost 토큰이 같은 규칙을 씁니다
//! - `sse` — `tokio::sync::broadcast`를 SSE로 흘려 보내기
//! - `http` — 얇은 핸들러. SQLite 호출은 블로킹 풀로 보냅니다.
//! - `map` — 세션 맵(M6): 시점의 구조(`snapshot`)와 세션별 상태 구간(`timeline`)을
//!   만드는 순수 함수들. `idle`·`unknown`은 여기서 읽을 때 정합니다. 같은 모델을
//!   받아 구조를 SVG로 그리는 렌더러(`svg`, 2단계)와 기간의 구간을 SVG로 그리는
//!   렌더러(`svg_timeline`, 3단계), 상태의 색·한국어 이름표(`palette`, 웹 UI와 같은
//!   값의 한 곳뿐인 원천)가 있습니다. DB 조회는 `store::map`에 따로 있습니다. Mattermost
//!   슬래시 명령 `/ccw map`(4단계)도 같은 모델에서 기기별 개수를 셉니다. 토큰 사용량
//!   그림(`svg_usage`, M8 2단계)도 이 모듈의 이스케이프·바탕색 도구와 색 표를 씁니다
//! - `activity` — 활동 데이터(M7 1단계): 이벤트를 흐름 보기의 항목으로 바꾸는 순수
//!   함수(`activity_item`)와 SSE `activity` 본문, `GET /api/v1/activity` 응답의 조립.
//!   SSE로 보내는 항목과 다시 읽는 항목이 같은 함수에서 나오고, M6 타임라인의
//!   메시지도 같은 곳에서 종류와 글을 정합니다. DB 조회는 `store::activity`에 따로
//!   있습니다
//! - `usage` — 토큰 사용량(M8 1·2단계): 기기·모델·제공자·날짜·세션으로 묶은 합계와
//!   `GET /api/v1/usage` 응답의 조립, 세션 JSON에 붙는 모델별 합계. 날짜는
//!   `[mattermost] timezone`(없으면 UTC)으로 셉니다. 모델 이름의 접두사로 제공자를
//!   정하는 규칙(`provider_of`·`Providers`, 운영자는 `hub.toml`의
//!   `[[usage.providers]]`로 더합니다)과 `<synthetic>`을 읽기에서 빼는 규칙도 여기
//!   있습니다. DB 조회와 덮어쓰기는 `store::usage`에, 그림은 `map::svg_usage`에 따로
//!   있습니다
//! - `ui` — 실행 파일에 포함된 HTML 한 파일과 홈 화면용 매니페스트·아이콘(M4)
//!
//! # 지키는 것
//!
//! - **토큰은 저장하지 않습니다.** SHA-256 해시만 들고 상수 시간으로 비교합니다.
//!   토큰 하나는 기기 이름 하나를 가리키며, 다른 기기 이름의 이벤트는 403입니다.
//! - **유실 없음.** `(host_id, seq)`가 기본 키라 같은 이벤트가 두 번 저장되지
//!   않고, 삽입과 상태 적용이 한 트랜잭션입니다. 2xx를 받은 에이전트만 spool
//!   커서를 옮깁니다.
//! - **읽기는 기기 시계를 믿지 않습니다.** `started_at`·`ended_at`·`received_at`은
//!   허브가 받은 시각입니다. 기기 사이의 순서는 그것으로 정합니다(§6.3).
//! - **알림의 비밀.** webhook의 주소와 ntfy의 토큰은 로그·오류·API 어디에도
//!   적히지 않습니다(`notify` 참고).
//! - **nonce는 한 번만 나갑니다(M3).** 원격 조작의 nonce는 기기가 조작을 가져갈 때
//!   딱 한 번 응답에 들어 있습니다. 운영자 쪽 응답·SSE 메시지·로그에는 없습니다
//!   ([`ccwatch_core::wire::OperatorAction`]에는 필드 자체가 없습니다).
//! - **운영자 요청에는 사용자별 인증이 없습니다.** 원격 조작 요청 끝점은 tailnet
//!   안에서만 닿을 수 있다는 전제로, `X-Requested-With` 머리글·세션 id 앞 8자
//!   입력·허브 전체 속도 제한으로만 막습니다. 최종 권한은 기기에 있습니다.
//! - **Mattermost 슬래시 명령은 토큰과 사용자로 막습니다(M5).** 허브는 명령 토큰의
//!   SHA-256만 들고 있고 `allowed_user_ids`에 적힌 사용자만 씁니다. 토큰 값은
//!   로그·오류·`Debug` 출력 어디에도 나오지 않습니다(`mattermost` 참고).
//! - **Mattermost 고정 상태 글의 봇 토큰은 머리글로만 나갑니다(M5 2단계).** 허브가
//!   시작할 때 파일에서 읽어 `Authorization: Bearer`로만 쓰며 `Debug` 출력에서
//!   가립니다. 주소가 들어 있는 reqwest 오류는 종류만 남깁니다. 글에 들어가는
//!   세션 글(프로젝트·프롬프트)도 슬래시 명령과 같이 이스케이프합니다.
//! - **Mattermost 버튼의 값은 서명됩니다(M5 3단계).** 버튼의 `context`와 대화상자의
//!   `state`에는 허브의 서명 키로 HMAC-SHA256을 더쓴 값이 들어 있고 만료됩니다. 키는
//!   파일에서만 읽고 `Debug` 출력에서 가립니다. 버튼을 누른 뒤 대화상자에 세션 id
//!   앞 8자를 적어야 요청이 나갑니다.
//! - **Mattermost 사용자의 시간대는 봇 토큰으로 프로필에서 읽습니다(M5 4단계).** 글의
//!   시각을 읽는 사람의 시간대로 적기 위해 `GET /api/v4/users/{id}`를 부릅니다. 묻는
//!   사용자는 `allowed_user_ids`에 든 것뿐이고 결과는 10분(실패는 1분) 캐시합니다.
//!   시간대 규칙은 시스템 tzdb에서 읽고 실행 파일에는 넣지 않습니다. 봇 토큰이 없거나
//!   읽지 못하면 `[mattermost] timezone`으로 적습니다.

#![deny(unsafe_op_in_unsafe_fn)]

mod activity;
mod config;
mod db;
mod dist;
mod error;
mod http;
pub mod links;
pub mod map;
mod mattermost;
mod notify;
mod project;
mod secret;
mod server;
mod sse;
mod state;
mod store;
mod token;
mod ui;
mod usage;

pub use config::DistConfig;
pub use config::HostBlock;
pub use config::HostEntry;
pub use config::HubConfig;
pub use config::MAX_HOST_DISPLAY_NAME_CHARS;
pub use config::MAX_HOST_GROUP_CHARS;
pub use config::MAX_HOST_NOTE_CHARS;
pub use config::UsageConfig;
pub use config::check_host_name;
pub use config::host_block;
pub use error::AppError;
pub use error::HubConfigError;
pub use error::HubError;
pub use http::app;
pub use mattermost::Mattermost;
pub use mattermost::MattermostActionsConfig;
pub use mattermost::MattermostConfig;
pub use mattermost::MattermostStatusConfig;
pub use mattermost::status::StatusOptions;
pub use notify::AlertKind;
pub use notify::Notify;
pub use notify::NotifyConfig;
pub use notify::SendFailure;
pub use notify::SendOptions;
pub use notify::Sink;
pub use notify::SinkReport;
pub use notify::Wake;
pub use notify::notify_test;
pub use server::HUB_VERSION;
pub use server::HubHandle;
pub use server::HubOptions;
pub use server::run;
pub use server::serve;
pub use state::AppState;
pub use store::HostFilter;
pub use store::HostPresence;
pub use store::NOTIFICATIONS_KEEP;
pub use store::Origin;
pub use store::PRESENCE_ONLINE_WINDOW;
pub use store::PRESENCE_STALE_WINDOW;
pub use store::Retention;
pub use store::SESSIONS_24H_WINDOW;
pub use store::Store;
pub use store::actions::ACTIONS_KEEP;
pub use store::actions::ActionRefusal;
pub use store::actions::ReportOutcome;
pub use store::actions::RequestOutcome;
pub use store::alerts::AlertOptions;
pub use store::detail::AckOutcome;
pub use store::detail::EventsPage;
pub use store::detail::attach_command;
pub use store::detail::resume_command;
pub use store::ghost::GhostCandidate;
pub use store::ghost::GhostReason;
pub use store::ghost::HideReport;
pub use store::is_outdated;
pub use store::usage::USAGE_KEEP;
pub use token::generate;
pub use token::sha256_hex;
pub use usage::ProviderRule;
