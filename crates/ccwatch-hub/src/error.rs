//! 허브 오류입니다.
//!
//! - [`HubError`]: 라이브러리 안의 오류입니다. 호출자가 경우별로 처리합니다.
//! - [`AppError`]: HTTP 요청 하나가 실패한 이유입니다. 상태 코드와 응답 본문은
//!   [`IntoResponse`] 구현 **한 곳**에서 정합니다.

use std::io;
use std::path::PathBuf;

use axum::Json;
use axum::extract::rejection::BytesRejection;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::response::Response;
use ccwatch_core::duration::DurationParseError;
use serde::Serialize;

/// 허브가 시작하지 못하거나 한 작업을 하지 못한 이유입니다.
#[derive(Debug, thiserror::Error)]
pub enum HubError {
    /// 설정 파일을 읽지 못했습니다.
    #[error("cannot read the hub config {}: {source}", path.display())]
    ConfigUnreadable {
        /// 설정 파일 경로입니다.
        path: PathBuf,
        /// 파일 오류입니다.
        #[source]
        source: io::Error,
    },
    /// 설정 내용이 쓸 수 없습니다.
    #[error("cannot use the hub config: {0}")]
    Config(#[source] HubConfigError),
    /// 데이터베이스를 열거나 쓰지 못했습니다.
    #[error("database: {0}")]
    Database(#[from] rusqlite::Error),
    /// 데이터베이스 파일의 부모 디렉터리를 만들지 못했습니다.
    #[error("cannot create the database directory {}: {source}", path.display())]
    DbDir {
        /// 만들려던 디렉터리입니다.
        path: PathBuf,
        /// 파일 오류입니다.
        #[source]
        source: io::Error,
    },
    /// 저장된 세션 상태(`view_json`)를 읽을 수 없습니다.
    #[error("stored session state for {session_id:?} is not readable: {source}")]
    StoredView {
        /// 세션 id입니다.
        session_id: String,
        /// JSON 오류입니다.
        #[source]
        source: serde_json::Error,
    },
    /// 저장된 원격 조작 행을 읽을 수 없습니다(모르는 종류·상태, 시각이 아닌 열).
    ///
    /// 추측하여 실행하거나 보여 주지 않고 오류로 알립니다. 조작은 kill·resume이라
    /// 잘못 읽은 값으로 움직이면 안 되기 때문입니다.
    #[error("stored remote action {action_id:?} is not readable: {reason}")]
    StoredAction {
        /// 조작의 id입니다.
        action_id: String,
        /// 이유입니다.
        reason: &'static str,
    },
    /// 저장된 상태 전이 행을 읽을 수 없습니다(M6: 모르는 상태, 시각이 아닌 열).
    ///
    /// 추측하여 그리지 않고 오류로 알립니다. 시점의 구조와 타임라인은 전이를
    /// 사실로 삼아 그리기 때문입니다.
    #[error("stored transition row is not readable ({column}): {reason}")]
    StoredTransition {
        /// 어긋난 열의 이름입니다.
        column: &'static str,
        /// 이유입니다. 상태 이름이나 시각 문자열이라 비밀이 아닙니다.
        reason: String,
    },
    /// 운영 체제의 난수원을 읽지 못했습니다.
    ///
    /// 조작의 id와 nonce는 다른 수로 대신 만들지 않습니다. 맞힐 수 있는 id나 nonce는
    /// 재생 공격의 문을 엽니다.
    #[error("cannot get random bytes from the operating system: {0}")]
    Entropy(String),
    /// 원격 조작의 만료 시각을 표현할 수 없습니다(연도가 `0000..=9999` 범위를 넘습니다).
    ///
    /// 요청을 받은 시각이 연도 경계에 있을 때만 일어날 수 있습니다. 그 요청은
    /// 받아들이지 않고 다음 요청은 정상입니다.
    #[error("the expiry time of a remote action cannot be represented")]
    ActionTimeOutOfRange,
    /// JSON을 만들거나 읽지 못했습니다.
    #[error("cannot encode JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// 이벤트의 `seq`가 SQLite 정수 범위를 넘습니다.
    #[error("event seq {0} does not fit in a 64-bit signed integer")]
    SeqOutOfRange(u64),
    /// 사용량 행이 검사를 통과하지 못했습니다(M8). 끝점이 검사를 마친 행만 저장소에
    /// 넘기므로, 일어나면 끝점의 버그입니다.
    #[error("a usage row does not pass the checks: {0}")]
    UsageRow(#[from] ccwatch_core::wire::UsageError),
    /// 저장소가 묶는 기준에 맞지 않는 꼴의 합계를 돌려주었습니다(M8). 저장소나 끝점의
    /// 버그입니다.
    #[error("the usage store returned a shape that does not match the grouping")]
    UsageShape,
    /// 주소에 묶지 못했습니다.
    #[error("cannot listen on {addr}: {source}")]
    Bind {
        /// 요청한 주소입니다.
        addr: std::net::SocketAddr,
        /// 소켓 오류입니다.
        #[source]
        source: io::Error,
    },
    /// `[dist]`의 디렉터리에 있는 파일을 읽을 수 없습니다(M4). 파일이 없으면 이 오류가
    /// 아니라 404입니다.
    #[error("cannot read the distributed file {}: {source}", path.display())]
    DistFile {
        /// 읽으려던 파일입니다.
        path: PathBuf,
        /// 파일 오류입니다.
        #[source]
        source: io::Error,
    },
    /// 서버 소켓 작업이 실패했거나 서버가 오류로 끝났습니다.
    #[error("the HTTP server failed: {0}")]
    Server(#[source] io::Error),
    /// 신호 처리를 설치하지 못했습니다.
    #[error("cannot install the SIGTERM/SIGINT handler")]
    Signal(#[source] io::Error),
    /// tokio 런타임을 만들지 못했습니다.
    #[error("cannot start the async runtime")]
    Runtime(#[source] io::Error),
    /// 블로킹 풀에서 돌던 작업이 패닉으로 끝났습니다.
    ///
    /// 패닉 메시지는 응답에도 로그에도 옮기지 않습니다. 무엇이 섞였는지 알 수
    /// 없기 때문입니다.
    #[error("a background task panicked")]
    TaskPanicked,
    /// 작업자(task)를 기다리지 못했습니다.
    #[error("a background task could not be awaited")]
    TaskJoin,
}

/// HTTP 요청 하나가 실패한 이유입니다.
///
/// 메시지는 그대로 응답 본문의 `error`에 들어가므로 토큰은 어디에도 쓰지
/// 않습니다. 내부 오류는 응답에 일반 메시지만 주고 자세한 내용은 로그에 남깁니다.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// `Authorization: Bearer <token>` 헤더가 없거나 쓸 수 없습니다.
    #[error("missing or malformed Authorization header; expected `Bearer <token>`")]
    NoBearerToken,
    /// 토큰이 등록된 기기 어느 것도 가리키지 않습니다.
    #[error("unknown token")]
    UnknownToken,
    /// 토큰이 가리키는 기기와 요청의 `host`가 다릅니다.
    #[error("host {requested:?} does not match the host this token is registered for")]
    HostMismatch {
        /// 요청이 주장한 기기 이름입니다.
        requested: String,
    },
    /// 요청 본문이 통신 계약에 맞지 않습니다.
    #[error("{0}")]
    BadRequest(String),
    /// 요청 본문이 상한을 넘습니다.
    #[error("{0}")]
    PayloadTooLarge(String),
    /// 요청이 가리키는 것이 없습니다.
    #[error("{0}")]
    NotFound(String),
    /// 지금은 받아들일 수 없는 요청입니다(상태가 맞지 않습니다).
    #[error("{0}")]
    Conflict(String),
    /// 요청의 모양이 받아들일 수 없는 것입니다(필수 헤더 누락 등).
    #[error("{0}")]
    Forbidden(String),
    /// 원격 조작 요청이 받아들여지지 않았습니다(M3).
    ///
    /// `code`는 기계가 읽는 이유입니다(`confirm`·`host_offline`·`not_allowed`·
    /// `no_tmux`·`bad_state`·`busy`·`rate_limited`). `message`는 사람이 읽는 한국어
    /// 설명이고 화면이 그대로 보여 줍니다. `status`는 400·409·429 중 하나입니다.
    #[error("{message}")]
    Refused {
        /// 상태 코드입니다.
        status: StatusCode,
        /// 기계가 읽는 이유입니다. 응답 본문의 `error`에 듭니다.
        code: &'static str,
        /// 사람이 읽는 설명입니다. 응답 본문의 `message`에 듭니다.
        message: String,
    },
    /// 요청이 상한 안에 끝나지 않았습니다(long-poll의 안전판).
    #[error("the request did not finish in time")]
    RequestTimeout,
    /// 허브 안의 오류입니다.
    #[error(transparent)]
    Internal(#[from] HubError),
}

impl From<BytesRejection> for AppError {
    /// 본문 추출 실패를 그 상태 그대로 옮깁니다(크기 상한은 413, 기타는 400).
    fn from(rejection: BytesRejection) -> Self {
        match rejection.status() {
            StatusCode::PAYLOAD_TOO_LARGE => Self::PayloadTooLarge(rejection.body_text()),
            _ => Self::BadRequest(rejection.body_text()),
        }
    }
}

impl From<crate::map::MapError> for AppError {
    /// 시점의 구조·타임라인 요청이 받아들여지지 않았습니다(M6). 400과
    /// `{"error": "<코드>"}`입니다.
    fn from(error: crate::map::MapError) -> Self {
        Self::BadRequest(error.code().to_owned())
    }
}

impl AppError {
    /// 블로킹 풀 작업이 실패했을 때의 오류입니다.
    pub(crate) fn task_panic() -> Self {
        Self::Internal(HubError::TaskPanicked)
    }

    /// 요청의 `host`가 토큰의 기기와 같은지 확인합니다. 다르면 403이 될 오류입니다.
    pub(crate) fn check_host(expected: &str, requested: &str) -> Result<(), Self> {
        if expected == requested {
            Ok(())
        } else {
            Err(Self::HostMismatch {
                requested: requested.to_owned(),
            })
        }
    }
}

/// 오류 응답의 본문입니다: `{"error": "…"}`.
#[derive(Serialize)]
struct ErrorResponse {
    error: String,
}

/// 원격 조작 거절 응답의 본문입니다: `{"error": "<코드>", "message": "<한국어 설명>"}`.
///
/// 화면은 `message`를 보여 주고, 다른 프로그램은 `error`를 읽습니다.
#[derive(Serialize)]
struct RefusalResponse {
    error: &'static str,
    message: String,
}

impl IntoResponse for AppError {
    /// 상태 코드와 응답 본문을 정하는 유일한 곳입니다.
    fn into_response(self) -> Response {
        let status = match &self {
            Self::NoBearerToken | Self::UnknownToken => StatusCode::UNAUTHORIZED,
            Self::HostMismatch { .. } => StatusCode::FORBIDDEN,
            Self::Forbidden(_) => StatusCode::FORBIDDEN,
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::Refused { status, .. } => *status,
            Self::RequestTimeout => StatusCode::REQUEST_TIMEOUT,
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let message = match &self {
            Self::Internal(err) => {
                tracing::error!(error = %err, "the request failed inside the hub");
                "internal error".to_owned()
            }
            // 원격 조작 거절은 기계가 읽는 코드와 사람이 읽는 설명을 따로 싣습니다.
            Self::Refused { code, message, .. } => {
                return (
                    status,
                    Json(RefusalResponse {
                        error: code,
                        message: message.clone(),
                    }),
                )
                    .into_response();
            }
            other => other.to_string(),
        };
        (status, Json(ErrorResponse { error: message })).into_response()
    }
}

/// 설정 해석 오류입니다.
#[derive(Debug, thiserror::Error)]
pub enum HubConfigError {
    /// TOML 문법이나 자료형이 맞지 않습니다.
    #[error("cannot parse config TOML: {0}")]
    Toml(#[from] toml::de::Error),
    /// `listen`이 주소가 아닙니다.
    #[error("listen {0:?} is not a socket address such as 127.0.0.1:7878")]
    Listen(String),
    /// `db`가 없습니다.
    #[error("db is missing; set it to the SQLite file path such as /var/lib/ccwatch/hub.db")]
    MissingDb,
    /// `idle_after`가 시간 길이가 아닙니다.
    #[error("idle_after {0}")]
    IdleAfter(String, #[source] DurationParseError),
    /// `[[hosts]]` 항목이 쓸 수 없습니다.
    #[error("[[hosts]] entry {index}: {reason}")]
    Host {
        /// 몇 번째 항목인지(0부터)입니다.
        index: usize,
        /// 이유입니다.
        reason: String,
    },
    /// `[notify]` 표의 값이 쓸 수 없습니다.
    #[error("[notify] {0}")]
    Notify(String),
    /// `[dist]` 표의 값이 쓸 수 없습니다(M4).
    #[error("[dist] {0}")]
    Dist(String),
    /// `[mattermost]` 표의 값이 쓸 수 없습니다(M5).
    #[error("[mattermost] {0}")]
    Mattermost(String),
    /// `[mattermost.status]` 표의 값이 쓸 수 없습니다(M5 2단계).
    #[error("[mattermost.status] {0}")]
    MattermostStatus(String),
    /// `[mattermost.actions]` 표의 값이 쓸 수 없습니다(M5 3단계).
    #[error("[mattermost.actions] {0}")]
    MattermostActions(String),
    /// `[usage]` 표의 값이 쓸 수 없습니다(M8 2단계).
    #[error("[usage] {0}")]
    Usage(String),
    /// `[[usage.providers]]` 항목이 쓸 수 없습니다(M8 2단계).
    #[error("[[usage.providers]] entry {index}: {reason}")]
    UsageProvider {
        /// 몇 번째 항목인지(0부터)입니다.
        index: usize,
        /// 이유입니다.
        reason: String,
    },
    /// `notify.approval_after`가 시간 길이가 아닙니다.
    #[error("[notify] approval_after {0}")]
    ApprovalAfter(String, #[source] DurationParseError),
    /// `[[notify.sinks]]` 항목이 쓸 수 없습니다.
    #[error("[[notify.sinks]] entry {index}: {reason}")]
    Sink {
        /// 몇 번째 항목인지(0부터)입니다.
        index: usize,
        /// 이유입니다.
        reason: String,
    },
    /// 비밀 파일을 읽을 수 없습니다(알림의 webhook 주소·ntfy 토큰, Mattermost 슬래시
    /// 명령 토큰, 고정 상태 글의 봇 토큰, 버튼 서명 키).
    #[error("cannot read the secret file {}: {source}", path.display())]
    SecretUnreadable {
        /// 비밀 파일 경로입니다.
        path: PathBuf,
        /// 파일 오류입니다.
        #[source]
        source: io::Error,
    },
    /// 비밀 파일의 권한이 `0600`이나 `0640`이 아닙니다. 시작을 거절합니다.
    ///
    /// 메시지에는 경로와 권한만 들어가고 내용은 들어가지 않습니다. 권한을 먼저
    /// 확인하고 내용은 그 뒤에 읽습니다.
    #[error(
        "refusing to start: the secret file {} has mode {:04o}; run `chmod 600` (or `chmod 640`) on it",
        path.display(),
        mode
    )]
    SecretMode {
        /// 비밀 파일 경로입니다.
        path: PathBuf,
        /// 실제 권한(8진수)입니다.
        mode: u32,
    },
    /// 비밀 파일이 비어 있습니다.
    #[error("the secret file {} is empty", path.display())]
    SecretEmpty {
        /// 비밀 파일 경로입니다.
        path: PathBuf,
    },
    /// 비밀 파일을 비밀로 쓸 수 없습니다(보통 파일이 아님, 제어 문자가 섞인 여러 줄,
    /// 서명 키가 너무 짧음, 권한 비트를 읽을 수 없는 플랫폼).
    ///
    /// 메시지에는 경로와 이유만 들어가고 내용은 들어가지 않습니다.
    #[error("the secret file {} {reason}", path.display())]
    SecretUnusable {
        /// 비밀 파일 경로입니다.
        path: PathBuf,
        /// 이유입니다.
        reason: &'static str,
    },
}
