//! 원격 조작 끝점 (docs/tasks/m3.md §2·§3, 설계 §8).
//!
//! ```text
//! POST /api/v1/sessions/{id}/actions   운영자: kill·resume 요청 (X-Requested-With 필요, 본문 1 KiB)
//! GET  /api/v1/actions/next?wait=<0–25> 기기: long-poll           (기기 토큰 필요)
//! POST /api/v1/actions/{id}/result      기기: 결과 보고            (기기 토큰 필요, 본문 4 KiB)
//! ```
//!
//! # 운영자 요청의 보호 (§2)
//!
//! 이 끝점은 기기 토큰 없이 쓰는 쓰기 끝점입니다. "확인함"과 같은 이유로 tailnet
//! 안에서만 닿을 수 있고([`REQUESTED_WITH`] 머리글), 그 위에 세 겹이 더 있습니다.
//!
//! - 운영자가 세션 id의 **앞 8자를 직접 입력**해야 합니다(오클릭 방지, 설계 §8.1).
//! - 허브 전체로 1분에 10건입니다([`ActionRateLimit`]).
//! - 받아들인 요청은 기기가 다시 검증합니다(설계 §8.2·§8.3). 허브는 기기가 할 수
//!   없는 일(꺼진 기기, 능력에 없는 종류, 맞지 않는 상태, 진행 중인 조작)을 미리
//!   막고 그 이유를 `409`로 알립니다.
//!
//! `409`·`400`(confirm)·`429`의 본문은 `{"error": "<코드>", "message": "<한국어 설명>"}`
//! 입니다. 화면은 `message`를 그대로 보여 주고, 다른 프로그램은 `error`를 읽습니다.
//!
//! # 기기 쪽 long-poll
//!
//! `GET /api/v1/actions/next`는 최대 25초를 기다립니다. 기다리는 동안 다른 요청을
//! 막지 않습니다. 기다림은 [`tokio::sync::Notify`]로 끝납니다. 그 기기의 요청이
//! 들어오면 깨우므로 기기는 보통 즉시 받습니다.
//!
//! 이 경로에는 공용 30초 상한을 걸지 않습니다. 25초를 기다리는 요청을 30초 상한이
//! 중간에 끊을 수 있기 때문입니다(`http::agents`의 `AGENT_REQUEST_TIMEOUT`). 대신
//! 요청마다 `wait + 5초`의 상한을 겁니다. 데이터베이스가 멈춰도 연결이 남지
//! 않습니다.
//!
//! # nonce
//!
//! nonce는 `next`의 응답에만 들어 있습니다. 운영자 쪽 응답에는 필드가 없습니다
//! ([`OperatorAction`]).

use std::net::SocketAddr;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::ConnectInfo;
use axum::extract::Extension;
use axum::extract::Path;
use axum::extract::RawQuery;
use axum::extract::State;
use axum::extract::rejection::BytesRejection;
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::get;
use axum::routing::post;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::ACTION_POLL_WAIT_SECS;
use ccwatch_core::wire::ActionKind;
use ccwatch_core::wire::ActionRequest;
use ccwatch_core::wire::ActionResult;
use ccwatch_core::wire::MAX_ACTION_REQUEST_BYTES;
use ccwatch_core::wire::MAX_ACTION_RESULT_BYTES;
use ccwatch_core::wire::is_tmux_session_name;
use ccwatch_core::wire::short_id;
use tokio::sync::watch;
use tower::ServiceBuilder;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::timeout::TimeoutLayer;

use crate::config::HostEntry;
use crate::error::AppError;
use crate::http::agents::AGENT_REQUEST_TIMEOUT;
use crate::http::agents::Agent;
use crate::http::agents::parse_json;
use crate::http::detail::REQUESTED_WITH_VALUE;
use crate::http::detail::not_found;
use crate::http::detail::requested_by_ui;
use crate::http::detail::single;
use crate::state::AppState;
use crate::store::actions::ActionRefusal;
use crate::store::actions::ReportOutcome;
use crate::store::actions::RequestOutcome;

/// long-poll이 `wait`보다 더 가질 수 있는 여유입니다(명세: `wait + 5`초).
const POLL_SLACK: Duration = Duration::from_secs(5);

/// 운영자의 원격 조작 요청 하나가 끝나야 하는 시간입니다.
const WRITE_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// 허브 전체의 속도 제한에 걸렸을 때의 한국어 설명입니다.
///
/// 웹 화면(429의 `message`)과 Mattermost 슬래시 명령(M5)이 같은 글을 씁니다.
pub(crate) const RATE_LIMITED_MESSAGE: &str =
    "원격 조작 요청이 너무 잦습니다. 1분 뒤 다시 시도해 주세요.";

/// 원격 조작 끝점의 라우터입니다.
pub(crate) fn router() -> Router<AppState> {
    Router::new()
        // 운영자: 본문 1 KiB.
        .route(
            "/api/v1/sessions/{id}/actions",
            post(request).layer(
                ServiceBuilder::new()
                    .layer(RequestBodyLimitLayer::new(MAX_ACTION_REQUEST_BYTES))
                    .layer(TimeoutLayer::with_status_code(
                        StatusCode::REQUEST_TIMEOUT,
                        WRITE_REQUEST_TIMEOUT,
                    )),
            ),
        )
        // 기기: long-poll. 공용 30초 상한을 걸지 않습니다(위 문서 참고). 상한은
        // `wait + 5초`로 핸들러 안에서 겁니다.
        .route("/api/v1/actions/next", get(next))
        // 기기: 결과 보고. 본문 4 KiB.
        .route(
            "/api/v1/actions/{id}/result",
            post(result).layer(
                ServiceBuilder::new()
                    .layer(RequestBodyLimitLayer::new(MAX_ACTION_RESULT_BYTES))
                    .layer(TimeoutLayer::with_status_code(
                        StatusCode::REQUEST_TIMEOUT,
                        AGENT_REQUEST_TIMEOUT,
                    )),
            ),
        )
}

/// 원격 조작 요청의 거절 응답입니다. 코드는 기계가 읽고 `message`는 화면이 보여 줍니다.
fn refuse(status: StatusCode, code: &'static str, message: impl Into<String>) -> AppError {
    AppError::Refused {
        status,
        code,
        message: message.into(),
    }
}

/// 거절 이유를 사람이 읽는 한국어 설명으로 바꿉니다. `kind`는 요청한 조작입니다.
///
/// 웹 화면(409의 `message`)과 Mattermost 슬래시 명령(M5)이 같은 설명을 씁니다.
pub(crate) fn refusal_message(refusal: &ActionRefusal, kind: ActionKind) -> String {
    match refusal {
        ActionRefusal::HostOffline => "기기가 연결돼 있지 않습니다.".to_owned(),
        ActionRefusal::NotAllowed => format!("이 기기는 {kind} 원격 조작을 허용하지 않습니다."),
        ActionRefusal::NoTmux => {
            "이 기기에는 쓸 수 있는 tmux(3.3 이상)가 없어 resume할 수 없습니다.".to_owned()
        }
        ActionRefusal::BadState(state) => {
            format!("지금 상태({state})에서는 {kind}할 수 없습니다.")
        }
        ActionRefusal::Busy => {
            "이 세션에는 아직 끝나지 않은 원격 조작이 있습니다. 결과를 기다려 주세요.".to_owned()
        }
    }
}

/// `confirm` 검사입니다. 세션 id의 앞 8자와 글자 하나까지 같아야 합니다.
fn check_confirm(session_id: &str, confirm: &str) -> Result<(), AppError> {
    if confirm == short_id(session_id) {
        Ok(())
    } else {
        Err(refuse(
            StatusCode::BAD_REQUEST,
            "confirm",
            "세션 id의 앞 8자를 정확히 입력해야 합니다.",
        ))
    }
}

/// `wait` 질의 매개변수를 읽습니다. 없으면 25이고 0 이상 25 이하여야 합니다.
fn poll_wait(query: Option<&str>) -> Result<Duration, AppError> {
    let Some(text) = single(query, "wait")? else {
        return Ok(Duration::from_secs(ACTION_POLL_WAIT_SECS));
    };
    let secs: u64 = text.parse().map_err(|_| {
        AppError::BadRequest(format!(
            "the query parameter `wait` must be a whole number of seconds, not {text:?}"
        ))
    })?;
    if secs > ACTION_POLL_WAIT_SECS {
        return Err(AppError::BadRequest(format!(
            "the query parameter `wait` must be at most {ACTION_POLL_WAIT_SECS}, not {secs}"
        )));
    }
    Ok(Duration::from_secs(secs))
}

/// `POST /api/v1/sessions/{id}/actions`: 운영자의 원격 조작 요청입니다.
///
/// 순서는 명세 §2입니다. 머리글(403) → `confirm`(400) → 속도 제한(429) → 세션
/// 유무(404) → 받아들일 수 있는지(409) → 만들기(201).
async fn request(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    body: Result<Bytes, BytesRejection>,
) -> Result<(StatusCode, Json<ccwatch_core::wire::OperatorAction>), AppError> {
    if !requested_by_ui(&headers) {
        return Err(AppError::Forbidden(format!(
            "missing header `X-Requested-With: {REQUESTED_WITH_VALUE}`"
        )));
    }
    let body = body?;
    let request: ActionRequest = parse_json(&body)?;
    check_confirm(&session_id, &request.confirm)?;
    if !state.action_rate().admit() {
        return Err(refuse(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            RATE_LIMITED_MESSAGE,
        ));
    }
    // 요청한 곳을 남깁니다. 피어 주소를 모르면(연결 정보가 없는 테스트 요청이면)
    // `ui@unknown`입니다.
    //
    // `into_make_service_with_connect_info::<SocketAddr>()`가 요청에 피어 주소를
    // `ConnectInfo<SocketAddr>`으로 싣습니다. `Option<ConnectInfo<_>>`는 추출기가
    // 아니라, 같은 값을 담는 `Extension<ConnectInfo<_>>`의 있는지 모르는 형태로 읽습니다.
    let requested_by = format!(
        "ui@{}",
        peer.map(|Extension(ConnectInfo(addr))| addr.ip().to_string())
            .unwrap_or_else(|| "unknown".to_owned())
    );
    let known = session_id.clone();
    let kind = request.kind;
    let outcome = state
        .blocking(move |store| {
            store.request_action(&session_id, &request, &requested_by, Timestamp::now())
        })
        .await?;
    match outcome {
        RequestOutcome::NotFound => Err(not_found(&known)),
        RequestOutcome::Refused(reason) => Err(refuse(
            StatusCode::CONFLICT,
            reason.code(),
            refusal_message(&reason, kind),
        )),
        RequestOutcome::Created(action) => {
            // 그 기기를 기다리는 long-poll을 깨워 바로 가져가게 합니다.
            state.wake_actions(&action.host);
            Ok((StatusCode::CREATED, Json(action)))
        }
    }
}

/// `GET /api/v1/actions/next?wait=<0–25>`: 이 기기가 받을 조작을 기다립니다.
///
/// 조작이 있으면 `200`과 기기용 JSON입니다(허브는 그 조작을 `delivered`로 적었습니다).
/// `wait`초 안에 들어오지 않으면 `204`입니다.
async fn next(
    agent: Agent,
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
) -> Result<Response, AppError> {
    let wait = poll_wait(query.as_deref())?;
    let host = agent.0;
    // 이 요청만의 상한입니다. 공용 30초가 25초 기다림을 끊지 않게 합니다.
    match tokio::time::timeout(wait + POLL_SLACK, long_poll(&state, &host, wait)).await {
        Ok(Ok(action)) => Ok(action.map(Json).map_or_else(
            || StatusCode::NO_CONTENT.into_response(),
            |json| (StatusCode::OK, json).into_response(),
        )),
        Ok(Err(err)) => Err(err),
        Err(_) => Err(AppError::RequestTimeout),
    }
}

/// 조작이 들어오거나 `wait`가 끝나거나 허브가 멈출 때까지 기다립니다.
///
/// 먼저 깨움 통로에 등록한 뒤 데이터베이스를 묻습니다. 반대로 하면 "묻고 난 뒤,
/// 등록하기 전"에 들어온 요청의 깨움을 놓칩니다.
async fn long_poll(
    state: &AppState,
    host: &HostEntry,
    wait: Duration,
) -> Result<Option<ccwatch_core::wire::AgentAction>, AppError> {
    let deadline = tokio::time::Instant::now() + wait;
    let waiter = state.action_waiter(&host.name);
    let mut shutdown = state.shutdown();
    loop {
        let woken = waiter.notified();
        tokio::pin!(woken);
        woken.as_mut().enable();
        let action = state
            .blocking({
                let host = host.clone();
                move |store| store.next_action(&host, Timestamp::now())
            })
            .await?;
        if action.is_some() {
            return Ok(action);
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(None);
        }
        tokio::select! {
            // 허브가 멈추면 기다림도 끝냅니다. 우아한 종료가 열린 연결을 기다리지
            // 않게 합니다.
            _ = shutting_down(&mut shutdown) => return Ok(None),
            _ = &mut woken => {}
            _ = tokio::time::sleep_until(deadline) => return Ok(None),
        }
    }
}

/// 허브가 종료 신호를 보낼 때 끝나는 future입니다.
///
/// 신호 채널의 송신자가 사라진 것은 종료 신호가 아닙니다. `changed()`는 그때 오류를
/// 돌려주는데, 그대로 끝으로 보면 long-poll이 기다리지 않고 바로 `204`를 돌려줍니다.
/// 송신자가 없으면 더는 종료 신호가 올 수 없으므로 영원히 기다리게 두고, 다른 가지
/// (조작 도착·`wait` 만료)가 기다림을 끝냅니다.
async fn shutting_down(shutdown: &mut watch::Receiver<bool>) {
    while shutdown.changed().await.is_ok() {
        if *shutdown.borrow() {
            return;
        }
    }
    std::future::pending::<()>().await;
}

/// `POST /api/v1/actions/{id}/result`: 기기가 보고한 결과를 적습니다.
///
/// 순서는 명세 §3입니다. 본문 모양(400) → `tmux_session` 모양(400) → 조작 유무와
/// 기기(404) → `tmux_session`을 쓸 수 있는 조작인지(400) → 상태(409 또는 200) → 적기(200).
async fn result(
    agent: Agent,
    State(state): State<AppState>,
    Path(action_id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<ccwatch_core::wire::OperatorAction>, AppError> {
    let body = body?;
    let report: ActionResult = parse_json(&body)?;
    if let Some(name) = report.tmux_session.as_deref()
        && !is_tmux_session_name(name)
    {
        return Err(AppError::BadRequest(format!(
            "tmux_session must look like ccw-<8 hex characters>, not {name:?}"
        )));
    }
    let host = agent.0;
    let known = action_id.clone();
    let outcome = state
        .blocking(move |store| store.report_action(&host, &action_id, &report, Timestamp::now()))
        .await?;
    match outcome {
        // 다른 기기의 조작도 같은 답입니다. 있는지 없는지 알려 주지 않습니다.
        ReportOutcome::NotFound => Err(AppError::NotFound(format!(
            "action {known} is not known on this host"
        ))),
        ReportOutcome::NotDelivered(current) => Err(AppError::Conflict(format!(
            "action {known} is {}, not delivered",
            current.status.as_str()
        ))),
        ReportOutcome::TmuxNotApplicable => Err(AppError::BadRequest(
            "tmux_session is accepted only for a succeeded resume".to_owned(),
        )),
        // 받았거나(적었거나) 이미 같은 끝 상태입니다. 둘 다 200입니다.
        ReportOutcome::Recorded(action) | ReportOutcome::Already(action) => Ok(Json(action)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::detail::REQUESTED_WITH;

    /// 오류는 글자로 바꿔 비교합니다(`AppError`는 `PartialEq`가 아닙니다).
    fn wait_of(query: Option<&str>) -> Result<Duration, String> {
        poll_wait(query).map_err(|err| err.to_string())
    }

    #[test]
    fn wait_defaults_to_25_and_accepts_0_to_25() {
        assert_eq!(ACTION_POLL_WAIT_SECS, 25);
        assert_eq!(wait_of(None), Ok(Duration::from_secs(25)));
        assert_eq!(wait_of(Some("")), Ok(Duration::from_secs(25)));
        assert_eq!(wait_of(Some("other=1")), Ok(Duration::from_secs(25)));
        assert_eq!(wait_of(Some("wait=0")), Ok(Duration::ZERO));
        assert_eq!(wait_of(Some("wait=1")), Ok(Duration::from_secs(1)));
        assert_eq!(wait_of(Some("wait=25")), Ok(Duration::from_secs(25)));
        assert_eq!(POLL_SLACK, Duration::from_secs(5));
    }

    #[test]
    fn wait_rejects_what_it_cannot_use() {
        for (query, needle) in [
            ("wait=26", "at most 25"),
            ("wait=600", "at most 25"),
            ("wait=-1", "whole number"),
            ("wait=soon", "whole number"),
            ("wait=1.5", "whole number"),
            ("wait=1&wait=2", "more than once"),
        ] {
            let err = wait_of(Some(query)).expect_err("must be rejected");
            assert!(err.contains(needle), "{query:?} -> {err}");
        }
    }

    #[test]
    fn confirm_must_be_the_first_eight_characters() {
        check_confirm("caafa479-2eb5-46ea-a355-7cb7625fe2e2", "caafa479").expect("exact");
        // 글자 하나만 달라도, 더 길어도, 비어 있어도 안 됩니다.
        for (session, confirm) in [
            ("caafa479-2eb5-46ea-a355-7cb7625fe2e2", "caafa478"),
            ("caafa479-2eb5-46ea-a355-7cb7625fe2e2", "caafa47"),
            ("caafa479-2eb5-46ea-a355-7cb7625fe2e2", ""),
            ("caafa479-2eb5-46ea-a355-7cb7625fe2e2", "caafa479-"),
            ("caafa479-2eb5-46ea-a355-7cb7625fe2e2", "CAafa479"),
            ("caafa479-2eb5-46ea-a355-7cb7625fe2e2", "caafa479 "),
        ] {
            let err = check_confirm(session, confirm).expect_err("must be rejected");
            let AppError::Refused { status, code, .. } = &err else {
                panic!("{confirm:?} was rejected for the wrong reason: {err:?}");
            };
            assert_eq!(*status, StatusCode::BAD_REQUEST, "{confirm:?}");
            assert_eq!(*code, "confirm", "{confirm:?}");
        }
        // 짧은 세션 id는 그 길이 전체가 "앞 8자"입니다.
        check_confirm("s1", "s1").expect("a short id");
    }

    #[test]
    fn every_refusal_has_a_korean_message_naming_the_cause() {
        let cases = [
            (ActionRefusal::HostOffline, "기기가 연결돼 있지 않습니다."),
            (
                ActionRefusal::NotAllowed,
                "이 기기는 resume 원격 조작을 허용하지 않습니다.",
            ),
            (
                ActionRefusal::NoTmux,
                "이 기기에는 쓸 수 있는 tmux(3.3 이상)가 없어 resume할 수 없습니다.",
            ),
            (
                ActionRefusal::BadState("dead".to_owned()),
                "지금 상태(dead)에서는 kill할 수 없습니다.",
            ),
            (
                ActionRefusal::Busy,
                "이 세션에는 아직 끝나지 않은 원격 조작이 있습니다. 결과를 기다려 주세요.",
            ),
        ];
        for (index, (refusal, message)) in cases.into_iter().enumerate() {
            let kind = if index == 0 || index == 3 {
                ActionKind::Kill
            } else {
                ActionKind::Resume
            };
            assert_eq!(refusal_message(&refusal, kind), message, "{refusal:?}");
        }
    }

    #[test]
    fn the_body_limits_follow_the_spec() {
        assert_eq!(MAX_ACTION_REQUEST_BYTES, 1024);
        assert_eq!(MAX_ACTION_RESULT_BYTES, 4096);
        assert_eq!(REQUESTED_WITH, "x-requested-with");
        assert_eq!(REQUESTED_WITH_VALUE, "ccwatch");
    }
}
