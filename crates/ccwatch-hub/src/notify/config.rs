//! 알림 설정 (`hub.toml`의 `[notify]` 표) — docs/tasks/m2.md §5.
//!
//! ```toml
//! [notify]
//! ui_base_url = "http://100.64.0.10:7878"   # used to build links; optional
//! approval_after = "5m"
//! recovery = true                            # also send "기기 다시 연결됨"
//! max_per_10m = 20
//! headless = false                           # optional (M9 2단계). `claude -p` 임시 실행의 죽음·오류·승인 대기도 알림
//!
//! [[notify.sinks]]
//! kind = "ntfy"                              # POST <url> with Title/Priority/Tags/Click
//! url = "http://127.0.0.1:2586/ccwatch"
//! token_file = "/etc/ccwatch/ntfy-token"     # optional; Bearer
//!
//! [[notify.sinks]]
//! kind = "webhook"                           # POST JSON {"text": "...", "username": "..."}
//! url_file = "/etc/ccwatch/webhook-url"      # the URL is a secret
//! username = "ccwatch"                       # optional; the author shown (default "ccwatch")
//! mattermost_actions = true                  # optional (M5 3단계). Mattermost 글에 kill·resume 버튼을 답니다
//! ```
//!
//! - `[notify]` 표가 없으면 알림은 꺼져 있습니다. 표가 있으면 모르는 키는 오류입니다
//!   (`hub.toml`의 나머지와 같습니다).
//! - `approval_after`(기본값 5분), `recovery`(기본값 `false`), `max_per_10m`(기본값
//!   20)는 선택입니다. sink는 0개 이상이고 알림 하나는 모든 sink로 나갑니다.
//! - `headless`(기본값 `false`, M9 2단계 docs/tasks/m9.md §2)도 선택입니다. 꺼져 있으면
//!   임시 실행(`entrypoint == "sdk-cli"` 또는 `lineage_kind == "spawned"`, `claude -p`)
//!   세션의 죽음·오류·승인 대기는
//!   어느 sink로도 보내지 않습니다. 대화형 세션의 알림, 기기 알림, 요약, 원격 조작
//!   실패는 그대로 나갑니다.
//! - webhook sink의 `mattermost_actions`(기본값 `false`)는 docs/tasks/m5-3.md §3.2의
//!   버튼입니다. 켜져 있고 `[mattermost.actions]` 표가 있을 때만 본문에 `attachments`를
//!   더합니다. 글(`text`)은 그대로입니다. Mattermost가 아닌 webhook에는 켜지 마십시오.
//!
//! # 비밀은 파일에서만
//!
//! webhook의 주소와 ntfy의 토큰은 설정에 **경로로만** 적습니다. 파일은 허브가
//! 시작할 때 읽습니다([`NotifyConfig::resolve`]). 권한이 `0600`이나 `0640`이 아니면
//! 시작하지 않습니다([`crate::secret`]). 그래서 [`NotifyConfig::from_toml_part`]는
//! 파일을 전혀 읽지 않습니다. 설정의 `Debug` 출력에는 경로만 보입니다.

use std::fmt;
use std::path::PathBuf;

use reqwest::Url;
use serde::Deserialize;
use time::Duration;

use ccwatch_core::duration::parse_duration;

use crate::error::HubConfigError;
use crate::notify::sink::Sink;
use crate::secret::read_secret;

/// 승인 대기를 알리는 기본 시간입니다(설계 §7.3: 5분).
pub const DEFAULT_APPROVAL_AFTER: Duration = Duration::seconds(5 * 60);

/// 10분 동안 보낼 수 있는 알림의 기본 건수입니다.
pub const DEFAULT_MAX_PER_10M: u32 = 20;

/// webhook 글을 올리는 이름(`username`)의 기본값입니다.
pub const DEFAULT_WEBHOOK_USERNAME: &str = "ccwatch";

/// `[[notify.sinks]]` 항목 하나입니다. 비밀은 아직 파일 경로로만 적혀 있습니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SinkSource {
    /// `kind = "ntfy"`: `url`로 POST합니다. `token_file`은 선택입니다(Bearer).
    Ntfy {
        /// ntfy 주소입니다.
        url: String,
        /// Bearer 토큰이 든 파일입니다.
        token_file: Option<PathBuf>,
    },
    /// `kind = "webhook"`: 주소 자체가 비밀이라 `url_file`에서 읽습니다.
    Webhook {
        /// 웹훅 주소가 든 파일입니다.
        url_file: PathBuf,
        /// 글을 올리는 이름입니다. `username`을 적지 않으면
        /// [`DEFAULT_WEBHOOK_USERNAME`]입니다.
        username: String,
        /// Mattermost 글에 kill·resume 버튼을 담는지입니다(docs/tasks/m5-3.md §3.2).
        /// 기본값은 `false`입니다.
        mattermost_actions: bool,
    },
}

/// `hub.toml`에 적힌 대로의 알림 설정입니다. 비밀 파일은 읽지 않았습니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyConfig {
    /// 알림에 넣을 상세 화면의 주소입니다(끝의 `/`는 뗐습니다). 없으면 링크를 넣지
    /// 않습니다.
    pub ui_base_url: Option<String>,
    /// `needs_approval`가 이 시간을 넘으면 알립니다.
    pub approval_after: Duration,
    /// 기기가 다시 연결됐을 때("기기 다시 연결됨")도 알릴지 여부입니다.
    pub recovery: bool,
    /// 10분 동안 보낼 수 있는 알림의 최대 건수입니다.
    pub max_per_10m: u32,
    /// 임시 실행 세션의 죽음·오류·승인 대기도 알릴지입니다(M9 2단계, `[notify]
    /// headless`). 기본은 `false`입니다.
    pub headless: bool,
    /// 알림을 받을 곳입니다. 알림 하나가 모든 곳으로 나갑니다.
    pub sinks: Vec<SinkSource>,
}

/// 비밀 파일까지 읽어 바로 보낼 수 있는 알림 설정입니다.
///
/// [`Notify::sinks`]에 주소와 토큰이 들어 있습니다. `Debug` 출력에는 보이지 않지만,
/// 그 밖의 경로(로그 매크로의 인자, 오류 메시지)로는 넘기지 마십시오.
pub struct Notify {
    /// 상세 화면의 주소입니다. 링크를 만들 때만 씁니다.
    pub ui_base_url: Option<String>,
    /// 승인 대기 알림의 기준 시간입니다.
    pub approval_after: Duration,
    /// "기기 다시 연결됨"도 보낼지 여부입니다.
    pub recovery: bool,
    /// 10분 동안 보낼 수 있는 최대 건수입니다.
    pub max_per_10m: u32,
    /// 임시 실행 세션의 죽음·오류·승인 대기도 알릴지입니다(M9 2단계).
    pub headless: bool,
    /// 알림을 받을 곳들입니다. 비밀이 든 값입니다.
    pub sinks: Vec<Sink>,
}

impl fmt::Debug for Notify {
    /// sink의 주소와 토큰은 보이지 않습니다.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Notify")
            .field("ui_base_url", &self.ui_base_url)
            .field("approval_after", &self.approval_after)
            .field("recovery", &self.recovery)
            .field("max_per_10m", &self.max_per_10m)
            .field("headless", &self.headless)
            .field("sinks", &self.sinks)
            .finish()
    }
}

/// 파일에 있는 그대로의 `[notify]` 표입니다.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct NotifyFile {
    ui_base_url: Option<String>,
    approval_after: Option<String>,
    recovery: bool,
    max_per_10m: Option<u32>,
    /// 임시 실행 세션의 죽음·오류·승인 대기도 알릴지입니다(M9 2단계). 기본은 `false`입니다.
    headless: bool,
    sinks: Vec<SinkFile>,
}

/// 파일에 있는 그대로의 `[[notify.sinks]]` 항목입니다.
///
/// 종류별로 필요한 키가 달라서 모두 선택으로 두고 [`NotifyConfig::from_toml_part`]에서
/// 직접 검사합니다. 모르는 키는 여기서 거절됩니다.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SinkFile {
    kind: Option<String>,
    url: Option<String>,
    url_file: Option<String>,
    token_file: Option<String>,
    /// 글을 올리는 이름입니다. `kind = "webhook"`에만 쓸 수 있습니다.
    username: Option<String>,
    /// Mattermost 글에 버튼을 담는지입니다. `kind = "webhook"`에만 쓸 수 있습니다.
    mattermost_actions: Option<bool>,
}

impl NotifyConfig {
    /// `[notify]` 표를 해석하고 검증합니다. 표가 없으면 `None`(알림 꺼짐)입니다.
    ///
    /// 파일을 읽지 않습니다. 비밀 파일은 [`Self::resolve`]에서 읽습니다.
    pub(crate) fn from_toml_part(file: Option<NotifyFile>) -> Result<Option<Self>, HubConfigError> {
        let Some(file) = file else {
            return Ok(None);
        };
        let ui_base_url = match file.ui_base_url {
            Some(text) => Some(
                ui_base_url(&text)
                    .map_err(|reason| HubConfigError::Notify(format!("ui_base_url {reason}")))?,
            ),
            None => None,
        };
        let approval_after = match file.approval_after {
            Some(text) => parse_duration(&text)
                .map_err(|source| HubConfigError::ApprovalAfter(text, source))?,
            None => DEFAULT_APPROVAL_AFTER,
        };
        let max_per_10m = file.max_per_10m.unwrap_or(DEFAULT_MAX_PER_10M);
        if max_per_10m == 0 {
            return Err(HubConfigError::Notify(
                "max_per_10m must be at least 1".to_owned(),
            ));
        }
        let mut sinks = Vec::with_capacity(file.sinks.len());
        for (index, sink) in file.sinks.into_iter().enumerate() {
            let invalid = |reason: String| HubConfigError::Sink { index, reason };
            // 비밀 파일의 경로를 읽습니다. 빈 경로는 "없음"과 다른 오류입니다.
            let path = |key: &'static str,
                        text: Option<String>|
             -> Result<Option<PathBuf>, HubConfigError> {
                match text {
                    None => Ok(None),
                    Some(text) if text.trim().is_empty() => {
                        Err(invalid(format!("{key} must not be empty")))
                    }
                    Some(text) => Ok(Some(PathBuf::from(text))),
                }
            };
            sinks.push(match sink.kind.as_deref() {
                Some("ntfy") => {
                    if sink.url_file.is_some() {
                        return Err(invalid(
                            "url_file cannot be used with kind `ntfy`; use `url`".to_owned(),
                        ));
                    }
                    if sink.username.is_some() {
                        return Err(invalid(
                            "username cannot be used with kind `ntfy`; it is only for `webhook`"
                                .to_owned(),
                        ));
                    }
                    if sink.mattermost_actions.is_some() {
                        return Err(invalid(
                            "mattermost_actions cannot be used with kind `ntfy`; it is only for `webhook`"
                                .to_owned(),
                        ));
                    }
                    let Some(url) = sink.url.filter(|url| !url.trim().is_empty()) else {
                        return Err(invalid(
                            "url is missing; ntfy needs the topic URL such as http://127.0.0.1:2586/ccwatch"
                                .to_owned(),
                        ));
                    };
                    let url =
                        http_url(&url).map_err(|reason| invalid(format!("url {reason}")))?;
                    SinkSource::Ntfy {
                        url: url.to_string(),
                        token_file: path("token_file", sink.token_file)?,
                    }
                }
                Some("webhook") => {
                    if sink.url.is_some() || sink.token_file.is_some() {
                        return Err(invalid(
                            "url and token_file cannot be used with kind `webhook`; the URL is a secret, so put it in `url_file`"
                                .to_owned(),
                        ));
                    }
                    let Some(url_file) = path("url_file", sink.url_file)? else {
                        return Err(invalid(
                            "url_file is missing; a webhook URL is a secret, so it is read from a file"
                                .to_owned(),
                        ));
                    };
                    // 적지 않은 `username`은 기본값입니다. 빈 이름은 "없음"과 다른 오류입니다.
                    let username = match sink.username {
                        None => DEFAULT_WEBHOOK_USERNAME.to_owned(),
                        Some(username) if username.trim().is_empty() => {
                            return Err(invalid("username must not be empty".to_owned()));
                        }
                        Some(username) => username,
                    };
                    SinkSource::Webhook {
                        url_file,
                        username,
                        mattermost_actions: sink.mattermost_actions.unwrap_or(false),
                    }
                }
                Some(other) => {
                    return Err(invalid(format!(
                        "kind {other:?} is not known; use `ntfy` or `webhook`"
                    )));
                }
                None => {
                    return Err(invalid(
                        "kind is missing; use `ntfy` or `webhook`".to_owned(),
                    ));
                }
            });
        }
        Ok(Some(Self {
            ui_base_url,
            approval_after,
            recovery: file.recovery,
            max_per_10m,
            headless: file.headless,
            sinks,
        }))
    }

    /// 비밀 파일을 읽어 보낼 준비를 끝냅니다. 허브가 **시작할 때** 한 번 부릅니다.
    ///
    /// 파일이 없거나 읽을 수 없거나, 권한이 `0600`·`0640`이 아니거나, 비어 있으면
    /// 오류입니다. 오류 메시지에는 경로와 권한만 들어가고 내용은 들어가지 않습니다.
    pub fn resolve(&self) -> Result<Notify, HubConfigError> {
        let mut sinks = Vec::with_capacity(self.sinks.len());
        for (index, source) in self.sinks.iter().enumerate() {
            // 주소가 틀렸을 때만 sink 번호를 붙입니다. 비밀 파일의 오류는 그대로
            // 돌려줍니다. 오류가 파일의 경로와 권한으로 이미 어느 sink인지를 말하고
            // 있어서, 호출자가 종류별로(`SecretMode` 따위) 처리할 수 있어야 합니다.
            let at_sink = |reason: String| HubConfigError::Sink { index, reason };
            sinks.push(match source {
                SinkSource::Ntfy { url, token_file } => {
                    let url = http_url(url).map_err(|reason| at_sink(format!("url {reason}")))?;
                    let token = match token_file {
                        Some(path) => Some(read_secret(path)?),
                        None => None,
                    };
                    Sink::ntfy(url, token)
                }
                SinkSource::Webhook {
                    url_file,
                    username,
                    mattermost_actions,
                } => {
                    let secret = read_secret(url_file)?;
                    // 주소가 틀렸어도 그 주소를 오류에 쓰지 않습니다. 비밀입니다.
                    let url = http_url(&secret).map_err(|_| {
                        at_sink(
                            "the URL read from url_file is not an absolute http:// or https:// URL"
                                .to_owned(),
                        )
                    })?;
                    Sink::webhook(url, username.clone(), *mattermost_actions)
                }
            });
        }
        Ok(Notify {
            ui_base_url: self.ui_base_url.clone(),
            approval_after: self.approval_after,
            recovery: self.recovery,
            max_per_10m: self.max_per_10m,
            headless: self.headless,
            sinks,
        })
    }
}

impl Notify {
    /// 세션 상세 화면의 주소입니다. `ui_base_url`이 없으면 `None`입니다.
    pub fn detail_link(&self, session_id: &str) -> Option<String> {
        let base = self.ui_base_url.as_deref()?;
        Some(format!("{base}/#/s/{session_id}"))
    }
}

/// `http://` 또는 `https://`의 절대 주소인지 검사합니다.
///
/// 오류에는 주소를 되풀이하지 않습니다. webhook의 주소는 비밀이라, 잘못된 주소를
/// 오류 메시지에 쓰면 로그로 새 나갑니다.
fn http_url(text: &str) -> Result<Url, String> {
    let not_a_url = || "is not an absolute http:// or https:// URL".to_owned();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("is empty".to_owned());
    }
    let url = Url::parse(trimmed).map_err(|_| not_a_url())?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(not_a_url());
    }
    Ok(url)
}

/// `ui_base_url`을 검사하고 끝의 `/`를 뗍니다. 물음표(`?`)나 `#`는 쓸 수 없습니다.
/// 링크가 `…/#/s/<id>`인데 그 뒤에 붙으면 다른 주소가 되기 때문입니다.
fn ui_base_url(text: &str) -> Result<String, String> {
    crate::config::http_base_url(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// `db`만 있는 설정에 `[notify]` 부분을 덧붙여 해석합니다.
    fn parse(notify: &str) -> Result<Option<NotifyConfig>, HubConfigError> {
        crate::config::HubConfig::from_toml(&format!("db = 'x'\n{notify}")).map(|c| c.notify)
    }

    /// 명세 §5의 예시 그대로입니다.
    fn spec_example() -> String {
        "[notify]\n\
         ui_base_url = \"http://100.64.0.10:7878\"\n\
         approval_after = \"5m\"\n\
         recovery = true\n\
         max_per_10m = 20\n\
         \n\
         [[notify.sinks]]\n\
         kind = \"ntfy\"\n\
         url = \"http://127.0.0.1:2586/ccwatch\"\n\
         token_file = \"/etc/ccwatch/ntfy-token\"\n\
         \n\
         [[notify.sinks]]\n\
         kind = \"webhook\"\n\
         url_file = \"/etc/ccwatch/webhook-url\"\n"
            .to_owned()
    }

    #[test]
    fn the_spec_example_parses() {
        let config = parse(&spec_example())
            .expect("valid")
            .expect("notifications are on");
        assert_eq!(
            config.ui_base_url.as_deref(),
            Some("http://100.64.0.10:7878")
        );
        assert_eq!(config.approval_after, Duration::seconds(300));
        assert!(config.recovery);
        assert_eq!(config.max_per_10m, 20);
        assert!(
            !config.headless,
            "the spec example does not turn headless alerts on"
        );
        assert_eq!(
            config.sinks,
            vec![
                SinkSource::Ntfy {
                    url: "http://127.0.0.1:2586/ccwatch".to_owned(),
                    token_file: Some(PathBuf::from("/etc/ccwatch/ntfy-token")),
                },
                SinkSource::Webhook {
                    url_file: PathBuf::from("/etc/ccwatch/webhook-url"),
                    username: DEFAULT_WEBHOOK_USERNAME.to_owned(),
                    mattermost_actions: false,
                },
            ]
        );
        assert_eq!(DEFAULT_APPROVAL_AFTER, Duration::seconds(300));
        assert_eq!(DEFAULT_MAX_PER_10M, 20);
    }

    #[test]
    fn no_notify_table_means_notifications_are_off() {
        let config = crate::config::HubConfig::from_toml(
            "db = 'x'\n[[hosts]]\nname = 'a'\ntoken_sha256 = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'\n",
        )
        .expect("valid");
        assert_eq!(config.notify, None);
        assert_eq!(parse("").expect("valid"), None);
    }

    #[test]
    fn an_empty_table_is_all_defaults_with_no_sinks() {
        let config = parse("[notify]\n").expect("valid").expect("on");
        assert_eq!(config.ui_base_url, None);
        assert_eq!(config.approval_after, DEFAULT_APPROVAL_AFTER);
        assert!(!config.recovery, "recovery is opt-in");
        assert_eq!(config.max_per_10m, DEFAULT_MAX_PER_10M);
        assert!(!config.headless, "headless alerts are opt-in (M9 2단계)");
        assert!(config.sinks.is_empty(), "zero sinks is allowed");
    }

    #[test]
    fn headless_alerts_are_off_by_default_and_can_be_turned_on() {
        // 적지 않으면 꺼져 있습니다. `true`로 켤 수 있고 다른 키와 함께 쓸 수 있습니다.
        for (src, headless) in [
            ("[notify]\n", false),
            ("[notify]\nheadless = false\n", false),
            ("[notify]\nheadless = true\n", true),
            (
                "[notify]\nrecovery = true\nheadless = true\nmax_per_10m = 5\n",
                true,
            ),
            (
                "[[notify.sinks]]\nkind = 'webhook'\nurl_file = '/x'\n",
                false,
            ),
        ] {
            let config = parse(src).expect("valid").expect("on");
            assert_eq!(config.headless, headless, "{src:?}");
        }
        // 비밀 파일까지 읽은 뒤의 값도 같습니다. `Debug` 출력에는 주소 없이 보입니다.
        let config = parse("[notify]\nheadless = true\n")
            .expect("valid")
            .expect("on");
        let notify = config.resolve().expect("nothing to read");
        assert!(notify.headless);
        let shown = format!("{notify:?}");
        assert!(shown.contains("headless: true"), "{shown}");
        assert!(shown.contains("headless: true, sinks: [] }"), "{shown}");
    }

    #[test]
    fn unknown_keys_are_rejected_at_both_levels() {
        for (src, needle) in [
            ("[notify]\napproval = '5m'\n", "approval"),
            ("[notify]\nmax_per_10_minutes = 5\n", "max_per_10_minutes"),
            (
                "[[notify.sinks]]\nkind = 'ntfy'\nurl = 'http://127.0.0.1:2586/ccwatch'\ntokn = '/x'\n",
                "tokn",
            ),
            (
                "[[notify.sinks]]\nkind = 'webhook'\nurl_file = '/x'\nsecret = 'y'\n",
                "secret",
            ),
        ] {
            let err = parse(src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
        }
    }

    #[test]
    fn a_webhook_username_defaults_and_can_be_overridden() {
        // 적지 않으면 기본값 `ccwatch`입니다.
        assert_eq!(DEFAULT_WEBHOOK_USERNAME, "ccwatch");
        let config = parse("[[notify.sinks]]\nkind = 'webhook'\nurl_file = '/x'\n")
            .expect("valid")
            .expect("on");
        assert_eq!(
            config.sinks,
            vec![SinkSource::Webhook {
                url_file: PathBuf::from("/x"),
                username: DEFAULT_WEBHOOK_USERNAME.to_owned(),
                mattermost_actions: false,
            }]
        );
        // 적으면 그 이름으로 글을 올립니다.
        let config =
            parse("[[notify.sinks]]\nkind = 'webhook'\nurl_file = '/x'\nusername = 'mac-b-ops'\n")
                .expect("valid")
                .expect("on");
        assert_eq!(
            config.sinks,
            vec![SinkSource::Webhook {
                url_file: PathBuf::from("/x"),
                username: "mac-b-ops".to_owned(),
                mattermost_actions: false,
            }]
        );
    }

    #[test]
    fn mattermost_actions_is_off_by_default_and_only_for_webhooks() {
        // 적지 않으면 꺼져 있습니다. 이때 본문은 버튼이 없던 예전과 바이트 단위로 같습니다.
        let config = parse("[[notify.sinks]]\nkind = 'webhook'\nurl_file = '/x'\n")
            .expect("valid")
            .expect("on");
        assert_eq!(
            config.sinks,
            vec![SinkSource::Webhook {
                url_file: PathBuf::from("/x"),
                username: DEFAULT_WEBHOOK_USERNAME.to_owned(),
                mattermost_actions: false,
            }]
        );
        // 켤 수 있고, 글을 올리는 이름과 함께 쓸 수 있습니다.
        for (key_values, username, buttons) in [
            ("mattermost_actions = true\n", "ccwatch", true),
            ("mattermost_actions = false\n", "ccwatch", false),
            ("mattermost_actions = true\nusername = 'ops'\n", "ops", true),
        ] {
            let config = parse(&format!(
                "[notify]\n[[notify.sinks]]\nkind = 'webhook'\nurl_file = '/x'\n{key_values}"
            ))
            .expect("valid")
            .expect("on");
            assert_eq!(
                config.sinks,
                vec![SinkSource::Webhook {
                    url_file: PathBuf::from("/x"),
                    username: username.to_owned(),
                    mattermost_actions: buttons,
                }],
                "{key_values:?}"
            );
        }
        // ntfy에는 쓸 수 없습니다. 자료형이 다른 값도 오류입니다.
        for (src, needle) in [
            (
                "[[notify.sinks]]\nkind = 'ntfy'\nurl = 'http://127.0.0.1:2586/ccwatch'\nmattermost_actions = true\n",
                "mattermost_actions cannot be used with kind `ntfy`",
            ),
            (
                "[[notify.sinks]]\nkind = 'webhook'\nurl_file = '/x'\nmattermost_actions = 'yes'\n",
                "mattermost_actions",
            ),
            (
                "[[notify.sinks]]\nkind = 'webhook'\nurl_file = '/x'\nmattermost_actions = 1\n",
                "mattermost_actions",
            ),
        ] {
            let err = parse(&format!("[notify]\n{src}")).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
        }
    }

    #[test]
    fn sink_entries_are_validated_and_name_the_entry() {
        for (src, needle) in [
            ("[[notify.sinks]]\nurl = 'http://x/'\n", "kind is missing"),
            ("[[notify.sinks]]\nkind = 'slack'\n", "kind \"slack\""),
            ("[[notify.sinks]]\nkind = 'ntfy'\n", "url is missing"),
            (
                "[[notify.sinks]]\nkind = 'ntfy'\nurl = ''\n",
                "url is missing",
            ),
            (
                "[[notify.sinks]]\nkind = 'ntfy'\nurl = 'http://127.0.0.1:2586/ccwatch'\nurl_file = '/x'\n",
                "url_file cannot be used",
            ),
            (
                "[[notify.sinks]]\nkind = 'ntfy'\nurl = 'ftp://127.0.0.1/ccwatch'\n",
                "url is not an absolute",
            ),
            (
                "[[notify.sinks]]\nkind = 'ntfy'\nurl = '127.0.0.1:2586/ccwatch'\n",
                "url is not an absolute",
            ),
            (
                "[[notify.sinks]]\nkind = 'ntfy'\nurl = 'http://127.0.0.1:2586/ccwatch'\ntoken_file = '  '\n",
                "token_file must not be empty",
            ),
            (
                "[[notify.sinks]]\nkind = 'ntfy'\nurl = 'http://127.0.0.1:2586/ccwatch'\nusername = 'bot'\n",
                "username cannot be used with kind `ntfy`",
            ),
            (
                "[[notify.sinks]]\nkind = 'webhook'\n",
                "url_file is missing",
            ),
            (
                "[[notify.sinks]]\nkind = 'webhook'\nurl_file = ''\n",
                "url_file must not be empty",
            ),
            (
                "[[notify.sinks]]\nkind = 'webhook'\nurl_file = '/x'\nusername = '  '\n",
                "username must not be empty",
            ),
            (
                "[[notify.sinks]]\nkind = 'webhook'\nurl_file = '/x'\nurl = 'http://x/'\n",
                "url and token_file cannot be used",
            ),
        ] {
            let err = parse(&format!("[notify]\n{src}")).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
            assert!(
                err.to_string().contains("[[notify.sinks]] entry 0"),
                "{err}"
            );
        }
    }

    #[test]
    fn table_values_are_validated() {
        for (src, needle) in [
            ("[notify]\napproval_after = 'soon'\n", "approval_after"),
            ("[notify]\napproval_after = '-5m'\n", "approval_after"),
            (
                "[notify]\nmax_per_10m = 0\n",
                "max_per_10m must be at least 1",
            ),
            ("[notify]\nmax_per_10m = -1\n", "max_per_10m"),
            ("[notify]\nmax_per_10m = '20'\n", "max_per_10m"),
            ("[notify]\nrecovery = 'yes'\n", "recovery"),
            ("[notify]\nui_base_url = 'nope'\n", "ui_base_url"),
            ("[notify]\nui_base_url = 'ftp://x/'\n", "ui_base_url"),
            ("[notify]\nui_base_url = 'http://x/?a=1'\n", "ui_base_url"),
            ("[notify]\nui_base_url = 'http://x/#frag'\n", "ui_base_url"),
            ("[notify]\nui_base_url = ''\n", "ui_base_url is empty"),
            // 불리언이어야 합니다(M9 2단계).
            ("[notify]\nheadless = 'yes'\n", "headless"),
            ("[notify]\nheadless = 1\n", "headless"),
        ] {
            let err = parse(src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
        }
        let config = parse(
            "[notify]\nui_base_url = 'http://100.64.0.10:7878///'\napproval_after = '90s'\nmax_per_10m = 3\n",
        )
        .expect("valid")
        .expect("on");
        assert_eq!(
            config.ui_base_url.as_deref(),
            Some("http://100.64.0.10:7878")
        );
        assert_eq!(config.approval_after, Duration::seconds(90));
        assert_eq!(config.max_per_10m, 3);
        // 경로 접두사가 있는 주소도 씁니다.
        let config = parse("[notify]\nui_base_url = 'https://example.ts.net/ccwatch/'\n")
            .expect("valid")
            .expect("on");
        assert_eq!(
            config.ui_base_url.as_deref(),
            Some("https://example.ts.net/ccwatch")
        );
    }

    #[cfg(unix)]
    fn write_secret(path: &Path, text: &str, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        // 앞 차례가 쓰기 권한을 걷었을 수 있으니 파일을 새로 만듭니다.
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => panic!("remove the old secret: {err}"),
        }
        std::fs::write(path, text).expect("write the secret");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
    }

    #[test]
    fn no_sinks_resolve_to_nothing_to_send_to() {
        let config = parse("[notify]\n").expect("valid").expect("on");
        let notify = config.resolve().expect("nothing to read");
        assert!(notify.sinks.is_empty());
        assert_eq!(notify.detail_link("s1"), None);
        assert_eq!(notify.approval_after, DEFAULT_APPROVAL_AFTER);
        assert_eq!(notify.max_per_10m, DEFAULT_MAX_PER_10M);
        assert!(!notify.recovery);
        assert!(!notify.headless);
        let shown = format!("{notify:?}");
        assert!(
            shown.contains("ui_base_url: None") && shown.ends_with("sinks: [] }"),
            "{shown}"
        );
    }

    /// ntfy(토큰 파일)와 webhook(주소 파일)을 둘 다 둔 설정입니다.
    #[cfg(unix)]
    fn two_sinks(token: &Path, hook: &Path) -> NotifyConfig {
        parse(&format!(
            "[notify]\nui_base_url = 'http://100.64.0.10:7878'\n\
             [[notify.sinks]]\nkind = 'ntfy'\nurl = 'http://127.0.0.1:2586/ccwatch'\ntoken_file = '{}'\n\
             [[notify.sinks]]\nkind = 'webhook'\nurl_file = '{}'\n",
            token.display(),
            hook.display()
        ))
        .expect("valid")
        .expect("on")
    }

    #[cfg(unix)]
    #[test]
    fn secrets_are_read_only_from_private_files() {
        let dir = tempfile::tempdir().expect("temp dir");
        let token = dir.path().join("ntfy-token");
        let hook = dir.path().join("webhook-url");
        // `fs::write`는 0644로 만듭니다. 느슨한 권한으로는 시작하지 않습니다.
        std::fs::write(&token, "tk_SECRET-BEARER-TOKEN\n").expect("token");
        std::fs::write(&hook, "http://127.0.0.1:1/hooks/SECRET-PATH\n").expect("url");
        let config = two_sinks(&token, &hook);

        let err = config.resolve().expect_err("0644 must be refused");
        let text = err.to_string();
        assert!(
            matches!(err, HubConfigError::SecretMode { mode: 0o644, .. }),
            "{err:?}"
        );
        assert!(
            text.ends_with("ntfy-token has mode 0644; run `chmod 600` (or `chmod 640`) on it"),
            "{text}"
        );
        assert!(!text.contains("SECRET"), "{text}");
        assert!(!format!("{err:?}").contains("SECRET"), "{err:?}");

        // 소유자만(0600)과 소유자·그룹(0640)은 받습니다.
        for mode in [0o600, 0o640] {
            write_secret(&token, "  tk_SECRET-BEARER-TOKEN\n\n", mode);
            write_secret(&hook, "http://127.0.0.1:1/hooks/SECRET-PATH\n", 0o600);
            let notify = config.resolve().expect("a private file is read");
            // 값이 제대로 읽혔는지는 보내는 시험(`tests/notify.rs`)에서 확인합니다.
            // 여기서는 어디에도 비밀이 보이지 않는 것만 봅니다.
            assert_eq!(notify.sinks.len(), 2);
            assert_eq!(notify.sinks[0].kind(), "ntfy");
            assert_eq!(notify.sinks[1].kind(), "webhook");
            assert_eq!(
                format!("{:?}", notify.sinks[0]),
                "Ntfy { url: \"<redacted>\", token: Some(\"<redacted>\") }"
            );
            assert_eq!(
                format!("{:?}", notify.sinks[1]),
                "Webhook { url: \"<redacted>\" }"
            );
            let shown = format!("{notify:?}");
            assert!(shown.contains("max_per_10m: 20"), "{shown}");
            assert!(!shown.contains("SECRET"), "{shown}");
            assert!(!shown.contains("127.0.0.1:1"), "{shown}");
            assert_eq!(
                notify.detail_link("s1").as_deref(),
                Some("http://100.64.0.10:7878/#/s/s1")
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn every_other_mode_is_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let hook = dir.path().join("webhook-url");
        let config = parse(&format!(
            "[[notify.sinks]]\nkind = 'webhook'\nurl_file = '{}'\n",
            hook.display()
        ))
        .expect("valid")
        .expect("on");
        for mode in [
            0o644, 0o664, 0o400, 0o700, 0o755, 0o777, 0o604, 0o660, 0o000, 0o641, 0o620, 0o601,
            0o602, 0o610,
        ] {
            write_secret(&hook, "http://127.0.0.1:1/hooks/SECRET-PATH", mode);
            let err = config.resolve().expect_err("must refuse");
            assert!(
                matches!(err, HubConfigError::SecretMode { mode: seen, .. } if seen == mode),
                "{mode:o} -> {err:?}"
            );
            let text = err.to_string();
            assert!(text.contains(&format!("{mode:04o}")), "{text}");
            assert!(!text.contains("SECRET"), "{text}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn missing_empty_and_unusable_secrets_are_errors_without_their_content() {
        let dir = tempfile::tempdir().expect("temp dir");
        let webhook = |file: &Path| {
            parse(&format!(
                "[[notify.sinks]]\nkind = 'webhook'\nurl_file = '{}'\n",
                file.display()
            ))
            .expect("valid")
            .expect("on")
        };

        let missing = dir.path().join("missing");
        let err = webhook(&missing).resolve().expect_err("missing file");
        assert!(
            matches!(err, HubConfigError::SecretUnreadable { .. }),
            "{err:?}"
        );
        assert!(err.to_string().contains("missing"), "{err}");

        let hook = dir.path().join("webhook-url");
        for content in ["", "   \n", "\n"] {
            write_secret(&hook, content, 0o600);
            let err = webhook(&hook).resolve().expect_err("empty file");
            assert!(err.to_string().contains("is empty"), "{err}");
        }
        // 제어 문자는 헤더·주소로 쓸 수 없습니다. 둘째 줄도 오류에 쓰지 않습니다.
        write_secret(&hook, "http://127.0.0.1:1/a\nhttp://evil", 0o600);
        let err = webhook(&hook).resolve().expect_err("two lines");
        assert!(err.to_string().contains("control characters"), "{err}");
        assert!(!err.to_string().contains("evil"), "{err}");
        // 주소가 아니어도 그 내용은 오류에 쓰지 않습니다.
        write_secret(&hook, "SECRET-NOT-A-URL", 0o600);
        let err = webhook(&hook).resolve().expect_err("not a URL");
        assert!(
            err.to_string()
                .contains("the URL read from url_file is not an absolute"),
            "{err}"
        );
        assert!(!err.to_string().contains("SECRET"), "{err}");
        // 디렉터리는 파일이 아닙니다.
        let err = webhook(dir.path()).resolve().expect_err("a directory");
        assert!(err.to_string().contains("not a regular file"), "{err}");
    }
}
