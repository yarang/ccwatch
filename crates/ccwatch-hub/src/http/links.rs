//! 세션 사이 메시지 경로 끝점 (M9 1단계, docs/tasks/m9.md §1).
//!
//! ```text
//! GET /api/v1/links?from=&to=&session=    기간의 세션 사이 메시지 링크 (JSON, 최신순)
//! ```
//!
//! 인증·접근 규칙은 다른 읽기 끝점과 같습니다(인증 없음, tailnet 안에서만,
//! `docs/deploy.md` §6). 응답에는 머리글의 속성(`from`·`from-name`)과 세션·기기 이름·id만
//! 들어 있고 메시지 본문은 절대 들어 있지 않습니다.
//!
//! 기본 기간은 최근 24시간, 최대 기간은 7일입니다. `session`은 받는 쪽·보낸 쪽 어느
//! 한쪽이라도 일치하는 행을 돌려줍니다. 한 번에 최대 5,000행이고 넘으면 `truncated: true`입니다.
//!
//! | 코드 | 뜻 |
//! |---|---|
//! | `invalid_from`·`invalid_to` | RFC 3339 시각이 아닙니다 |
//! | `invalid_query` | 질의 문자열의 percent 표기나 UTF-8이 깨졌습니다 |
//! | `range_too_long` | 기간이 7일을 넘습니다 |
//! | `inverted_range` | `from`이 `to`보다 늦습니다 |

use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::RawQuery;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use ccwatch_core::envelope::Timestamp;
use tower_http::timeout::TimeoutLayer;

use crate::error::AppError;
use crate::http::map::name;
use crate::http::map::time;
use crate::links::DEFAULT_RANGE;
use crate::links::LinksResponse;
use crate::links::MAX_RANGE;
use crate::map::check_range_within;
use crate::state::AppState;

/// 읽기 요청 하나가 끝나야 하는 시간입니다(`activity`·`overview`와 같습니다).
const READ_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// 세션 사이 메시지 경로의 라우터입니다.
pub(crate) fn router() -> Router<AppState> {
    Router::new().route(
        "/api/v1/links",
        get(links).layer(TimeoutLayer::with_status_code(
            StatusCode::SERVICE_UNAVAILABLE,
            READ_REQUEST_TIMEOUT,
        )),
    )
}

/// `GET /api/v1/links`: 기간의 세션 사이 메시지 링크 목록입니다(최신순, 최대 5,000행).
async fn links(
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
) -> Result<Json<LinksResponse>, AppError> {
    let LinksQuery { from, to, session } = links_query(query.as_deref(), Timestamp::now())?;
    let response = state
        .blocking(move |store| store.links(Timestamp::now(), from, to, session.as_deref()))
        .await?;
    Ok(Json(response))
}

#[derive(Debug)]
struct LinksQuery {
    from: Timestamp,
    to: Timestamp,
    session: Option<String>,
}

fn links_query(query: Option<&str>, now: Timestamp) -> Result<LinksQuery, AppError> {
    let to = time(query, "to")?.unwrap_or(now);
    let from = match time(query, "from")? {
        Some(from) => from,
        None => to
            .checked_sub(DEFAULT_RANGE)
            .ok_or_else(|| AppError::BadRequest("invalid_to".to_owned()))?,
    };
    check_range_within(from, to, MAX_RANGE)?;
    Ok(LinksQuery {
        from,
        to,
        session: name(query, "session")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: i64 = 1_733_082_242;
    const DAY: i64 = 86_400;

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid")
    }

    #[test]
    fn defaults_to_last_24h_and_caps_at_7_days() {
        let now = at(T + 10 * DAY);
        let q = links_query(None, now).expect("default");
        assert_eq!(q.from, at(T + 9 * DAY));
        assert_eq!(q.to, now);
        assert_eq!(q.session, None);

        // 정확히 7일은 허용됩니다.
        let exact = "from=2024-12-01T00:00:00Z&to=2024-12-08T00:00:00Z";
        assert!(links_query(Some(exact), now).is_ok());

        // 7일 + 1초는 `range_too_long`입니다.
        let over = "from=2024-12-01T00:00:00Z&to=2024-12-08T00:00:01Z";
        assert_eq!(
            links_query(Some(over), now).unwrap_err().to_string(),
            "range_too_long"
        );

        // 거꾸로 된 기간은 `inverted_range`입니다.
        let inv = "from=2024-12-08T00:00:00Z&to=2024-12-01T00:00:00Z";
        assert_eq!(
            links_query(Some(inv), now).unwrap_err().to_string(),
            "inverted_range"
        );

        // `session` 필터는 빈 값이면 None, 있으면 그대로.
        let with_session = links_query(Some("session=s-1"), now).expect("ok");
        assert_eq!(with_session.session.as_deref(), Some("s-1"));
        let empty = links_query(Some("session="), now).expect("ok");
        assert_eq!(empty.session, None);
    }
}
