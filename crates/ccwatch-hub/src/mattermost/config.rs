//! Mattermost 설정 (`hub.toml`의 `[mattermost]` 표) — docs/tasks/m5.md §1,
//! docs/tasks/m5-2.md §1, docs/tasks/m5-3.md §1, docs/tasks/m5-4.md §3.
//!
//! ```toml
//! [mattermost]
//! command_token_file = "/etc/ccwatch/mattermost-command-token"   # 슬래시 명령 토큰(비밀)
//! allowed_user_ids = ["user01example0000000000001"]               # 명령을 쓸 수 있는 Mattermost 사용자 id
//! timezone = "Asia/Seoul" # 선택, 기본 "UTC". 사용자의 시간대를 알 수 없을 때 쓰는 시간대
//!
//! [mattermost.status]                                             # 고정 상태 글(M5 2단계). 없으면 꺼짐
//! api_url = "http://127.0.0.1:8065"                               # Mattermost 서버 주소
//! bot_token_file = "/etc/ccwatch/mattermost-bot-token"            # 봇 개인 액세스 토큰(비밀)
//! channel_id = "chan01example0000000000001"
//! debounce = "30s"        # 선택, 기본 30s, 5s 이상 10m 이하
//! refresh = "5m"          # 선택, 기본 5m, 1m 이상 1h 이하
//!
//! [mattermost.actions]                                            # 글의 버튼(M5 3단계). 없으면 꺼짐
//! hub_url = "http://100.64.0.10:7878"                              # Mattermost가 버튼·대화상자로 부르는 hub 주소
//! secret_file = "/etc/ccwatch/mattermost-action-secret"           # 버튼 서명 키(비밀, 32바이트 이상)
//! expires = "7d"          # 선택, 기본 7d, 10m 이상 30d 이하
//! ```
//!
//! - `[mattermost]` 표가 없으면 슬래시 명령이 꺼지고 `POST /api/v1/mattermost/command`는
//!   404입니다.
//! - 두 키가 모두 있어야 하고 `allowed_user_ids`는 비어 있으면 안 됩니다. 모르는
//!   키는 오류입니다(`hub.toml`의 나머지와 같음).
//! - `timezone`은 IANA 시간대 이름입니다(M5 4단계 §3). 글의 시각을 읽는 사람의 시간대로
//!   적을 수 없을 때 쓰는 대체값입니다. 시작할 때 시스템 tzdb에서 찾지 못하면 설정
//!   오류입니다([`MattermostConfig::resolve`]).
//! - 토큰은 파일에서만 읽습니다([`MattermostConfig::resolve`]). 규칙은 `[notify]`의
//!   비밀 파일과 같습니다([`crate::secret`]). 허브는 토큰을 들고 있지 않고 그
//!   SHA-256만 들고 있으며, `Debug` 출력에는 경로만 보이고 토큰과 해시는
//!   보이지 않습니다.
//! - `[mattermost.status]`(고정 상태 글)는 `[mattermost]`의 부분 표입니다. 있을 때만
//!   작업자([`crate::mattermost::status`])가 뜹니다. 세 키(`api_url`·`bot_token_file`·
//!   `channel_id`)가 모두 있어야 하고 모르는 키는 오류입니다. 봇 토큰도 같은 규칙으로
//!   파일에서 읽으며([`MattermostStatusConfig::resolve`]), 그 값은 허브 안에서만
//!   `Authorization: Bearer` 머리글로 쓰입니다. 이 봇 토큰으로 Mattermost 사용자의
//!   시간대도 읽습니다(M5 4단계, [`crate::mattermost::timezone`]). 표가 없으면 시간대를
//!   조회하지 않고 `timezone`을 씁니다.
//! - `[mattermost.actions]`(글의 버튼)도 `[mattermost]`의 부분 표입니다. 있을 때만
//!   `/ccw show` 응답과 webhook 알림에 버튼이 달고 `POST /api/v1/mattermost/action`·
//!   `POST /api/v1/mattermost/dialog`이 열립니다. 봇 토큰·`api_url`·`channel_id`를
//!   함께 쓰므로 `[mattermost.status]`가 **있어야 합니다**. 서명 키도 같은 규칙으로
//!   파일에서 읽으며([`MattermostActionsConfig::resolve`]) 32바이트 미만이면 오류입니다.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use jiff::tz::TimeZone;
use reqwest::Url;
use serde::Deserialize;
use time::Duration;

use ccwatch_core::duration::parse_duration;

use crate::config::http_base_url;
use crate::error::HubConfigError;
use crate::mattermost::action::ACTION_PATH;
use crate::mattermost::action::DIALOG_PATH;
use crate::mattermost::action::Target;
use crate::mattermost::signed;
use crate::mattermost::signed::Claim;
use crate::mattermost::status_api::MattermostApi;
use crate::mattermost::status_api::StatusApi;
use crate::mattermost::status_api::client;
use crate::mattermost::timezone::StatusTimezone;
use crate::mattermost::timezone::TimezoneLookup;
use crate::mattermost::timezone::is_iana_name;
use crate::mattermost::timezone::named_zone;
use crate::secret::read_secret;
use crate::token::constant_time_eq;
use crate::token::sha256_hex;
use serde_json::Value;

/// 고정 상태 글이 상태 변화 뒤에 기다리는 기본 시간입니다(M5 2단계 §1: 30초).
pub const DEFAULT_DEBOUNCE: Duration = Duration::seconds(30);

/// `debounce`로 쓸 수 있는 가장 짧고 긴 시간입니다(§1: 5초 이상 10분 이하).
pub const DEBOUNCE_RANGE: (Duration, Duration) = (Duration::seconds(5), Duration::seconds(10 * 60));

/// 변화가 없어도 고정 상태 글을 다시 쓰는 기본 주기입니다(§1: 5분).
pub const DEFAULT_REFRESH: Duration = Duration::seconds(5 * 60);

/// `refresh`로 쓸 수 있는 가장 짧고 긴 시간입니다(§1: 1분 이상 1시간 이하).
pub const REFRESH_RANGE: (Duration, Duration) = (Duration::seconds(60), Duration::seconds(60 * 60));

/// `[mattermost]`의 `timezone`을 적지 않았을 때 쓰는 시간대입니다(M5 4단계 §3: `UTC`).
/// 사용자의 시간대를 알 수 없을 때 쓰는 대체값입니다.
pub const DEFAULT_TIMEZONE: &str = "UTC";

/// 버튼에 적은 값이 만료하기까지의 기본 시간입니다(M5 3단계 §1: 7일).
pub const DEFAULT_ACTION_EXPIRES: Duration = Duration::days(7);

/// `expires`로 쓸 수 있는 가장 짧고 긴 시간입니다(§1: 10분 이상 30일 이하).
pub const ACTION_EXPIRES_RANGE: (Duration, Duration) = (Duration::minutes(10), Duration::days(30));

/// 버튼 서명 키의 최소 길이입니다(바이트). §1: 32바이트 이상.
pub const MIN_ACTION_KEY_BYTES: usize = 32;

/// Mattermost의 id 길이입니다. 채널·사용자·글 id가 모두 이 길이입니다.
const ID_LEN: usize = 26;

/// `hub.toml`에 적힌 대로의 Mattermost 설정입니다. 토큰 파일은 읽지 않았습니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MattermostConfig {
    /// 슬래시 명령 토큰이 든 파일입니다.
    pub command_token_file: PathBuf,
    /// 명령을 쓸 수 있는 Mattermost 사용자 id입니다. 비어 있지 않습니다. 순서가 뜻이
    /// 있습니다. 고정 상태 글의 시각은 첫 사용자의 시간대로 적습니다(M5 4단계 §4).
    pub allowed_user_ids: Vec<String>,
    /// 사용자의 시간대를 알 수 없을 때 쓰는 시간대의 IANA 이름입니다(M5 4단계 §3,
    /// `[mattermost] timezone`). 기본은 [`DEFAULT_TIMEZONE`]입니다. 시작할 때 시스템
    /// tzdb에서 찾는지 봅니다([`MattermostConfig::resolve`]).
    pub timezone: String,
    /// 고정 상태 글(`[mattermost.status]` 표, M5 2단계)입니다. 표가 없으면 `None`
    /// (기능 끄짐)입니다. 봇 토큰 파일은 아직 읽지 않았습니다.
    pub status: Option<MattermostStatusConfig>,
    /// 글의 버튼(`[mattermost.actions]` 표, M5 3단계)입니다. 표가 없으면 `None`(기능
    /// 끄짐)입니다. 있으면 `status`도 있습니다. 서명 키 파일은 아직 읽지 않았습니다.
    pub actions: Option<MattermostActionsConfig>,
}

/// 파일에 있는 그대로의 `[mattermost]` 표입니다. 두 키가 모두 있어야 합니다.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MattermostFile {
    command_token_file: String,
    allowed_user_ids: Vec<String>,
    /// 대체 시간대의 IANA 이름입니다(M5 4단계 §3). 적지 않으면 `None`(기본값)입니다.
    #[serde(default)]
    timezone: Option<String>,
    /// `[mattermost.status]` 부분 표입니다. 없으면 `None`입니다.
    #[serde(default)]
    status: Option<MattermostStatusFile>,
    /// `[mattermost.actions]` 부분 표입니다. 없으면 `None`입니다.
    #[serde(default)]
    actions: Option<MattermostActionsFile>,
}

/// 파일에 있는 그대로의 `[mattermost.status]` 표입니다. 세 키가 모두 있어야 합니다.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MattermostStatusFile {
    api_url: String,
    bot_token_file: String,
    channel_id: String,
    debounce: Option<String>,
    refresh: Option<String>,
}

/// 파일에 있는 그대로의 `[mattermost.actions]` 표입니다. 두 키가 모두 있어야 합니다.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MattermostActionsFile {
    hub_url: String,
    secret_file: String,
    expires: Option<String>,
}

/// `hub.toml`에 적힌 대로의 고정 상태 글 설정입니다 (`[mattermost.status]` 표,
/// docs/tasks/m5-2.md §1). 봇 토큰 파일은 읽지 않았습니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MattermostStatusConfig {
    /// Mattermost 서버 주소입니다. `http://`·`https://`의 절대 주소이고 끝의 `/`는
    /// 뗐습니다. `?`·`#`는 쓸 수 없습니다(뒤에 `/api/v4/…`를 붙이기 때문입니다).
    pub api_url: String,
    /// 봇의 개인 액세스 토큰이 든 파일입니다.
    pub bot_token_file: PathBuf,
    /// 고정 글을 올릴 채널의 id입니다(26자의 `[a-z0-9]`).
    pub channel_id: String,
    /// 상태가 바뀐 뒤 글을 고치기까지 기다리는 시간입니다(기본 30초).
    pub debounce: Duration,
    /// 변화가 없어도 글을 다시 쓰는 주기입니다(기본 5분). 글 머리의 갱신 시각과
    /// 표의 지속 시간이 이 주기마다 새로 됩니다.
    pub refresh: Duration,
}

/// `hub.toml`에 적힌 대로의 버튼 설정입니다 (`[mattermost.actions]` 표,
/// docs/tasks/m5-3.md §1). 서명 키 파일은 읽지 않았습니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MattermostActionsConfig {
    /// Mattermost가 버튼·대화상자로 부르는 hub의 주소입니다. `http://`·`https://`의 절대
    /// 주소이고 끝의 `/`는 뗐습니다. `?`·`#`는 쓸 수 없습니다(뒤에 끝점의 경로를
    /// 붙이기 때문입니다).
    pub hub_url: String,
    /// 버튼 서명 키가 든 파일입니다.
    pub secret_file: PathBuf,
    /// 버튼에 적은 값이 만료하기까지의 시간입니다(기본 7일).
    pub expires: Duration,
}

/// 토큰 파일까지 읽어 바로 쓸 수 있는 Mattermost 설정입니다.
///
/// 토큰은 들어 있지 않고 그 SHA-256만 있습니다([`Mattermost::token_matches`]).
/// `Debug` 출력에는 해시도 보이지 않습니다. 해시를 보여 주면 받은 토큰을 밖에서
/// 검증할 수 있게 되어, 짧은 토큰을 몰래 맞혀 보는 일이 쉬워지기 때문입니다.
#[derive(Clone)]
pub struct Mattermost {
    /// 설정 토큰의 SHA-256(소문자 16진수 64자)입니다.
    token_sha256: String,
    /// 명령을 쓸 수 있는 Mattermost 사용자 id입니다.
    allowed_user_ids: Vec<String>,
    /// 알림에 넣는 상세 화면 주소(`[notify] ui_base_url`)입니다. 목록이 30행을
    /// 넘을 때 남은 세션을 볼 곳으로 적습니다. 없으면 적지 않습니다.
    ui_base_url: Option<String>,
    /// 글의 버튼(`[mattermost.actions]` 표, M5 3단계)입니다. 표가 없으면 `None`이고,
    /// 그때 버튼을 달지 않고 두 버튼 끝점은 404입니다.
    actions: Option<Arc<MattermostActions>>,
    /// 사용자의 시간대를 찾는 조회와 캐시입니다(M5 4단계). 글의 시각을 읽는 사람의
    /// 시간대로 적을 때 씁니다. 봇 토큰이 없으면(`[mattermost.status]`가 없으면) 늘
    /// 대체 시간대입니다.
    timezones: Arc<TimezoneLookup>,
    /// `[mattermost] timezone`의 시간대와 그 이름입니다(M8). 토큰 사용량을 날짜로
    /// 묶을 때(`GET /api/v1/usage?group=day`) 씁니다. 조회도 캐시도 없는 값이라
    /// 사용자별 시간대와는 따로 둡니다.
    day_zone: (TimeZone, String),
}

impl fmt::Debug for Mattermost {
    /// 토큰의 해시는 보이지 않습니다.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Mattermost")
            .field("token_sha256", &"<redacted>")
            .field("allowed_user_ids", &self.allowed_user_ids)
            .field("ui_base_url", &self.ui_base_url)
            .field("actions", &self.actions)
            .field("timezones", &self.timezones)
            .field("day_zone", &self.day_zone.1)
            .finish()
    }
}

/// 토큰 파일까지 읽어 바로 쓸 수 있는 버튼 설정입니다 (M5 3단계 §1·§2).
///
/// 서명 키와, 봇 토큰을 쓰는 Mattermost API 클라이언트가 들어 있습니다. `Debug`
/// 출력에는 키가 보이지 않지만, 그 밖의 경로(로그 매크로의 인자, 오류 메시지, API
/// 응답)로는 넘기지 마십시오.
pub(crate) struct MattermostActions {
    /// Mattermost가 버튼·대화상자로 부르는 hub의 주소입니다(끝의 `/`는 뗐습니다).
    hub_url: String,
    /// 버튼 서명 키가 든 파일입니다. 시작 로그에 경로만 적는 데 씁니다.
    secret_file: PathBuf,
    /// 버튼 서명 키입니다. **비밀입니다.**
    key: Vec<u8>,
    /// 버튼에 적은 값이 만료하기까지의 시간입니다.
    expires: StdDuration,
    /// 원격 조작을 받았다고 알리는 글을 올리는 채널의 id입니다(`[mattermost.status]`의
    /// `channel_id`).
    channel_id: String,
    /// 봇 토큰으로 부르는 Mattermost API입니다(`[mattermost.status]`의 봇 토큰·주소).
    api: Arc<dyn StatusApi>,
}

impl fmt::Debug for MattermostActions {
    /// 서명 키와 API 클라이언트(봇 토큰이 들어 있습니다)는 보이지 않습니다.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MattermostActions")
            .field("hub_url", &self.hub_url)
            .field("secret_file", &self.secret_file)
            .field("key", &"<redacted>")
            .field("expires", &self.expires)
            .field("channel_id", &self.channel_id)
            .field("api", &"<client>")
            .finish()
    }
}

/// 토큰 파일까지 읽어 바로 쓸 수 있는 고정 상태 글 설정입니다.
///
/// 봇 토큰이 들어 있습니다. `Debug` 출력에는 토큰이 보이지 않지만, 그 밖의 경로(로그
/// 매크로의 인자, 오류 메시지, API 응답)로는 넘기지 마십시오.
#[derive(Clone)]
pub struct MattermostStatus {
    /// Mattermost 서버의 기본 주소입니다. 경로가 `/`로 끝나서 [`Url::join`]으로
    /// 끝점을 만듭니다.
    api_url: Url,
    /// 고정 글을 올릴 채널의 id입니다.
    channel_id: String,
    /// 봇의 개인 액세스 토큰입니다. **비밀입니다.**
    bot_token: String,
    /// 상태가 바뀐 뒤 글을 고치기까지 기다리는 시간입니다.
    debounce: StdDuration,
    /// 변화가 없어도 글을 다시 쓰는 주기입니다.
    refresh: StdDuration,
}

impl fmt::Debug for MattermostStatus {
    /// 봇 토큰은 보이지 않습니다.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MattermostStatus")
            .field("api_url", &self.api_url.as_str())
            .field("channel_id", &self.channel_id)
            .field("bot_token", &"<redacted>")
            .field("debounce", &self.debounce)
            .field("refresh", &self.refresh)
            .finish()
    }
}

/// Mattermost 채널 id의 모양입니다: 26자의 `[a-z0-9]`(M5 2단계 §1).
pub(crate) fn is_channel_id(text: &str) -> bool {
    text.len() == ID_LEN
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// `[mattermost]`의 `timezone` 값을 읽습니다 (M5 4단계 §3).
///
/// 적지 않으면 기본값([`DEFAULT_TIMEZONE`])입니다. 적었으면 IANA 시간대 이름의
/// 모양이어야 합니다([`is_iana_name`]). 예전 고정 상태 글의 `utc_offset`처럼
/// `+09:00`을 적은 경우를 생각해 모양을 먼저 막습니다. 이름이 시스템 tzdb에 있는지는
/// 파일을 읽어야 하므로 여기서 보지 않습니다. 시작할 때 봅니다
/// ([`MattermostConfig::resolve`]).
fn timezone_name(text: Option<String>) -> Result<String, HubConfigError> {
    let invalid = |reason: String| HubConfigError::Mattermost(format!("timezone {reason}"));
    let Some(text) = text else {
        return Ok(DEFAULT_TIMEZONE.to_owned());
    };
    if text.trim().is_empty() {
        return Err(invalid("must not be empty".to_owned()));
    }
    // 앞뒤 공백까지 이름의 일부가 되어, 적은 뜻대로 어떤 시간대도 찾지 못합니다.
    if text.trim() != text {
        return Err(invalid("must not be padded with spaces".to_owned()));
    }
    if !is_iana_name(&text) {
        return Err(invalid(format!(
            "must be an IANA time zone name such as Asia/Seoul, not {text:?}"
        )));
    }
    Ok(text)
}

/// 선택적인 시간 길이 키(`debounce`·`refresh`·`expires`)를 읽습니다. 적지 않으면
/// `default`이고, 적으면 `(low, high)` 안이어야 합니다. 오류는 `invalid`가 만듭니다
/// (어느 표의 키인지 적습니다).
fn bounded_duration(
    text: Option<String>,
    key: &str,
    default: Duration,
    (low, high): (Duration, Duration),
    invalid: impl Fn(String) -> HubConfigError,
) -> Result<Duration, HubConfigError> {
    let Some(text) = text else {
        return Ok(default);
    };
    let value = parse_duration(&text).map_err(|_| {
        invalid(format!(
            "{key} must be a time length such as 30s or 5m, not {text:?}"
        ))
    })?;
    if value < low || value > high {
        return Err(invalid(format!(
            "{key} must be between {} and {}, not {text:?}",
            brief(low),
            brief(high)
        )));
    }
    Ok(value)
}

/// 범위를 안내에 적을 때 쓰는 짧은 표기입니다: `5s`, `10m`, `1h`, `30d`.
fn brief(duration: Duration) -> String {
    let secs = duration.whole_seconds();
    if secs % 86_400 == 0 {
        format!("{}d", secs / 86_400)
    } else if secs % 3_600 == 0 {
        format!("{}h", secs / 3_600)
    } else if secs % 60 == 0 {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

impl MattermostConfig {
    /// `[mattermost]` 표를 해석하고 검증합니다. 표가 없으면 `None`(기능 끄짐)입니다.
    ///
    /// 파일을 읽지 않습니다. 토큰 파일은 [`Self::resolve`]에서 읽습니다.
    pub(crate) fn from_toml_part(
        file: Option<MattermostFile>,
    ) -> Result<Option<Self>, HubConfigError> {
        let Some(file) = file else {
            return Ok(None);
        };
        // 비밀 파일의 경로를 읽습니다. 빈 경로는 "없음"과 다른 오류입니다.
        if file.command_token_file.trim().is_empty() {
            return Err(HubConfigError::Mattermost(
                "command_token_file must not be empty".to_owned(),
            ));
        }
        if file.allowed_user_ids.is_empty() {
            return Err(HubConfigError::Mattermost(
                "allowed_user_ids must list at least one Mattermost user id".to_owned(),
            ));
        }
        let timezone = timezone_name(file.timezone)?;
        let mut allowed_user_ids = Vec::with_capacity(file.allowed_user_ids.len());
        for (index, id) in file.allowed_user_ids.into_iter().enumerate() {
            let invalid = |reason: &str| {
                HubConfigError::Mattermost(format!("allowed_user_ids entry {index} {reason}"))
            };
            if id.trim().is_empty() {
                return Err(invalid("must not be empty"));
            }
            // 앞뒤 공백까지 이름의 일부가 되어, 적은 뜻대로 누구도 허용되지 않습니다.
            if id.trim() != id {
                return Err(invalid("must not be padded with spaces"));
            }
            if allowed_user_ids.contains(&id) {
                return Err(invalid("is the same user id as an earlier entry"));
            }
            allowed_user_ids.push(id);
        }
        let status = match file.status {
            Some(status) => Some(MattermostStatusConfig::from_toml_part(status)?),
            None => None,
        };
        // 버튼(M5 3단계)은 고정 상태 글의 봇 토큰·`api_url`·`channel_id`를 함께 쓰므로 그
        // 표가 있어야 합니다.
        let actions = match file.actions {
            Some(actions) if status.is_none() => {
                return Err(HubConfigError::MattermostActions(
                    "needs the [mattermost.status] table: the buttons use its bot_token_file, api_url and channel_id"
                        .to_owned(),
                ));
            }
            Some(actions) => Some(MattermostActionsConfig::from_toml_part(actions)?),
            None => None,
        };
        Ok(Some(Self {
            command_token_file: PathBuf::from(file.command_token_file),
            allowed_user_ids,
            timezone,
            status,
            actions,
        }))
    }

    /// 토큰 파일을 읽어 바로 쓸 수 있는 설정을 만듭니다. 허브가 **시작할 때** 한 번
    /// 부릅니다.
    ///
    /// 파일이 없거나 읽을 수 없거나, 권한이 `0600`·`0640`이 아니거나, 비어 있으면
    /// 오류입니다. 오류 메시지에는 경로와 권한만 들어가고 토큰은 들어가지 않습니다.
    ///
    /// `ui_base_url`은 `[notify]`의 값입니다. 목록이 30행을 넘을 때 쓰며, 알림이
    /// 꺼져 있으면 `None`입니다.
    ///
    /// `[mattermost.status]` 표가 있으면 봇 토큰 파일도 여기서 읽습니다
    /// ([`MattermostStatusConfig::resolve`]). 그 토큰으로 글의 버튼(M5 3단계,
    /// [`MattermostActionsConfig::resolve`])과 사용자의 시간대 조회(M5 4단계)가 같은
    /// Mattermost API 클라이언트를 씁니다.
    ///
    /// `timezone`(대체 시간대)도 여기서 시스템 tzdb에서 찾습니다. 찾지 못하면 설정
    /// 오류입니다. 사용자의 시간대를 모두 알 수 없을 때조차 시각을 적을 시간대가 필요하고,
    /// 잘못 적은 이름을 글이 나갈 때가 아니라 시작할 때 알려야 하기 때문입니다.
    pub fn resolve(&self, ui_base_url: Option<String>) -> Result<Mattermost, HubConfigError> {
        let token = read_secret(&self.command_token_file)?;
        let invalid = |reason: String| HubConfigError::Mattermost(reason);
        let fallback = named_zone(&self.timezone).ok_or_else(|| {
            invalid(format!(
                "timezone {:?} is not in this system's time zone database \
                 (/usr/share/zoneinfo); check the spelling, or install tzdata on the hub",
                self.timezone
            ))
        })?;

        // 봇 토큰이 있어야 하는 것들입니다: 사용자 시간대 조회(M5 4단계)와 글의 버튼
        // (M5 3단계). `[mattermost.status]`가 없으면 둘 다 봇 토큰이 없습니다.
        let status = match &self.status {
            Some(status) => Some(status.resolve()?),
            None => None,
        };
        let (api, channel_id) = match &status {
            Some(status) => (Some(new_api(status)?), Some(status.channel_id().to_owned())),
            None => (None, None),
        };
        let actions = match &self.actions {
            Some(actions) => {
                // 해석할 때 `[mattermost.status]`가 있는지 이미 검사했습니다. 설정을 손으로
                // 만든 경우(시험)를 위해 여기서도 막습니다.
                let (api, channel_id) = match (&api, &channel_id) {
                    (Some(api), Some(channel_id)) => (api, channel_id),
                    _ => {
                        return Err(HubConfigError::MattermostActions(
                            "needs the [mattermost.status] table: the buttons use its bot_token_file, api_url and channel_id"
                                .to_owned(),
                        ));
                    }
                };
                Some(Arc::new(
                    actions.resolve(Arc::clone(api), channel_id.as_str())?,
                ))
            }
            None => None,
        };
        Ok(Mattermost {
            token_sha256: sha256_hex(&token),
            allowed_user_ids: self.allowed_user_ids.clone(),
            ui_base_url,
            actions,
            timezones: Arc::new(TimezoneLookup::new(api, fallback.clone())),
            day_zone: (fallback, self.timezone.clone()),
        })
    }
}

impl Mattermost {
    /// 요청에 실려 온 토큰이 설정 토큰과 같은지 알려 줍니다.
    ///
    /// 두 값의 SHA-256을 **상수 시간**으로 비교합니다([`constant_time_eq`]). 비교
    /// 시간이 앞부분이 맞는지에 따라 달라지면 글자를 하나씩 맞혀 가는 타이밍 공격이
    /// 가능해집니다. 두 해시는 늘 64자라 길이 차이도 정보를 새지 않습니다. 받은
    /// 토큰의 앞뒤 공백은 떼지 않습니다.
    pub(crate) fn token_matches(&self, presented: &str) -> bool {
        let digest = sha256_hex(presented);
        constant_time_eq(digest.as_bytes(), self.token_sha256.as_bytes())
    }

    /// 이 Mattermost 사용자 id가 명령을 쓸 수 있는지 알려 줍니다.
    pub(crate) fn allows(&self, user_id: &str) -> bool {
        self.allowed_user_ids
            .iter()
            .any(|allowed| allowed == user_id)
    }

    /// 목록이 30행을 넘을 때 적을 상세 화면 주소입니다. 없으면 `None`입니다.
    pub(crate) fn ui_base_url(&self) -> Option<&str> {
        self.ui_base_url.as_deref()
    }

    /// 글의 버튼 설정입니다. `[mattermost.actions]` 표가 없으면 `None`입니다.
    pub(crate) fn actions(&self) -> Option<&Arc<MattermostActions>> {
        self.actions.as_ref()
    }

    /// 사용자 `user_id`의 시간대입니다 (M5 4단계 §1·§4). `/ccw show`처럼 한 사람이
    /// 읽는 글의 시각을 그 사람의 시간대로 적을 때 씁니다.
    ///
    /// 사용자가 없거나, 봇 토큰이 없거나, 프로필을 읽지 못하면 대체 시간대입니다.
    /// 실패를 따로 알리지 않습니다. 시각은 글의 부수적인 부분이고 글은 늘 나가야
    /// 하기 때문입니다. 결과는 사용자별로 캐시되어 바로 돌아오는 경우가 많습니다.
    /// 사용자 id는 이 설정의 `allowed_user_ids`에 든 것만 넘기십시오. 조회가 그
    /// 사용자들로 한정되어 캐시의 크기가 정해집니다.
    pub(crate) async fn timezone_of(&self, user_id: Option<&str>) -> TimeZone {
        self.timezones.zone_of(user_id).await
    }

    /// 사용량(M8)을 날짜로 묶을 때 쓰는 시간대와 그 이름입니다: `[mattermost] timezone`.
    ///
    /// 사용자별 조회와 캐시를 거치지 않는 값입니다. 사용량 표는 여러 사람이 같이
    /// 보는 표라 사용자별 시간대가 아니라 한 기준을 씁니다.
    pub(crate) fn day_zone(&self) -> (&TimeZone, &str) {
        (&self.day_zone.0, &self.day_zone.1)
    }

    /// 고정 상태 글의 "갱신" 시각에 쓰는 시간대의 출처입니다 (M5 4단계 §4).
    /// `allowed_user_ids`의 첫 사용자의 시간대이고, 알 수 없으면 대체 시간대입니다.
    pub(crate) fn status_timezone(&self) -> StatusTimezone {
        StatusTimezone::new(
            Arc::clone(&self.timezones),
            self.allowed_user_ids.first().cloned(),
        )
    }
}

/// 봇 토큰으로 Mattermost REST API를 부르는 클라이언트입니다 (M5 2단계 §5).
///
/// 리다이렉트를 따라가지 않고 요청마다 상한이 있습니다. 토큰은 안에만 있고 `Debug`
/// 출력에서 가려집니다. 글의 버튼과 사용자 시간대 조회가 같은 클라이언트를 씁니다.
fn new_api(status: &MattermostStatus) -> Result<Arc<dyn StatusApi>, HubConfigError> {
    let http = client().map_err(|failure| {
        HubConfigError::Mattermost(format!(
            "cannot build the HTTP client for the Mattermost API: {}",
            failure.describe()
        ))
    })?;
    Ok(Arc::new(MattermostApi::new(
        http,
        status.api_url().clone(),
        status.bot_token().to_owned(),
    )))
}

impl MattermostStatusConfig {
    /// `[mattermost.status]` 표를 해석하고 검증합니다.
    ///
    /// 파일을 읽지 않습니다. 봇 토큰 파일은 [`Self::resolve`]에서 읽습니다.
    pub(crate) fn from_toml_part(file: MattermostStatusFile) -> Result<Self, HubConfigError> {
        let invalid = |reason: String| HubConfigError::MattermostStatus(reason);
        // 뒤에 `/api/v4/…`를 붙이므로 알림의 `ui_base_url`과 같은 검사를 씁니다.
        let api_url =
            http_base_url(&file.api_url).map_err(|reason| invalid(format!("api_url {reason}")))?;
        // 비밀 파일의 경로를 읽습니다. 빈 경로는 "없음"과 다른 오류입니다.
        if file.bot_token_file.trim().is_empty() {
            return Err(invalid("bot_token_file must not be empty".to_owned()));
        }
        if !is_channel_id(&file.channel_id) {
            return Err(invalid(format!(
                "channel_id must be {ID_LEN} lower-case letters or digits, not {:?}",
                file.channel_id
            )));
        }
        Ok(Self {
            api_url,
            bot_token_file: PathBuf::from(file.bot_token_file),
            channel_id: file.channel_id,
            debounce: bounded_duration(
                file.debounce,
                "debounce",
                DEFAULT_DEBOUNCE,
                DEBOUNCE_RANGE,
                invalid,
            )?,
            refresh: bounded_duration(
                file.refresh,
                "refresh",
                DEFAULT_REFRESH,
                REFRESH_RANGE,
                invalid,
            )?,
        })
    }

    /// 봇 토큰 파일을 읽어 바로 쓸 수 있는 설정을 만듭니다. 허브가 **시작할 때** 한 번
    /// 부릅니다.
    ///
    /// 파일이 없거나 읽을 수 없거나, 권한이 `0600`·`0640`이 아니거나, 비어 있으면
    /// 오류입니다. 오류 메시지에는 경로와 권한만 들어가고 토큰은 들어가지 않습니다.
    pub fn resolve(&self) -> Result<MattermostStatus, HubConfigError> {
        let token = read_secret(&self.bot_token_file)?;
        let invalid = |reason: &str| HubConfigError::MattermostStatus(reason.to_owned());
        // 이미 검사한 주소입니다. 경로 접두사가 있어도(`https://호스트/mm`) `join`이 그
        // 접두사를 지키도록 경로를 `/`로 끝냅니다.
        let mut api_url = Url::parse(&self.api_url)
            .map_err(|_| invalid("api_url cannot be used as a base URL"))?;
        if api_url.path() != "/" {
            api_url.set_path(&format!("{}/", api_url.path()));
        }
        // 범위 안의 길이는 모두 `std::time::Duration`으로 옮길 수 있습니다.
        let to_std = |value: Duration| {
            StdDuration::try_from(value)
                .map_err(|_| invalid("a time length is out of range for the worker"))
        };
        Ok(MattermostStatus {
            api_url,
            channel_id: self.channel_id.clone(),
            bot_token: token,
            debounce: to_std(self.debounce)?,
            refresh: to_std(self.refresh)?,
        })
    }
}

impl MattermostStatus {
    /// Mattermost 서버의 기본 주소입니다. 경로가 `/`로 끝납니다.
    pub(crate) fn api_url(&self) -> &Url {
        &self.api_url
    }

    /// 고정 글을 올릴 채널의 id입니다.
    pub(crate) fn channel_id(&self) -> &str {
        &self.channel_id
    }

    /// 봇 토큰입니다. `Authorization: Bearer` 머리글로만 쓰입니다. **로그와 오류 메시지에
    /// 적지 마십시오.**
    pub(crate) fn bot_token(&self) -> &str {
        &self.bot_token
    }

    /// 상태가 바뀐 뒤 글을 고치기까지 기다리는 시간입니다.
    pub(crate) fn debounce(&self) -> StdDuration {
        self.debounce
    }

    /// 변화가 없어도 글을 다시 쓰는 주기입니다.
    pub(crate) fn refresh(&self) -> StdDuration {
        self.refresh
    }
}

impl MattermostActionsConfig {
    /// `[mattermost.actions]` 표를 해석하고 검증합니다.
    ///
    /// 파일을 읽지 않습니다. 서명 키 파일은 [`Self::resolve`]에서 읽습니다.
    pub(crate) fn from_toml_part(file: MattermostActionsFile) -> Result<Self, HubConfigError> {
        let invalid = |reason: String| HubConfigError::MattermostActions(reason);
        // 뒤에 끝점의 경로(`/api/v1/mattermost/…`)를 붙이므로 `[dist] public_url`과 같은
        // 검사를 씁니다.
        let hub_url =
            http_base_url(&file.hub_url).map_err(|reason| invalid(format!("hub_url {reason}")))?;
        // 비밀 파일의 경로를 읽습니다. 빈 경로는 "없음"과 다른 오류입니다.
        if file.secret_file.trim().is_empty() {
            return Err(invalid("secret_file must not be empty".to_owned()));
        }
        Ok(Self {
            hub_url,
            secret_file: PathBuf::from(file.secret_file),
            expires: bounded_duration(
                file.expires,
                "expires",
                DEFAULT_ACTION_EXPIRES,
                ACTION_EXPIRES_RANGE,
                invalid,
            )?,
        })
    }

    /// 서명 키 파일을 읽어 바로 쓸 수 있는 설정을 만듭니다. 허브가 **시작할 때** 한 번
    /// 부릅니다.
    ///
    /// `api`와 `channel_id`는 `[mattermost.status]`에서 준비한 것입니다
    /// ([`MattermostConfig::resolve`]). 버튼은 그 봇 토큰·`api_url`·`channel_id`를 함께
    /// 쓰므로 사용자 시간대 조회(M5 4단계)와 한 Mattermost API 클라이언트를 공유합니다.
    ///
    /// 서명 키 파일이 없거나 읽을 수 없거나, 권한이 `0600`·`0640`이 아니거나, 비어
    /// 있거나, [`MIN_ACTION_KEY_BYTES`]바이트 미만이면 오류입니다. 오류 메시지에는 경로와
    /// 이유만 들어가고 내용은 들어가지 않습니다.
    pub(crate) fn resolve(
        &self,
        api: Arc<dyn StatusApi>,
        channel_id: &str,
    ) -> Result<MattermostActions, HubConfigError> {
        let key = read_secret(&self.secret_file)?;
        if key.len() < MIN_ACTION_KEY_BYTES {
            return Err(HubConfigError::SecretUnusable {
                path: self.secret_file.clone(),
                reason: "is too short to sign with: it must hold at least 32 bytes (make one with `openssl rand -hex 32`)",
            });
        }
        // 범위 안의 길이는 모두 `std::time::Duration`으로 옮길 수 있습니다.
        let expires = StdDuration::try_from(self.expires).map_err(|_| {
            HubConfigError::MattermostActions(
                "a time length is out of range for the buttons".to_owned(),
            )
        })?;
        Ok(MattermostActions {
            hub_url: self.hub_url.clone(),
            secret_file: self.secret_file.clone(),
            key: key.into_bytes(),
            expires,
            channel_id: channel_id.to_owned(),
            api,
        })
    }
}

impl MattermostActions {
    /// Mattermost가 버튼·대화상자로 부르는 hub의 주소입니다(끝의 `/`는 뗐습니다).
    /// `/ccw map`이 웹 UI로 건 링크의 기본 주소로 씁니다(M6 4단계, docs/tasks/m6.md §4).
    pub(crate) fn hub_url(&self) -> &str {
        &self.hub_url
    }

    /// 버튼이 부르는 끝점의 주소입니다(`{hub_url}/api/v1/mattermost/action`).
    pub(crate) fn action_url(&self) -> String {
        format!("{}{ACTION_PATH}", self.hub_url)
    }

    /// 대화상자가 제출을 보내는 끝점의 주소입니다(`{hub_url}/api/v1/mattermost/dialog`).
    pub(crate) fn dialog_url(&self) -> String {
        format!("{}{DIALOG_PATH}", self.hub_url)
    }

    /// `target`의 버튼에 넣을 서명된 `context`입니다 (§2). `now`(유닉스 초)부터
    /// `expires` 동안 유효합니다. 글을 보내는 때에 만듭니다.
    pub(crate) fn context(&self, target: &Target, now: i64) -> Value {
        signed::context(&self.key, target, self.expiry(now))
    }

    /// 검사를 마친 값과 같은 내용의 대화상자 `state`입니다. 종류·세션 id·만료 시각·
    /// 서명이 모두 버튼의 것입니다. 그래서 대화상자는 버튼과 같은 때에 만료됩니다.
    pub(crate) fn state(&self, claim: &Claim) -> String {
        signed::state(&self.key, claim.kind, &claim.session_id, claim.expires_at)
    }

    /// 버튼의 `context`를 검사합니다 (§2). `now`는 유닉스 초입니다.
    pub(crate) fn verify_context(&self, context: &Value, now: i64) -> Option<Claim> {
        signed::verify_context(&self.key, context, now)
    }

    /// 대화상자의 `state`를 검사합니다 (§2). `now`는 유닉스 초입니다.
    pub(crate) fn verify_state(&self, state: &str, now: i64) -> Option<Claim> {
        signed::verify_state(&self.key, state, now)
    }

    /// 봇 토큰으로 부르는 Mattermost API입니다. 대화상자를 열고 채널에 글을 올립니다.
    pub(crate) fn api(&self) -> &dyn StatusApi {
        self.api.as_ref()
    }

    /// 원격 조작을 받았다고 알리는 글을 올리는 채널의 id입니다.
    pub(crate) fn channel_id(&self) -> &str {
        &self.channel_id
    }

    /// 버튼에 적은 값이 만료하기까지의 시간입니다.
    pub(crate) fn expires(&self) -> StdDuration {
        self.expires
    }

    /// 버튼 서명 키가 든 파일의 경로입니다. 시작 로그에 적습니다. 내용은 어디에도
    /// 적지 않습니다.
    pub(crate) fn secret_file(&self) -> &std::path::Path {
        &self.secret_file
    }

    /// `now`에 만든 버튼의 만료 시각(유닉스 초)입니다.
    fn expiry(&self, now: i64) -> i64 {
        let secs = i64::try_from(self.expires.as_secs()).unwrap_or(i64::MAX);
        now.saturating_add(secs)
    }
}

/// 시험용 만들기입니다. 토큰 파일을 읽지 않고 바로 만들어 작업자 시험이 짧은
/// 시간으로 돌게 합니다. 운영 코드는 [`MattermostStatusConfig::resolve`]만 씁니다.
#[cfg(test)]
impl MattermostStatus {
    /// 채널과 시간들을 직접 넣어 만듭니다. 주소와 토큰은 가짜 값입니다.
    pub(crate) fn for_tests(channel_id: &str, debounce: StdDuration, refresh: StdDuration) -> Self {
        Self {
            api_url: Url::parse("http://127.0.0.1:8065/").expect("a static, valid URL"),
            channel_id: channel_id.to_owned(),
            bot_token: "test-bot-token".to_owned(),
            debounce,
            refresh,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `db`만 있는 설정에 `[mattermost]` 부분을 덧붙여 해석합니다.
    fn parse(mattermost: &str) -> Result<Option<MattermostConfig>, HubConfigError> {
        crate::config::HubConfig::from_toml(&format!("db = 'x'\n{mattermost}"))
            .map(|config| config.mattermost)
    }

    /// 명세 §1의 예시 그대로입니다.
    fn spec_example() -> String {
        "[mattermost]\n\
         command_token_file = \"/etc/ccwatch/mattermost-command-token\"\n\
         allowed_user_ids = [\"user01example0000000000001\"]\n"
            .to_owned()
    }

    #[test]
    fn the_spec_example_parses() {
        let config = parse(&spec_example())
            .expect("valid")
            .expect("the slash command is on");
        assert_eq!(
            config.command_token_file,
            PathBuf::from("/etc/ccwatch/mattermost-command-token")
        );
        assert_eq!(config.allowed_user_ids, ["user01example0000000000001"]);
        // 대체 시간대를 적지 않으면 `UTC`입니다(M5 4단계 §3).
        assert_eq!(config.timezone, DEFAULT_TIMEZONE);
        assert_eq!(DEFAULT_TIMEZONE, "UTC");
        // 여러 사용자를 적을 수 있습니다.
        let config =
            parse("[mattermost]\ncommand_token_file = '/t'\nallowed_user_ids = ['u1', 'u2']\n")
                .expect("valid")
                .expect("on");
        assert_eq!(config.allowed_user_ids, ["u1", "u2"]);
    }

    #[test]
    fn no_table_means_the_slash_command_is_off() {
        for src in [
            "db = 'x'\n",
            "db = 'x'\n[notify]\n",
            "db = 'x'\nlisten = '127.0.0.1:7878'\n",
        ] {
            let config = crate::config::HubConfig::from_toml(src).expect("valid");
            assert!(config.mattermost.is_none(), "{src:?}");
        }
        assert_eq!(parse("").expect("valid"), None);
    }

    #[test]
    fn the_table_needs_both_keys_and_nothing_else() {
        for (src, needle) in [
            (
                "[mattermost]\ncommand_token_file = '/t'\n",
                "allowed_user_ids",
            ),
            (
                "[mattermost]\nallowed_user_ids = ['u1']\n",
                "command_token_file",
            ),
            ("[mattermost]\n", "command_token_file"),
            (
                "[mattermost]\ncommand_token_file = '/t'\nallowed_user_ids = ['u1']\nextra = 1\n",
                "extra",
            ),
        ] {
            let err = parse(src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
        }
    }

    #[test]
    fn unusable_values_are_rejected_with_the_key_named() {
        for (src, needle) in [
            (
                "[mattermost]\ncommand_token_file = ''\nallowed_user_ids = ['u1']\n",
                "[mattermost] command_token_file must not be empty",
            ),
            (
                "[mattermost]\ncommand_token_file = '  '\nallowed_user_ids = ['u1']\n",
                "[mattermost] command_token_file must not be empty",
            ),
            (
                "[mattermost]\ncommand_token_file = '/t'\nallowed_user_ids = []\n",
                "[mattermost] allowed_user_ids must list at least one",
            ),
            (
                "[mattermost]\ncommand_token_file = '/t'\nallowed_user_ids = ['u1', '']\n",
                "allowed_user_ids entry 1 must not be empty",
            ),
            (
                "[mattermost]\ncommand_token_file = '/t'\nallowed_user_ids = ['u1', '  ']\n",
                "allowed_user_ids entry 1 must not be empty",
            ),
            (
                "[mattermost]\ncommand_token_file = '/t'\nallowed_user_ids = [' u1']\n",
                "allowed_user_ids entry 0 must not be padded with spaces",
            ),
            (
                "[mattermost]\ncommand_token_file = '/t'\nallowed_user_ids = ['u1', 'u1']\n",
                "allowed_user_ids entry 1 is the same user id",
            ),
            // 자료형이 다른 값도 오류입니다.
            (
                "[mattermost]\ncommand_token_file = 7\nallowed_user_ids = ['u1']\n",
                "command_token_file",
            ),
            (
                "[mattermost]\ncommand_token_file = '/t'\nallowed_user_ids = 'u1'\n",
                "allowed_user_ids",
            ),
        ] {
            let err = parse(src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
        }
    }

    #[test]
    fn the_unresolved_config_shows_the_path_but_never_holds_the_token() {
        let config = parse(&spec_example()).expect("valid").expect("on");
        let shown = format!("{config:?}");
        assert!(
            shown.contains("/etc/ccwatch/mattermost-command-token"),
            "{shown}"
        );
        // 해석하기 전에는 토큰 파일을 읽지 않습니다. 없는 파일을 가리켜도 유효합니다.
        // `HubConfig` 전체의 `Debug` 출력에도 토큰이 들어갈 자리가 없습니다.
        let whole = crate::config::HubConfig::from_toml(&format!("db = 'x'\n{}", spec_example()))
            .expect("valid");
        assert_eq!(whole.mattermost, Some(config));
    }

    #[cfg(unix)]
    fn write_secret(path: &std::path::Path, text: &str, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => panic!("remove the old secret: {err}"),
        }
        std::fs::write(path, text).expect("write the token");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
    }

    /// 임시 토큰 파일을 가리키는 설정입니다.
    #[cfg(unix)]
    fn with_token_file(file: &std::path::Path) -> MattermostConfig {
        parse(&format!(
            "[mattermost]\ncommand_token_file = '{}'\nallowed_user_ids = ['u1', 'u2']\n",
            file.display()
        ))
        .expect("valid")
        .expect("on")
    }

    /// 토큰 파일에 든 비밀입니다. 로그·오류·`Debug` 어디에도 새면 안 됩니다.
    #[cfg(unix)]
    const SECRET: &str = "mm_SECRET-COMMAND-TOKEN";

    #[cfg(unix)]
    #[test]
    fn a_loose_token_file_stops_the_hub_from_starting() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("mattermost-command-token");
        let config = with_token_file(&file);
        // `fs::write`는 0644로 만듭니다. 느슨한 권한으로는 시작하지 않습니다.
        std::fs::write(&file, SECRET).expect("token");
        let err = config.resolve(None).expect_err("0644 must be refused");
        assert!(
            matches!(err, HubConfigError::SecretMode { mode: 0o644, .. }),
            "{err:?}"
        );
        assert!(!err.to_string().contains("SECRET"), "{err}");
        assert!(!format!("{err:?}").contains("SECRET"), "{err:?}");
        assert!(
            err.to_string().ends_with(
                "mattermost-command-token has mode 0644; run `chmod 600` (or `chmod 640`) on it"
            ),
            "{err}"
        );
        // 파일이 없거나 비어 있어도 시작하지 않습니다. 어느 오류에도 내용이 없습니다.
        let missing = with_token_file(&dir.path().join("missing"));
        let err = missing.resolve(None).expect_err("missing");
        assert!(
            matches!(err, HubConfigError::SecretUnreadable { .. }),
            "{err:?}"
        );
        assert!(!err.to_string().contains("SECRET"), "{err}");
        for content in ["", "  \n"] {
            write_secret(&file, content, 0o600);
            let err = config.resolve(None).expect_err("empty");
            assert!(matches!(err, HubConfigError::SecretEmpty { .. }), "{err:?}");
        }
        // 디렉터리는 파일이 아닙니다.
        let dir_token = with_token_file(dir.path());
        let err = dir_token.resolve(None).expect_err("a directory");
        assert!(err.to_string().contains("not a regular file"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn a_private_token_file_is_read_and_only_its_hash_is_kept() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("mattermost-command-token");
        let config = with_token_file(&file);
        for mode in [0o600, 0o640] {
            // 파일의 앞뒤 공백·개행은 뗍니다.
            write_secret(&file, &format!("  {SECRET}\n\n"), mode);
            let mattermost = config
                .resolve(Some("http://hub.test".to_owned()))
                .expect("a private file is read");
            assert!(mattermost.token_matches(SECRET), "{mode:04o}");
            // 받은 토큰의 앞뒤 공백·개행은 떼지 않습니다. 빈 값과 틀린 값도 거짓입니다.
            let padded = format!(" {SECRET} ");
            let newline = format!("{SECRET}\n");
            for wrong in [
                "",
                "x",
                "mm_SECRET-COMMAND-TOKENX",
                padded.as_str(),
                newline.as_str(),
            ] {
                assert!(!mattermost.token_matches(wrong), "{wrong:?}");
            }
            // 해시는 토큰이 아닙니다. 해시를 받은 토큰으로 보내도 맞지 않습니다.
            assert!(!mattermost.token_matches(&sha256_hex(SECRET)));
            assert_eq!(mattermost.ui_base_url(), Some("http://hub.test"));
            assert!(mattermost.allows("u1") && mattermost.allows("u2"));
            assert!(!mattermost.allows("u3"));
            // 대소문자를 가립니다. 사용자 id는 그 글자 그대로 비교합니다.
            assert!(!mattermost.allows("U1"));

            // 토큰도 그 해시도 어느 출력에도 보이지 않습니다.
            let digest = sha256_hex(SECRET);
            for shown in [
                format!("{mattermost:?}"),
                format!("{config:?}"),
                mattermost.ui_base_url().unwrap_or_default().to_string(),
            ] {
                assert!(!shown.contains("SECRET"), "{shown}");
                assert!(!shown.contains(&digest), "{shown}");
            }
            assert!(
                format!("{mattermost:?}").contains("token_sha256: \"<redacted>\""),
                "{}",
                format!("{mattermost:?}")
            );
        }
        // 알림이 꺼져 있으면 화면 주소가 없습니다.
        let none = config.resolve(None).expect("read");
        assert_eq!(none.ui_base_url(), None);
    }

    // ---- `[mattermost] timezone` (docs/tasks/m5-4.md §3, §5-6): 시작할 때의 검사 ----

    /// 임시 토큰 파일과 대체 시간대 `timezone`을 가리키는 설정입니다.
    #[cfg(unix)]
    fn with_timezone_file(file: &std::path::Path, timezone: &str) -> MattermostConfig {
        parse(&format!(
            "[mattermost]\ncommand_token_file = '{}'\nallowed_user_ids = ['u1', 'u2']\n\
             timezone = '{timezone}'\n",
            file.display()
        ))
        .expect("valid")
        .expect("on")
    }

    /// 시스템 tzdb가 있으면 참입니다. 없는 환경에서는 tzdb가 필요한 시험을 건너뜁니다.
    fn has_tzdb() -> bool {
        std::path::Path::new("/usr/share/zoneinfo/Asia/Seoul").is_file()
    }

    #[cfg(unix)]
    #[test]
    fn a_fallback_time_zone_the_system_does_not_know_stops_the_hub_from_starting() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("mattermost-command-token");
        write_secret(&file, SECRET, 0o600);

        // 모양은 IANA 이름이지만 시스템 tzdb에 없습니다. 글을 보낼 때가 아니라 시작할
        // 때 알려야 합니다. 오류에 토큰은 들어가지 않습니다.
        for unknown in ["Mars/Olympus", "Asia/Seul", "KST"] {
            let config = with_timezone_file(&file, unknown);
            let err = config
                .resolve(None)
                .expect_err("an unknown time zone must stop the hub");
            assert!(
                matches!(err, HubConfigError::Mattermost(_)),
                "{unknown}: {err:?}"
            );
            let text = err.to_string();
            assert!(
                text.contains(&format!(
                    "[mattermost] timezone {unknown:?} is not in this system's time zone database"
                )),
                "{unknown}: {text}"
            );
            assert!(text.contains("install tzdata"), "{unknown}: {text}");
            assert!(!text.contains("SECRET"), "{unknown}: {text}");
            assert!(!format!("{err:?}").contains("SECRET"), "{unknown}: {err:?}");
        }

        // `UTC`(기본값)는 tzdb가 없어도 찾습니다. 대체 시간대 검사가 다른 검사를
        // 막지 않습니다: 토큰 파일이 느슨하면 여전히 그 오류입니다. (있는 파일을 덮어쓰면
        // 권한이 그대로 남으니 권한까지 0644로 둡니다.)
        let utc = with_timezone_file(&file, "UTC");
        utc.resolve(None).expect("UTC is always known");
        write_secret(&file, SECRET, 0o644);
        let err = utc.resolve(None).expect_err("0644 must be refused");
        assert!(
            matches!(err, HubConfigError::SecretMode { mode: 0o644, .. }),
            "{err:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_known_fallback_time_zone_is_used_for_a_user_whose_zone_cannot_be_read() {
        if !has_tzdb() {
            eprintln!("skipping: this system has no /usr/share/zoneinfo");
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("mattermost-command-token");
        write_secret(&file, SECRET, 0o600);
        // `[mattermost.status]`가 없어 봇 토큰이 없으면 조회하지 않고 대체 시간대입니다.
        let config = with_timezone_file(&file, "Asia/Seoul");
        let mattermost = config.resolve(None).expect("Asia/Seoul is in the tzdb");
        let seoul = named_zone("Asia/Seoul").expect("Asia/Seoul");
        assert_eq!(mattermost.timezone_of(Some("u1")).await, seoul);
        assert_eq!(mattermost.timezone_of(None).await, seoul);
        // 토큰도 그 해시도 어느 출력에도 보이지 않습니다. 시간대 조회 상태에는 API
        // 클라이언트가 없습니다.
        let digest = sha256_hex(SECRET);
        for shown in [
            format!("{mattermost:?}"),
            format!("{config:?}"),
            mattermost.ui_base_url().unwrap_or_default().to_string(),
        ] {
            assert!(!shown.contains("SECRET"), "{shown}");
            assert!(!shown.contains(&digest), "{shown}");
        }
        let shown = format!("{mattermost:?}");
        assert!(shown.contains("api: None"), "{shown}");
        assert!(
            shown.contains("fallback: TimeZone(TZif(\"Asia/Seoul\"))"),
            "the fallback time zone is the configured one: {shown}"
        );
    }

    // ---- `[mattermost.status]` (docs/tasks/m5-2.md §1, §6-1) ----

    /// `[mattermost]` 표에 `[mattermost.status]` 부분을 덧붙여 해석하고 고정 상태 글
    /// 표만 돌려줍니다. 표가 없으면 `None`입니다.
    fn parse_status(status: &str) -> Result<Option<MattermostStatusConfig>, HubConfigError> {
        crate::config::HubConfig::from_toml(&format!("db = 'x'\n{}{status}", spec_example()))
            .map(|config| config.mattermost.and_then(|mattermost| mattermost.status))
    }

    /// 명세 §1의 `[mattermost.status]` 예시 그대로입니다.
    fn spec_status() -> String {
        "[mattermost.status]\n\
         api_url = \"http://127.0.0.1:8065\"                       # Mattermost 서버 주소\n\
         bot_token_file = \"/etc/ccwatch/mattermost-bot-token\"    # 봇 개인 액세스 토큰(비밀)\n\
         channel_id = \"chan01example0000000000001\"\n\
         debounce = \"30s\"        # 선택, 기본 30s, 5s 이상 10m 이하\n\
         refresh = \"5m\"          # 선택, 기본 5m, 1m 이상 1h 이하. 변화가 없어도 지속 시간을 새로 쓰는 주기\n"
            .to_owned()
    }

    /// 필수 키 세 개만 든 표입니다.
    fn bare_status() -> String {
        "[mattermost.status]\napi_url = 'http://127.0.0.1:8065'\nbot_token_file = '/t'\nchannel_id = 'chan01example0000000000001'\n".to_owned()
    }

    #[test]
    fn the_status_table_is_off_unless_it_is_present() {
        for src in ["db = 'x'\n", "db = 'x'\n[notify]\n"] {
            let config = crate::config::HubConfig::from_toml(src).expect("valid");
            assert!(config.mattermost.is_none(), "{src:?}");
        }
        let config = crate::config::HubConfig::from_toml(&format!("db = 'x'\n{}", spec_example()))
            .expect("valid")
            .mattermost
            .expect("the slash command is on");
        assert_eq!(config.status, None, "the pinned post is off by default");
        assert_eq!(parse_status("").expect("valid"), None);
    }

    #[test]
    fn the_status_spec_example_parses_with_its_own_values() {
        let status = parse_status(&spec_status())
            .expect("valid")
            .expect("the pinned post is on");
        assert_eq!(status.api_url, "http://127.0.0.1:8065");
        assert_eq!(
            status.bot_token_file,
            PathBuf::from("/etc/ccwatch/mattermost-bot-token")
        );
        assert_eq!(status.channel_id, "chan01example0000000000001");
        assert_eq!(status.debounce, Duration::seconds(30));
        assert_eq!(status.refresh, Duration::seconds(300));
    }

    #[test]
    fn the_optional_keys_have_defaults_and_accept_their_whole_ranges() {
        let status = parse_status(&bare_status())
            .expect("valid")
            .expect("the pinned post is on");
        assert_eq!(status.debounce, DEFAULT_DEBOUNCE);
        assert_eq!(status.refresh, DEFAULT_REFRESH);
        assert_eq!(DEFAULT_DEBOUNCE, Duration::seconds(30));
        assert_eq!(DEFAULT_REFRESH, Duration::seconds(5 * 60));
        assert_eq!(
            DEBOUNCE_RANGE,
            (Duration::seconds(5), Duration::seconds(600))
        );
        assert_eq!(
            REFRESH_RANGE,
            (Duration::seconds(60), Duration::seconds(3_600))
        );

        // 범위의 양 끝은 받습니다. 시간 길이는 `[notify]`와 같은 표기를 씁니다.
        for (debounce, refresh, want_debounce, want_refresh) in [
            ("5s", "1m", 5, 60),
            ("10m", "60m", 600, 3_600),
            ("2m30s", "90s", 150, 90),
            // 단위 없는 숫자는 분입니다(`[notify]`와 같습니다).
            ("6", "30", 360, 1_800),
        ] {
            let src = format!(
                "[mattermost.status]\napi_url = 'http://h'\nbot_token_file = '/t'\n\
                 channel_id = 'chan01example0000000000001'\ndebounce = '{debounce}'\nrefresh = '{refresh}'\n"
            );
            let status = parse_status(&src)
                .expect("valid")
                .expect("the pinned post is on");
            assert_eq!(
                status.debounce,
                Duration::seconds(want_debounce),
                "{debounce}"
            );
            assert_eq!(status.refresh, Duration::seconds(want_refresh), "{refresh}");
        }
    }

    #[test]
    fn a_status_table_needs_its_three_keys_and_nothing_else() {
        for (src, needle) in [
            (
                "[mattermost.status]\nbot_token_file = '/t'\nchannel_id = 'chan01example0000000000001'\n",
                "api_url",
            ),
            (
                "[mattermost.status]\napi_url = 'http://h'\nchannel_id = 'chan01example0000000000001'\n",
                "bot_token_file",
            ),
            (
                "[mattermost.status]\napi_url = 'http://h'\nbot_token_file = '/t'\n",
                "channel_id",
            ),
            ("[mattermost.status]\n", "api_url"),
            // M5 4단계에서 없앤 키입니다. 시각은 사용자의 시간대로 적으므로 대체 시간대는
            // `[mattermost] timezone`에 적습니다. 남아 있으면 모르는 키입니다.
            (
                "[mattermost.status]\napi_url = 'http://h'\nbot_token_file = '/t'\nchannel_id = 'chan01example0000000000001'\nutc_offset = '+09:00'\n",
                "utc_offset",
            ),
            (
                "[mattermost.status]\napi_url = 'http://h'\nbot_token_file = '/t'\nchannel_id = 'chan01example0000000000001'\nchannel = 'x'\n",
                "channel",
            ),
            (
                "[mattermost.status]\napi_url = 'http://h'\nbot_token_file = '/t'\nchannel_id = 'chan01example0000000000001'\ninterval = '1m'\n",
                "interval",
            ),
        ] {
            let err = parse_status(src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
        }
        // `[mattermost]` 없이 `[mattermost.status]`만 두면 TOML 구조상 `[mattermost]`의
        // 필수 키가 빠집니다. 고정 상태 글만 켤 수는 없습니다.
        let err = crate::config::HubConfig::from_toml(&format!("db = 'x'\n{}", spec_status()))
            .expect_err("the parent table's keys are missing");
        assert!(err.to_string().contains("command_token_file"), "{err}");
    }

    #[test]
    fn unusable_status_values_are_rejected_with_the_key_named() {
        let with = |key_values: &str| {
            format!(
                "[mattermost.status]\napi_url = 'http://h'\nbot_token_file = '/t'\n\
                 channel_id = 'chan01example0000000000001'\n{key_values}"
            )
        };
        for (src, needle) in [
            (
                with("debounce = '4s'\n"),
                "debounce must be between 5s and 10m, not \"4s\"",
            ),
            (
                with("debounce = '10m1s'\n"),
                "debounce must be between 5s and 10m",
            ),
            (
                with("debounce = '0s'\n"),
                "debounce must be between 5s and 10m",
            ),
            (
                with("debounce = 'soon'\n"),
                "debounce must be a time length",
            ),
            (with("debounce = ''\n"), "debounce must be a time length"),
            (
                with("refresh = '59s'\n"),
                "refresh must be between 1m and 1h, not \"59s\"",
            ),
            (
                with("refresh = '61m'\n"),
                "refresh must be between 1m and 1h",
            ),
            (
                with("refresh = '2h'\n"),
                "refresh must be between 1m and 1h",
            ),
            (with("refresh = 'later'\n"), "refresh must be a time length"),
        ] {
            let err = parse_status(src.as_str()).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
            assert!(
                err.to_string().contains("[mattermost.status]"),
                "{src:?} -> {err}"
            );
        }
        for (src, needle) in [
            (
                "[mattermost.status]\napi_url = 'http://h'\nbot_token_file = '/t'\nchannel_id = 'chan01example000000000000'\n",
                "channel_id must be 26 lower-case letters or digits, not \"chan01example000000000000\"",
            ),
            (
                "[mattermost.status]\napi_url = 'http://h'\nbot_token_file = '/t'\nchannel_id = 'chan01example0000000000001w'\n",
                "channel_id must be 26 lower-case letters",
            ),
            (
                "[mattermost.status]\napi_url = 'http://h'\nbot_token_file = '/t'\nchannel_id = 'CHAN01EXAMPLE0000000000001'\n",
                "channel_id must be 26 lower-case letters",
            ),
            (
                "[mattermost.status]\napi_url = 'http://h'\nbot_token_file = '/t'\nchannel_id = 'chan01example000000000000-'\n",
                "channel_id must be 26 lower-case letters",
            ),
            (
                "[mattermost.status]\napi_url = 'http://h'\nbot_token_file = '/t'\nchannel_id = ''\n",
                "channel_id must be 26 lower-case letters",
            ),
            (
                "[mattermost.status]\napi_url = ''\nbot_token_file = '/t'\nchannel_id = 'chan01example0000000000001'\n",
                "api_url is empty",
            ),
            (
                "[mattermost.status]\napi_url = '127.0.0.1:8065'\nbot_token_file = '/t'\nchannel_id = 'chan01example0000000000001'\n",
                "api_url is not an absolute http:// or https:// URL",
            ),
            (
                "[mattermost.status]\napi_url = 'ftp://h'\nbot_token_file = '/t'\nchannel_id = 'chan01example0000000000001'\n",
                "api_url is not an absolute",
            ),
            (
                "[mattermost.status]\napi_url = 'http://h/?x=1'\nbot_token_file = '/t'\nchannel_id = 'chan01example0000000000001'\n",
                "api_url must not contain",
            ),
            (
                "[mattermost.status]\napi_url = 'http://h/#x'\nbot_token_file = '/t'\nchannel_id = 'chan01example0000000000001'\n",
                "api_url must not contain",
            ),
            (
                "[mattermost.status]\napi_url = 'http://h'\nbot_token_file = ''\nchannel_id = 'chan01example0000000000001'\n",
                "bot_token_file must not be empty",
            ),
            (
                "[mattermost.status]\napi_url = 'http://h'\nbot_token_file = '  '\nchannel_id = 'chan01example0000000000001'\n",
                "bot_token_file must not be empty",
            ),
        ] {
            let err = parse_status(src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
            assert!(
                err.to_string().contains("[mattermost.status]"),
                "{src:?} -> {err}"
            );
        }
        // 자료형이 다른 값도 오류입니다. 디버깅할 때 어느 키인지 알 수 있게 키 이름을 적습니다.
        for (key_values, needle) in [
            ("debounce = 30\n", "debounce"),
            ("refresh = []\n", "refresh"),
            ("api_url = 8065\n", "api_url"),
            ("channel_id = ['x']\n", "channel_id"),
            ("bot_token_file = 7\n", "bot_token_file"),
        ] {
            let err = parse_status(&with(key_values)).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{key_values:?} -> {err}");
        }
    }

    // ---- `[mattermost] timezone` (docs/tasks/m5-4.md §3, §5-6) ----

    /// `[mattermost]` 표에 `timezone` 줄을 더한 TOML입니다.
    fn with_timezone(timezone: &str) -> String {
        format!("[mattermost]\ncommand_token_file = '/t'\nallowed_user_ids = ['u1']\n{timezone}")
    }

    #[test]
    fn the_timezone_key_is_an_optional_iana_name() {
        // 적지 않으면 `UTC`입니다. IANA 이름의 모양이면 받습니다(대소문자는 가리지
        // 않습니다). 시스템 tzdb에 있는지는 시작할 때 봅니다.
        for (written, parsed) in [
            ("", "UTC"),
            ("timezone = 'Asia/Seoul'\n", "Asia/Seoul"),
            ("timezone = 'utc'\n", "utc"),
            (
                "timezone = 'America/Argentina/Buenos_Aires'\n",
                "America/Argentina/Buenos_Aires",
            ),
            ("timezone = 'Etc/GMT+5'\n", "Etc/GMT+5"),
        ] {
            let config = parse(&with_timezone(written))
                .expect("valid")
                .expect("the slash command is on");
            assert_eq!(config.timezone, parsed, "{written:?}");
        }
    }

    #[test]
    fn an_unusable_timezone_key_is_rejected_with_the_key_named() {
        for (timezone, needle) in [
            ("timezone = ''\n", "[mattermost] timezone must not be empty"),
            (
                "timezone = '  '\n",
                "[mattermost] timezone must not be empty",
            ),
            (
                "timezone = ' Asia/Seoul'\n",
                "[mattermost] timezone must not be padded with spaces",
            ),
            (
                "timezone = 'Asia/Seoul '\n",
                "[mattermost] timezone must not be padded with spaces",
            ),
            // 옛 고정 상태 글의 `utc_offset`처럼 오프셋을 적은 경우입니다.
            (
                "timezone = '+09:00'\n",
                "timezone must be an IANA time zone name such as Asia/Seoul, not \"+09:00\"",
            ),
            (
                "timezone = '-05:00'\n",
                "timezone must be an IANA time zone name such as Asia/Seoul",
            ),
            (
                "timezone = 'EST5EDT,M3.2.0,M11.1.0'\n",
                "timezone must be an IANA time zone name such as Asia/Seoul",
            ),
            (
                "timezone = '/Asia/Seoul'\n",
                "must be an IANA time zone name",
            ),
            (
                "timezone = 'Asia/Seoul/'\n",
                "must be an IANA time zone name",
            ),
            (
                "timezone = '../Asia/Seoul'\n",
                "must be an IANA time zone name",
            ),
            ("timezone = '서울'\n", "must be an IANA time zone name"),
            (
                &format!("timezone = '{}'\n", "a".repeat(65)),
                "must be an IANA time zone name",
            ),
        ] {
            let err = parse(&with_timezone(timezone)).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{timezone:?} -> {err}");
            assert!(
                err.to_string().contains("[mattermost] timezone"),
                "{timezone:?} -> {err}"
            );
        }
        // 자료형이 다른 값도 오류입니다.
        for (timezone, needle) in [
            ("timezone = 9\n", "timezone"),
            ("timezone = ['Asia/Seoul']\n", "timezone"),
            ("timezone = true\n", "timezone"),
        ] {
            let err = parse(&with_timezone(timezone)).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{timezone:?} -> {err}");
        }
    }

    #[test]
    fn the_api_url_loses_its_trailing_slash_and_keeps_a_path_prefix() {
        let with_url = |api_url: &str| {
            format!(
                "[mattermost.status]\napi_url = '{api_url}'\nbot_token_file = '/t'\n\
                 channel_id = 'chan01example0000000000001'\n"
            )
        };
        for (written, parsed) in [
            ("http://127.0.0.1:8065", "http://127.0.0.1:8065"),
            ("http://127.0.0.1:8065/", "http://127.0.0.1:8065"),
            ("http://127.0.0.1:8065///", "http://127.0.0.1:8065"),
            ("https://mm.example.com", "https://mm.example.com"),
            ("https://mm.example.com/mm/", "https://mm.example.com/mm"),
            ("http://[::1]:8065", "http://[::1]:8065"),
        ] {
            let status = parse_status(&with_url(written))
                .expect("valid")
                .expect("the pinned post is on");
            assert_eq!(status.api_url, parsed, "{written}");
        }
    }

    #[test]
    fn the_unresolved_status_shows_paths_but_never_holds_a_token() {
        let config = parse_status(&spec_status()).expect("valid").expect("on");
        let shown = format!("{config:?}");
        assert!(
            shown.contains("/etc/ccwatch/mattermost-bot-token"),
            "{shown}"
        );
        assert!(shown.contains("http://127.0.0.1:8065"), "{shown}");
        // 해석하기 전에는 토큰 파일을 읽지 않습니다. 없는 파일을 가리켜도 유효합니다.
        // `HubConfig` 전체의 `Debug` 출력에도 토큰이 들어갈 자리가 없습니다.
        let whole = crate::config::HubConfig::from_toml(&format!(
            "db = 'x'\n{}{}",
            spec_example(),
            spec_status()
        ))
        .expect("valid");
        assert_eq!(whole.mattermost.expect("on").status, Some(config));
    }

    /// 임시 봇 토큰 파일을 가리키는 고정 상태 글 설정입니다.
    #[cfg(unix)]
    fn with_bot_token_file(file: &std::path::Path) -> MattermostStatusConfig {
        parse_status(&format!(
            "[mattermost.status]\napi_url = 'http://127.0.0.1:8065'\nbot_token_file = '{}'\n\
             channel_id = 'chan01example0000000000001'\ndebounce = '45s'\nrefresh = '20m'\n",
            file.display()
        ))
        .expect("valid")
        .expect("the pinned post is on")
    }

    /// 봇 토큰 파일에 든 비밀입니다. 로그·오류·`Debug` 어디에도 새면 안 됩니다.
    #[cfg(unix)]
    const BOT_TOKEN: &str = "mm_SECRET-BOT-TOKEN";

    #[cfg(unix)]
    #[test]
    fn a_loose_bot_token_file_stops_the_hub_from_starting() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("mattermost-bot-token");
        let config = with_bot_token_file(&file);
        // `fs::write`는 0644로 만듭니다. 느슨한 권한으로는 시작하지 않습니다. 오류에는
        // 경로와 권한만 들어가고 토큰은 들어가지 않습니다.
        std::fs::write(&file, BOT_TOKEN).expect("token");
        let err = config.resolve().expect_err("0644 must be refused");
        assert!(
            matches!(err, HubConfigError::SecretMode { mode: 0o644, .. }),
            "{err:?}"
        );
        let text = err.to_string();
        assert!(
            text.ends_with(
                "mattermost-bot-token has mode 0644; run `chmod 600` (or `chmod 640`) on it"
            ),
            "{text}"
        );
        assert!(!text.contains("SECRET"), "{text}");
        assert!(!format!("{err:?}").contains("SECRET"), "{err:?}");

        // 파일이 없거나 비어 있거나 여러 줄이어도 시작하지 않습니다. 어느 오류에도
        // 내용이 없습니다.
        let missing = with_bot_token_file(&dir.path().join("missing"));
        let err = missing.resolve().expect_err("missing");
        assert!(
            matches!(err, HubConfigError::SecretUnreadable { .. }),
            "{err:?}"
        );
        assert!(!err.to_string().contains("SECRET"), "{err}");
        for content in ["", "  \n", "SECRET-FIRST\nSECRET-SECOND"] {
            write_secret(&file, content, 0o600);
            let err = config.resolve().expect_err("unusable");
            assert!(
                matches!(
                    &err,
                    HubConfigError::SecretEmpty { .. } | HubConfigError::SecretUnusable { .. }
                ),
                "{content:?} -> {err:?}"
            );
            assert!(!err.to_string().contains("SECRET"), "{content:?} -> {err}");
        }
        // 디렉터리는 파일이 아닙니다.
        let dir_token = with_bot_token_file(dir.path());
        let err = dir_token.resolve().expect_err("a directory");
        assert!(err.to_string().contains("not a regular file"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn a_private_bot_token_file_is_read_and_only_its_presence_is_shown() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("mattermost-bot-token");
        let config = with_bot_token_file(&file);
        for mode in [0o600, 0o640] {
            // 파일의 앞뒤 공백·개행은 뗍니다.
            write_secret(&file, &format!("  {BOT_TOKEN}\n\n"), mode);
            let status = config.resolve().expect("a private file is read");
            assert_eq!(status.bot_token(), BOT_TOKEN, "{mode:04o}");
            assert_eq!(status.channel_id(), "chan01example0000000000001");
            assert_eq!(status.debounce(), StdDuration::from_secs(45));
            assert_eq!(status.refresh(), StdDuration::from_secs(20 * 60));
            assert_eq!(
                status.api_url().as_str(),
                "http://127.0.0.1:8065/",
                "the base ends with `/` so endpoints join under it"
            );
            assert_eq!(
                status
                    .api_url()
                    .join("api/v4/posts/x/patch")
                    .expect("joined")
                    .as_str(),
                "http://127.0.0.1:8065/api/v4/posts/x/patch"
            );
            // 토큰도 그 해시도(해시가 있을 리 없지만) 어느 출력에도 보이지 않습니다.
            for shown in [format!("{status:?}"), format!("{config:?}")] {
                assert!(!shown.contains("SECRET"), "{shown}");
            }
            let shown = format!("{status:?}");
            assert!(shown.contains("bot_token: \"<redacted>\""), "{}", shown);
            assert!(shown.contains("chan01example0000000000001"), "{shown}");
        }
        // 경로 접두사가 있는 주소도 `/`로 끝납니다. `join`이 접두사를 지키게 합니다.
        // 토큰 파일은 위의 차례가 0640으로 남겨 둔 그대로입니다.
        let prefixed = parse_status(&format!(
            "[mattermost.status]\napi_url = 'https://mm.example.com/team/mm'\n\
             bot_token_file = '{}'\nchannel_id = 'chan01example0000000000001'\n",
            file.display()
        ))
        .expect("valid")
        .expect("on")
        .resolve()
        .expect("the token is read");
        assert_eq!(
            prefixed.api_url().as_str(),
            "https://mm.example.com/team/mm/"
        );
        assert_eq!(
            prefixed
                .api_url()
                .join("api/v4/posts")
                .expect("joined")
                .as_str(),
            "https://mm.example.com/team/mm/api/v4/posts"
        );
    }

    // ---- `[mattermost.actions]` (docs/tasks/m5-3.md §1, §6-1) ----

    /// `[mattermost]`·`[mattermost.status]` 뒤에 `[mattermost.actions]` 부분을 덧붙여
    /// 해석하고 버튼 표만 돌려줍니다. 표가 없으면 `None`입니다.
    fn parse_actions(actions: &str) -> Result<Option<MattermostActionsConfig>, HubConfigError> {
        crate::config::HubConfig::from_toml(&format!(
            "db = 'x'\n{}{}{actions}",
            spec_example(),
            spec_status()
        ))
        .map(|config| config.mattermost.and_then(|mattermost| mattermost.actions))
    }

    /// 명세 §1의 `[mattermost.actions]` 예시 그대로입니다.
    fn spec_actions() -> String {
        "[mattermost.actions]\n\
         hub_url = \"http://100.64.0.10:7878\"                         # Mattermost가 부를 hub 주소\n\
         secret_file = \"/etc/ccwatch/mattermost-action-secret\"     # 버튼 서명 키(비밀, 32바이트 이상)\n\
         expires = \"7d\"                                             # 선택, 기본 7d, 10m 이상 30d 이하\n"
            .to_owned()
    }

    /// 필수 키 두 개만 든 표입니다. `with`는 표에 더 적을 줄입니다.
    fn actions_table(with: &str) -> String {
        format!(
            "[mattermost.actions]\nhub_url = 'http://100.64.0.10:7878'\nsecret_file = '/k'\n{with}"
        )
    }

    #[test]
    fn the_actions_table_is_off_unless_it_is_present() {
        let config = parse(&format!("{}{}", spec_example(), spec_status()))
            .expect("valid")
            .expect("the slash command is on");
        assert_eq!(config.actions, None, "the buttons are off by default");
        assert_eq!(parse_actions("").expect("valid"), None);
    }

    #[test]
    fn the_actions_table_needs_the_status_table() {
        // 버튼은 봇 토큰·`api_url`·`channel_id`를 함께 쓰므로 `[mattermost.status]`가 있어야
        // 합니다. 없으면 설정 오류입니다.
        let err = crate::config::HubConfig::from_toml(&format!(
            "db = 'x'\n{}{}",
            spec_example(),
            spec_actions()
        ))
        .expect_err("must be rejected");
        assert!(
            err.to_string()
                .contains("[mattermost.actions] needs the [mattermost.status] table"),
            "{err}"
        );
        // `[mattermost]` 없이 `[mattermost.actions]`만 두면 `[mattermost]`의 필수 키가
        // 빠집니다. 버튼만 켤 수는 없습니다.
        let err = crate::config::HubConfig::from_toml(&format!("db = 'x'\n{}", spec_actions()))
            .expect_err("the parent table's keys are missing");
        assert!(err.to_string().contains("command_token_file"), "{err}");
    }

    #[test]
    fn the_actions_spec_example_parses_with_its_own_values() {
        let actions = parse_actions(&spec_actions())
            .expect("valid")
            .expect("the buttons are on");
        assert_eq!(actions.hub_url, "http://100.64.0.10:7878");
        assert_eq!(
            actions.secret_file,
            PathBuf::from("/etc/ccwatch/mattermost-action-secret")
        );
        assert_eq!(actions.expires, Duration::days(7));
    }

    #[test]
    fn the_optional_expires_has_a_default_and_accepts_its_whole_range() {
        let actions = parse_actions(&actions_table(""))
            .expect("valid")
            .expect("the buttons are on");
        assert_eq!(actions.expires, DEFAULT_ACTION_EXPIRES);
        assert_eq!(DEFAULT_ACTION_EXPIRES, Duration::days(7));
        assert_eq!(
            ACTION_EXPIRES_RANGE,
            (Duration::minutes(10), Duration::days(30))
        );
        // 범위의 양 끝은 받습니다. 시간 길이는 `[notify]`와 같은 표기를 씁니다.
        for (text, secs) in [
            ("10m", 600),
            ("30d", 2_592_000),
            ("1h30m", 5_400),
            // 단위 없는 숫자는 분입니다(`[notify]`와 같습니다).
            ("60", 3_600),
            ("1w", 604_800),
        ] {
            let actions = parse_actions(&actions_table(&format!("expires = '{text}'\n")))
                .expect("valid")
                .expect("the buttons are on");
            assert_eq!(actions.expires.whole_seconds(), secs, "{text}");
        }
    }

    #[test]
    fn an_actions_table_needs_its_two_keys_and_nothing_else() {
        for (src, needle) in [
            ("[mattermost.actions]\nsecret_file = '/k'\n", "hub_url"),
            (
                "[mattermost.actions]\nhub_url = 'http://100.64.0.10:7878'\n",
                "secret_file",
            ),
            ("[mattermost.actions]\n", "hub_url"),
            (
                "[mattermost.actions]\nhub_url = 'http://h'\nsecret_file = '/k'\nurl = 'x'\n",
                "url",
            ),
        ] {
            // 빠진 키와 모르는 키는 TOML 해석 단계에서 걸립니다. 어느 키인지가 적힙니다.
            let err = parse_actions(src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
        }
    }

    #[test]
    fn unusable_actions_values_are_rejected_with_the_key_named() {
        for (src, needle) in [
            (
                actions_table("expires = '9m'\n"),
                "[mattermost.actions] expires must be between 10m and 30d, not \"9m\"",
            ),
            (
                actions_table("expires = '30d1s'\n"),
                "expires must be between 10m and 30d",
            ),
            (
                actions_table("expires = '0s'\n"),
                "expires must be between 10m and 30d",
            ),
            (
                actions_table("expires = '31d'\n"),
                "expires must be between 10m and 30d",
            ),
            (
                actions_table("expires = 'soon'\n"),
                "expires must be a time length",
            ),
            (
                actions_table("expires = ''\n"),
                "expires must be a time length",
            ),
            (
                actions_table("expires = '-1h'\n"),
                "expires must be a time length",
            ),
        ] {
            let err = parse_actions(src.as_str()).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
            assert!(
                err.to_string().contains("[mattermost.actions]"),
                "{src:?} -> {err}"
            );
        }
        let with =
            |key_values: &str| format!("[mattermost.actions]\nsecret_file = '/k'\n{key_values}");
        for (src, needle) in [
            (with("hub_url = ''\n"), "hub_url is empty"),
            (
                with("hub_url = '100.64.0.10:7878'\n"),
                "hub_url is not an absolute http:// or https:// URL",
            ),
            (with("hub_url = 'ftp://h'\n"), "hub_url is not an absolute"),
            (
                with("hub_url = 'http://h/?x=1'\n"),
                "hub_url must not contain",
            ),
            (
                with("hub_url = 'http://h/#x'\n"),
                "hub_url must not contain",
            ),
            (with("hub_url = '  '\n"), "hub_url is empty"),
            (
                "[mattermost.actions]\nhub_url = 'http://h'\nsecret_file = ''\n".to_owned(),
                "secret_file must not be empty",
            ),
            (
                "[mattermost.actions]\nhub_url = 'http://h'\nsecret_file = '  '\n".to_owned(),
                "secret_file must not be empty",
            ),
        ] {
            let err = parse_actions(src.as_str()).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
            assert!(
                err.to_string().contains("[mattermost.actions]"),
                "{src:?} -> {err}"
            );
        }
        // 자료형이 다른 값도 오류입니다. 디버깅할 때 어느 키인지 알 수 있게 키 이름을 적습니다.
        for (src, needle) in [
            (
                "[mattermost.actions]\nhub_url = 'http://h'\nsecret_file = '/k'\nexpires = 7\n",
                "expires",
            ),
            (
                "[mattermost.actions]\nhub_url = 'http://h'\nsecret_file = '/k'\nexpires = true\n",
                "expires",
            ),
            (
                "[mattermost.actions]\nhub_url = 7878\nsecret_file = '/k'\n",
                "hub_url",
            ),
            (
                "[mattermost.actions]\nhub_url = 'http://h'\nsecret_file = []\n",
                "secret_file",
            ),
        ] {
            let err = parse_actions(src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
        }
    }

    #[test]
    fn the_hub_url_loses_its_trailing_slash_and_keeps_a_path_prefix() {
        let with_url = |hub_url: &str| {
            format!("[mattermost.actions]\nhub_url = '{hub_url}'\nsecret_file = '/k'\n")
        };
        for (written, parsed) in [
            ("http://100.64.0.10:7878", "http://100.64.0.10:7878"),
            ("http://100.64.0.10:7878/", "http://100.64.0.10:7878"),
            ("http://100.64.0.10:7878///", "http://100.64.0.10:7878"),
            ("https://hub.example.ts.net", "https://hub.example.ts.net"),
            (
                "https://hub.example/ts/ccwatch/",
                "https://hub.example/ts/ccwatch",
            ),
            ("http://[::1]:7878", "http://[::1]:7878"),
        ] {
            let actions = parse_actions(&with_url(written))
                .expect("valid")
                .expect("the buttons are on");
            assert_eq!(actions.hub_url, parsed, "{written}");
        }
    }

    #[test]
    fn the_unresolved_actions_shows_the_path_but_never_holds_a_key() {
        let config = parse_actions(&spec_actions())
            .expect("valid")
            .expect("the buttons are on");
        let shown = format!("{config:?}");
        assert!(
            shown.contains("/etc/ccwatch/mattermost-action-secret"),
            "{shown}"
        );
        assert!(shown.contains("http://100.64.0.10:7878"), "{shown}");
        // 해석하기 전에는 서명 키 파일을 읽지 않습니다. 없는 파일을 가리켜도 유효합니다.
        // `HubConfig` 전체의 `Debug` 출력에도 키가 들어갈 자리가 없습니다.
        let whole = crate::config::HubConfig::from_toml(&format!(
            "db = 'x'\n{}{}{}",
            spec_example(),
            spec_status(),
            spec_actions()
        ))
        .expect("valid");
        let Some(mattermost) = whole.mattermost.as_ref() else {
            panic!("the [mattermost] table is on");
        };
        assert_eq!(mattermost.actions, Some(config));
        assert!(format!("{whole:?}").contains("/etc/ccwatch/mattermost-action-secret"));
    }

    /// 서명 키입니다. 로그·오류·`Debug` 어디에도 새면 안 됩니다.
    #[cfg(unix)]
    const ACTION_KEY: &str = "mm_SECRET-ACTION-KEY-0123456789abcdef";
    /// 32바이트 미만의 서명 키입니다.
    #[cfg(unix)]
    const SHORT_KEY: &str = "mm_SECRET-SHORT-KEY-0123";

    /// 세 비밀 파일(명령 토큰·봇 토큰·서명 키)을 임시 디렉터리에 둔 설정입니다.
    /// `expires`는 2시간입니다.
    #[cfg(unix)]
    fn with_action_files(dir: &std::path::Path) -> MattermostConfig {
        let Some(mattermost) = crate::config::HubConfig::from_toml(&format!(
            "db = 'x'\n\
             [mattermost]\ncommand_token_file = '{d}/command-token'\nallowed_user_ids = ['u1']\n\
             [mattermost.status]\napi_url = 'http://127.0.0.1:8065'\nbot_token_file = '{d}/bot-token'\n\
             channel_id = 'chan01example0000000000001'\n\
             [mattermost.actions]\nhub_url = 'http://100.64.0.10:7878/'\nsecret_file = '{d}/action-secret'\n\
             expires = '2h'\n",
            d = dir.display()
        ))
        .expect("valid")
        .mattermost
        else {
            panic!("the [mattermost] table is on");
        };
        mattermost
    }

    #[cfg(unix)]
    #[test]
    fn a_loose_or_short_action_secret_stops_the_hub_from_starting() {
        use crate::mattermost::action::Target;
        use ccwatch_core::wire::ActionKind;

        let dir = tempfile::tempdir().expect("temp dir");
        let command = dir.path().join("command-token");
        let bot = dir.path().join("bot-token");
        let key = dir.path().join("action-secret");
        let config = with_action_files(dir.path());
        write_secret(&command, SECRET, 0o600);
        write_secret(&bot, BOT_TOKEN, 0o600);
        assert_eq!(
            config.actions.as_ref().map(|a| a.secret_file.clone()),
            Some(key.clone())
        );

        // `fs::write`는 0644로 만듭니다. 느슨한 권한으로는 시작하지 않습니다. 오류에는
        // 경로와 권한만 들어가고 키는 들어가지 않습니다.
        std::fs::write(&key, ACTION_KEY).expect("key");
        let err = config.resolve(None).expect_err("0644 must be refused");
        assert!(
            matches!(&err, HubConfigError::SecretMode { mode: 0o644, path } if path == &key),
            "{err:?}"
        );
        assert!(
            err.to_string()
                .ends_with("action-secret has mode 0644; run `chmod 600` (or `chmod 640`) on it"),
            "{err}"
        );
        assert!(!err.to_string().contains("SECRET"), "{err}");
        assert!(!format!("{err:?}").contains("SECRET"), "{err:?}");

        // 비어 있거나, 32바이트 미만이거나, 여러 줄이어도 시작하지 못하게 합니다. 어느
        // 오류에도 내용이 없습니다.
        for (content, short) in [
            ("", false),
            ("  \n", false),
            (SHORT_KEY, true),
            ("SECRET-ONE\nSECRET-TWO", false),
        ] {
            write_secret(&key, content, 0o600);
            let err = config.resolve(None).expect_err("unusable");
            if short {
                assert!(
                    matches!(
                        &err,
                        HubConfigError::SecretUnusable { path, reason } if path == &key && reason.contains("at least 32 bytes")
                    ),
                    "{content:?} -> {err:?}"
                );
            } else {
                assert!(
                    matches!(
                        &err,
                        HubConfigError::SecretEmpty { .. } | HubConfigError::SecretUnusable { .. }
                    ),
                    "{content:?} -> {err:?}"
                );
            }
            assert!(!err.to_string().contains("SECRET"), "{content:?} -> {err}");
            assert!(
                !format!("{err:?}").contains("SECRET"),
                "{content:?} -> {err:?}"
            );
        }
        assert_eq!(MIN_ACTION_KEY_BYTES, 32);
        assert!(SHORT_KEY.len() < MIN_ACTION_KEY_BYTES);

        // 키가 맞아도 봇 토큰 파일이 느슨하면 시작하지 않습니다.
        write_secret(&key, ACTION_KEY, 0o600);
        write_secret(&bot, BOT_TOKEN, 0o644);
        let err = config
            .resolve(None)
            .expect_err("the bot token file is loose");
        assert!(
            matches!(&err, HubConfigError::SecretMode { mode: 0o644, path } if path == &bot),
            "{err:?}"
        );
        // 서명 키 파일이 없어도 시작하지 않습니다.
        write_secret(&bot, BOT_TOKEN, 0o600);
        let missing = crate::config::HubConfig::from_toml(&format!(
            "db = 'x'\n[mattermost]\ncommand_token_file = '{}'\nallowed_user_ids = ['u1']\n\
             [mattermost.status]\napi_url = 'http://127.0.0.1:8065'\nbot_token_file = '{}'\n\
             channel_id = 'chan01example0000000000001'\n\
             [mattermost.actions]\nhub_url = 'http://h'\nsecret_file = '{}'\n",
            command.display(),
            bot.display(),
            dir.path().join("missing").display()
        ))
        .expect("valid");
        let err = missing
            .mattermost
            .expect("on")
            .resolve(None)
            .expect_err("missing");
        assert!(
            matches!(err, HubConfigError::SecretUnreadable { .. }),
            "{err:?}"
        );
        assert!(!err.to_string().contains("SECRET"), "{err}");

        // 0600·0640이면 읽습니다. 파일의 앞뒤 공백·개행은 뗍니다.
        for mode in [0o600, 0o640] {
            write_secret(&key, &format!("  {ACTION_KEY}\n\n"), mode);
            let mattermost = config.resolve(None).expect("the key is read");
            let actions = mattermost.actions().expect("the buttons are on");
            // 키도 토큰도 어느 출력에도 보이지 않습니다.
            for shown in [format!("{mattermost:?}"), format!("{config:?}")] {
                assert!(!shown.contains("SECRET"), "{shown}");
            }
            let shown = format!("{actions:?}");
            assert!(shown.contains("key: \"<redacted>\""), "{shown}");
            assert!(shown.contains("api: \"<client>\""), "{shown}");
            assert!(shown.contains("action-secret"), "{shown}");
            assert_eq!(actions.expires(), StdDuration::from_secs(2 * 3_600));
            // 끝의 `/`는 뗐고 뒤에 끝점의 경로가 붙습니다.
            assert_eq!(
                actions.action_url(),
                "http://100.64.0.10:7878/api/v1/mattermost/action"
            );
            assert_eq!(
                actions.dialog_url(),
                "http://100.64.0.10:7878/api/v1/mattermost/dialog"
            );
            assert_eq!(actions.channel_id(), "chan01example0000000000001");
            // 파일에서 읽은 키로 서명하고 검증합니다.
            let target = Target {
                kind: ActionKind::Kill,
                session_id: "0b1d96c1-2222-4333-8444-555566667777".to_owned(),
            };
            let now = 1_796_774_400;
            let context = actions.context(&target, now);
            assert_eq!(context["exp"], now + 2 * 3_600, "{context}");
            let claim = actions
                .verify_context(&context, now)
                .expect("signed with the file's key");
            assert_eq!(claim.kind, ActionKind::Kill);
            assert_eq!(claim.expires_at, now + 2 * 3_600);
            assert!(actions.verify_context(&context, now + 2 * 3_600).is_none());
            let state = actions.state(&claim);
            assert_eq!(actions.verify_state(&state, now), Some(claim));
            // 다른 키로 서명한 값은 거절됩니다.
            let other = crate::mattermost::signed::context(
                b"another-key-that-is-long-enough-0000",
                &target,
                now + 60,
            );
            assert!(actions.verify_context(&other, now).is_none());
        }
    }
}
