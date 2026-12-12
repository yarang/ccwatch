//! 알림을 받아 갈 곳(sink) 하나의 HTTP 전송 (docs/tasks/m2.md §5).
//!
//! 두 종류가 있습니다.
//!
//! - **ntfy**: `POST <url>`에 `Title`·`Priority`·`Tags`·`Click` 헤더를 실고 본문은
//!   글 그대로입니다. `token_file`이 있으면 `Authorization: Bearer …`도 싣습니다.
//! - **webhook**: Mattermost/Slack 호환 수신 웹훅입니다. `POST <url>`에
//!   `{"text": "…", "username": "…"}` JSON을 보냅니다. `username`은 글을 올리는
//!   이름이고 sink마다 정합니다. 주소 자체가 비밀이라 설정에는 경로로만 적습니다.
//!   `mattermost_actions`를 켠 webhook은 본문에 Mattermost 버튼(`attachments`)을 더합니다
//!   (docs/tasks/m5-3.md §3.2). 글은 그대로입니다.
//!
//! # 비밀을 지키는 법
//!
//! webhook의 주소와 ntfy의 토큰은 **어디에도 적히면 안 됩니다.** 그래서 이 모듈은
//! 세 가지를 지킵니다.
//!
//! 1. [`Sink`]의 `Debug`는 종류와 토큰 유무만 보여 줍니다.
//! 2. reqwest의 오류는 절대 글자로 바꾸지 않습니다. reqwest의 오류 메시지에는
//!    요청 주소가 그대로 들어 있습니다. 대신 [`SendFailure`]로 *종류*만 남깁니다.
//! 3. 주소가 들어간 값은 로그 매크로에 넘기지 않습니다.

use std::fmt;
use std::time::Duration;

use base64::Engine;
use reqwest::Client;
use reqwest::StatusCode;
use reqwest::Url;
use reqwest::header::CONTENT_TYPE;
use serde_json::Value;
use serde_json::json;

/// 알림 한 건을 보내는 데 기다리는 최대 시간입니다(명세: 10초).
pub const SEND_TIMEOUT: Duration = Duration::from_secs(10);

/// ntfy의 `Priority` 값입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    /// 죽음·오류·승인 대기입니다.
    High,
    /// 기기 끊김과 요약입니다.
    Default,
    /// 기기 다시 연결됨입니다.
    Low,
}

impl Priority {
    /// ntfy 헤더에 들어가는 글자입니다.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Default => "default",
            Self::Low => "low",
        }
    }
}

/// 지금 보낼 메시지 한 건입니다.
#[derive(Debug, PartialEq, Eq)]
pub struct Outgoing<'a> {
    /// 첫 줄(제목)입니다.
    pub title: &'a str,
    /// 제목을 포함한 글 전체입니다.
    pub text: &'a str,
    /// ntfy의 `Priority`입니다.
    pub priority: Priority,
    /// ntfy의 `Tags`입니다. 없으면 헤더도 없습니다.
    pub tags: Option<&'a str>,
    /// ntfy의 `Click`입니다. 상세 화면 주소가 설정돼 있을 때만 있습니다.
    pub click: Option<&'a str>,
    /// Mattermost webhook에만 다는 버튼들입니다(`attachments[0].actions[]`,
    /// docs/tasks/m5-3.md §3.2). `mattermost_actions`를 켠 webhook sink만 씁니다.
    /// 없거나 비어 있으면 본문에 `attachments`가 없습니다.
    pub actions: Option<&'a [Value]>,
}

/// 알림을 받아 갈 곳 하나입니다. 주소와 토큰은 비밀입니다.
pub enum Sink {
    /// ntfy 서버입니다. `token`은 `Authorization: Bearer`로 싣습니다.
    Ntfy {
        /// ntfy 주소입니다.
        url: Url,
        /// `token_file`에서 읽은 토큰입니다.
        token: Option<String>,
    },
    /// Mattermost/Slack 호환 수신 웹훅입니다.
    Webhook {
        /// 웹훅 주소입니다. 주소 자체가 비밀입니다.
        url: Url,
        /// 글을 올리는 이름입니다. 본문의 `username`으로 나갑니다.
        username: String,
        /// Mattermost 글에 kill·resume 버튼을 담는지입니다(`mattermost_actions`).
        /// 켜져 있어도 버튼이 만들어진 알림에만 답니다.
        mattermost_actions: bool,
    },
}

impl fmt::Debug for Sink {
    /// 주소와 토큰은 보여 주지 않습니다. 종류와 토큰의 유무만 보입니다.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ntfy { url: _, token } => f
                .debug_struct("Ntfy")
                .field("url", &"<redacted>")
                .field("token", &token.as_ref().map(|_| "<redacted>"))
                .finish(),
            Self::Webhook { url: _, .. } => f
                .debug_struct("Webhook")
                .field("url", &"<redacted>")
                .finish(),
        }
    }
}

impl Sink {
    /// ntfy sink를 만듭니다. 주소는 이미 검사된 것입니다.
    pub fn ntfy(url: Url, token: Option<String>) -> Self {
        Self::Ntfy { url, token }
    }

    /// webhook sink를 만듭니다. 주소는 이미 검사된 것입니다. `username`은 글을
    /// 올리는 이름입니다. `mattermost_actions`가 참이면 버튼이 만들어진 알림의 본문에
    /// Mattermost 버튼을 담습니다.
    pub fn webhook(url: Url, username: String, mattermost_actions: bool) -> Self {
        Self::Webhook {
            url,
            username,
            mattermost_actions,
        }
    }

    /// 종류의 이름입니다(`hub.toml`의 `kind`).
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Ntfy { .. } => "ntfy",
            Self::Webhook { .. } => "webhook",
        }
    }

    /// 메시지 한 건을 보냅니다. 2xx면 성공이고, 아니면 실패의 종류입니다.
    pub async fn send(&self, http: &Client, message: &Outgoing<'_>) -> Result<(), SendFailure> {
        match self {
            Self::Ntfy { url, token } => {
                send_ntfy(http, url.clone(), token.as_deref(), message).await
            }
            Self::Webhook {
                url,
                username,
                mattermost_actions,
            } => send_webhook(http, url.clone(), username, *mattermost_actions, message).await,
        }
    }
}

/// ntfy에 메시지를 보냅니다.
async fn send_ntfy(
    http: &Client,
    url: Url,
    token: Option<&str>,
    message: &Outgoing<'_>,
) -> Result<(), SendFailure> {
    let mut request = http
        .post(url)
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .header("Title", title_header(message.title))
        .header("Priority", message.priority.as_str());
    if let Some(tags) = message.tags {
        request = request.header("Tags", tags);
    }
    if let Some(click) = message.click {
        request = request.header("Click", click);
    }
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request.body(message.text.to_owned()).send().await?;
    accepted(response.status())
}

/// webhook의 JSON 본문입니다: `{"text": "…", "username": "…"}`.
///
/// `mattermost_actions`를 켠 sink에 버튼이 있을 때만 `attachments`를 더합니다
/// (docs/tasks/m5-3.md §3.2). 글(`text`)은 버튼과 상관없이 그대로입니다. 버튼이 없을
/// 때의 본문은 키 둘뿐이라 버튼이 생기기 전과 글자까지 같습니다.
fn webhook_body(username: &str, message: &Outgoing<'_>, mattermost_actions: bool) -> Value {
    let mut body = json!({ "text": message.text, "username": username });
    if mattermost_actions
        && let Some(actions) = message.actions.filter(|actions| !actions.is_empty())
    {
        body["attachments"] = json!([{ "actions": actions }]);
    }
    body
}

/// webhook에 메시지를 보냅니다. 본문은 [`webhook_body`]입니다.
async fn send_webhook(
    http: &Client,
    url: Url,
    username: &str,
    mattermost_actions: bool,
    message: &Outgoing<'_>,
) -> Result<(), SendFailure> {
    let response = http
        .post(url)
        .json(&webhook_body(username, message, mattermost_actions))
        .send()
        .await?;
    accepted(response.status())
}

/// 2xx만 성공입니다. 리다이렉트를 따르지 않고 끝난 3xx도 받지 않습니다.
fn accepted(status: StatusCode) -> Result<(), SendFailure> {
    if status.is_success() {
        Ok(())
    } else {
        Err(SendFailure::Status(status))
    }
}

/// ntfy의 `Title` 헤더 값입니다.
///
/// 제목에 ASCII가 아닌 글자(한글, 기호)가 있으면 RFC 2047의 encoded-word
/// (`=?UTF-8?B?…?=`)로 감쌉니다. ntfy는 이 꼴을 풀어 제목으로 씁니다. ASCII만으로
/// 된 제목은 그대로 둡니다.
pub fn title_header(title: &str) -> String {
    if title.is_ascii() {
        return title.to_owned();
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(title.as_bytes());
    format!("=?UTF-8?B?{encoded}?=")
}

/// 한 번의 보내기가 실패한 *종류*입니다.
///
/// 상태 코드와 종류만 남습니다. reqwest의 오류에는 요청 주소가 들어 있어 webhook의
/// 비밀 주소가 새므로, 그 오류는 [`SendFailure::from`]에서 한 번 만나고 버립니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendFailure {
    /// 서버가 2xx가 아닌 상태로 답했습니다.
    Status(StatusCode),
    /// 시간을 넘겼습니다.
    Timeout,
    /// 연결을 맺지 못했습니다(서버가 꺼져 있거나 주소가 틀렸습니다).
    Connect,
    /// 요청을 보내지 못했습니다.
    Request,
    /// 응답을 읽지 못했습니다.
    Response,
    /// 요청 자체가 만들어지지 않았습니다(헤더 값이 올바르지 못합니다).
    Builder,
}

impl From<reqwest::Error> for SendFailure {
    fn from(err: reqwest::Error) -> Self {
        // 순서가 중요합니다. 연결 실패는 "요청 실패"이기도 합니다. 더 구체적인
        // 것부터 묻습니다.
        if err.is_timeout() {
            Self::Timeout
        } else if err.is_connect() {
            Self::Connect
        } else if err.is_builder() {
            Self::Builder
        } else if err.is_request() {
            Self::Request
        } else {
            Self::Response
        }
    }
}

impl SendFailure {
    /// 주소가 들어 있지 않은 실패의 설명입니다. `last_error` 열과 로그, 화면은
    /// 이것만 씁니다.
    pub fn describe(self) -> String {
        match self {
            Self::Status(code) => format!("HTTP {code}"),
            Self::Timeout => "timeout".to_owned(),
            Self::Connect => "connection failed".to_owned(),
            Self::Request => "request failed".to_owned(),
            Self::Response => "unreadable response".to_owned(),
            Self::Builder => "invalid request".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_titles_go_as_they_are() {
        assert_eq!(title_header("plain title"), "plain title");
        assert_eq!(title_header(""), "");
    }

    #[test]
    fn non_ascii_titles_are_rfc2047_words() {
        // `⚠ 승인 대기 6분 — mac-b`의 UTF-8 바이트를 base64로 쓴 encoded-word입니다.
        let title = "⚠ 승인 대기 6분 — mac-b";
        let header = title_header(title);
        assert!(
            header.starts_with("=?UTF-8?B?") && header.ends_with("?="),
            "{header}"
        );
        assert!(header.is_ascii(), "a header value must be ASCII: {header}");
        let body = header
            .strip_prefix("=?UTF-8?B?")
            .and_then(|rest| rest.strip_suffix("?="))
            .expect("an encoded word");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(body)
            .expect("base64");
        assert_eq!(String::from_utf8(decoded).expect("utf-8"), title);
    }

    #[test]
    fn failures_are_described_without_a_url() {
        assert_eq!(
            SendFailure::Status(StatusCode::INTERNAL_SERVER_ERROR).describe(),
            "HTTP 500 Internal Server Error"
        );
        for (failure, needle) in [
            (SendFailure::Timeout, "timeout"),
            (SendFailure::Connect, "connection"),
            (SendFailure::Request, "request"),
            (SendFailure::Response, "response"),
            (SendFailure::Builder, "request"),
        ] {
            let text = failure.describe();
            assert!(text.contains(needle), "{failure:?} -> {text}");
            assert!(!text.contains("://"), "{text}");
        }
    }

    #[test]
    fn the_sink_never_shows_its_url_or_token() {
        let secret_url = "http://127.0.0.1:1/hooks/SECRET-PATH-TOKEN";
        let sink = Sink::ntfy(
            Url::parse("http://127.0.0.1:1/SECRET-NTFY-PATH").expect("url"),
            Some("SECRET-BEARER-TOKEN".to_owned()),
        );
        let text = format!("{sink:?}");
        assert!(text.contains("Ntfy"), "{text}");
        assert!(!text.contains("SECRET"), "{text}");
        assert_eq!(sink.kind(), "ntfy");

        let sink = Sink::webhook(
            Url::parse(secret_url).expect("url"),
            "ccwatch".to_owned(),
            false,
        );
        let text = format!("{sink:?}");
        assert!(!text.contains("SECRET"), "{text}");
        assert!(!text.contains("127.0.0.1"), "{text}");
        assert_eq!(sink.kind(), "webhook");
    }

    #[test]
    fn a_webhook_body_gains_attachments_only_where_buttons_are_wanted() {
        const TEXT: &str = "☠ 죽음 — mac-b\nproject-a";
        let actions = vec![json!({ "id": "resume", "name": "resume" })];
        let message = Outgoing {
            title: "☠ 죽음 — mac-b",
            text: TEXT,
            priority: Priority::High,
            tags: Some("skull"),
            click: None,
            actions: Some(&actions),
        };
        let plain = json!({ "text": TEXT, "username": "ccwatch" });
        // 버튼을 달지 않는 sink의 본문은 키가 둘뿐이고 버튼이 생기기 전과 글자까지
        // 같습니다.
        for username in ["ccwatch", "mac-b-ops"] {
            let expected = json!({ "text": TEXT, "username": username });
            let body = webhook_body(username, &message, false);
            assert_eq!(body, expected);
            assert_eq!(
                serde_json::to_string(&body).expect("serializable"),
                serde_json::to_string(&expected).expect("serializable")
            );
        }
        // 켠 sink에는 버튼이 `attachments`로 더해지고 글은 그대로입니다.
        assert_eq!(
            webhook_body("ccwatch", &message, true),
            json!({
                "text": TEXT,
                "username": "ccwatch",
                "attachments": [{ "actions": [{ "id": "resume", "name": "resume" }] }],
            })
        );
        // 달 버튼이 없는 알림(기기 알림·요약)은 켠 sink에서도 본문이 그대로입니다.
        for none in [None, Some(&[][..])] {
            let message = Outgoing {
                actions: none,
                ..message
            };
            assert_eq!(webhook_body("ccwatch", &message, true), plain);
        }
    }

    #[test]
    fn priorities_are_ntfy_words() {
        assert_eq!(Priority::High.as_str(), "high");
        assert_eq!(Priority::Default.as_str(), "default");
        assert_eq!(Priority::Low.as_str(), "low");
        assert_eq!(SEND_TIMEOUT, Duration::from_secs(10));
    }
}
