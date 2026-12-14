//! 화면이 읽는 엔드포인트: 기기·세션 목록과 SSE 스트림.
//!
//! M1에서는 인증이 없습니다(명세: 허브는 `127.0.0.1`에 묶이고 tailnet으로만
//! 공개됩니다).
//!
//! - `GET /api/v1/hosts` → `{"server_time": …, "hosts": [행, …]}`
//! - `GET /api/v1/sessions?all=0|1` → `{"server_time": …, "idle_after_secs": …,
//!   "sessions": [행, …], "projects": […]}`. `all=1`이 아니면 `ended`를 뺍니다.
//!   `projects`는 프로젝트 필터의 선택지입니다(M2 §4). 숨긴 유령 세션도 기본으로
//!   빼며 `show=ghosts`면 사유(`ghost_reason`)와 함께 돌려줍니다(2026-12-14 설계 §1).
//! - `GET /api/v1/stream` → SSE. `ready`, `host`, `session`, `reset` 이벤트.
//!
//! `server_time`을 함께 주는 이유는 화면이 브라우저 시계 대신 허브 시계로
//! "지속"을 계산하기 위해서입니다. `idle_after_secs`는 `waiting_input`이 시간이
//! 지나 `idle`이 되는 순간을 화면이 스스로 반영하기 위해서입니다. 그 전환은
//! 저장 상태가 아니라서 서버가 이벤트를 보내지 않습니다.

use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::RawQuery;
use axum::extract::State;
use axum::http::HeaderName;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::get;
use ccwatch_core::envelope::Timestamp;
use serde::Serialize;
use serde_json::Value;
use tower::ServiceBuilder;
use tower_http::timeout::TimeoutLayer;

use crate::error::AppError;
use crate::http::detail::single;
use crate::http::map::name;
use crate::sse;
use crate::state::AppState;

/// 읽기 요청 하나가 끝나야 하는 시간입니다. SSE 스트림에는 두지 않습니다.
const READ_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// 화면이 읽는 엔드포인트의 라우터입니다.
pub(crate) fn router() -> Router<AppState> {
    // 목록 읽기에는 상한을 둡니다. 스트림은 오래 살아 있어야 하므로 두지 않습니다.
    // 시간이 지나면 `503 Service Unavailable`입니다.
    let bounded = || {
        ServiceBuilder::new().layer(TimeoutLayer::with_status_code(
            StatusCode::SERVICE_UNAVAILABLE,
            READ_REQUEST_TIMEOUT,
        ))
    };
    Router::new()
        .route("/api/v1/hosts", get(hosts).layer(bounded()))
        .route("/api/v1/sessions", get(sessions).layer(bounded()))
        .route("/api/v1/stream", get(stream))
}

/// `GET /api/v1/hosts`의 응답 본문입니다.
#[derive(Serialize)]
struct HostsResponse {
    /// 응답을 만든 허브 시각입니다.
    server_time: Timestamp,
    /// 기기 행입니다. `host` SSE 이벤트의 data와 같은 모양입니다.
    hosts: Vec<Value>,
}

/// `GET /api/v1/sessions`의 응답 본문입니다.
#[derive(Serialize)]
struct SessionsResponse {
    /// 응답을 만든 허브 시각입니다.
    server_time: Timestamp,
    /// `waiting_input`이 `idle`이 되는 시간(초)입니다.
    idle_after_secs: i64,
    /// 세션 행입니다. `session` SSE 이벤트의 data와 같은 모양입니다.
    sessions: Vec<Value>,
    /// 프로젝트 필터의 선택지입니다. 끝난 세션을 포함한 모든 세션에 들어 있는
    /// `project` 값입니다(M2 §4).
    projects: Vec<String>,
}

async fn hosts(State(state): State<AppState>) -> Result<Json<HostsResponse>, AppError> {
    let response = state
        .blocking(|store| {
            Ok(HostsResponse {
                server_time: Timestamp::now(),
                hosts: store.hosts_json()?,
            })
        })
        .await?;
    Ok(Json(response))
}

async fn sessions(
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
) -> Result<Json<SessionsResponse>, AppError> {
    let raw = query.as_deref();
    let all = include_ended(raw)?;
    let parent = name(raw, "parent")?;
    let ghosts = show_ghosts(raw)?;
    let response = state
        .blocking(move |store| {
            let now = Timestamp::now();
            Ok(SessionsResponse {
                server_time: now,
                idle_after_secs: store.idle_after_secs(),
                sessions: store.sessions_json_filtered(now, all, parent.as_deref(), ghosts)?,
                projects: store.projects()?,
            })
        })
        .await?;
    Ok(Json(response))
}

/// `show` 질의 매개변수를 읽습니다(2026-12-14 설계 §1). 없으면 `false`(숨긴 유령
/// 세션을 뺍니다), `show=ghosts`면 `true`(사유와 함께 다시 보여 줍니다). 그 밖의
/// 값이나 중복은 400입니다. 타임라인 두 끝점도 같은 함수로 읽습니다.
pub(crate) fn show_ghosts(query: Option<&str>) -> Result<bool, AppError> {
    match single(query, "show")? {
        None => Ok(false),
        Some("ghosts") => Ok(true),
        Some(other) => Err(AppError::BadRequest(format!(
            "the query parameter `show` must be \"ghosts\", not {other:?}"
        ))),
    }
}

/// `all` 질의 매개변수를 읽습니다. 없으면 `false`입니다(`0`·`false`·`1`·`true`만
/// 받습니다).
///
/// `GET /api/v1/map`(M6)도 같은 함수로 읽어 두 끝점의 뜻이 같습니다.
pub(crate) fn include_ended(query: Option<&str>) -> Result<bool, AppError> {
    flag(query, "all")
}

/// `0`·`1` 값을 가지는 질의 매개변수 하나를 읽습니다. 없으면 `false`입니다.
///
/// [`flag_or`]의 기본값이 거짓인 경우입니다(`all`·`download`).
pub(crate) fn flag(query: Option<&str>, key: &str) -> Result<bool, AppError> {
    flag_or(query, key, false)
}

/// `0`·`1` 값을 가지는 질의 매개변수 하나를 읽습니다. 없으면 `default`입니다.
/// `0`·`false`·`1`·`true`만 받고 그 밖은 400입니다. 조용히 기본값으로 넘어가면
/// 끝난 세션을 보여 주거나 감추려는 뜻과 반대로 됩니다. 두 번 나오면 어느 것을
/// 뜻하는지 알 수 없어 400입니다.
///
/// `GET /api/v1/sessions`·`/api/v1/map`의 `all`(끝난 세션을 넣는지)과
/// `GET /api/v1/map.svg`·`/api/v1/timeline.svg`의 `download`(M6)가 기본 거짓으로
/// 쓰고, `/api/v1/map`·`/api/v1/map.svg`의 `links`(M9 3단계 B, 메시지 경로)가 기본
/// 참으로 씁니다. 타임라인의 `all`은 뜻이 달라(창 내내 죽어 있던 줄) `map` 모듈에서
/// 따로 읽습니다.
pub(crate) fn flag_or(query: Option<&str>, key: &str, default: bool) -> Result<bool, AppError> {
    let Some(query) = query else {
        return Ok(default);
    };
    let mut value = None;
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (name, raw) = pair.split_once('=').unwrap_or((pair, ""));
        if name != key {
            continue;
        }
        if value.is_some() {
            return Err(AppError::BadRequest(format!(
                "the query parameter `{key}` appears more than once"
            )));
        }
        value = Some(match raw {
            "0" | "false" => false,
            "1" | "true" => true,
            other => {
                return Err(AppError::BadRequest(format!(
                    "the query parameter `{key}` must be 0 or 1, not {other:?}"
                )));
            }
        });
    }
    Ok(value.unwrap_or(default))
}

/// `GET /api/v1/stream`: 상태 변화를 SSE로 흘려 보냅니다.
///
/// `X-Accel-Buffering: no`는 역방향 프록시(tailscale serve, nginx)가 응답을
/// 버퍼링하지 말라는 뜻입니다. 버퍼링하면 이벤트가 몰려 뒤늦게 도착합니다.
async fn stream(State(state): State<AppState>) -> Response {
    let receiver = state.store().subscribe();
    let body = sse::response(receiver, state.shutdown(), Timestamp::now());
    ([(HeaderName::from_static("x-accel-buffering"), "no")], body).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 오류는 글자로 바꿔 비교합니다(`AppError`는 `PartialEq`가 아닙니다).
    fn all_of(query: Option<&str>) -> Result<bool, String> {
        include_ended(query).map_err(|err| err.to_string())
    }

    #[test]
    fn the_all_parameter_defaults_to_hiding_ended_sessions() {
        assert_eq!(all_of(None), Ok(false));
        assert_eq!(all_of(Some("")), Ok(false));
        assert_eq!(all_of(Some("all=0")), Ok(false));
        assert_eq!(all_of(Some("all=false")), Ok(false));
        assert_eq!(
            all_of(Some("host=mac-c")),
            Ok(false),
            "other parameters are ignored"
        );
    }

    #[test]
    fn the_all_parameter_accepts_only_0_and_1() {
        assert_eq!(all_of(Some("all=1")), Ok(true));
        assert_eq!(all_of(Some("all=true")), Ok(true));
        assert_eq!(all_of(Some("all=1&other=x")), Ok(true));
        for bad in [
            "all",
            "all=",
            "all=2",
            "all=yes",
            "all=01",
            "all=1&all=0",
            "all=TRUE",
        ] {
            let err = all_of(Some(bad)).expect_err("must be rejected");
            assert!(err.contains("all"), "{bad:?} -> {err}");
        }
    }

    #[test]
    fn the_show_parameter_accepts_only_ghosts() {
        let parse = |q: Option<&str>| show_ghosts(q).map_err(|err| err.to_string());
        assert_eq!(parse(None), Ok(false));
        assert_eq!(parse(Some("")), Ok(false));
        assert_eq!(parse(Some("all=1")), Ok(false));
        assert_eq!(parse(Some("show=ghosts")), Ok(true));
        assert_eq!(parse(Some("all=1&show=ghosts")), Ok(true));
        for bad in [
            "show",
            "show=",
            "show=all",
            "show=ghost",
            "show=ghosts&show=ghosts",
        ] {
            let err = parse(Some(bad)).expect_err("must reject invalid show");
            assert!(err.contains("`show`"), "{bad:?} -> {err}");
        }
    }

    #[test]
    fn the_parent_parameter_reads_one_optional_session_id() {
        let parent_of = |q: Option<&str>| name(q, "parent").map_err(|err| err.to_string());
        assert_eq!(parent_of(None), Ok(None));
        assert_eq!(parent_of(Some("all=1")), Ok(None));
        assert_eq!(parent_of(Some("parent=")), Ok(None));
        assert_eq!(
            parent_of(Some("all=1&parent=sess-123")),
            Ok(Some("sess-123".to_owned()))
        );
        assert_eq!(parent_of(Some("parent=a%2Fb")), Ok(Some("a/b".to_owned())));
        assert!(
            parent_of(Some("parent=a&parent=b"))
                .unwrap_err()
                .contains("more than once")
        );
    }
}
