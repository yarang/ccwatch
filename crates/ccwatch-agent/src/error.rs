//! 에이전트 오류입니다.
//!
//! 메시지에 토큰이나 이벤트 `data`가 들어가지 않게 합니다. 경로와 이유만 씁니다.

use std::io;
use std::path::PathBuf;

/// 에이전트가 멈추거나 한 차례의 일을 하지 못한 이유입니다.
#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    /// 설정에 `[agent] hub_url`이 없습니다.
    #[error("[agent] hub_url is missing; set it in config.toml to run the agent")]
    MissingHubUrl,
    /// `hub_url`이 주소가 아닙니다.
    #[error("[agent] hub_url {0:?} is not an absolute http:// or https:// URL")]
    InvalidHubUrl(String),
    /// 이 플랫폼에서는 토큰 파일 권한을 확인할 수 없어 시작할 수 없습니다.
    #[error("the agent supports macOS and Linux only; cannot check the token file mode here")]
    UnsupportedPlatform,
    /// 토큰 파일을 읽을 수 없습니다.
    #[error("cannot read the token file {}: {source}", path.display())]
    TokenUnreadable {
        /// 토큰 파일 경로입니다.
        path: PathBuf,
        /// 파일 오류입니다.
        #[source]
        source: io::Error,
    },
    /// 토큰 파일에 토큰이 없습니다.
    #[error("the token file {} is empty; put the token from `ccwatch hub gen-token` there", path.display())]
    TokenEmpty {
        /// 토큰 파일 경로입니다.
        path: PathBuf,
    },
    /// 토큰 파일 권한이 `0600`이 아닙니다. 시작을 거절합니다.
    #[error(
        "refusing to start: the token file {} has mode {:04o}; run `chmod 600` on it",
        path.display(),
        mode
    )]
    TokenMode {
        /// 토큰 파일 경로입니다.
        path: PathBuf,
        /// 실제 권한(8진수)입니다.
        mode: u32,
    },
    /// 파일을 읽거나 쓰지 못했습니다.
    #[error("cannot {action} {}: {source}", path.display())]
    Fs {
        /// 하려던 일입니다(예: `read spool file`).
        action: &'static str,
        /// 대상 경로입니다.
        path: PathBuf,
        /// 파일 오류입니다.
        #[source]
        source: io::Error,
    },
    /// JSON을 해석하거나 쓰지 못했습니다.
    #[error("cannot parse or write JSON in {}: {source}", path.display())]
    Json {
        /// 대상 경로입니다.
        path: PathBuf,
        /// JSON 오류입니다.
        #[source]
        source: serde_json::Error,
    },
    /// 커서 파일의 내용이 서로 맞지 않습니다.
    #[error(
        "the cursor {} is inconsistent ({reason}); delete the file to resend the whole spool",
        path.display()
    )]
    CursorInvalid {
        /// 커서 파일 경로입니다.
        path: PathBuf,
        /// 이유입니다.
        reason: &'static str,
    },
    /// 기기 이름이 너무 길어 한 묶음에 줄 하나도 담을 수 없습니다.
    #[error(
        "the host name is {bytes} bytes as JSON; it is too long for a {} byte ingest body",
        ccwatch_core::wire::MAX_INGEST_BYTES
    )]
    HostTooLong {
        /// 기기 이름의 JSON 길이(바이트)입니다.
        bytes: usize,
    },
    /// `[agent] claude_path`가 실행할 수 있는 파일이 아닙니다. 시작을 거절합니다.
    ///
    /// 경로와 이유만 적습니다. resume이 없는 실행 파일을 가리키고 있으면 원격 조작이
    /// 늘 거절되므로, 허브에 능력을 알리기 전에 멈추는 것이 맞습니다.
    #[error("[agent] claude_path {}: {reason}", path.display())]
    ClaudePath {
        /// 설정에 적은 경로(`~`는 이미 확장되어 있습니다)입니다.
        path: PathBuf,
        /// 이유입니다.
        reason: &'static str,
    },
    /// 운영 체제의 난수원을 읽지 못했습니다. nonce와 tmux 세션 이름은 다른 수로
    /// 대신 만들 수 없어, 이 오류가 나면 원격 조작을 실행하지 않습니다.
    #[error("cannot get random bytes from the operating system: {0}")]
    Entropy(String),
    /// 한 줄이 묶음 상한보다 커서 보낼 수 없습니다. hook이 쓴 줄은 이럴 수 없습니다.
    #[error(
        "a spool line at {}:{} is {bytes} bytes; it cannot fit in a {} byte ingest body",
        path.display(),
        offset,
        ccwatch_core::wire::MAX_INGEST_BYTES
    )]
    LineTooLarge {
        /// spool 파일 경로입니다.
        path: PathBuf,
        /// 줄의 바이트 위치입니다.
        offset: u64,
        /// 줄의 길이(바이트)입니다.
        bytes: usize,
    },
    /// HTTP 클라이언트를 만들지 못했습니다.
    #[error("cannot build the HTTP client for the hub")]
    Client(#[source] reqwest::Error),
    /// 블로킹 풀에서 돌던 작업이 패닉으로 끝났습니다.
    ///
    /// 패닉 메시지는 옮기지 않습니다. 무엇이 섞였는지 알 수 없기 때문입니다.
    #[error("a background task panicked")]
    TaskPanicked,
    /// 허브에 토큰 사용량을 보내지 못했습니다(`ccwatch usage backfill`, M8).
    #[error("cannot send the token usage to the hub: {0}")]
    Hub(#[from] crate::client::HttpFailure),
    /// 토큰 사용량 요청을 만들지 못했습니다(행 수나 본문 크기가 상한을 넘었습니다).
    #[error("cannot build a token usage request: {0}")]
    Usage(#[from] ccwatch_core::wire::UsageError),
    /// 신호 처리를 설치하지 못했습니다.
    #[error("cannot install the SIGTERM/SIGINT handler")]
    Signal(#[source] io::Error),
    /// tokio 런타임을 만들지 못했습니다.
    #[error("cannot start the async runtime")]
    Runtime(#[source] io::Error),
}

impl AgentError {
    /// 파일 오류에 경로와 하려던 일을 붙입니다.
    pub(crate) fn fs(action: &'static str, path: impl Into<PathBuf>, source: io::Error) -> Self {
        Self::Fs {
            action,
            path: path.into(),
            source,
        }
    }

    /// JSON 오류에 경로를 붙입니다.
    pub(crate) fn json(path: impl Into<PathBuf>, source: serde_json::Error) -> Self {
        Self::Json {
            path: path.into(),
            source,
        }
    }
}
