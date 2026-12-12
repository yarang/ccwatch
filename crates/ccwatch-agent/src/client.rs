//! 허브 HTTP 클라이언트.
//!
//! 모든 요청에 `Authorization: Bearer <token>`을 담습니다. 토큰은 로그와
//! [`std::fmt::Debug`] 출력에 나오지 않습니다.
//!
//! 실패는 둘로 나뉩니다. 요청이 닿지 않은 것(`Transport`)과 허브가 2xx가 아닌
//! 상태로 답한 것(`Status`)입니다. 어느 쪽이든 "저장되지 않았다"는 뜻이므로
//! 호출자는 커서를 옮기지 않습니다.
//!
//! 원격 조작(M3)의 두 요청도 여기 있습니다. long-poll([`HubClient::next_action`])과
//! 결과 보고([`HubClient::report_action`])입니다. 토큰 사용량(M8)의 요청
//! ([`HubClient::usage`])는 기기 토큰을 쓴다는 점에서 ingest와 같은 길입니다.

use std::time::Duration;

use reqwest::StatusCode;
use reqwest::Url;
use reqwest::header::CONTENT_TYPE;
use serde::de::DeserializeOwned;

use ccwatch_core::wire::ActionResult;
use ccwatch_core::wire::AgentAction;
use ccwatch_core::wire::Heartbeat;
use ccwatch_core::wire::HeartbeatResponse;
use ccwatch_core::wire::IngestResponse;
use ccwatch_core::wire::UsageResponse;

use crate::error::AgentError;

/// 연결을 맺는 데 기다리는 최대 시간입니다.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// 요청 하나가 끝나는 데 기다리는 최대 시간입니다.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// 허브에 요청을 보내는 클라이언트입니다.
#[derive(Clone)]
pub struct HubClient {
    http: reqwest::Client,
    ingest_url: Url,
    heartbeat_url: Url,
    /// `…/healthz`입니다. 살아 있음 확인이라 토큰이 필요 없습니다(`--check`).
    health_url: Url,
    /// `…/api/v1/actions/next`입니다. long-poll의 `wait`는 부를 때마다 붙입니다.
    actions_next_url: Url,
    /// `…/api/v1/actions/`입니다. 결과 보고 주소는 여기에 `<id>/result`를 붙입니다.
    actions_url: Url,
    /// `…/api/v1/usage`입니다(M8). 기기 토큰이 필요한 것은 ingest와 같습니다.
    usage_url: Url,
    token: String,
}

/// 요청이 2xx로 끝나지 않은 이유입니다.
#[derive(Debug, thiserror::Error)]
pub enum HttpFailure {
    /// 요청이 닿지 않았거나, 시간을 넘었거나, 응답을 읽지 못했습니다.
    ///
    /// 토큰은 헤더에만 있고 reqwest의 오류 메시지에는 헤더가 나오지 않습니다.
    #[error("the request did not complete: {0}")]
    Transport(#[from] reqwest::Error),
    /// 허브가 2xx가 아닌 상태로 답했습니다. "저장되지 않았다"는 뜻입니다.
    #[error("the hub answered {0}")]
    Status(StatusCode),
}

impl HttpFailure {
    /// 허브가 답한 상태 코드입니다. 요청이 닿지 않았으면 `None`입니다.
    pub fn status(&self) -> Option<StatusCode> {
        match self {
            Self::Status(status) => Some(*status),
            Self::Transport(_) => None,
        }
    }

    /// 다시 보내도 받아지지 않을 실패인지 알려 줍니다(4xx).
    ///
    /// 4xx는 요청 자체가 틀렸거나 허브가 이미 다른 상태를 적었다는 뜻이라, 같은
    /// 요청을 다시 보내면 똑같이 거절됩니다. 네트워크 오류와 5xx는 다를 수 있어
    /// 다시 보냅니다.
    pub fn is_final(&self) -> bool {
        self.status().is_some_and(|status| status.is_client_error())
    }

    /// 상태 코드에 따른 다음 조치에 대한 안내입니다. 같은 상태는 반복되므로
    /// 사용자가 원인을 바로 알 수 있게 합니다.
    pub fn advice(&self) -> &'static str {
        match self {
            Self::Status(StatusCode::UNAUTHORIZED) => {
                "the hub does not know this token; check the token file and the hub's [[hosts]]"
            }
            Self::Status(StatusCode::FORBIDDEN) => {
                "the hub rejects this host name for the token; `host` in config.toml must equal the hub's [[hosts]] name"
            }
            Self::Status(StatusCode::PAYLOAD_TOO_LARGE) => {
                "the hub refuses the batch size; this is a bug in the agent"
            }
            Self::Status(StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY) => {
                "the hub cannot read the request; this is a bug in the agent"
            }
            Self::Status(_) => "the hub is not accepting requests right now",
            Self::Transport(_) => "the hub cannot be reached; events keep piling up in the spool",
        }
    }
}

impl std::fmt::Debug for HubClient {
    /// 토큰을 가린 채 보여 줍니다.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HubClient")
            .field("ingest_url", &self.ingest_url)
            .field("heartbeat_url", &self.heartbeat_url)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl HubClient {
    /// `hub_url`의 허브에 토큰 `token`으로 접속하는 클라이언트입니다.
    ///
    /// `hub_url`은 `http://` 또는 `https://` 주소여야 하고, 물음표(`?`)나 `#`가
    /// 없어야 합니다. 끝의 `/`는 있어도 없어도 됩니다. 경로가 있으면(역방향
    /// 프록시의 접두사) 그 아래에 `/api/v1/…`가 붙습니다.
    pub fn new(hub_url: &str, token: String) -> Result<Self, AgentError> {
        let invalid = || AgentError::InvalidHubUrl(hub_url.to_owned());
        let trimmed = hub_url.trim_end_matches('/');
        let base = Url::parse(&format!("{trimmed}/")).map_err(|_| invalid())?;
        if !matches!(base.scheme(), "http" | "https")
            || base.host_str().is_none()
            || base.query().is_some()
            || base.fragment().is_some()
        {
            return Err(invalid());
        }
        let ingest_url = base.join("api/v1/ingest").map_err(|_| invalid())?;
        let heartbeat_url = base.join("api/v1/heartbeat").map_err(|_| invalid())?;
        let health_url = base.join("healthz").map_err(|_| invalid())?;
        let actions_next_url = base.join("api/v1/actions/next").map_err(|_| invalid())?;
        // 끝의 `/`가 있어야 `join`이 `actions/` **안으로** 붙습니다.
        let actions_url = base.join("api/v1/actions/").map_err(|_| invalid())?;
        let usage_url = base.join("api/v1/usage").map_err(|_| invalid())?;
        let http = reqwest::Client::builder()
            .user_agent(format!(
                "ccwatch-agent/{}",
                ccwatch_core::version::FULL_VERSION
            ))
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(AgentError::Client)?;
        Ok(Self {
            http,
            ingest_url,
            heartbeat_url,
            health_url,
            actions_next_url,
            actions_url,
            usage_url,
            token,
        })
    }

    /// 허브가 살아 있는지 묻습니다(`GET <hub>/healthz`). 2xx일 때만 `Ok`입니다.
    ///
    /// 이 끝점에는 토큰이 필요 없어 보내지 않습니다. `ccwatch agent --check`가
    /// 하트비트보다 먼저 부릅니다. 닿지 않았다는 것과 토큰이 거절됐다는 것을 나눠
    /// 알리기 위해서입니다.
    pub async fn health(&self) -> Result<(), HttpFailure> {
        let response = self.http.get(self.health_url.clone()).send().await?;
        let status = response.status();
        if status.is_success() {
            Ok(())
        } else {
            Err(HttpFailure::Status(status))
        }
    }

    /// 이벤트 묶음을 보냅니다. `body`는 `{"host":…,"events":[…]}` JSON입니다.
    ///
    /// 2xx일 때만 `Ok`입니다. 그때 허브는 묶음을 저장했습니다.
    pub async fn ingest(&self, body: String) -> Result<IngestResponse, HttpFailure> {
        let response = self.post_body(&self.ingest_url, body).await?;
        Self::decode(response).await
    }

    /// 토큰 사용량 묶음을 보냅니다(M8). `body`는 `{"host":…,"rows":[…]}` JSON입니다.
    ///
    /// 인증은 ingest와 같습니다(기기 토큰). 2xx일 때만 `Ok`입니다. 그때 허브는 행을
    /// 저장했고, 이미 있던 묶음은 덮어썼습니다. 그래서 같은 본문을 다시 보내도
    /// 안전합니다.
    pub async fn usage(&self, body: String) -> Result<UsageResponse, HttpFailure> {
        let response = self.post_body(&self.usage_url, body).await?;
        Self::decode(response).await
    }

    /// JSON 글 본문 하나를 기기 토큰과 함께 `url`로 보냅니다.
    async fn post_body(&self, url: &Url, body: String) -> Result<reqwest::Response, HttpFailure> {
        self.http
            .post(url.clone())
            .bearer_auth(&self.token)
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(HttpFailure::Transport)
    }

    /// 하트비트를 보냅니다. 2xx일 때만 `Ok`입니다.
    pub async fn heartbeat(&self, heartbeat: &Heartbeat) -> Result<HeartbeatResponse, HttpFailure> {
        let response = self
            .http
            .post(self.heartbeat_url.clone())
            .bearer_auth(&self.token)
            .json(heartbeat)
            .send()
            .await?;
        Self::decode(response).await
    }

    /// 허브에 이 기기가 받을 원격 조작이 있는지 묻습니다(long-poll).
    ///
    /// 없으면 허브가 `wait_secs`초까지 기다렸다가 204로 답하고, 그때는 `Ok(None)`입니다.
    /// 있으면 허브가 그 조작을 `delivered`로 적은 뒤 200으로 주고, 그때는
    /// `Ok(Some(조작))`입니다. 조작을 받은 뒤에는 반드시 [`HubClient::report_action`]으로
    /// 결과를 보고해야 합니다.
    ///
    /// 이 요청 하나의 상한은 `wait_secs`에 [`REQUEST_TIMEOUT`]을 더한 것입니다. 허브가
    /// 기다리는 동안 클라이언트가 먼저 포기하면, 허브는 이미 전달한 조작의 결과를
    /// 영영 받지 못합니다.
    pub async fn next_action(&self, wait_secs: u64) -> Result<Option<AgentAction>, HttpFailure> {
        let mut url = self.actions_next_url.clone();
        url.query_pairs_mut()
            .append_pair("wait", &wait_secs.to_string());
        let response = self
            .http
            .get(url)
            .bearer_auth(&self.token)
            .timeout(REQUEST_TIMEOUT + Duration::from_secs(wait_secs))
            .send()
            .await?;
        let status = response.status();
        if status == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        Self::decode(response).await.map(Some)
    }

    /// 원격 조작의 결과를 보고합니다. 2xx일 때만 `Ok`입니다.
    ///
    /// `action_id`는 UUID 모양이어야 합니다. 그 값은 보고 주소의 한 조각으로 들어가므로
    /// 다른 글자가 섞이면 보내지 않습니다.
    pub async fn report_action(
        &self,
        action_id: &str,
        result: &ActionResult,
    ) -> Result<(), HttpFailure> {
        if !ccwatch_core::wire::is_uuid_form(action_id) {
            // 허브가 준 id가 아니거나 깨진 응답입니다. 보고할 주소를 만들지 않습니다.
            return Err(HttpFailure::Status(StatusCode::NOT_FOUND));
        }
        let url = self
            .actions_url
            .join(&format!("{action_id}/result"))
            .map_err(|_| HttpFailure::Status(StatusCode::NOT_FOUND))?;
        let response = self
            .http
            .post(url)
            .bearer_auth(&self.token)
            .json(result)
            .send()
            .await?;
        // 허브는 받은 행(화면용 JSON)으로 답합니다. 기기는 상태 코드만 봅니다. 본문을
        // 읽지 않으면 연결을 다시 쓸 수 있어 그대로 둡니다.
        if response.status().is_success() {
            Ok(())
        } else {
            Err(HttpFailure::Status(response.status()))
        }
    }

    /// 상태를 확인하고 2xx면 본문을 해석합니다.
    async fn decode<T: DeserializeOwned>(response: reqwest::Response) -> Result<T, HttpFailure> {
        let status = response.status();
        if !status.is_success() {
            return Err(HttpFailure::Status(status));
        }
        response.json::<T>().await.map_err(HttpFailure::Transport)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `HubClient::new`가 만든 주소들입니다.
    fn urls(hub_url: &str) -> (String, String) {
        let client = HubClient::new(hub_url, "secret-token".to_owned()).expect("a valid hub URL");
        (
            client.ingest_url.to_string(),
            client.heartbeat_url.to_string(),
        )
    }

    #[test]
    fn endpoints_sit_under_the_hub_url() {
        assert_eq!(
            urls("https://ccwatch-hub.example.ts.net"),
            (
                "https://ccwatch-hub.example.ts.net/api/v1/ingest".to_owned(),
                "https://ccwatch-hub.example.ts.net/api/v1/heartbeat".to_owned(),
            )
        );
        // 끝의 slash는 있어도 없어도 같습니다.
        assert_eq!(urls("https://hub.example/"), urls("https://hub.example"));
        assert_eq!(
            urls("http://127.0.0.1:7878"),
            (
                "http://127.0.0.1:7878/api/v1/ingest".to_owned(),
                "http://127.0.0.1:7878/api/v1/heartbeat".to_owned(),
            )
        );
        // 역방향 프록시의 경로 접두사 아래에도 둘 수 있습니다.
        assert_eq!(
            urls("https://example.ts.net/ccwatch").0,
            "https://example.ts.net/ccwatch/api/v1/ingest"
        );
        assert_eq!(
            urls("https://example.ts.net/ccwatch/").0,
            "https://example.ts.net/ccwatch/api/v1/ingest"
        );
    }

    #[test]
    fn the_health_url_sits_at_the_hub_root_next_to_the_others() {
        let client =
            HubClient::new("https://hub.example/prefix/", "t".to_owned()).expect("a valid hub URL");
        assert_eq!(
            client.health_url.as_str(),
            "https://hub.example/prefix/healthz"
        );
        let client =
            HubClient::new("http://127.0.0.1:7878", "t".to_owned()).expect("a valid hub URL");
        assert_eq!(client.health_url.as_str(), "http://127.0.0.1:7878/healthz");
    }

    #[tokio::test]
    async fn an_unreachable_hub_is_a_transport_failure_for_health() {
        // 아무것도 듣지 않는 루프백 포트입니다. 상태 코드가 없으니 "닿지 않았다"입니다.
        let client = HubClient::new("http://127.0.0.1:9", "t".to_owned()).expect("a valid hub URL");
        let failure = client.health().await.expect_err("nothing listens there");
        assert_eq!(failure.status(), None, "{failure}");
        assert!(!failure.is_final(), "{failure}");
    }

    #[test]
    fn action_endpoints_sit_next_to_the_others() {
        let client =
            HubClient::new("https://hub.example/prefix", "t".to_owned()).expect("a valid hub URL");
        assert_eq!(
            client.actions_next_url.as_str(),
            "https://hub.example/prefix/api/v1/actions/next"
        );
        assert_eq!(
            client.actions_url.as_str(),
            "https://hub.example/prefix/api/v1/actions/"
        );
        // 결과 보고 주소는 `<id>/result`가 `actions/` 안에 붙습니다. 접두사 경로를
        // 덮어쓰지 않습니다.
        let id = "0f0f0f0f-1111-4222-8333-444444444444";
        assert_eq!(
            client
                .actions_url
                .join(&format!("{id}/result"))
                .expect("a url")
                .as_str(),
            format!("https://hub.example/prefix/api/v1/actions/{id}/result")
        );
        // 클라이언트는 복제할 수 있어서 배송과 원격 조작 루프가 같은 토큰을 씁니다.
        let copy = client.clone();
        assert_eq!(copy.token, "t");
        // 사용량(M8) 끝점도 같은 자리에 있습니다.
        assert_eq!(
            copy.usage_url.as_str(),
            "https://hub.example/prefix/api/v1/usage"
        );
        let debug = format!("{copy:?}");
        assert!(debug.contains("<redacted>"), "{debug}");
        assert!(
            !debug.contains("actions"),
            "the Debug output lists no action URLs: {debug}"
        );
    }

    #[tokio::test]
    async fn a_result_for_an_id_that_is_not_a_uuid_is_never_sent() {
        // 주소의 한 조각으로 들어가는 글자라, UUID 모양이 아니면 요청 자체를 만들지
        // 않습니다. 네트워크는 쓰지 않고 거절합니다.
        let client = HubClient::new("http://127.0.0.1:9", "t".to_owned()).expect("a valid hub URL");
        let result = ccwatch_core::wire::ActionResult::succeeded("done");
        for bad in ["", "../../x", "abc", "0f0f0f0f-1111-4222-8333-44444444444"] {
            let failure = client
                .report_action(bad, &result)
                .await
                .expect_err("must not be sent");
            assert_eq!(failure.status(), Some(StatusCode::NOT_FOUND), "{bad:?}");
            assert!(failure.is_final());
        }
    }

    #[test]
    fn urls_that_are_not_an_http_origin_are_rejected() {
        for bad in [
            "",
            "ccwatch-hub.example.ts.net",
            "ftp://hub.example",
            "file:///etc/passwd",
            "https://hub.example?x=1",
            "https://hub.example#frag",
            "not a url",
        ] {
            let err = HubClient::new(bad, "t".to_owned()).expect_err("must be rejected");
            let AgentError::InvalidHubUrl(url) = &err else {
                panic!("{bad:?} was rejected for the wrong reason: {err:?}");
            };
            assert_eq!(url, bad);
        }
    }

    #[test]
    fn the_token_never_appears_in_debug_output_or_errors() {
        let client = HubClient::new("https://hub.example", "SECRETTOKENVALUE".to_owned())
            .expect("a valid hub URL");
        let debug = format!("{client:?}");
        assert!(debug.contains("<redacted>"), "{debug}");
        assert!(!debug.contains("SECRETTOKENVALUE"), "{debug}");
        let failure = HttpFailure::Status(StatusCode::UNAUTHORIZED);
        assert!(!failure.to_string().contains("SECRETTOKENVALUE"));
        assert!(failure.advice().contains("token"));
    }

    #[test]
    fn advice_names_the_cause_for_each_status() {
        let forbidden = HttpFailure::Status(StatusCode::FORBIDDEN);
        assert!(
            forbidden.advice().contains("host name"),
            "{}",
            forbidden.advice()
        );
        let large = HttpFailure::Status(StatusCode::PAYLOAD_TOO_LARGE);
        assert!(large.advice().contains("bug"));
        let server = HttpFailure::Status(StatusCode::SERVICE_UNAVAILABLE);
        assert!(server.advice().contains("right now"));
    }

    #[test]
    fn failures_are_final_only_for_client_errors() {
        // 4xx는 다시 보내도 같습니다. 네트워크 오류와 5xx는 다시 보냅니다.
        for status in [
            StatusCode::BAD_REQUEST,
            StatusCode::UNAUTHORIZED,
            StatusCode::FORBIDDEN,
            StatusCode::NOT_FOUND,
            StatusCode::CONFLICT,
            StatusCode::PAYLOAD_TOO_LARGE,
        ] {
            let failure = HttpFailure::Status(status);
            assert!(failure.is_final(), "{status}");
            assert_eq!(failure.status(), Some(status));
        }
        for status in [
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::BAD_GATEWAY,
            StatusCode::SERVICE_UNAVAILABLE,
            StatusCode::NO_CONTENT,
        ] {
            let failure = HttpFailure::Status(status);
            assert!(!failure.is_final(), "{status}");
        }
    }

    #[test]
    fn http_timeouts_are_bounded() {
        // 상수가 0이 아니고 연결보다 요청이 길어야 종료 보장이 있습니다.
        assert!(CONNECT_TIMEOUT > Duration::ZERO);
        assert!(REQUEST_TIMEOUT > CONNECT_TIMEOUT);
        assert!(
            REQUEST_TIMEOUT <= Duration::from_secs(60),
            "{REQUEST_TIMEOUT:?}"
        );
        // long-poll(25초)은 요청 상한을 넘지 않습니다. 그 요청만 상한을 더 늘립니다.
        assert!(ccwatch_core::wire::ACTION_POLL_WAIT_SECS < REQUEST_TIMEOUT.as_secs());
    }
}
