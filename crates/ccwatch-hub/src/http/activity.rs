//! 활동 데이터의 끝점 (docs/tasks/m7.md §1.3).
//!
//! ```text
//! GET /api/v1/activity?from=&to=&session=&host=&project=    기간의 항목과 세션 (JSON)
//! ```
//!
//! 흐름 보기(`#/flow`)가 처음 채우기·재동기화·다시보기로 읽는 끝점입니다. 실시간은
//! SSE `activity` 이벤트(`store::ingest`)이고, 둘은 같은 순수 함수로 이벤트를 항목으로
//! 바꿉니다(`activity::activity_item`).
//!
//! 인증·접근 규칙은 다른 읽기 끝점과 같습니다(인증 없음, tailnet 안에서만,
//! `docs/deploy.md` §6). 응답에는 프롬프트 앞부분과 알림·오류의 글이 들어 있습니다.
//! 모두 에이전트가 가림 처리해 저장한 글입니다(타임라인의 메시지와 같은 글입니다).
//!
//! 질의는 M6 타임라인(`map`)과 같은 함수로 읽습니다. 기본 기간은 지금부터 10분이고
//! 최대 24시간입니다. 창은 `(from, to]`로, `from`은 빼고 `to`는 넣습니다(타임라인의
//! 메시지와 같은 규칙). 받아들여지지 않는 요청은 400과 `{"error": "<코드>"}`입니다.
//!
//! | 코드 | 뜻 |
//! |---|---|
//! | `invalid_from`·`invalid_to` | RFC 3339 시각이 아닙니다 |
//! | `invalid_query` | 질의 문자열의 percent 표기나 UTF-8이 깨졌습니다 |
//! | `range_too_long` | 기간이 24시간을 넘습니다 |
//! | `inverted_range` | `from`이 `to`보다 늦습니다 |
//! | `before_recorded_history` | 기간 전체가 기록 시작보다 이릅니다 |
//!
//! 핸들러는 질의 문자열을 읽고 응답만 만듭니다. 일은 `activity`(순수 함수)와
//! `store::activity`(DB 조회)에 있습니다.

use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::RawQuery;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use ccwatch_core::envelope::Timestamp;
use tower_http::timeout::TimeoutLayer;

use crate::activity::Activity;
use crate::activity::DEFAULT_RANGE;
use crate::activity::MAX_RANGE;
use crate::error::AppError;
use crate::http::map::name;
use crate::http::map::time;
use crate::map::check_range_within;
use crate::state::AppState;

/// 읽기 요청 하나가 끝나야 하는 시간입니다(`overview`과 같습니다).
const READ_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// 활동 데이터의 라우터입니다.
pub(crate) fn router() -> Router<AppState> {
    Router::new().route(
        "/api/v1/activity",
        get(activity).layer(TimeoutLayer::with_status_code(
            StatusCode::SERVICE_UNAVAILABLE,
            READ_REQUEST_TIMEOUT,
        )),
    )
}

/// `GET /api/v1/activity`: 기간의 항목과 세션입니다.
///
/// `to`가 없으면 지금이고, `from`이 없으면 `to`의 10분 전입니다. `session`·`host`·
/// `project`는 그 값과 글자까지 같은 것만 남깁니다(없으면 모두). 기간과 기록 시작의
/// 검사는 타임라인(`map`)과 같은 오류입니다.
async fn activity(
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
) -> Result<Json<Activity>, AppError> {
    let ActivityQuery {
        from,
        to,
        session,
        host,
        project,
    } = activity_query(query.as_deref(), Timestamp::now())?;
    state
        .blocking(move |store| {
            store.activity(
                Timestamp::now(),
                from,
                to,
                session.as_deref(),
                host.as_deref(),
                project.as_deref(),
            )
        })
        .await?
        .map(Json)
        .map_err(AppError::from)
}

/// `/api/v1/activity`의 질의입니다. 기본값이 채워져 있습니다.
#[derive(Debug)]
struct ActivityQuery {
    from: Timestamp,
    to: Timestamp,
    session: Option<String>,
    host: Option<String>,
    project: Option<String>,
}

/// 질의를 읽고 기본값을 채웁니다. 기간도 여기서 검사합니다.
///
/// 기본값은 `to = now`, `from = to - 10분`이고 시각이 하나만 있어도 이 규칙
/// 그대로입니다(`map`의 타임라인과 같은 차례). 시각·기간·이름 차례로 읽으므로 여러
/// 값이 잘못됐을 때는 앞의 것이 먼저 400이 됩니다. 기록 시작과의 비교는 DB를
/// 읽어야 해서 저장소가 합니다.
fn activity_query(query: Option<&str>, now: Timestamp) -> Result<ActivityQuery, AppError> {
    let to = time(query, "to")?.unwrap_or(now);
    let from = match time(query, "from")? {
        Some(from) => from,
        // 연도 0 근처라 10분을 뺄 수 없는 `to`는 받지 않습니다.
        None => to
            .checked_sub(DEFAULT_RANGE)
            .ok_or_else(|| AppError::BadRequest("invalid_to".to_owned()))?,
    };
    check_range_within(from, to, MAX_RANGE)?;
    Ok(ActivityQuery {
        from,
        to,
        session: name(query, "session")?,
        host: name(query, "host")?,
        project: name(query, "project")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::MAX_RANGE as TIMELINE_RANGE;
    use time::Duration as TimeDuration;

    const T: i64 = 1_733_082_242;
    const MINUTE: i64 = 60;
    const HOUR: i64 = 3_600;
    /// `T`는 2024-12-01T19:44:02Z입니다. 그날 0시의 유닉스 시각(초)입니다.
    const MIDNIGHT: i64 = T - 71_042;
    const DAY: i64 = 86_400;

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid")
    }

    /// 질의를 (from, to, 세션, 기기, 프로젝트)로 옮깁니다. 오류는 글자로 바꿉니다.
    type Parsed = (
        Timestamp,
        Timestamp,
        Option<String>,
        Option<String>,
        Option<String>,
    );

    fn parsed(query: Option<&str>) -> Result<Parsed, String> {
        activity_query(query, at(T))
            .map(|query| {
                (
                    query.from,
                    query.to,
                    query.session,
                    query.host,
                    query.project,
                )
            })
            .map_err(|err| err.to_string())
    }

    /// 질의의 기간만 (from, to)로 옮깁니다. 지금은 `T + 10일`입니다.
    fn range(query: Option<&str>) -> Result<(Timestamp, Timestamp), String> {
        range_at(query, T + 10 * DAY)
    }

    /// 질의의 기간만 (from, to)로 옮깁니다. 지금은 `now`(초)입니다.
    fn range_at(query: Option<&str>, now: i64) -> Result<(Timestamp, Timestamp), String> {
        activity_query(query, at(now))
            .map(|query| (query.from, query.to))
            .map_err(|err| err.to_string())
    }

    #[test]
    fn the_range_defaults_to_the_last_ten_minutes() {
        let now = T + 10 * DAY;
        assert_eq!(range(None), Ok((at(now - 600), at(now))));
        assert_eq!(range(Some("host=mac-c")), Ok((at(now - 600), at(now))));
        // `to`만 있으면 그때부터 10분 전까지입니다.
        assert_eq!(
            range(Some("to=2024-12-01T00:00:00Z")),
            Ok((at(MIDNIGHT - 600), at(MIDNIGHT)))
        );
        // `from`만 있으면 지금까지입니다. 그래서 지금에서 24시간 넘게 앞선 `from`은
        // 기간이 길다는 오류입니다.
        assert_eq!(
            range_at(Some("from=2024-12-01T00:00:00Z"), T + HOUR),
            Ok((at(MIDNIGHT), at(T + HOUR)))
        );
        assert_eq!(
            range(Some("from=2024-12-01T00:00:00Z")).unwrap_err(),
            "range_too_long"
        );
        assert_eq!(DEFAULT_RANGE, Duration::from_secs(600));
        assert_eq!(MAX_RANGE, TimeDuration::hours(24));
        assert!(
            MAX_RANGE < TIMELINE_RANGE,
            "the flow view shows a shorter range than the timeline"
        );
    }

    #[test]
    fn the_range_is_at_most_a_day_and_not_inverted() {
        // 정확히 24시간은 받습니다.
        let exact = "from=2024-12-01T00:00:00Z&to=2024-12-02T00:00:00Z";
        assert_eq!(range(Some(exact)), Ok((at(MIDNIGHT), at(MIDNIGHT + DAY))));
        // 1초라도 더 길면 400입니다(타임라인의 7일이 아니라 24시간 상한입니다).
        let long = "from=2024-12-01T00:00:00Z&to=2024-12-02T00:00:01Z";
        assert_eq!(range(Some(long)).unwrap_err(), "range_too_long");
        let inverted = "from=2024-12-02T00:00:00Z&to=2024-12-01T00:00:00Z";
        assert_eq!(range(Some(inverted)).unwrap_err(), "inverted_range");
        // 거꾸로 된 기간은 길이보다 앞섭니다(타임라인과 같습니다).
        let both = "from=2024-12-09T00:00:00Z&to=2024-12-01T00:00:00Z";
        assert_eq!(range(Some(both)).unwrap_err(), "inverted_range");
        // 검사는 DB를 읽기 전에 끝나므로 `now`보다 늦은 기간도 같은 규칙입니다.
        let future = Timestamp::parse("2999-01-01T00:00:00Z").expect("valid");
        let soon = Timestamp::parse("2999-01-01T01:00:00Z").expect("valid");
        assert_eq!(
            range(Some("from=2999-01-01T00:00:00Z&to=2999-01-01T01:00:00Z")),
            Ok((future, soon))
        );
    }

    #[test]
    fn times_and_names_follow_the_timeline_rules() {
        for (query, code) in [
            ("from=soon", "invalid_from"),
            ("to=", "invalid_to"),
            // `to`를 먼저 읽습니다.
            ("from=1&to=2", "invalid_to"),
            (
                "to=a&to=b",
                "the query parameter `to` appears more than once",
            ),
        ] {
            assert_eq!(range(Some(query)).unwrap_err(), code, "{query:?}");
        }
        // 시간대가 있으면 UTC로 맞춥니다. `+`는 글자 그대로 남아 시간대로 읽힙니다.
        // `2024-12-02T04:44:02+09:00`은 `T`(UTC)입니다.
        for query in [
            "from=2024-12-02T04:44:02+09:00",
            "from=2024-12-02T04:44:02%2B09:00",
        ] {
            assert_eq!(
                range_at(Some(query), T + MINUTE),
                Ok((at(T), at(T + MINUTE))),
                "the zone is folded to UTC: {query}"
            );
        }
        // 이름은 없거나 비어 있으면 없는 것이고, percent 표기는 풀어 읽습니다.
        let all = parsed(Some(
            "session=s-1&host=mac-c&project=%7E%2Fworking%2Ftools%2Fccwatch",
        ))
        .expect("ok");
        assert_eq!(all.2.as_deref(), Some("s-1"));
        assert_eq!(all.3.as_deref(), Some("mac-c"));
        assert_eq!(all.4.as_deref(), Some("~/working/tools/ccwatch"));
        for empty in ["", "session=", "host=&project=", "session=&host=&project="] {
            let query = parsed(Some(empty)).expect("ok");
            assert_eq!((query.2, query.3, query.4), (None, None, None), "{empty:?}");
        }
        for (query, key) in [
            ("session=a&session=b", "session"),
            ("host=a&host=b", "host"),
            ("project=a&project=b", "project"),
        ] {
            let err = parsed(Some(query)).unwrap_err();
            assert!(
                err.contains("more than once") && err.contains(key),
                "{query:?}: {err}"
            );
        }
        // 모르는 매개변수는 다른 끝점과 같이 무시합니다.
        assert!(parsed(Some("limit=5&all=1")).is_ok());
        // 시각·기간·이름 차례로 읽으므로 여러 값이 틀리면 앞의 것이 먼저 400입니다.
        assert_eq!(
            range(Some("to=soon&host=a&host=b")).unwrap_err(),
            "invalid_to"
        );
        assert_eq!(
            range(Some(
                "from=2024-11-01T00:00:00Z&to=2024-12-02T00:00:00Z&host=a&host=b"
            ))
            .unwrap_err(),
            "range_too_long",
            "the range is checked before the names"
        );
        // 깨진 percent 표기는 400 `invalid_query`입니다.
        assert_eq!(range(Some("from=%zz")).unwrap_err(), "invalid_query");
    }

    #[test]
    fn the_errors_are_400_with_the_codes_of_the_map() {
        // 기간·기록 시작의 오류는 M6와 같은 모양입니다.
        for (error, code) in [
            (
                crate::map::MapError::BeforeRecordedHistory,
                "before_recorded_history",
            ),
            (crate::map::MapError::RangeTooLong, "range_too_long"),
            (crate::map::MapError::InvertedRange, "inverted_range"),
        ] {
            assert_eq!(AppError::from(error).to_string(), code);
        }
    }
}
