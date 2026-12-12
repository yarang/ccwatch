//! 세션 상세·"확인함"·알림 기록 (docs/tasks/m2.md §2, §3, §5).
//!
//! ```text
//! GET  /api/v1/sessions/{id}          세션 JSON + lineage·host_info·resume_command
//! GET  /api/v1/sessions/{id}/events   ?before_seq=&limit=  최신 것부터
//! POST /api/v1/sessions/{id}/ack      확인함 (X-Requested-With: ccwatch 필요)
//! GET  /api/v1/notifications          ?limit=  알림 기록 (최근 것부터)
//! ```
//!
//! # "확인함"의 보호
//!
//! 이 엔드포인트는 기기 토큰 없이 쓰는 첫 쓰기 엔드포인트입니다. 읽기 엔드포인트와
//! 마찬가지로 tailnet 안에서만 닿을 수 있습니다(`docs/deploy.md`). 그 위에 다른
//! 사이트의 폼으로는 못 부르게 [`REQUESTED_WITH`] 헤더를 요구합니다. 브라우저는
//! 교차 출처 폼으로 커스텀 헤더를 보낼 수 없으므로, 다른 페이지에서 사용자를
//! 속여 누르게 하는 일은 일어나지 않습니다. 헤더가 없으면 **403**입니다.
//!
//! 본문은 읽지 않습니다. 상한([`ACK_BODY_LIMIT`])만 지킵니다.

use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::Path;
use axum::extract::RawQuery;
use axum::extract::State;
use axum::extract::rejection::BytesRejection;
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::routing::get;
use axum::routing::post;
use ccwatch_core::envelope::Timestamp;
use serde_json::Value;
use serde_json::json;
use tower::ServiceBuilder;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::timeout::TimeoutLayer;

use crate::error::AppError;
use crate::state::AppState;
use crate::store::EVENTS_PAGE_DEFAULT;
use crate::store::EVENTS_PAGE_MAX;
use crate::store::detail::AckOutcome;

/// "확인함" 요청 본문의 상한입니다(명세: 1 KiB). 본문은 쓰지 않지만 더 큰 본문은
/// 받지 않습니다.
const ACK_BODY_LIMIT: usize = 1024;

/// 화면이 보내야 하는 머리글의 이름입니다.
pub(crate) const REQUESTED_WITH: &str = "x-requested-with";

/// 화면이 보내야 하는 머리글의 값입니다.
pub(crate) const REQUESTED_WITH_VALUE: &str = "ccwatch";

/// 읽기 요청 하나가 끝나야 하는 시간입니다(`overview`과 같습니다).
const READ_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// "확인함" 요청 하나가 끝나야 하는 시간입니다.
const WRITE_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// 알림 기록의 기본·최대 건수입니다.
const NOTIFICATIONS_DEFAULT: usize = 50;
const NOTIFICATIONS_MAX: usize = 500;

/// 화면이 읽는 M2 엔드포인트의 라우터입니다.
pub(crate) fn router() -> Router<AppState> {
    let bounded = || {
        ServiceBuilder::new().layer(TimeoutLayer::with_status_code(
            StatusCode::SERVICE_UNAVAILABLE,
            READ_REQUEST_TIMEOUT,
        ))
    };
    Router::new()
        .route("/api/v1/sessions/{id}", get(detail).layer(bounded()))
        .route("/api/v1/sessions/{id}/events", get(events).layer(bounded()))
        .route("/api/v1/notifications", get(notifications).layer(bounded()))
        .route(
            "/api/v1/sessions/{id}/ack",
            post(ack).layer(
                ServiceBuilder::new()
                    .layer(RequestBodyLimitLayer::new(ACK_BODY_LIMIT))
                    .layer(TimeoutLayer::with_status_code(
                        StatusCode::REQUEST_TIMEOUT,
                        WRITE_REQUEST_TIMEOUT,
                    )),
            ),
        )
}

pub(crate) fn not_found(session_id: &str) -> AppError {
    AppError::NotFound(format!("session {session_id} is not known"))
}

/// `GET /api/v1/sessions/{id}`: 세션 상세입니다.
async fn detail(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let known = session_id.clone();
    let detail = state
        .blocking(move |store| store.session_detail(&session_id, Timestamp::now()))
        .await?;
    match detail {
        Some(json) => Ok(Json(json)),
        None => Err(not_found(&known)),
    }
}

/// `GET /api/v1/sessions/{id}/events?before_seq=&limit=`: 이벤트 쪽입니다.
///
/// 최신 것부터 `limit`건(기본 200, 최대 1000)입니다. `before_seq`가 있으면 그 `seq`보다
/// 오래된 것만 돌려줍니다. 더 있으면 `next_before_seq`에 다음 요청에 쓸 `seq`가
/// 있습니다.
async fn events(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Json<Value>, AppError> {
    let (before_seq, limit) = paging(query.as_deref())?;
    let known = session_id.clone();
    let page = state
        .blocking(move |store| store.session_events(&session_id, before_seq, limit))
        .await?;
    match page {
        Some(page) => Ok(Json(json!({
            "server_time": Timestamp::now(),
            "session_id": known,
            "events": page.events,
            "next_before_seq": page.next_before_seq,
        }))),
        None => Err(not_found(&known)),
    }
}

/// `POST /api/v1/sessions/{id}/ack`: "확인함"입니다.
///
/// `dead`·`errored`인 세션에 `acked_at`을 적고 세션 JSON을 돌려줍니다. 다른 상태면
/// **409**, 없는 세션이면 **404**, [`REQUESTED_WITH`] 머리글이 없으면 **403**입니다.
async fn ack(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, AppError> {
    if !requested_by_ui(&headers) {
        return Err(AppError::Forbidden(format!(
            "missing header `X-Requested-With: {REQUESTED_WITH_VALUE}`"
        )));
    }
    // 본문은 상한을 지키기 위해 읽기만 합니다. 내용은 쓰지 않습니다.
    body?;
    let known = session_id.clone();
    let outcome = state
        .blocking(move |store| store.ack(&session_id, Timestamp::now()))
        .await?;
    match outcome {
        AckOutcome::Acked(json) => Ok(Json(json)),
        AckOutcome::NotDeadOrErrored(current) => Err(AppError::Conflict(format!(
            "session {known} is {current}, not dead or errored"
        ))),
        AckOutcome::NotFound => Err(not_found(&known)),
    }
}

/// 머리글이 `X-Requested-With: ccwatch`인지 알려 줍니다.
pub(crate) fn requested_by_ui(headers: &HeaderMap) -> bool {
    headers
        .get(REQUESTED_WITH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.trim() == REQUESTED_WITH_VALUE)
}

/// `GET /api/v1/notifications?limit=`: 알림 기록입니다(최근 것부터).
async fn notifications(
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
) -> Result<Json<Value>, AppError> {
    let limit = match single(query.as_deref(), "limit")? {
        Some(text) => {
            let parsed: usize = text.parse().map_err(|_| {
                AppError::BadRequest(format!(
                    "the query parameter `limit` must be a whole number, not {text:?}"
                ))
            })?;
            if parsed == 0 {
                return Err(AppError::BadRequest(
                    "the query parameter `limit` must be at least 1".to_owned(),
                ));
            }
            parsed.min(NOTIFICATIONS_MAX)
        }
        None => NOTIFICATIONS_DEFAULT,
    };
    let rows = state
        .blocking(move |store| store.notifications_json(limit))
        .await?;
    Ok(Json(json!({
        "server_time": Timestamp::now(),
        "notifications": rows,
    })))
}

/// 질의 문자열에서 `key`의 값 하나를 찾습니다. 없으면 `None`입니다. 두 번 이상
/// 나오면 어떤 것을 뜻하는지 알 수 없어 400입니다.
pub(crate) fn single<'a>(query: Option<&'a str>, key: &str) -> Result<Option<&'a str>, AppError> {
    let Some(query) = query else {
        return Ok(None);
    };
    let mut found: Option<&str> = None;
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        if name != key {
            continue;
        }
        if found.is_some() {
            return Err(AppError::BadRequest(format!(
                "the query parameter `{key}` appears more than once"
            )));
        }
        found = Some(value);
    }
    Ok(found)
}

/// 이벤트 쪽 요청의 `before_seq`와 `limit`을 읽습니다.
///
/// `limit`은 1 이상이고 [`EVENTS_PAGE_MAX`]을 넘으면 그 값으로 줄입니다. 숫자가
/// 아니거나 0이면 400입니다.
fn paging(query: Option<&str>) -> Result<(Option<i64>, usize), AppError> {
    let before_seq = match single(query, "before_seq")? {
        Some(text) => Some(text.parse::<i64>().map_err(|_| {
            AppError::BadRequest(format!(
                "the query parameter `before_seq` must be a whole number, not {text:?}"
            ))
        })?),
        None => None,
    };
    let limit = match single(query, "limit")? {
        Some(text) => {
            let parsed: usize = text.parse().map_err(|_| {
                AppError::BadRequest(format!(
                    "the query parameter `limit` must be a whole number, not {text:?}"
                ))
            })?;
            if parsed == 0 {
                return Err(AppError::BadRequest(
                    "the query parameter `limit` must be at least 1".to_owned(),
                ));
            }
            parsed.min(EVENTS_PAGE_MAX)
        }
        None => EVENTS_PAGE_DEFAULT,
    };
    Ok((before_seq, limit))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderName;

    fn of(query: &str) -> Result<(Option<i64>, usize), String> {
        paging(Some(query)).map_err(|err| err.to_string())
    }

    #[test]
    fn paging_defaults_and_clamps() {
        assert_eq!(of("").unwrap(), (None, EVENTS_PAGE_DEFAULT));
        assert_eq!(of("other=x").unwrap(), (None, EVENTS_PAGE_DEFAULT));
        assert_eq!(of("before_seq=41").unwrap(), (Some(41), 200));
        assert_eq!(of("limit=5").unwrap(), (None, 5));
        assert_eq!(of("limit=5000").unwrap(), (None, EVENTS_PAGE_MAX));
        assert_eq!(EVENTS_PAGE_DEFAULT, 200);
        assert_eq!(EVENTS_PAGE_MAX, 1000);
    }

    #[test]
    fn paging_rejects_what_it_cannot_read() {
        for (query, needle) in [
            ("limit=0", "at least 1"),
            ("limit=-1", "whole number"),
            ("limit=abc", "whole number"),
            ("limit=1&limit=2", "more than once"),
            ("before_seq=soon", "whole number"),
            ("before_seq=1&before_seq=2", "more than once"),
        ] {
            let err = of(query).expect_err("must be rejected");
            assert!(err.contains(needle), "{query:?} -> {err}");
        }
        // `before_seq=0`은 "0보다 오래된 것"이라 아무것도 없는 쪽일 뿐 오류가 아닙니다.
        assert_eq!(of("before_seq=0").unwrap(), (Some(0), 200));
    }

    #[test]
    fn the_ack_header_is_checked_exactly() {
        let mut headers = HeaderMap::new();
        assert!(!requested_by_ui(&headers));
        headers.insert(REQUESTED_WITH, "ccwatch".parse().expect("a header value"));
        assert!(requested_by_ui(&headers));
        let mut other = HeaderMap::new();
        other.insert(
            REQUESTED_WITH,
            " XMLHttpRequest".parse().expect("a header value"),
        );
        assert!(!requested_by_ui(&other));
        // 머리글 이름은 대소문자를 가리지 않습니다(HTTP 규칙).
        let mut cased = HeaderMap::new();
        cased.insert(
            HeaderName::from_static("x-requested-with"),
            "ccwatch".parse().expect("a header value"),
        );
        assert!(requested_by_ui(&cased));
        assert_eq!(ACK_BODY_LIMIT, 1024);
    }

    #[test]
    fn the_notifications_limit_is_bounded() {
        assert_eq!(NOTIFICATIONS_DEFAULT, 50);
        const {
            assert!(NOTIFICATIONS_MAX >= NOTIFICATIONS_DEFAULT);
        }
    }
}
