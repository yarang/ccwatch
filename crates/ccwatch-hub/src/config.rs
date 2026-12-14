//! 허브 설정 (`hub.toml`).
//!
//! ```toml
//! listen = "127.0.0.1:7878"
//! db = "/var/lib/ccwatch/hub.db"
//! idle_after = "30m"
//!
//! [dist]                                     # M4: 없으면 /install.sh·/dist/… 는 404
//! dir = "/var/lib/ccwatch/dist"
//! public_url = "http://100.64.0.10:7878"
//!
//! [mattermost]                               # M5: 없으면 /api/v1/mattermost/command 는 404
//! command_token_file = "/etc/ccwatch/mattermost-command-token"
//! allowed_user_ids = ["user01example0000000000001"]
//! timezone = "Asia/Seoul"                    # 선택, 기본 "UTC". 사용자의 시간대를 모를 때 쓰는 시간대
//!
//! [mattermost.status]                        # M5 2단계: 채널의 고정 상태 글. 없으면 꺼짐
//! api_url = "http://127.0.0.1:8065"
//! bot_token_file = "/etc/ccwatch/mattermost-bot-token"
//! channel_id = "chan01example0000000000001"
//!
//! [mattermost.actions]                       # M5 3단계: 글의 버튼. 없으면 꺼짐
//! hub_url = "http://100.64.0.10:7878"
//! secret_file = "/etc/ccwatch/mattermost-action-secret"
//!
//! [[usage.providers]]                        # M8 2단계: 모델 이름 → 제공자. 없으면 기본 규칙만
//! prefix = "claude-"
//! name = "Anthropic"
//!
//! [[hosts]]
//! name = "mac-b"
//! token_sha256 = "<hex>"
//! group = "mac"                              # 선택(M11): 그룹(64자 이하)
//! display_name = "Mac B"                     # 선택(M11): 화면 표시 이름(64자 이하)
//! note = "주 개발 기기"                        # 선택(M11): 짧은 메모(200자 이하)
//! ```
//!
//! - `listen`: 묶을 주소입니다. 기본값은 `127.0.0.1:7878`입니다. M1에서는 읽기
//!   엔드포인트에 인증이 없으므로 **공인 인터페이스에 묶지 않습니다.** tailnet에
//!   공개하는 일은 `tailscale serve`가 합니다(§9, `docs/deploy.md`).
//! - `db`: SQLite 파일 경로입니다. 꼭 있어야 합니다.
//! - `idle_after`: `waiting_input`이 이 시간을 넘으면 `idle`로 보입니다. 기본값 `30m`.
//! - `[[hosts]]`: 기기마다 하나입니다. `name`은 기기 설정의 `host`와 같아야 하고
//!   `token_sha256`은 `ccwatch hub gen-token`이 출력한 해시(64자 16진수)입니다.
//!   기기에서 `ccwatch token init`으로 만든 해시도 같습니다(M4).
//! - `[[usage.providers]]`: 모델 이름의 접두사로 제공자를 정하는 규칙입니다(M8 2단계,
//!   [`UsageConfig`]). 없으면 기본 규칙만 씁니다.
//!
//! 모르는 키가 있으면 오류입니다. 기기 설정(`config.toml`)과 같은 규칙입니다.

use std::net::SocketAddr;
use std::path::Path;
use std::path::PathBuf;

use reqwest::Url;
use serde::Deserialize;
use serde::Serialize;
use time::Duration;

use ccwatch_core::duration::parse_duration;
use ccwatch_core::state::DEFAULT_IDLE_AFTER;

use crate::error::HubConfigError;
use crate::error::HubError;
use crate::mattermost::MattermostConfig;
use crate::mattermost::MattermostFile;
use crate::notify::NotifyConfig;
use crate::notify::config::NotifyFile;
use crate::token::is_sha256_hex;
use crate::usage::ProviderRule;

/// 기본 묶는 주소입니다.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:7878";

/// `[[hosts]]` 선택 항목 `group`의 최대 글자 수입니다(M11 1단계).
pub const MAX_HOST_GROUP_CHARS: usize = 64;

/// `[[hosts]]` 선택 항목 `display_name`의 최대 글자 수입니다(M11 1단계).
pub const MAX_HOST_DISPLAY_NAME_CHARS: usize = 64;

/// `[[hosts]]` 선택 항목 `note`의 최대 글자 수입니다(M11 1단계).
pub const MAX_HOST_NOTE_CHARS: usize = 200;

/// 기기(토큰) 하나의 등록 정보입니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostEntry {
    /// 기기 이름입니다. 기기 설정의 `host`와 같아야 합니다.
    pub name: String,
    /// 기기 토큰의 SHA-256(소문자 16진수 64자)입니다.
    pub token_sha256: String,
    /// 기기가 속한 그룹입니다(선택, M11 1단계). 없으면 API에서 `null`입니다(UI는 `"기타"` 표시).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// 화면에 보여 줄 표시 이름입니다(선택, M11 1단계). 있으면 DB의 `display_name`보다 우선합니다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// 운영자가 남긴 짧은 메모입니다(선택, M11 1단계).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl HostEntry {
    /// 이름과 토큰 해시만으로 기본 기기 등록 정보를 만듭니다(선택 항목은 모두 `None`).
    pub fn new(name: impl Into<String>, token_sha256: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            token_sha256: token_sha256.into(),
            group: None,
            display_name: None,
            note: None,
        }
    }
}

/// 허브 설정입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubConfig {
    /// 묶을 주소입니다.
    pub listen: SocketAddr,
    /// SQLite 파일 경로입니다.
    pub db: PathBuf,
    /// `waiting_input`이 `idle`이 되는 시간입니다.
    pub idle_after: Duration,
    /// 등록된 기기입니다.
    pub hosts: Vec<HostEntry>,
    /// 알림 설정(M2)입니다. `[notify]` 표가 없으면 `None`(알림 꺼짐)입니다.
    ///
    /// 비밀 파일은 아직 읽지 않았습니다. 허브가 시작할 때
    /// [`NotifyConfig::resolve`]로 읽습니다.
    pub notify: Option<NotifyConfig>,
    /// 설치 스크립트와 실행 파일 내보내기(M4)입니다. `[dist]` 표가 없으면 `None`이고,
    /// 그때 `/install.sh`와 `/dist/…`는 404입니다.
    pub dist: Option<DistConfig>,
    /// Mattermost 설정(M5)입니다. `[mattermost]` 표가 없으면 `None`(기능 끄짐)이고,
    /// 그때 `/api/v1/mattermost/command`는 404입니다. 부분 표 `[mattermost.status]`
    /// (채널의 고정 상태 글, M5 2단계)와 `[mattermost.actions]`(글의 버튼, M5 3단계)가
    /// 있으면 같은 표 안에 들어옵니다.
    ///
    /// 토큰 파일은 아직 읽지 않았습니다. 허브가 시작할 때
    /// [`MattermostConfig::resolve`]로 읽습니다. 토큰 값은 여기에 없습니다.
    pub mattermost: Option<MattermostConfig>,
    /// 토큰 사용량 설정(M8 2단계)입니다. `hub.toml`의 `[usage]`·`[[usage.providers]]`가
    /// 여기에 들어옵니다. 표가 없으면 빈 설정(기본 제공자 규칙만)입니다.
    pub usage: UsageConfig,
}

/// 토큰 사용량 설정입니다 (`hub.toml`의 `[usage]` 표, docs/tasks/m8.md §2).
///
/// ```toml
/// [[usage.providers]]                 # 모델 이름 → 제공자. 기본 규칙보다 먼저 맞아 봅니다
/// prefix = "claude-haiku-"            # 이 접두사로 시작하면
/// name = "Haiku"                      # 이 제공자입니다
/// ```
///
/// 표가 없으면 규칙이 없습니다. 그때는 코드의 기본 규칙(`usage::provider_of`)만으로
/// 제공자를 정합니다. 두 키가 모두 있어야 하고 비어 있으면 안 됩니다.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UsageConfig {
    /// 운영자가 정한 제공자 규칙입니다. 적은 차례대로 기본 규칙 앞에서 맞아 봅니다
    /// (먼저 맞는 것이 이깁니다).
    pub providers: Vec<ProviderRule>,
}

/// 운영자가 둘 수 있는 제공자 규칙의 상한입니다. 규칙 하나마다 저장소의 질의에
/// 묶는 매개변수 두 개와 조건 하나가 늘어나서 상한을 둡니다.
const MAX_PROVIDER_RULES: usize = 64;

/// 설치 스크립트와 실행 파일을 내보내는 설정입니다 (`hub.toml`의 `[dist]` 표,
/// docs/tasks/m4.md §2).
///
/// ```toml
/// [dist]
/// dir = "/var/lib/ccwatch/dist"            # ccwatch-<target> 파일과 SHA256SUMS
/// public_url = "http://100.64.0.10:7878"    # 설치 스크립트에 적어 넣는 허브 주소
/// ```
///
/// 두 키가 모두 있어야 합니다. 없는 키는 설정 오류입니다. 표가 없으면 기능이
/// 꺼집니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DistConfig {
    /// `ccwatch-<target>` 파일과 `SHA256SUMS`가 있는 디렉터리입니다. 절대 경로입니다.
    pub dir: PathBuf,
    /// 설치 스크립트에 적어 넣을 허브의 기본 주소입니다. 끝의 `/`는 뗐습니다.
    pub public_url: String,
}

/// 파일에 있는 그대로의 설정입니다.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct HubFile {
    listen: Option<String>,
    db: Option<String>,
    idle_after: Option<String>,
    hosts: Vec<HostEntry>,
    notify: Option<NotifyFile>,
    dist: Option<DistFile>,
    mattermost: Option<MattermostFile>,
    usage: Option<UsageFile>,
}

/// 파일에 있는 그대로의 `[usage]` 표입니다 (M8 2단계).
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct UsageFile {
    providers: Vec<ProviderFile>,
}

/// 파일에 있는 그대로의 `[[usage.providers]]` 항목입니다. 두 키가 모두 있어야 합니다.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderFile {
    prefix: String,
    name: String,
}

/// 파일에 있는 그대로의 `[dist]` 표입니다. 두 키가 모두 있어야 합니다.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DistFile {
    dir: String,
    public_url: String,
}

/// `ccwatch hub gen-token`이 출력하는 `[[hosts]]` 블록 하나입니다.
#[derive(Debug, Serialize)]
pub struct HostBlock {
    /// 블록의 `hosts` 목록입니다(한 항목).
    pub hosts: Vec<HostEntry>,
}

impl HubConfig {
    /// TOML 본문을 해석하고 검증합니다.
    pub fn from_toml(src: &str) -> Result<Self, HubConfigError> {
        let file: HubFile = toml::from_str(src)?;
        let listen: SocketAddr = file
            .listen
            .as_deref()
            .unwrap_or(DEFAULT_LISTEN)
            .parse()
            .map_err(|_| HubConfigError::Listen(file.listen.unwrap_or_default()))?;
        let Some(db) = file.db.filter(|db| !db.trim().is_empty()) else {
            return Err(HubConfigError::MissingDb);
        };
        let idle_after = match file.idle_after {
            Some(text) => {
                parse_duration(&text).map_err(|source| HubConfigError::IdleAfter(text, source))?
            }
            None => DEFAULT_IDLE_AFTER,
        };
        let mut hosts = Vec::with_capacity(file.hosts.len());
        for (index, mut host) in file.hosts.into_iter().enumerate() {
            let invalid = |reason: &str| HubConfigError::Host {
                index,
                reason: reason.to_owned(),
            };
            check_host_name(&host.name).map_err(|reason| invalid(&reason))?;
            if hosts.iter().any(|seen: &HostEntry| seen.name == host.name) {
                return Err(invalid("the same name appears twice"));
            }
            host.token_sha256 = host.token_sha256.trim().to_ascii_lowercase();
            if !is_sha256_hex(&host.token_sha256) {
                return Err(invalid(
                    "token_sha256 must be 64 hex characters from `ccwatch hub gen-token`",
                ));
            }
            if hosts
                .iter()
                .any(|seen: &HostEntry| seen.token_sha256 == host.token_sha256)
            {
                return Err(invalid("the same token is registered for another host"));
            }
            host.group = check_host_optional("group", host.group, MAX_HOST_GROUP_CHARS)
                .map_err(|reason| invalid(&reason))?;
            host.display_name = check_host_optional(
                "display_name",
                host.display_name,
                MAX_HOST_DISPLAY_NAME_CHARS,
            )
            .map_err(|reason| invalid(&reason))?;
            host.note = check_host_optional("note", host.note, MAX_HOST_NOTE_CHARS)
                .map_err(|reason| invalid(&reason))?;
            hosts.push(host);
        }
        Ok(Self {
            listen,
            db: PathBuf::from(db),
            idle_after,
            hosts,
            notify: NotifyConfig::from_toml_part(file.notify)?,
            dist: DistConfig::from_toml_part(file.dist)?,
            mattermost: MattermostConfig::from_toml_part(file.mattermost)?,
            usage: UsageConfig::from_toml_part(file.usage)?,
        })
    }

    /// 설정 파일을 읽습니다. 파일이 없으면 오류입니다.
    pub fn load(path: &Path) -> Result<Self, HubError> {
        let src = std::fs::read_to_string(path).map_err(|source| HubError::ConfigUnreadable {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_toml(&src).map_err(HubError::Config)
    }

    /// `host`를 찾습니다.
    pub fn host(&self, name: &str) -> Option<&HostEntry> {
        self.hosts.iter().find(|host| host.name == name)
    }
}

impl UsageConfig {
    /// `[usage]` 표를 해석하고 검사합니다. 표가 없으면 빈 설정입니다.
    fn from_toml_part(file: Option<UsageFile>) -> Result<Self, HubConfigError> {
        let Some(file) = file else {
            return Ok(Self::default());
        };
        if file.providers.len() > MAX_PROVIDER_RULES {
            return Err(HubConfigError::Usage(format!(
                "at most {MAX_PROVIDER_RULES} [[usage.providers]] entries are allowed, not {}",
                file.providers.len()
            )));
        }
        let mut providers = Vec::with_capacity(file.providers.len());
        for (index, entry) in file.providers.into_iter().enumerate() {
            let invalid = |key: &str| HubConfigError::UsageProvider {
                index,
                reason: format!("{key} must not be empty"),
            };
            if entry.prefix.trim().is_empty() {
                return Err(invalid("prefix"));
            }
            if entry.name.trim().is_empty() {
                return Err(invalid("name"));
            }
            providers.push(ProviderRule {
                prefix: entry.prefix,
                name: entry.name,
            });
        }
        Ok(Self { providers })
    }
}

impl DistConfig {
    /// `[dist]` 표를 해석하고 검증합니다. 표가 없으면 `None`(내보내기 끄짐)입니다.
    fn from_toml_part(file: Option<DistFile>) -> Result<Option<Self>, HubConfigError> {
        let Some(file) = file else {
            return Ok(None);
        };
        if file.dir.trim().is_empty() {
            return Err(HubConfigError::Dist("dir must not be empty".to_owned()));
        }
        let dir = PathBuf::from(&file.dir);
        // 허브는 systemd 서비스로 띄워 작업 디렉터리가 `/`입니다. 상대 경로는 뜻한
        // 곳과 다른 곳을 가리키므로 시작할 때 거절합니다.
        if !dir.is_absolute() {
            return Err(HubConfigError::Dist(
                "dir must be an absolute path such as /var/lib/ccwatch/dist".to_owned(),
            ));
        }
        let public_url = http_base_url(&file.public_url)
            .map_err(|reason| HubConfigError::Dist(format!("public_url {reason}")))?;
        Ok(Some(Self { dir, public_url }))
    }
}

/// `http://` 또는 `https://`의 절대 주소인지 검사하고 끝의 `/`를 뗍니다.
///
/// 물음표(`?`)나 `#`가 있으면 안 됩니다. 이 주소 뒤에 다른 경로(`/install.sh`·
/// `/dist/…`·`/#/s/<id>`)를 붙이는데, 그 뒤에 붙으면 다른 주소가 되기 때문입니다.
/// 알림의 `ui_base_url`과 `[dist] public_url`이 같은 검사를 씁니다.
pub(crate) fn http_base_url(text: &str) -> Result<String, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("is empty".to_owned());
    }
    let not_a_url = || "is not an absolute http:// or https:// URL".to_owned();
    let mut url = Url::parse(trimmed).map_err(|_| not_a_url())?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(not_a_url());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("must not contain `?` or `#`".to_owned());
    }
    url.set_fragment(None);
    Ok(url.to_string().trim_end_matches('/').to_owned())
}

/// 기기 이름이 설정에 쓸 수 있는 모양인지 검사합니다.
///
/// 비어 있거나 앞뒤에 공백이 있으면 안 됩니다. 공백까지 이름의 일부가 되어, 기기
/// 설정의 `host`와 몰래 어긋나기 때문입니다.
///
/// `ccwatch token init`도 토큰 파일을 **만들기 전에** 이 검사를 부릅니다. 등록할 수
/// 없는 이름으로 토큰을 만들면 허브가 그 기기를 영영 받지 않습니다.
pub fn check_host_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("name must not be empty".to_owned());
    }
    if name.trim() != name {
        return Err("name must not be padded with spaces".to_owned());
    }
    Ok(())
}

/// `[[hosts]]`의 선택 문자열 항목(`group`·`display_name`·`note`)을 검사하고 앞뒤 공백을 뗍니다.
///
/// - 제어 문자는 어느 자리에 있든 거절합니다.
/// - 앞뒤 공백을 뗀 뒤 비어 있으면 거절합니다.
/// - 글자 수(`chars().count()`)가 `max_chars`를 넘으면 거절합니다.
fn check_host_optional(
    field: &str,
    value: Option<String>,
    max_chars: usize,
) -> Result<Option<String>, String> {
    let Some(raw) = value else {
        return Ok(None);
    };
    if raw.chars().any(char::is_control) {
        return Err(format!("{field} must not contain control characters"));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    if trimmed.chars().count() > max_chars {
        return Err(format!("{field} must be at most {max_chars} characters"));
    }
    Ok(Some(trimmed.to_owned()))
}

/// `gen-token`이 출력할 `[[hosts]]` 블록을 만듭니다.
///
/// 이름은 설정 검사와 같은 규칙으로 검사합니다. 출력이 그대로 `hub.toml`에
/// 들어가야 합니다.
pub fn host_block(name: &str, token_sha256: &str) -> Result<String, HubConfigError> {
    let fail = |reason: String| HubConfigError::Host { index: 0, reason };
    check_host_name(name).map_err(fail)?;
    if !is_sha256_hex(token_sha256) {
        return Err(fail("token_sha256 must be 64 hex characters".to_owned()));
    }
    let block = HostBlock {
        hosts: vec![HostEntry::new(name, token_sha256)],
    };
    toml::to_string(&block).map_err(|source| fail(source.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn minimal() -> String {
        format!(
            "db = '/var/lib/ccwatch/hub.db'\n[[hosts]]\nname = 'mac-b'\ntoken_sha256 = '{SHA_A}'\n"
        )
    }

    #[test]
    fn parses_the_spec_example() {
        let config = HubConfig::from_toml(&format!(
            "listen = '127.0.0.1:7878'\ndb = '/var/lib/ccwatch/hub.db'\nidle_after = '30m'\n\n[[hosts]]\nname = 'mac-b'\ntoken_sha256 = '{SHA_A}'\n"
        ))
        .expect("valid config");
        assert_eq!(
            config.listen,
            "127.0.0.1:7878".parse::<SocketAddr>().expect("addr")
        );
        assert_eq!(config.db, PathBuf::from("/var/lib/ccwatch/hub.db"));
        assert_eq!(config.idle_after, Duration::seconds(1_800));
        assert_eq!(config.hosts.len(), 1);
        assert_eq!(config.hosts[0].name, "mac-b");
        assert_eq!(config.hosts[0].token_sha256, SHA_A);
        assert_eq!(config.host("mac-b").map(|h| h.name.as_str()), Some("mac-b"));
        assert!(config.host("mac-c").is_none());
    }

    #[test]
    fn listen_and_idle_after_have_defaults() {
        let config = HubConfig::from_toml(&minimal()).expect("valid config");
        assert_eq!(config.listen.to_string(), "127.0.0.1:7878");
        assert_eq!(DEFAULT_LISTEN, "127.0.0.1:7878");
        assert_eq!(config.idle_after, DEFAULT_IDLE_AFTER);
        assert_eq!(config.idle_after.whole_seconds(), 1_800);
    }

    #[test]
    fn every_key_is_parsed() {
        let config = HubConfig::from_toml(&format!(
            "listen = '[::1]:9000'\ndb = 'hub.db'\nidle_after = '2h'\n[[hosts]]\nname = 'a'\ntoken_sha256 = '{SHA_A}'\n[[hosts]]\nname = 'b'\ntoken_sha256 = '{SHA_B}'\n"
        ))
        .expect("valid config");
        assert_eq!(config.listen.to_string(), "[::1]:9000");
        assert_eq!(
            config.db,
            PathBuf::from("hub.db"),
            "a relative path is used as given"
        );
        assert_eq!(config.idle_after, Duration::hours(2));
        assert_eq!(
            config
                .hosts
                .iter()
                .map(|h| h.name.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
        // 대문자 해시는 소문자로 맞춥니다.
        let upper = HubConfig::from_toml(&minimal().replace(SHA_A, &SHA_A.to_uppercase()))
            .expect("valid config");
        assert_eq!(upper.hosts[0].token_sha256, SHA_A);
    }

    #[test]
    fn an_empty_config_has_no_hosts() {
        let config = HubConfig::from_toml("db = 'hub.db'\n").expect("valid config");
        assert!(config.hosts.is_empty());
        assert!(config.host("mac-b").is_none());
    }

    #[test]
    fn unknown_keys_are_rejected_at_both_levels() {
        for (src, needle) in [
            ("db = 'x'\nlstn = '127.0.0.1:7878'\n", "lstn"),
            ("db = 'x'\nidleAfter = '30m'\n", "idleAfter"),
            (
                "db = 'x'\n[[hosts]]\nname = 'a'\ntoken_sha256 = 'x'\ntoken = 'y'\n",
                "token",
            ),
            ("db = 'x'\n[[hosts]]\nnme = 'a'\n", "nme"),
        ] {
            let err = HubConfig::from_toml(src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
        }
    }

    #[test]
    fn unusable_values_are_rejected_with_the_key_named() {
        for (src, needle) in [
            ("listen = 'nope'\ndb = 'x'\n", "listen"),
            ("listen = '127.0.0.1'\ndb = 'x'\n", "listen"),
            ("db = 7\n", "db"),
            ("listen = '127.0.0.1:7878'\n", "db is missing"),
            ("db = '  '\n", "db is missing"),
            ("db = 'x'\nidle_after = 'soon'\n", "idle_after"),
            ("db = 'x'\nidle_after = '-5m'\n", "idle_after"),
            ("db = 'x'\nlisten = 7878\n", "listen"),
        ] {
            let err = HubConfig::from_toml(src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
        }
    }

    #[test]
    fn host_entries_are_validated() {
        let with = |name: &str, sha: &str| {
            format!("db = 'x'\n[[hosts]]\nname = '{name}'\ntoken_sha256 = '{sha}'\n")
        };
        for (src, needle) in [
            (with("", SHA_A), "name must not be empty"),
            (with(" mac-b", SHA_A), "padded"),
            (with("mac-b", ""), "64 hex"),
            (with("mac-b", "xyz"), "64 hex"),
            (with("mac-b", &SHA_A[..63]), "64 hex"),
            (
                format!(
                    "{}[[hosts]]\nname = 'mac-b'\ntoken_sha256 = '{SHA_B}'\n",
                    with("mac-b", SHA_A)
                ),
                "same name",
            ),
            (
                format!(
                    "{}[[hosts]]\nname = 'mac-c'\ntoken_sha256 = '{SHA_A}'\n",
                    with("mac-b", SHA_A)
                ),
                "same token",
            ),
        ] {
            let err = HubConfig::from_toml(&src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
            // 몇 번째 항목인지도 알려 줍니다.
            assert!(err.to_string().contains("[[hosts]] entry"), "{err}");
        }
    }

    #[test]
    fn loading_a_missing_file_is_an_error_naming_it() {
        let err = HubConfig::load(Path::new("/nonexistent/ccwatch/hub.toml")).expect_err("missing");
        assert!(
            err.to_string().contains("/nonexistent/ccwatch/hub.toml"),
            "{err}"
        );
    }

    #[test]
    fn the_hosts_block_round_trips_into_a_config() {
        let block = host_block("mac-b", SHA_A).expect("a block");
        assert_eq!(
            block,
            format!("[[hosts]]\nname = \"mac-b\"\ntoken_sha256 = \"{SHA_A}\"\n")
        );
        let config = HubConfig::from_toml(&format!("db = 'x'\n{block}")).expect("valid config");
        assert_eq!(config.hosts, vec![HostEntry::new("mac-b", SHA_A)]);
        assert_eq!(
            HubConfig::from_toml(&format!(
                "db = 'x'\n{}",
                host_block("ws l", SHA_B).expect("spaces are fine")
            ))
            .expect("valid")
            .hosts[0]
                .name,
            "ws l"
        );
    }

    #[test]
    fn host_optional_metadata_is_parsed_trimmed_and_validated() {
        let config = HubConfig::from_toml(&format!(
            "db = 'x'\n\
             [[hosts]]\n\
             name = 'mac-a'\n\
             token_sha256 = '{SHA_A}'\n\
             group = '  mac-dev  '\n\
             display_name = '  맥 에이  '\n\
             note = '  빌드·테스트 기기 (ARM64)  '\n\
             [[hosts]]\n\
             name = 'linux-a'\n\
             token_sha256 = '{SHA_B}'\n"
        ))
        .expect("valid config");
        assert_eq!(config.hosts[0].group.as_deref(), Some("mac-dev"));
        assert_eq!(config.hosts[0].display_name.as_deref(), Some("맥 에이"));
        assert_eq!(
            config.hosts[0].note.as_deref(),
            Some("빌드·테스트 기기 (ARM64)")
        );
        assert_eq!(config.hosts[1].group, None);
        assert_eq!(config.hosts[1].display_name, None);
        assert_eq!(config.hosts[1].note, None);

        // 글자 수 경계는 한글도 글자 수로 셉니다.
        let group_edge = "그".repeat(MAX_HOST_GROUP_CHARS);
        let name_edge = "표".repeat(MAX_HOST_DISPLAY_NAME_CHARS);
        let note_edge = "메".repeat(MAX_HOST_NOTE_CHARS);
        let edge = HubConfig::from_toml(&format!(
            "db = 'x'\n\
             [[hosts]]\n\
             name = 'mac-a'\n\
             token_sha256 = '{SHA_A}'\n\
             group = '{group_edge}'\n\
             display_name = '{name_edge}'\n\
             note = '{note_edge}'\n"
        ))
        .expect("exact max lengths are allowed");
        assert_eq!(edge.hosts[0].group.as_deref(), Some(group_edge.as_str()));
        assert_eq!(
            edge.hosts[0].display_name.as_deref(),
            Some(name_edge.as_str())
        );
        assert_eq!(edge.hosts[0].note.as_deref(), Some(note_edge.as_str()));

        // 빈 값·공백뿐·길이 초과·제어 문자는 모두 거절합니다.
        let with = |extra: &str| {
            format!("db = 'x'\n[[hosts]]\nname = 'mac-a'\ntoken_sha256 = '{SHA_A}'\n{extra}\n")
        };
        let cases = [
            (with("group = ''"), "group must not be empty"),
            (with("group = '   '"), "group must not be empty"),
            (
                with(&format!(
                    "group = '{}'",
                    "g".repeat(MAX_HOST_GROUP_CHARS + 1)
                )),
                "at most 64",
            ),
            (with("group = \"mac\\nops\""), "control characters"),
            (with("group = \"\\tmac\""), "control characters"),
            (with("display_name = ''"), "display_name must not be empty"),
            (
                with("display_name = '   '"),
                "display_name must not be empty",
            ),
            (
                with(&format!(
                    "display_name = '{}'",
                    "한".repeat(MAX_HOST_DISPLAY_NAME_CHARS + 1)
                )),
                "at most 64",
            ),
            (
                with("display_name = \"mac\\u001b[0m\""),
                "control characters",
            ),
            (with("note = ''"), "note must not be empty"),
            (with("note = '  '"), "note must not be empty"),
            (
                with(&format!(
                    "note = '{}'",
                    "메".repeat(MAX_HOST_NOTE_CHARS + 1)
                )),
                "at most 200",
            ),
            (with("note = \"줄1\\n줄2\""), "control characters"),
            (with("note = \"메모\\r\""), "control characters"),
        ];
        for (src, needle) in cases {
            let err = HubConfig::from_toml(&src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
            assert!(err.to_string().contains("[[hosts]] entry 0"), "{err}");
        }
    }

    #[test]
    fn a_name_that_cannot_be_registered_is_refused() {
        let err = host_block("", SHA_A).expect_err("empty");
        assert!(err.to_string().contains("name must not be empty"), "{err}");
        let err = host_block(" mac-b", SHA_A).expect_err("padded");
        assert!(err.to_string().contains("padded"), "{err}");
        let err = host_block("mac-b", "nothex").expect_err("bad hash");
        assert!(err.to_string().contains("64 hex"), "{err}");
    }

    // ---- `[dist]` (M4 §2) ----

    /// `[dist]` 부분을 `db` 만든 설정에 덧붙여 `[dist]` 표만 돌려줍니다.
    fn parse_dist(dist: &str) -> Result<Option<DistConfig>, HubConfigError> {
        HubConfig::from_toml(&format!("db = 'x'\n{dist}")).map(|config| config.dist)
    }

    #[test]
    fn the_dist_table_is_absent_by_default_and_turns_the_routes_off() {
        for src in [
            "db = 'x'\n",
            "db = 'x'\n[notify]\n",
            "db = 'x'\nlisten = '127.0.0.1:7878'\n",
        ] {
            let config = HubConfig::from_toml(src).expect("valid");
            assert!(config.dist.is_none(), "{src:?}");
        }
    }

    #[test]
    fn the_dist_example_parses_and_the_trailing_slash_is_trimmed() {
        let config = parse_dist(
            "[dist]\ndir = \"/var/lib/ccwatch/dist\"\npublic_url = \"http://100.64.0.10:7878/\"\n",
        )
        .expect("valid")
        .expect("the table is present");
        assert_eq!(config.dir, PathBuf::from("/var/lib/ccwatch/dist"));
        assert_eq!(config.public_url, "http://100.64.0.10:7878");
        // 역방향 프록시의 경로 접두사 아래도 둘 수 있습니다(끝의 `/` 는 뗍니다).
        let config = parse_dist(
            "[dist]\ndir = '/srv/ccwatch-dist'\npublic_url = 'https://hub.example/ts/ccwatch'\n",
        )
        .expect("valid")
        .expect("present");
        assert_eq!(config.dir, PathBuf::from("/srv/ccwatch-dist"));
        assert_eq!(config.public_url, "https://hub.example/ts/ccwatch");
        // IPv6 리터럴 주소도 주소입니다.
        assert!(
            parse_dist("[dist]\ndir = '/d'\npublic_url = 'http://[::1]:7878'\n").is_ok(),
            "an IPv6 literal is a valid base URL"
        );
    }

    #[test]
    fn a_dist_table_needs_both_keys_and_nothing_else() {
        for (src, needle) in [
            ("[dist]\ndir = '/d'\n", "public_url"),
            ("[dist]\npublic_url = 'http://h'\n", "dir"),
            (
                "[dist]\ndir = '/d'\npublic_url = 'http://h'\nextra = 1\n",
                "extra",
            ),
        ] {
            let err = parse_dist(src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
        }
    }

    #[test]
    fn unusable_dist_values_are_rejected_with_the_key_named() {
        for (src, needle) in [
            (
                "[dist]\ndir = 'dist'\npublic_url = 'http://h'\n",
                "absolute",
            ),
            (
                "[dist]\ndir = '  '\npublic_url = 'http://h'\n",
                "[dist] dir must not be empty",
            ),
            ("[dist]\npublic_url = 'http://h'\n", "dir"),
            (
                "[dist]\ndir = '/d'\npublic_url = ''\n",
                "public_url is empty",
            ),
            (
                "[dist]\ndir = '/d'\npublic_url = '100.64.0.10:7878'\n",
                "public_url is not an absolute",
            ),
            (
                "[dist]\ndir = '/d'\npublic_url = 'ftp://h'\n",
                "public_url is not an absolute",
            ),
            (
                "[dist]\ndir = '/d'\npublic_url = 'http://h/?x=1'\n",
                "must not contain",
            ),
            (
                "[dist]\ndir = '/d'\npublic_url = 'http://h/#x'\n",
                "must not contain",
            ),
        ] {
            let err = parse_dist(src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
        }
    }

    // ---- `[[usage.providers]]` (M8 2단계) ----

    /// `[usage]` 부분을 `db` 만든 설정에 덧붙여 그 부분만 돌려줍니다.
    fn parse_usage(usage: &str) -> Result<UsageConfig, HubConfigError> {
        HubConfig::from_toml(&format!("db = 'x'\n{usage}")).map(|config| config.usage)
    }

    #[test]
    fn provider_rules_are_absent_by_default() {
        for src in [
            "db = 'x'\n",
            "db = 'x'\n[usage]\n",
            "db = 'x'\n[usage]\nproviders = []\n",
            "db = 'x'\nlisten = '127.0.0.1:7878'\n",
        ] {
            let config = HubConfig::from_toml(src).expect("valid");
            assert_eq!(config.usage, UsageConfig::default(), "{src:?}");
        }
    }

    #[test]
    fn provider_rules_parse_in_order_and_reach_the_hub_config() {
        // `[[usage.providers]]` 뒤에 오는 표도 그대로 읽힙니다.
        let config = HubConfig::from_toml(&format!(
            "db = 'x'\n\
             [[usage.providers]]\nprefix = 'claude-haiku-'\nname = 'Haiku'\n\
             [[usage.providers]]\nprefix = \"mistral\"\nname = \"Mistral AI\"\n\
             [[hosts]]\nname = 'mac-b'\ntoken_sha256 = '{SHA_A}'\n"
        ))
        .expect("valid config");
        assert_eq!(config.hosts.len(), 1);
        assert_eq!(
            config.usage,
            UsageConfig {
                providers: vec![
                    ProviderRule {
                        prefix: "claude-haiku-".to_owned(),
                        name: "Haiku".to_owned(),
                    },
                    ProviderRule {
                        prefix: "mistral".to_owned(),
                        name: "Mistral AI".to_owned(),
                    },
                ],
            },
            "적은 차례 그대로입니다"
        );
        // 값은 덜지 않고(앞뒤 공백도 그대로) 비어 있지만 않으면 받습니다.
        let config = parse_usage("[[usage.providers]]\nprefix = '  claude-  '\nname = ' A '\n")
            .expect("valid");
        assert_eq!(config.providers[0].prefix, "  claude-  ");
        assert_eq!(config.providers[0].name, " A ");
    }

    #[test]
    fn a_provider_rule_needs_both_keys_and_nothing_else() {
        for (src, needle) in [
            ("[[usage.providers]]\nname = 'Anthropic'\n", "prefix"),
            ("[[usage.providers]]\nprefix = 'claude-'\n", "name"),
            (
                "[[usage.providers]]\nprefix = 'claude-'\nname = 'A'\nextra = 1\n",
                "extra",
            ),
        ] {
            let err = parse_usage(src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
        }
    }

    #[test]
    fn empty_prefixes_and_names_are_rejected_naming_the_entry() {
        let with = |prefix: &str, name: &str| {
            format!("[[usage.providers]]\nprefix = '{prefix}'\nname = '{name}'\n")
        };
        for (src, needle) in [
            (with("", "Anthropic"), "prefix must not be empty"),
            (with("   ", "Anthropic"), "prefix must not be empty"),
            (with("claude-", ""), "name must not be empty"),
            (with("claude-", " \t"), "name must not be empty"),
        ] {
            let err = parse_usage(&src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
            assert!(
                err.to_string().contains("[[usage.providers]] entry 0"),
                "{err}"
            );
        }
        // 몇 번째 항목인지도 알려 줍니다. 셋째 항목이 비어 있습니다.
        let third = format!(
            "[[usage.providers]]\nprefix = 'a'\nname = 'A'\n\
             [[usage.providers]]\nprefix = 'b'\nname = 'B'\n{}",
            with("", "C")
        );
        let err = parse_usage(&third).expect_err("must be rejected");
        assert!(
            err.to_string().contains("[[usage.providers]] entry 2"),
            "{err}"
        );
    }

    #[test]
    fn too_many_provider_rules_are_rejected() {
        let mut src = String::from("[usage]\n");
        for index in 0..=MAX_PROVIDER_RULES {
            src.push_str(&format!(
                "[[usage.providers]]\nprefix = 'p{index}-'\nname = 'P{index}'\n"
            ));
        }
        let err = parse_usage(&src).expect_err("must be rejected");
        assert!(err.to_string().contains("at most 64"), "{err}");
        // 정확히 64개는 받습니다.
        src.truncate(src.rfind("[[usage.providers]]").expect("one"));
        assert_eq!(
            parse_usage(&src).expect("valid").providers.len(),
            MAX_PROVIDER_RULES
        );
    }
}
