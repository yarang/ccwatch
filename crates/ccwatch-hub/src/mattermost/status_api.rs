//! Mattermost REST API 호출 (docs/tasks/m5-2.md §5, docs/tasks/m5-3.md §5,
//! docs/tasks/m5-4.md §1).
//!
//! 고정 상태 글을 올리고 고치고, 버튼에 대화상자를 열고, 채널에 글을 올리고, 사용자
//! 프로필에서 시간대를 읽습니다. 호출은 [`StatusApi`] trait 뒤에 있습니다. 운영은
//! [`MattermostApi`]가 reqwest로 부르고, 시험은 가짜 구현으로 바꿉니다.
//!
//! ```text
//! PUT  /api/v4/posts/{post_id}/patch   {"message": "…"}                 200 → 끝
//! POST /api/v4/posts                   {"channel_id": "…", "message": "…"} 201 → {"id": "…"}
//! POST /api/v4/posts/{post_id}/pin                                       글을 고정합니다
//! POST /api/v4/actions/dialogs/open    {"trigger_id": "…", "dialog": {…}} 200 → 대화상자가 열림
//! GET  /api/v4/users/{user_id}                                          200 → 프로필(시간대)
//! ```
//!
//! # 비밀
//!
//! 봇 토큰은 `Authorization: Bearer` 머리글로만 나갑니다. 알림 `sink`와 같은 세 가지를
//! 지킵니다.
//!
//! 1. [`MattermostApi`]의 `Debug`는 토큰을 보여 주지 않습니다.
//! 2. reqwest의 오류는 글자로 바꾸지 않습니다. 오류 메시지에는 요청 주소가 그대로 들어
//!    있습니다. 대신 [`SendFailure`]로 *종류*만 남깁니다.
//! 3. 토큰이 든 값은 로그 매크로에 넘기지 않습니다.

use std::fmt;
use std::time::Duration;

use futures_util::future::BoxFuture;
use reqwest::Client;
use reqwest::Method;
use reqwest::StatusCode;
use reqwest::Url;
use serde_json::Value;
use serde_json::json;

use crate::error::HubError;
use crate::notify::sink::SEND_TIMEOUT;
use crate::notify::sink::SendFailure;

/// Mattermost 요청 하나가 끝나야 하는 시간입니다(§5: 10초). 알림 보내기와 같습니다.
pub(crate) const API_TIMEOUT: Duration = SEND_TIMEOUT;

/// 사용자 프로필을 읽는 요청이 끝나야 하는 시간입니다(M5 4단계 §1: 3초).
///
/// 슬래시 명령의 응답은 10초 안에 끝나야 합니다. 프로필은 글의 시각을 적는 데만 쓰이고
/// 알 수 없으면 대체 시간대로 답하면 되므로, 다른 호출보다 짧게 기다립니다.
pub(crate) const USER_TIMEOUT: Duration = Duration::from_secs(3);

/// 글 id로 쓸 수 있는 최대 길이입니다. Mattermost의 id는 26자입니다.
const MAX_ID_CHARS: usize = 64;

/// 저장된 글을 고친 결과입니다 (§5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Patch {
    /// 고쳤습니다(2xx).
    Updated,
    /// 글이 지워졌거나 쓸 수 없습니다(404·403·400). 새로 만들어야 합니다.
    ///
    /// 실패가 아닙니다. 글이 없다는 사실을 알린 것이므로 다시 시도하지 않고 바로 새
    /// 글을 올립니다.
    Gone,
}

/// 고정 상태 글 갱신 한 번이 실패한 이유입니다.
///
/// 주소·토큰이 들어가지 않는 종류만 남습니다. 로그는 [`Failure::describe`]만 씁니다.
#[derive(Debug)]
pub(crate) enum Failure {
    /// Mattermost가 기대한 상태로 답하지 않았거나 요청이 닿지 않았습니다.
    Http(SendFailure),
    /// 응답이 기대한 모양이 아닙니다(JSON이 아니거나, 만든 글에 쓸 수 있는 `id`가
    /// 없거나). 이유입니다.
    Unreadable(&'static str),
    /// 저장소(세션 목록·`kv`)를 읽거나 쓰지 못했습니다.
    Store(HubError),
}

impl Failure {
    /// 주소와 토큰이 들어 있지 않은 실패의 설명입니다. 로그는 이것만 씁니다.
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Http(failure) => failure.describe(),
            Self::Unreadable(reason) => {
                format!("unreadable response from Mattermost ({reason})")
            }
            Self::Store(err) => format!("database: {err}"),
        }
    }

    /// 봇 토큰이 맞지 않아 Mattermost가 거절한 것인지입니다(401).
    pub(crate) fn is_unauthorized(&self) -> bool {
        matches!(
            self,
            Self::Http(SendFailure::Status(StatusCode::UNAUTHORIZED))
        )
    }

    /// 사용자에게 보일 실패의 종류입니다. 상태 코드는 번호만(`HTTP 403`), 그 밖은
    /// [`Self::describe`]와 같습니다(`timeout`, `connection failed`…). 주소와 토큰은
    /// 들어가지 않습니다.
    pub(crate) fn kind(&self) -> String {
        match self {
            Self::Http(SendFailure::Status(code)) => format!("HTTP {}", code.as_u16()),
            other => other.describe(),
        }
    }
}

impl From<reqwest::Error> for Failure {
    /// reqwest의 오류 메시지에는 요청 주소가 들어 있습니다. 종류만 옮깁니다.
    fn from(err: reqwest::Error) -> Self {
        Self::Http(SendFailure::from(err))
    }
}

/// Mattermost REST API 호출입니다. 어느 호출이든 요청마다 상한이 있습니다
/// ([`API_TIMEOUT`]).
///
/// 메서드는 미리 boxed future를 돌려줍니다. 그래야 trait 객체(`dyn StatusApi`)로 들고
/// 있을 수 있고, 핸들러가 운영의 [`MattermostApi`] 대신 시험의 가짜를 씁니다. future는
/// 인자와 `self`를 빌려 쓰므로 그 수명(`'a`)으로 묶입니다.
pub(crate) trait StatusApi: Send + Sync + 'static {
    /// 글 `post_id`의 본문을 `message`로 바꿉니다. 글이 지워졌거나 쓸 수 없으면
    /// [`Patch::Gone`]입니다(실패가 아닙니다).
    fn patch<'a>(
        &'a self,
        post_id: &'a str,
        message: &'a str,
    ) -> BoxFuture<'a, Result<Patch, Failure>>;

    /// 채널 `channel_id`에 글을 올리고 새 글의 id를 돌려줍니다. 고정 상태 글과, 대화상자로
    /// 받은 원격 조작을 알리는 일반 글(M5 3단계 §4.2)에 씁니다.
    fn create<'a>(
        &'a self,
        channel_id: &'a str,
        message: &'a str,
    ) -> BoxFuture<'a, Result<String, Failure>>;

    /// 글 `post_id`를 고정합니다.
    fn pin<'a>(&'a self, post_id: &'a str) -> BoxFuture<'a, Result<(), Failure>>;

    /// 대화상자를 엽니다 (M5 3단계 §4.1-5). `request`가
    /// `POST /api/v4/actions/dialogs/open`에 그대로 들어갑니다. 2xx면 열린 것입니다.
    fn open_dialog<'a>(&'a self, request: &'a Value) -> BoxFuture<'a, Result<(), Failure>>;

    /// 사용자 `user_id`의 프로필(`GET /api/v4/users/{user_id}`)에 적힌 시간대입니다
    /// (M5 4단계 §1). IANA 이름이고, 프로필에 시간대가 없거나 읽을 수 없으면 `None`입니다.
    /// 호출이 실패하면 오류입니다. 이 요청만 [`USER_TIMEOUT`] 안에 끝내야 합니다.
    /// `user_id`는 [`is_user_id`]의 모양이어야 합니다(경로에 들어갑니다).
    fn user_timezone<'a>(
        &'a self,
        user_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, Failure>>;
}

/// Mattermost가 id로 쓰는 모양입니다: 1~64자의 영숫자. Mattermost의 id는 26자입니다.
///
/// id는 요청 경로에 들어가므로, 이 모양이 아니면 요청에 쓰지 않습니다. `/`·`?`·`..`가
/// 섞이면 다른 끝점을 부르게 됩니다.
fn is_mattermost_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_ID_CHARS
        && text.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Mattermost 글 id로 쓸 수 있는 모양입니다: 1~64자의 영숫자.
///
/// id는 경로(`/api/v4/posts/{id}/patch`)에 들어가므로, 서버가 돌려주거나 저장소에
/// 남은 값이 이 모양이 아니면 쓰지 않습니다. `/`·`?`·`..`가 섞이면 다른 끝점을
/// 부르게 됩니다.
pub(crate) fn is_post_id(text: &str) -> bool {
    is_mattermost_id(text)
}

/// Mattermost 사용자 id로 쓸 수 있는 모양입니다: 1~64자의 영숫자.
///
/// 사용자 id는 프로필을 읽는 경로(`/api/v4/users/{id}`)에 들어가므로 글 id와 같은
/// 규칙을 씁니다. 설정의 `allowed_user_ids`에 든 값만 요청에 쓰입니다.
pub(crate) fn is_user_id(text: &str) -> bool {
    is_mattermost_id(text)
}

/// 고정 상태 글을 올릴 때 쓰는 HTTP 클라이언트입니다.
///
/// 알림 sink와 같은 요청 상한([`API_TIMEOUT`])을 쓰고 리다이렉트는 **따라가지
/// 않습니다.** 글을 고치는 요청이 다른 곳으로 넘겨지면 봇 토큰을 실은 채 모르는
/// 주소로 보내게 됩니다. 3xx는 그대로 실패로 남습니다.
pub(crate) fn client() -> Result<Client, SendFailure> {
    reqwest::Client::builder()
        .timeout(API_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(SendFailure::from)
}

/// reqwest로 Mattermost REST API를 부르는 [`StatusApi`]입니다.
pub(crate) struct MattermostApi {
    http: Client,
    /// Mattermost 서버의 기본 주소입니다. 경로가 `/`로 끝나서 `join`으로 끝점을 만듭니다.
    api_url: Url,
    /// 봇의 개인 액세스 토큰입니다. **비밀입니다.**
    bot_token: String,
}

impl fmt::Debug for MattermostApi {
    /// 봇 토큰은 보이지 않습니다.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MattermostApi")
            .field("api_url", &self.api_url.as_str())
            .field("bot_token", &"<redacted>")
            .finish()
    }
}

impl MattermostApi {
    /// 이미 읽은 봇 토큰으로 만듭니다. `api_url`은 경로가 `/`로 끝나는 기본 주소입니다.
    pub(crate) fn new(http: Client, api_url: Url, bot_token: String) -> Self {
        Self {
            http,
            api_url,
            bot_token,
        }
    }

    /// `path` 끝점에 보낼 인증된 요청입니다. 주소가 만들어지지 않으면 요청 자체가
    /// 못 쓰는 것입니다.
    fn request(&self, method: Method, path: &str) -> Result<reqwest::RequestBuilder, Failure> {
        let url = self
            .api_url
            .join(path)
            .map_err(|_| Failure::Http(SendFailure::Builder))?;
        Ok(self.http.request(method, url).bearer_auth(&self.bot_token))
    }
}

/// 2xx만 성공입니다. 리다이렉트를 따르지 않으므로 끝난 3xx도 받지 않습니다.
fn accepted(status: StatusCode) -> Result<(), Failure> {
    if status.is_success() {
        Ok(())
    } else {
        Err(Failure::Http(SendFailure::Status(status)))
    }
}

impl StatusApi for MattermostApi {
    fn patch<'a>(
        &'a self,
        post_id: &'a str,
        message: &'a str,
    ) -> BoxFuture<'a, Result<Patch, Failure>> {
        Box::pin(async move {
            let response = self
                .request(Method::PUT, &format!("api/v4/posts/{post_id}/patch"))?
                .json(&json!({ "message": message }))
                .send()
                .await
                .map_err(Failure::from)?;
            match response.status() {
                // 지워졌거나(404), 봇이 아니거나 쓸 수 없는 글이거나(403), 본문이 받아져
                // 않는 경우(400)입니다. 어느 쪽이든 새 글을 올리는 길로 갑니다.
                StatusCode::NOT_FOUND | StatusCode::FORBIDDEN | StatusCode::BAD_REQUEST => {
                    Ok(Patch::Gone)
                }
                status => accepted(status).map(|()| Patch::Updated),
            }
        })
    }

    fn create<'a>(
        &'a self,
        channel_id: &'a str,
        message: &'a str,
    ) -> BoxFuture<'a, Result<String, Failure>> {
        Box::pin(async move {
            let response = self
                .request(Method::POST, "api/v4/posts")?
                .json(&json!({ "channel_id": channel_id, "message": message }))
                .send()
                .await
                .map_err(Failure::from)?;
            let status = response.status();
            if status != StatusCode::CREATED {
                return Err(Failure::Http(SendFailure::Status(status)));
            }
            let post: Value = response.json().await.map_err(Failure::from)?;
            match post["id"].as_str().filter(|id| is_post_id(id)) {
                Some(id) => Ok(id.to_owned()),
                None => Err(Failure::Unreadable("the created post has no usable `id`")),
            }
        })
    }

    fn pin<'a>(&'a self, post_id: &'a str) -> BoxFuture<'a, Result<(), Failure>> {
        Box::pin(async move {
            let response = self
                .request(Method::POST, &format!("api/v4/posts/{post_id}/pin"))?
                .send()
                .await
                .map_err(Failure::from)?;
            accepted(response.status())
        })
    }

    fn open_dialog<'a>(&'a self, request: &'a Value) -> BoxFuture<'a, Result<(), Failure>> {
        Box::pin(async move {
            let response = self
                .request(Method::POST, "api/v4/actions/dialogs/open")?
                .json(request)
                .send()
                .await
                .map_err(Failure::from)?;
            // 응답 본문은 읽지 않습니다. 상태 코드만으로 열렸는지 알 수 있습니다.
            accepted(response.status())
        })
    }

    fn user_timezone<'a>(
        &'a self,
        user_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, Failure>> {
        Box::pin(async move {
            let response = self
                .request(Method::GET, &format!("api/v4/users/{user_id}"))?
                // 이 요청만 클라이언트의 상한(10초)보다 짧게 기다립니다.
                .timeout(USER_TIMEOUT)
                .send()
                .await
                .map_err(Failure::from)?;
            let status = response.status();
            if status != StatusCode::OK {
                return Err(Failure::Http(SendFailure::Status(status)));
            }
            let profile: Value = response.json().await.map_err(Failure::from)?;
            // 프로필에서 무엇을 읽을지는 순수 함수가 정합니다(`timezone`).
            Ok(super::timezone::profile_timezone(&profile).map(str::to_owned))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_alphanumeric_ids_may_enter_a_path() {
        for good in [
            "chan01example0000000000001",
            "a",
            "ABC019",
            &"a".repeat(MAX_ID_CHARS),
        ] {
            assert!(is_post_id(good), "{good:?}");
            assert!(is_user_id(good), "{good:?}");
        }
        for bad in [
            "",
            " ",
            "abc/def",
            "abc?x=1",
            "..",
            "abc#pin",
            "글id",
            "abc\u{0}",
            &"a".repeat(MAX_ID_CHARS + 1),
        ] {
            assert!(!is_post_id(bad), "{bad:?}");
            assert!(!is_user_id(bad), "{bad:?}");
        }
        assert_eq!(MAX_ID_CHARS, 64);
    }

    #[test]
    fn failures_are_described_without_an_address_or_a_token() {
        for (failure, needle) in [
            (
                Failure::Http(SendFailure::Status(StatusCode::UNAUTHORIZED)),
                "HTTP 401",
            ),
            (Failure::Http(SendFailure::Timeout), "timeout"),
            (Failure::Http(SendFailure::Connect), "connection"),
            (
                Failure::Unreadable("no usable `id`"),
                "unreadable response from Mattermost (no usable `id`)",
            ),
        ] {
            let text = failure.describe();
            assert!(text.contains(needle), "{failure:?} -> {text}");
            assert!(!text.contains("://"), "{text}");
        }
        let stored = Failure::Store(HubError::TaskPanicked);
        assert_eq!(stored.describe(), "database: a background task panicked");
        // 401만 "토큰이 맞지 않습니다"입니다.
        assert!(Failure::Http(SendFailure::Status(StatusCode::UNAUTHORIZED)).is_unauthorized());
        for other in [
            Failure::Http(SendFailure::Status(StatusCode::FORBIDDEN)),
            Failure::Http(SendFailure::Timeout),
            Failure::Unreadable("x"),
            Failure::Store(HubError::TaskPanicked),
        ] {
            assert!(!other.is_unauthorized(), "{other:?}");
        }
    }

    #[test]
    fn the_kind_of_a_failure_is_its_status_number_or_its_description() {
        assert_eq!(
            Failure::Http(SendFailure::Status(StatusCode::FORBIDDEN)).kind(),
            "HTTP 403"
        );
        assert_eq!(
            Failure::Http(SendFailure::Status(StatusCode::INTERNAL_SERVER_ERROR)).kind(),
            "HTTP 500"
        );
        assert_eq!(Failure::Http(SendFailure::Timeout).kind(), "timeout");
        assert_eq!(
            Failure::Http(SendFailure::Connect).kind(),
            "connection failed"
        );
        assert_eq!(
            Failure::Unreadable("no usable `id`").kind(),
            "unreadable response from Mattermost (no usable `id`)"
        );
        assert_eq!(
            Failure::Store(HubError::TaskPanicked).kind(),
            "database: a background task panicked"
        );
        for failure in [
            Failure::Http(SendFailure::Status(StatusCode::FORBIDDEN)),
            Failure::Http(SendFailure::Timeout),
            Failure::Unreadable("x"),
        ] {
            assert!(!failure.kind().contains("://"), "{}", failure.kind());
        }
    }

    #[test]
    fn the_client_is_built_with_the_shared_timeout() {
        assert_eq!(API_TIMEOUT, Duration::from_secs(10));
        assert_eq!(API_TIMEOUT, SEND_TIMEOUT);
        // 사용자 프로필은 3초까지만 기다립니다. 끝점의 상한(10초) 안에 답해야 합니다.
        assert_eq!(USER_TIMEOUT, Duration::from_secs(3));
        assert!(
            USER_TIMEOUT < API_TIMEOUT,
            "reading a time zone must give up before the request's own cap"
        );
        assert!(
            client().is_ok(),
            "the client has a fixed, valid configuration"
        );
    }

    #[test]
    fn the_api_never_shows_its_token() {
        let api = MattermostApi::new(
            client().expect("a client"),
            Url::parse("http://127.0.0.1:8065/").expect("a base URL"),
            "mm_SECRET-BOT-TOKEN".to_owned(),
        );
        let shown = format!("{api:?}");
        assert!(shown.contains("http://127.0.0.1:8065/"), "{shown}");
        assert!(shown.contains("bot_token: \"<redacted>\""), "{shown}");
        assert!(!shown.contains("SECRET"), "{shown}");
    }
}
