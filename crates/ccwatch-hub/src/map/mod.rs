//! 세션 맵의 모델 (docs/tasks/m6.md §1.3): 시점의 구조와 세션별 상태 구간.
//!
//! 이 모듈의 함수는 **순수 함수**입니다. DB에서 행을 읽는 일은
//! [`crate::store::map`]이 하고, 여기서는 이미 읽은 행으로 모델을 만듭니다. 모델
//! 함수는 DB를 모르기 때문에 시험에서 행을 직접 넣어 검증합니다. 2·3단계의 SVG
//! 렌더러도 같은 모델을 받습니다.
//!
//! - [`snapshot`]: 시점 `at`의 구조(기기 → 프로젝트 → 세션).
//! - [`timeline`]: `[from, to]` 동안의 세션별 상태 구간.
//!
//! # 화면 상태의 규칙은 한 곳에서
//!
//! `idle`·`unknown`은 어디에도 저장하지 않고 읽을 때 정합니다. 과거 시점의 구조는
//! 전이 행을 보기로 옮겨 `DisplayState::derive`에 넘기므로 목록과 같은 함수로
//! 정합니다. 지금의 구조는 아예 `/api/v1/sessions`의 행에서 만들므로 두 화면의
//! 값이 어긋날 수 없습니다. 타임라인의 구간 자르기도 같은 두 규칙
//! (`waiting_input`이 `idle_after`를 넘으면 `idle`, 기기가 `offline`이면 살아 있는
//! 상태는 `unknown`)을 따릅니다.
//!
//! # 포함 규칙은 한 곳에서
//!
//! 어느 세션을 구조에 넣을지도 지금의 구조와 과거 시점이 같은 함수(`snapshot`의
//! `hidden`)로 정합니다. `ended`는 빼고 `dead`는 기준 시각으로부터 [`DEAD_WINDOW`]
//! 안에 죽은 것만 넣습니다(`all`이면 모두). 지금의 구조는 목록의 행을 그대로
//! 옮기지만 목록과 달리 오래 죽은 세션은 보이지 않습니다.
//!
//! # 차례는 기록한 순서
//!
//! 전이의 앞뒤는 시각이 아니라 **기록한 차례**(`transitions.id`)로 정합니다. 세션
//! 전이의 시각은 봉투의 `ts`(기기 시계)라서 늦게 도착한 이벤트로 거슬러 갈 수
//! 있습니다. 감소기는 온 차례로 접으므로 실제 상태의 흐름은 기록한 차례입니다.
//! 시각이 거슬러 가는 전이는 길이가 0인 구간을 만들 뿐입니다.
//!
//! # 구간
//!
//! 구간은 끝을 열어 두고 `[from, to)`로 다룹니다. 어느 시각이든 한 세션은 정확히
//! 한 구간 안에 있습니다.

//! # 그림
//!
//! - [`palette`]: 상태의 색과 한국어 이름표. 웹 UI와 같은 값의 한 곳뿐인 원천입니다.
//!   타임라인의 메시지 표시(사용자 메시지·응답 완료·알림)의 색도 여기에 있습니다.
//! - [`svg`]: 시점의 구조를 SVG로 그리는 순수 함수입니다([`svg::render`], 2단계).
//!   이스케이프·글 자르기· percent 표기 같은 작은 도구들을 여기 두었고 타임라인
//!   렌더러도 같은 것을 씁니다.
//! - [`svg_timeline`]: 기간의 상태 구간을 SVG로 그리는 순수 함수입니다(3단계). 줄마다
//!   제목([`session_title`])과 메시지 표시를 그립니다("M6 후속").
//! - [`svg_usage`]: 기간의 토큰 사용량을 SVG로 그리는 순수 함수입니다(M8 2단계,
//!   `GET /api/v1/usage.svg`). 날짜(또는 시간)마다 네 부분을 쌓은 막대와 범례를
//!   그립니다. 같은 모듈의 이스케이프·글 자르기·바탕색 도구를 쓰고 색은
//!   `palette::PARTS`에서 옵니다.
//! - `svg_test`(시험에서만): 두 렌더러의 시험이 같이 쓰는 그림 읽기 도구입니다.

pub mod palette;
pub mod snapshot;
pub mod svg;
pub mod svg_timeline;
pub mod svg_usage;
pub mod timeline;

#[cfg(test)]
mod svg_test;

use ccwatch_core::envelope::Timestamp;
use time::Duration;

pub use palette::MARKS;
pub use palette::STATES;
pub use snapshot::DEAD_WINDOW;
pub use snapshot::EdgeEndpoint;
pub use snapshot::FoldedChildren;
pub use snapshot::HostGroup;
pub use snapshot::LINK_WINDOW;
pub use snapshot::MapEdge;
pub use snapshot::MapLink;
pub use snapshot::ProjectGroup;
pub use snapshot::SessionCard;
pub use snapshot::Snapshot;
pub use svg::render as render_svg;
pub use svg_timeline::MAX_ROWS;
pub use svg_timeline::render as render_timeline_svg;
pub use svg_usage::render as render_usage_svg;
pub use timeline::Lane;
pub use timeline::MAX_RANGE;
pub use timeline::MESSAGES_MAX;
pub use timeline::Message;
pub use timeline::MessageKind;
pub use timeline::Segment;
pub use timeline::Timeline;

/// 시점의 구조·타임라인 요청이 받아들여지지 않는 이유입니다.
///
/// 모두 400이고 응답 본문은 `{"error": "<코드>"}`입니다. 코드는 [`Self::code`]입니다.
/// 활동 데이터(`GET /api/v1/activity`, M7)도 같은 오류입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapError {
    /// 기록 시작(`recorded_since`)보다 이른 시점(또는 기간)입니다.
    BeforeRecordedHistory,
    /// 요청한 기간이 상한을 넘습니다(타임라인은 7일, 활동 데이터는 24시간).
    RangeTooLong,
    /// `from`이 `to`보다 늦습니다.
    InvertedRange,
}

impl MapError {
    /// 응답 본문의 `error`에 드는 기계가 읽는 코드입니다.
    pub const fn code(self) -> &'static str {
        match self {
            Self::BeforeRecordedHistory => "before_recorded_history",
            Self::RangeTooLong => "range_too_long",
            Self::InvertedRange => "inverted_range",
        }
    }
}

/// 오류 이름도 코드와 같습니다.
impl std::fmt::Display for MapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

/// 세션 id의 앞 8자입니다. 운영자가 세션을 가리킬 때 쓰는 짧은 이름입니다.
pub(crate) fn id8(session_id: &str) -> String {
    ccwatch_core::wire::short_id(session_id).to_owned()
}

/// 프로젝트 경로의 마지막 조각입니다(`~/working/a/b` → `b`). 프로젝트가 없거나
/// 조각이 없으면(빈 글, `/`) `None`입니다.
pub fn project_piece(project: Option<&str>) -> Option<&str> {
    project
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .and_then(|path| path.trim_end_matches('/').rsplit('/').next())
        .filter(|name| !name.is_empty())
}

/// 세션의 제목입니다. 타임라인의 줄 이름이고 구조 맵도 같은 글을 쓸 수 있습니다.
///
/// 차례대로 처음으로 있는 것입니다.
///
/// 1. 세션 이름(`sessions.name`, SessionStart의 `session_title`). 앞뒤 공백을 뗀 것이
///    비어 있지 않으면 그대로입니다.
/// 2. 마지막 프롬프트의 앞부분(`sessions.last_prompt_excerpt`, 이미 가림 처리된 글)의
///    첫 번째 비어 있지 않은 줄. 이름은 SessionStart에 `session_title`가 있어야만
///    생기고, 없는 세션은 그 세션에서 마지막으로 한 말이 무엇보다 알기 쉽습니다.
/// 3. `프로젝트 · id8`(프로젝트는 경로의 마지막 조각, [`project_piece`]). 프로젝트마저
///    없으면 `id8`뿐입니다.
///
/// 어느 단계에서도 전체 글을 자르지 않습니다. 겉면 글에서 잘라야 하는 일은 그리는
/// 쪽이 합니다(타임라인은 [`svg::fit`]).
pub fn session_title(
    name: Option<&str>,
    last_prompt: Option<&str>,
    project: Option<&str>,
    id8: &str,
) -> String {
    if let Some(name) = name.map(str::trim).filter(|name| !name.is_empty()) {
        return name.to_owned();
    }
    if let Some(line) = first_line(last_prompt) {
        return line.to_owned();
    }
    match project_piece(project) {
        Some(piece) => format!("{piece} · {id8}"),
        None => id8.to_owned(),
    }
}

/// 글의 첫 번째 비어 있지 않은 줄입니다(앞뒤 공백을 뗀 것). 없으면 `None`입니다.
pub fn first_line(text: Option<&str>) -> Option<&str> {
    text?.lines().map(str::trim).find(|line| !line.is_empty())
}

/// `from`과 `to`가 타임라인으로 볼 수 있는 기간인지 검사합니다. 시계가 필요 없는
/// 검사라 DB를 읽기 전에 할 수 있습니다.
///
/// 기간은 7일까지([`MAX_RANGE`])이고, 정확히 7일은 받습니다. `from`이 `to`보다
/// 늦으면 [`MapError::InvertedRange`]입니다.
pub fn check_range(from: Timestamp, to: Timestamp) -> Result<(), MapError> {
    check_range_within(from, to, MAX_RANGE)
}

/// `from`과 `to`가 `max` 안의 기간인지 검사합니다([`check_range`]의 상한을 바꾼
/// 것입니다). 활동 데이터(M7)가 24시간 상한으로 씁니다.
///
/// 기간은 `max`까지이고, 정확히 `max`는 받습니다. `from`이 `to`보다 늦으면
/// [`MapError::InvertedRange`]이고, 그 다음 길이를 봅니다.
pub fn check_range_within(from: Timestamp, to: Timestamp, max: Duration) -> Result<(), MapError> {
    if from > to {
        return Err(MapError::InvertedRange);
    }
    // 두 시각의 차를 직접 구하지 않습니다. 표현 가능한 가장 먼 두 시각에서는 그
    // 차가 넘칠 수 있습니다. `from + max`가 범위를 넘으면(연도 9999의 끝) 범위
    // 안의 `to`는 늘 `max` 안입니다.
    match from.checked_add(max) {
        Some(limit) if to > limit => Err(MapError::RangeTooLong),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::minutes(1);

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid")
    }

    #[test]
    fn errors_are_their_codes() {
        assert_eq!(
            MapError::BeforeRecordedHistory.code(),
            "before_recorded_history"
        );
        assert_eq!(MapError::RangeTooLong.code(), "range_too_long");
        assert_eq!(MapError::InvertedRange.code(), "inverted_range");
        assert_eq!(
            MapError::RangeTooLong.to_string(),
            "range_too_long",
            "the display name is the code"
        );
    }

    #[test]
    fn id8_is_the_first_eight_characters() {
        assert_eq!(id8("caafa479-2eb5-46ea-a355-7cb7625fe2e2"), "caafa479");
        assert_eq!(id8("s1"), "s1");
        assert_eq!(id8(""), "");
    }

    #[test]
    fn the_title_is_the_name_then_the_last_prompt_then_the_project() {
        // 1. 이름이 있으면 이름입니다. 앞뒤 공백(탭·줄바꿈 포함)만 뗍니다.
        assert_eq!(
            session_title(Some("빌드 고치기"), None, Some("~/a/b"), "caafa479"),
            "빌드 고치기"
        );
        assert_eq!(
            session_title(Some(" \t 제목 \n"), Some("다른 글"), None, "id"),
            "제목"
        );
        // 이름은 비어 있거나 공백뿐이면 없는 것입니다.
        for blank in [None, Some(""), Some("  \t\n ")] {
            assert_eq!(
                session_title(blank, Some("프롬프트"), Some("~/a/b"), "id"),
                "프롬프트"
            );
        }
        // 2. 마지막 프롬프트의 첫 번째 비어 있지 않은 줄입니다.
        assert_eq!(
            session_title(None, Some(" 첫 줄 \r\n둘째 줄"), Some("~/a/b"), "id"),
            "첫 줄"
        );
        assert_eq!(
            session_title(None, Some("\n\n  앞이 비었어요\n뒤"), None, "id"),
            "앞이 비었어요"
        );
        assert_eq!(session_title(None, Some("한 줄"), None, "id"), "한 줄");
        // 글의 첫 줄은 앞의 빈 줄과 앞뒤 공백을 뗀 것입니다.
        assert_eq!(first_line(Some("\n \n 본문 \n")), Some("본문"));
        assert_eq!(first_line(None), None);
        // 프롬프트가 공백뿐이면 없는 것입니다.
        for blank in [None, Some(""), Some(" \n\t ")] {
            assert_eq!(
                session_title(None, blank, Some("~/a/b"), "id"),
                "b · id",
                "{blank:?}"
            );
        }
        // 3. 프로젝트의 마지막 조각과 id8입니다. 프로젝트가 없으면 id8뿐입니다.
        assert_eq!(
            session_title(None, None, Some("~/working/tools/ccwatch/"), "caafa479"),
            "ccwatch · caafa479"
        );
        assert_eq!(
            session_title(None, None, Some("project-a"), "caafa479"),
            "project-a · caafa479"
        );
        for no_project in [None, Some(""), Some("  "), Some("/")] {
            assert_eq!(
                session_title(None, None, no_project, "caafa479"),
                "caafa479",
                "{no_project:?}"
            );
        }
    }

    #[test]
    fn the_project_piece_is_the_last_path_component() {
        assert_eq!(project_piece(Some("~/working/a/b")), Some("b"));
        assert_eq!(project_piece(Some("~/working/a/b/")), Some("b"));
        assert_eq!(project_piece(Some(" b ")), Some("b"));
        assert_eq!(project_piece(Some("a//")), Some("a"));
        assert_eq!(project_piece(None), None);
        assert_eq!(project_piece(Some("")), None);
        assert_eq!(project_piece(Some("/")), None);
        assert_eq!(project_piece(Some("//")), None);
    }

    /// `at(secs) + n초`입니다. 시험용 시각은 범위를 넘지 않습니다.
    fn plus(secs: i64, duration: Duration) -> Timestamp {
        at(secs)
            .checked_add(duration)
            .expect("inside the representable range")
    }

    #[test]
    fn a_range_is_at_most_seven_days_and_not_inverted() {
        const SECS: i64 = 1_700_000_000;
        assert_eq!(
            check_range(at(SECS), at(SECS)),
            Ok(()),
            "an empty range is fine"
        );
        assert_eq!(
            check_range(at(SECS), plus(SECS, MAX_RANGE)),
            Ok(()),
            "exactly seven days"
        );
        assert_eq!(
            check_range(plus(SECS, MINUTE), at(SECS)),
            Err(MapError::InvertedRange)
        );
        assert_eq!(
            check_range(at(SECS), plus(SECS, MAX_RANGE + MINUTE)),
            Err(MapError::RangeTooLong)
        );
        assert_eq!(MAX_RANGE, Duration::days(7));
        // 상한은 바꿔 쓸 수 있습니다(활동 데이터는 24시간). 정확히 상한은 받습니다.
        let day = Duration::hours(24);
        assert_eq!(check_range_within(at(SECS), plus(SECS, day), day), Ok(()));
        assert_eq!(
            check_range_within(at(SECS), plus(SECS, day + MINUTE), day),
            Err(MapError::RangeTooLong)
        );
        assert_eq!(
            check_range_within(plus(SECS, MINUTE), at(SECS), day),
            Err(MapError::InvertedRange),
            "an inverted range is reported before its length"
        );
    }

    #[test]
    fn the_widest_representable_range_does_not_overflow() {
        let first = Timestamp::parse("0000-01-01T00:00:00.000Z").expect("valid");
        let last = Timestamp::parse("9999-12-31T23:59:59.999Z").expect("valid");
        assert_eq!(check_range(first, last), Err(MapError::RangeTooLong));
        assert_eq!(check_range(last, first), Err(MapError::InvertedRange));
        assert_eq!(check_range(first, plus(-62_167_219_200, MAX_RANGE)), Ok(()));
        // 연도 9999의 끝에서는 `from + 7일`이 범위를 넘지만 7일 안의 기간은 받습니다.
        let eve = last.checked_sub(Duration::days(1)).expect("valid");
        assert_eq!(check_range(eve, last), Ok(()));
    }
}
