//! Mattermost 연결 (docs/tasks/m5.md, docs/tasks/m5-2.md, docs/tasks/m5-3.md,
//! docs/tasks/m5-4.md, docs/tasks/m6.md §4).
//!
//! 네 가지가 있습니다.
//!
//! - **슬래시 명령 `/ccw`(M5 1단계)**: Mattermost 서버가 슬래시 명령으로 보내는
//!   요청을 받아 세션 목록·상세를 보여 주고 원격 조작(kill·resume)을 요청합니다.
//!   끝점 자체는 [`crate::http::mattermost`]에 있습니다. `map`(M6 4단계)은 같은 길로
//!   구조 맵의 기기별 상태 개수와 웹 UI 링크를 답합니다.
//! - **고정 상태 글(M5 2단계)**: 채널에 "현재 세션" 글 하나를 올려 고정해 두고
//!   상태가 바뀔 때마다 고칩니다. 이 글에는 버튼을 달지 않습니다.
//! - **글의 버튼(M5 3단계)**: `/ccw show` 응답과 webhook 알림에 kill·resume 버튼을
//!   답니다. 버튼을 누르면 대화상자가 열리고, 세션 id 앞 8자를 적어야 요청이
//!   나갑니다. 끝점은 같은 곳(`http::mattermost`)에 있습니다.
//! - **사용자의 시간대(M5 4단계)**: 글의 시각을 읽는 사람의 시간대로 적습니다.
//!   `/ccw show`는 명령을 친 사용자, 고정 상태 글은 `allowed_user_ids`의 첫 사용자의
//!   시간대입니다. 시간대는 봇 토큰으로 Mattermost 사용자 프로필에서 읽고 시스템
//!   tzdb로 해석합니다. 알 수 없으면 `[mattermost] timezone`입니다.
//!
//! - `config`: `[mattermost]`·`[mattermost.status]`·`[mattermost.actions]` 표와 토큰 파일
//! - `command`: 폼 본문과 `text`의 해석. 순수 함수입니다.
//! - `format`: 응답 글(표·상세·지속 시간·이스케이프·시각)과 고정 상태 글. 순수 함수입니다.
//! - `signed`: 버튼의 `context`와 대화상자의 `state`에 넣는 서명된 값. 순수 함수입니다.
//! - `action`: 버튼의 모양, 두 끝점의 요청·응답 모양, Mattermost에 보내는 대화상자.
//!   순수 함수입니다.
//! - `status`: 고정 상태 글을 유지하는 작업자(더러움·debounce·다시 시도)
//! - `status_api`: 글을 올리고 고치고, 대화상자를 열고, 사용자의 시간대를 읽는
//!   Mattermost REST API 호출. trait 뒤에 있어 시험에서 가짜로 바꿀 수 있습니다
//!   ([`Failure`]는 그 호출의 실패입니다)
//! - `timezone`: 사용자의 시간대. 프로필 해석과 이름 검사는 순수 함수이고, 조회와
//!   캐시는 [`StatusApi`] 뒤의 API로 합니다.
//!
//! # 토큰은 밖으로 나가지 않습니다
//!
//! 슬래시 명령 토큰은 허브가 시작할 때 파일에서 읽고([`MattermostConfig::resolve`])
//! 그 SHA-256만 들고 있습니다. 요청마다 받은 토큰의 해시와 상수 시간으로
//! 비교합니다. 토큰 값은 로그·오류 메시지·`Debug` 출력 어디에도 적히지 않습니다.
//! 받은 폼도 마찬가지입니다([`command::CommandForm`]의 `Debug`는 토큰을 가립니다).
//!
//! 고정 상태 글의 봇 토큰([`MattermostStatusConfig::resolve`])은 글을 올릴 때
//! `Authorization: Bearer` 머리글로만 쓰입니다. 이 토큰은 요청마다 그 값 그대로
//! 나가야 해서 해시로 들고 있을 수 없습니다. 그래서 `Debug` 출력에서 가리고,
//! 주소가 들어 있는 reqwest의 오류는 글자로 옮기지 않고 종류만 남깁니다.
//!
//! 버튼의 서명 키([`MattermostActionsConfig::resolve`])도 같습니다. 키는 HMAC을
//! 계산하는 데만 쓰이고 글·로그·응답 어디에도 나오지 않습니다. 버튼과 대화상자는
//! 봇 토큰을 함께 씁니다. 사용자의 시간대를 읽는 요청도 그 봇 토큰을 같은 머리글로
//! 쓰고, 묻는 사용자는 설정의 `allowed_user_ids`에 든 것뿐입니다.
//!
//! # 버튼 끝점의 보호
//!
//! 두 버튼 끝점에는 명령 토큰도 `X-Requested-With` 머리글도 없습니다. 요청은
//! Mattermost 서버가 보내는데, 버튼이 담긴 글을 본 사람이 아니면 그 서버로 요청을
//! 보내게 할 수 없기 때문입니다. 대신 세 가지로 막습니다.
//!
//! - `user_id`는 [`Mattermost::allows`]의 목록과 비교합니다. 다만 이 값은 요청 본문에
//!   적힌 것이라, 허브에 닿을 수 있는 누군가는 다른 사용자의 id를 적어 보낼 수
//!   있습니다. 웹 화면의 원격 조작 끝점과 같은 전제(tailnet 안에서만 닿을 수 있음)를
//!   따릅니다.
//! - `context`·`state`는 허브가 서명한 값이어야 하고 만료되지 않았어야 합니다
//!   ([`signed`]). 서명 키 없이는 새 값을 만들 수 없습니다.
//! - 세션 id 앞 8자를 직접 적어야 하고([`action::DialogRequest::confirm`]), 허브
//!   전체의 속도 제한을 타며, 기기가 다시 검증합니다. 누가 했는지는 조작마다
//!   `requested_by`(`mattermost@<사용자 이름>`)로 이력에 남습니다.

pub(crate) mod action;
pub(crate) mod command;
mod config;
pub(crate) mod format;
mod signed;
pub(crate) mod status;
mod status_api;
mod timezone;

pub use config::Mattermost;
pub(crate) use config::MattermostActions;
pub use config::MattermostActionsConfig;
pub use config::MattermostConfig;
pub(crate) use config::MattermostFile;
pub(crate) use config::MattermostStatus;
pub use config::MattermostStatusConfig;
pub(crate) use status_api::Failure;
/// 끝점 시험의 가짜 API가 trait의 반환형을 적는 데 씁니다.
#[cfg(test)]
pub(crate) use status_api::Patch;
pub(crate) use status_api::StatusApi;
/// IANA 이름의 시간대입니다. 사용량 모형의 단위 시험이 시간대를 찾는 데 씁니다.
#[cfg(test)]
pub(crate) use timezone::named_zone;
