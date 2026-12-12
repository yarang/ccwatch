//! HTTP 계층: 라우터 조립과 얇은 핸들러.
//!
//! ```text
//! GET  /                             내장 웹 UI (한 개의 HTML 파일, CSP는 응답 헤더)
//! GET  /manifest.webmanifest         홈 화면 추가용 매니페스트 (M4)
//! GET  /icon.svg                     앱 아이콘 (M4)
//! GET  /healthz                      살아 있음 → `ok`
//! GET  /readyz                       데이터베이스가 응답함 → `ok`
//! POST /api/v1/ingest                이벤트 묶음 (기기 토큰 필요)
//! POST /api/v1/heartbeat             하트비트      (기기 토큰 필요)
//! GET  /api/v1/hosts                 기기 목록 (인증 없음, M1)
//! GET  /api/v1/sessions              세션 목록 (인증 없음, M1)
//! GET  /api/v1/stream                SSE (인증 없음, M1)
//! GET  /api/v1/sessions/{id}         세션 상세 (M2)
//! GET  /api/v1/sessions/{id}/events  세션 이벤트 (M2)
//! GET  /api/v1/notifications         알림 기록 (M2)
//! POST /api/v1/sessions/{id}/ack     확인함 (X-Requested-With 헤더 필요, M2)
//! POST /api/v1/sessions/{id}/actions 원격 조작 요청 (X-Requested-With 헤더 필요, M3)
//! GET  /api/v1/actions/next          기기가 원격 조작을 기다림 (기기 토큰 필요, M3)
//! POST /api/v1/actions/{id}/result   기기가 원격 조작 결과를 보고 (기기 토큰 필요, M3)
//! GET  /install.sh                   설치 스크립트 (인증 없음, `[dist]` 가 있을 때만, M4)
//! GET  /dist/SHA256SUMS              체크섬 파일   (   〃  )
//! GET  /dist/ccwatch-<대상>          실행 파일     (   〃  )
//! POST /api/v1/mattermost/command    Mattermost 슬래시 명령 `/ccw` (명령 토큰 필요, M5)
//! POST /api/v1/mattermost/action     Mattermost 글의 버튼      (서명된 context, M5 3단계)
//! POST /api/v1/mattermost/dialog     Mattermost 대화상자 제출   (서명된 state, M5 3단계)
//! GET  /api/v1/map                   시점의 세션 구조 (인증 없음, ?at=&all=, M6 1단계)
//! GET  /api/v1/map.svg               시점의 세션 구조 SVG (인증 없음, ?at=&all=&download=, M6 2단계)
//! GET  /api/v1/timeline              세션별 상태 구간 (인증 없음, ?from=&to=&all=, M6 1단계)
//! GET  /api/v1/timeline.svg          세션별 상태 구간 SVG (인증 없음, ?from=&to=&all=&download=, M6 3단계)
//! GET  /api/v1/activity              기간의 활동 항목과 세션 (인증 없음, ?from=&to=&session=&host=&project=, M7 1단계)
//! POST /api/v1/usage                 토큰 사용량 묶음별 누계 (기기 토큰 필요, M8 1단계)
//! GET  /api/v1/usage                 기간의 사용량 합계 (인증 없음, ?from=&to=&group=&host=&model=&provider=&session=, M8 1·2단계)
//! GET  /api/v1/usage.svg             기간의 사용량을 날짜(시간)별 쌓은 막대로 그린 SVG (인증 없음, M8 2단계)
//! GET  /api/v1/links                 기간의 세션 사이 메시지 링크 (인증 없음, ?from=&to=&session=, M9 1단계)
//! ```
//!
//! M1에서는 읽기 엔드포인트에 인증이 없습니다. 허브는 `127.0.0.1`에만 묶이고
//! tailnet 밖으로는 `tailscale serve`로만 공개됩니다(§9, `docs/deploy.md`). M2의
//! "확인함"은 기기 토큰 없이 쓰는 첫 쓰기 엔드포인트인데, 같은 이유로 tailnet
//! 안에서만 닿을 수 있고 `X-Requested-With` 헤더를 요구합니다(`detail`).
//!
//! M3의 원격 조작 요청(`actions`)도 같습니다. tailnet 안에서만 닿을 수 있고
//! `X-Requested-With` 헤더를 요구하며, 거기에 세션 id의 앞 8자를 직접 입력하게
//! 하고 허브 전체로 1분에 10건으로 막습니다. **사용자별 인증은 없습니다.**
//!
//! M4의 설치 스크립트와 실행 파일 내보내기(`dist`)도 인증이 없습니다. 첫 설치의
//! 한 줄이 토큰 없이 시작해야 하고, 내보내는 것에는 비밀이 없기 때문입니다.
//!
//! M5의 Mattermost 슬래시 명령(`mattermost`)은 처음으로 **사용자별 권한**이 있는
//! 쓰기 길입니다. 요청은 브라우저가 아니라 Mattermost 서버가 보내므로
//! `X-Requested-With` 헤더 대신 명령 토큰을 검사하고, `allowed_user_ids`에 적힌
//! Mattermost 사용자만 쓸 수 있습니다. `[mattermost]` 표가 없으면 404입니다.
//!
//! M5 3단계의 버튼(`action`·`dialog`)도 같은 모듈에 있습니다. 요청의 `context`·`state`가
//! 허브의 **서명**으로 검증되고 만료되면 거절됩니다. `[mattermost.actions]` 표가 없으면
//! 버튼을 달지 않고 두 끝점은 404입니다.
//!
//! M6 1단계의 세션 맵(`map`)도 읽기 끝점입니다. 시점의 구조(`/api/v1/map`)와 세션별
//! 상태 구간(`/api/v1/timeline`)을 같은 규칙(인증 없음, tailnet 안에서만)으로
//! 내보냅니다. 시각·기간·기록 시작을 벗어난 요청은 400과 `{"error": "<코드>"}`입니다.
//!
//! M6 2단계의 `/api/v1/map.svg`는 같은 구조를 그림으로 내보냅니다. 세션 이름과 경로가
//! 글로 들어간 SVG라 모두 이스케이프되어 있고, 문서로 직접 열 수 있으므로 아이콘과
//! 같은 CSP 헤더를 싣습니다. 웹 UI의 `#/map`은 이것을 `fetch`로 받아 문서 안에
//! 넣습니다(CSP를 넓히지 않습니다).
//!
//! M6 3단계의 `/api/v1/timeline.svg`는 기간의 상태 구간을 그림으로 내보냅니다. 헤더·
//! 오류·내려받기 규칙은 `/api/v1/map.svg`와 같고(파일 이름은 `ccwatch-timeline-<기간의
//! 끝>.svg`), 웹 UI의 `#/timeline?from=&to=`이 같은 방식으로 받습니다. 끝난 구간은
//! 돌려주지 않으므로 줄은 세션이 끝난 시각에서 멈춥니다.
//!
//! M7 1단계의 `/api/v1/activity`(`activity`)도 읽기 끝점입니다. 기간 안의 활동 항목(사용자
//! 메시지·응답 완료·도구 호출·알림 따위)과 세션을 흐름 보기에 맞게 내보냅니다. 시각·
//! 기간·기록 시작의 오류는 타임라인과 같은 규칙이고 상한은 24시간입니다. 실시간은 SSE
//! `activity` 이벤트입니다(`sse`, `store::ingest`). 이벤트를 항목으로 바꾸는 함수는 둘이
//! 같습니다(`activity::activity_item`).
//!
//! M8 1단계의 토큰 사용량 끝점(`usage`)은 읽기와 쓰기가 같은 주소에 있습니다. 쓰기
//! (`POST`)는 기기 토큰이 필요하고 ingest와 같은 인증·상한입니다. 행은 숫자만 든
//! 누계라 hub는 덮어쓰기만 합니다. 읽기(`GET`)는 다른 읽기 끝점과 같습니다(인증 없음).
//! 검사에 어긋난 본문은 400과 `{"error": "<코드>"}`입니다.
//!
//! M8 2단계의 `/api/v1/usage.svg`는 같은 질의로 기간의 사용량을 그림으로 내보냅니다.
//! 헤더·오류·내려받기 규칙은 `/api/v1/timeline.svg`와 같고(파일 이름은
//! `ccwatch-usage-<기간의 끝>.svg`), 웹 UI의 `#/usage` 탭과 세션 상세의 "사용량"이 이
//! 방식으로 받습니다. 2단계에서 읽기 API에 제공자 묶기(`group=provider`)와 제공자·
//! 세션 걸러내기가 더해졌고, 모델 `<synthetic>`은 모든 읽기에서 빠집니다.
//!
//! 핸들러는 추출·검증·응답만 합니다. 업무 로직은 `store`(axum을 모릅니다)에
//! 있고, SQLite 호출은 [`AppState::blocking`]으로 블로킹 풀에 보냅니다.

mod actions;
mod activity;
mod agents;
mod detail;
mod dist;
mod links;
mod map;
mod mattermost;
mod overview;
mod usage;

use axum::Router;
use axum::extract::State;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::get;
use tower_http::trace::TraceLayer;

use crate::state::AppState;
use crate::ui;

/// 허브의 라우터를 만듭니다. 운영(`serve`)과 테스트(`oneshot`)가 같은 라우터를
/// 씁니다.
pub fn app(state: AppState) -> Router {
    Router::new()
        .merge(agents::router())
        .merge(overview::router())
        .merge(detail::router())
        .merge(actions::router())
        .merge(dist::router())
        .merge(mattermost::router())
        .merge(map::router())
        .merge(activity::router())
        .merge(usage::router())
        .merge(links::router())
        .route("/", get(index))
        .route("/manifest.webmanifest", get(manifest))
        .route("/icon.svg", get(icon))
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .with_state(state)
        // 맨 바깥: 요청 추적. 기본 설정은 메서드·경로·상태 코드만 남기고 헤더
        // (`Authorization`)는 기록하지 않습니다.
        .layer(TraceLayer::new_for_http())
}

/// 홈 화면 추가용 매니페스트입니다([`ui::MANIFEST`]). 미리 정한 한 파일입니다.
async fn manifest() -> Response {
    (
        [
            (header::CONTENT_TYPE, ui::MANIFEST_CONTENT_TYPE),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        ui::MANIFEST,
    )
        .into_response()
}

/// 앱 아이콘입니다([`ui::ICON_SVG`]). 미리 정한 한 파일입니다.
///
/// SVG 는 문서로도 열 수 있어 화면과 같은 방식으로 헤더로 CSP 를 보냅니다.
async fn icon() -> Response {
    (
        [
            (header::CONTENT_TYPE, ui::ICON_CONTENT_TYPE),
            (
                header::CONTENT_SECURITY_POLICY,
                ui::SVG_CONTENT_SECURITY_POLICY,
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        ui::ICON_SVG,
    )
        .into_response()
}

/// 내장 웹 UI입니다. 미리 정한 한 파일이므로 매번 같은 내용을 돌려줍니다.
///
/// Content Security Policy는 응답 헤더로 보냅니다([`ui::CONTENT_SECURITY_POLICY`]).
/// `<meta http-equiv>`로 주면 `frame-ancestors`를 브라우저가 무시합니다.
async fn index() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_SECURITY_POLICY, ui::CONTENT_SECURITY_POLICY),
            (header::CACHE_CONTROL, "no-cache"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        ui::INDEX_HTML,
    )
        .into_response()
}

/// 살아 있음 확인입니다. 본문은 정확히 `ok`입니다.
async fn healthz() -> Response {
    ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], "ok").into_response()
}

/// 준비 확인입니다. 데이터베이스가 응답해야 `ok`입니다.
async fn readyz(State(state): State<AppState>) -> Response {
    match state.blocking(|store| store.ping()).await {
        Ok(()) => healthz().await,
        Err(err) => err.into_response(),
    }
}
