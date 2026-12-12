//! 에이전트가 부르는 쓰기 엔드포인트: `POST /api/v1/ingest`, `POST /api/v1/heartbeat`.
//!
//! 둘 다 `Authorization: Bearer <token>`이 필요합니다(M1 명세 "Wire protocol").
//!
//! - 모르는 토큰 → **401**. 본문은 읽지 않습니다([`Agent`] 추출기가 먼저 실패).
//! - 토큰의 기기 이름과 본문(및 봉투)의 `host`가 다름 → **403**. 토큰 하나는 기기
//!   하나만 가리키므로, 다른 기기 이름으로 이벤트를 넣을 수 없습니다.
//! - 2xx가 아니면 "저장되지 않았다"는 뜻입니다. 에이전트는 커서를 옮기지 않습니다.

use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::FromRequestParts;
use axum::extract::State;
use axum::extract::rejection::BytesRejection;
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use axum::routing::post;
use ccwatch_core::envelope::ENVELOPE_VERSION;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::HEARTBEAT_VERSION;
use ccwatch_core::wire::Heartbeat;
use ccwatch_core::wire::HeartbeatResponse;
use ccwatch_core::wire::IngestBody;
use ccwatch_core::wire::IngestResponse;
use ccwatch_core::wire::MAX_INGEST_BYTES;
use ccwatch_core::wire::MAX_INGEST_EVENTS;
use serde::de::DeserializeOwned;
use tower::ServiceBuilder;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::timeout::TimeoutLayer;

use crate::config::HostEntry;
use crate::error::AppError;
use crate::state::AppState;

/// 에이전트 요청 하나가 끝나야 하는 시간입니다.
///
/// 에이전트 쪽 요청 상한(30초)과 같게 둡니다. 허브가 답을 미루는 동안 에이전트가
/// 먼저 포기하고 다시 보내는 일이 어긋나지 않도록 합니다.
pub(crate) const AGENT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// 에이전트 쪽 쓰기 엔드포인트의 라우터입니다.
pub(crate) fn router() -> Router<AppState> {
    // 위부터 바깥쪽입니다: 본문 상한 → 요청 상한 → 핸들러.
    //
    // 요청 상한을 안쪽에 둔 이유는 순서 제약 때문입니다. 상한 계층이 감싸는 응답
    // 본문은 `Default`를 구현해야 하는데 본문 상한 계층의 본문은 그렇지 않습니다.
    // 안쪽에 있어도 핸들러가 본문을 읽는 시간까지 재므로 느린 요청으로 붙잡히지
    // 않습니다. 시간이 지나면 `408 Request Timeout`입니다.
    let limits = ServiceBuilder::new()
        .layer(RequestBodyLimitLayer::new(MAX_INGEST_BYTES))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            AGENT_REQUEST_TIMEOUT,
        ));
    Router::new()
        .route("/api/v1/ingest", post(ingest))
        .route("/api/v1/heartbeat", post(heartbeat))
        .layer(limits)
}

/// 토큰으로 인증된 기기입니다.
///
/// [`FromRequestParts`]로 구현해 **본문을 읽기 전에** 인증합니다. 모르는 토큰의
/// 요청은 본문을 받지 않고 401로 돌려보냅니다.
pub(crate) struct Agent(pub(crate) HostEntry);

impl FromRequestParts<AppState> for Agent {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let token = bearer_token(&parts.headers).ok_or(AppError::NoBearerToken)?;
        let host = crate::token::find_host(state.hosts(), token).ok_or(AppError::UnknownToken)?;
        Ok(Self(host.clone()))
    }
}

/// `Authorization: Bearer <token>`에서 토큰을 꺼냅니다.
///
/// 스킴 이름의 대소문자는 가리지 않습니다(RFC 9110-11.1). 그 외의 모양은
/// `None`입니다. 돌려준 문자열은 로그에 쓰지 않습니다.
fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then_some(token)
}

/// `POST /api/v1/ingest`: 이벤트 묶음을 저장합니다.
async fn ingest(
    agent: Agent,
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<IngestResponse>, AppError> {
    let body = body?;
    let request = parse_json::<IngestBody>(&body)?;
    check_ingest(&agent.0, &request)?;
    let agent = agent.0;
    let response = state
        .blocking(move |store| store.ingest(&agent, &request, Timestamp::now()))
        .await?;
    Ok(Json(response))
}

/// `POST /api/v1/heartbeat`: 하트비트를 기록합니다.
async fn heartbeat(
    agent: Agent,
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<HeartbeatResponse>, AppError> {
    let body = body?;
    let request = parse_json::<Heartbeat>(&body)?;
    if request.v != HEARTBEAT_VERSION {
        return Err(AppError::BadRequest(format!(
            "unsupported heartbeat version {} (expected {HEARTBEAT_VERSION})",
            request.v
        )));
    }
    AppError::check_host(&agent.0.name, &request.host)?;
    let agent = agent.0;
    state
        .blocking(move |store| store.heartbeat(&agent, &request, Timestamp::now()))
        .await?;
    Ok(Json(HeartbeatResponse {
        server_time: Timestamp::now(),
    }))
}

/// 저장 전에 묶음을 검사합니다. 거절하면 통째로 저장되지 않습니다.
fn check_ingest(agent: &HostEntry, request: &IngestBody) -> Result<(), AppError> {
    AppError::check_host(&agent.name, &request.host)?;
    // 봉투 하나라도 다른 기기 이름을 달고 있으면 묶음 전체를 거절합니다.
    for envelope in &request.events {
        AppError::check_host(&agent.name, &envelope.host)?;
    }
    if request.events.len() > MAX_INGEST_EVENTS {
        return Err(AppError::PayloadTooLarge(format!(
            "{} events in one request; the limit is {MAX_INGEST_EVENTS}",
            request.events.len()
        )));
    }
    for envelope in &request.events {
        if envelope.v != ENVELOPE_VERSION {
            return Err(AppError::BadRequest(format!(
                "event seq {} has unsupported envelope version {} (expected {ENVELOPE_VERSION})",
                envelope.seq, envelope.v
            )));
        }
        if envelope.session_id.trim().is_empty() {
            return Err(AppError::BadRequest(format!(
                "event seq {} has an empty session_id",
                envelope.seq
            )));
        }
        if envelope.event.trim().is_empty() {
            return Err(AppError::BadRequest(format!(
                "event seq {} has an empty event name",
                envelope.seq
            )));
        }
    }
    Ok(())
}

/// 요청 본문을 계약 타입으로 해석합니다.
pub(crate) fn parse_json<T: DeserializeOwned>(body: &Bytes) -> Result<T, AppError> {
    serde_json::from_slice(body).map_err(|err| {
        AppError::BadRequest(format!(
            "the request body does not match the expected shape: {err}"
        ))
    })
}
