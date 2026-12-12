//! 기기 설정 (TOML). 파일 읽기는 바이너리가 맡고, 여기서는 문자열 해석과 규칙 적용만
//! 합니다.
//!
//! ```toml
//! host = "mac-b"
//! capture_prompts = true
//! redact_paths = ["~/working/client-x/**"]
//!
//! [agent]
//! hub_url = "https://ccwatch-hub.example.ts.net"
//! token_file = "~/.config/ccwatch/token"   # 기본값
//! heartbeat_secs = 30
//! use_session_registry = true
//! spool_keep_days = 7
//! remote_actions = ["kill", "resume"]      # 기본값 []: 원격 조작을 끕니다
//! claude_path = "~/.local/bin/claude"      # 선택(resume에 쓸 실행 파일)
//! usage = true                            # 기본값: 토큰 사용량 수집(M8)
//! ```
//!
//! - `host`: 기기 이름입니다. 없으면 바이너리가 짧은 호스트 이름을 넣습니다.
//! - `capture_prompts`: 기본값 `true`입니다(§4.1). 거짓이면 `prompt_excerpt`와
//!   `prompt_kind`를 만들지 않습니다.
//! - `redact_paths`: 프롬프트를 수집하지 않을 경로의 glob 목록입니다. `~`는 홈
//!   디렉터리로 확장됩니다. `*`는 `/`를 넘지 않고, `**`는 그 아래 모든 단계에
//!   맞습니다. `…/**`는 그 디렉터리 자신도 맞습니다.
//! - `[agent]`: `ccwatch agent`가 씁니다. hook과 `ls`는 이 표가 있어도 없어도
//!   동작합니다. [`AgentConfig`]를 보십시오.
//!
//! 모르는 키가 있으면 오류입니다. `capture_prompt` 같은 오타가 조용히 무시되면
//! 끄려 한 프롬프트 수집이 켜진 채로 남기 때문입니다. `[agent]` 표도 같습니다.

use std::path::Component;
use std::path::Path;
use std::path::PathBuf;

use glob::MatchOptions;
use glob::Pattern;
use serde::Deserialize;
use serde::Serialize;

use crate::envelope::Envelope;
use crate::wire::ActionKind;

/// 설정 해석 오류입니다.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// TOML 문법이나 자료형이 맞지 않습니다.
    #[error("cannot parse config TOML: {0}")]
    Toml(#[from] toml::de::Error),
    /// `redact_paths`에 빈 항목이 있습니다.
    #[error("redact_paths must not contain an empty entry")]
    EmptyGlob,
    /// `redact_paths` 항목이 올바른 glob이 아닙니다.
    #[error("redact_paths entry {pattern:?} is not a valid glob")]
    Glob {
        /// 문제가 된 항목입니다.
        pattern: String,
        /// glob 라이브러리가 준 오류입니다.
        #[source]
        source: glob::PatternError,
    },
    /// `[agent]` 표의 값이 쓸 수 없습니다.
    #[error("[agent] {key} {reason}")]
    InvalidAgent {
        /// 문제가 된 키입니다.
        key: &'static str,
        /// 이유입니다.
        reason: String,
    },
}

/// 파일에 있는 그대로의 설정입니다. 모든 키가 선택입니다.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    host: Option<String>,
    capture_prompts: Option<bool>,
    redact_paths: Option<Vec<String>>,
    agent: Option<AgentFile>,
}

/// 파일에 있는 그대로의 `[agent]` 표입니다. 모든 키가 선택입니다.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentFile {
    hub_url: Option<String>,
    token_file: Option<String>,
    heartbeat_secs: Option<u64>,
    use_session_registry: Option<bool>,
    spool_keep_days: Option<u64>,
    remote_actions: Option<Vec<String>>,
    claude_path: Option<String>,
    usage: Option<bool>,
}

/// 에이전트 설정입니다(`[agent]` 표, M1·M3).
///
/// `ccwatch agent`만 씁니다. `hub_url`은 에이전트를 띄울 때 꼭 있어야 하지만, hook과
/// `ls`는 필요 없으므로 설정 해석 단계에서는 선택입니다. 에이전트가 시작할 때
/// 없으면 거절합니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentConfig {
    /// 허브 주소입니다(예: `https://ccwatch-hub.<tailnet>.ts.net`). `http://`와
    /// `https://`만 됩니다.
    pub hub_url: Option<String>,
    /// 기기 토큰 파일의 경로입니다. 기본값은 `~/.config/ccwatch/token`이고 `~`는 이미
    /// 확장되어 있습니다. 권한이 `0600`이 아니면 에이전트는 시작하지 않습니다.
    pub token_file: PathBuf,
    /// 하트비트 주기(초)입니다. 기본값은 30이고 1 이상 86400 이하여야 합니다.
    pub heartbeat_secs: u64,
    /// 하트비트에 `~/.claude/sessions/<pid>.json`의 정보를 덧붙일지 여부입니다(§2).
    /// 기본값은 `true`입니다.
    pub use_session_registry: bool,
    /// 허브가 확인한 spool 파일을 며칠 동안 남길지입니다. 기본값은 7입니다.
    pub spool_keep_days: u64,
    /// 이 기기가 허락하는 원격 조작입니다(§8.2·§8.3). 기본값은 비어 있고, 그러면
    /// 에이전트는 원격 조작을 묻지도 않습니다. 쓸 준비가 안 된 것(tmux 없는
    /// `resume`)은 에이전트가 시작할 때 하트비트의 능력 목록에서 뺍니다. 이 값은
    /// 설정 그대로입니다.
    pub remote_actions: Vec<ActionKind>,
    /// `resume`에 쓸 `claude` 실행 파일입니다. `~`는 이미 확장되어 있습니다.
    ///
    /// 없으면(기본값) 에이전트가 `PATH`의 `claude`, 그래도 없으면
    /// `~/.local/bin/claude`를 찾습니다. 있으면 그 파일이 실행 가능해야 에이전트가
    /// 시작합니다.
    pub claude_path: Option<PathBuf>,
    /// 토큰 사용량 수집 여부입니다(M8). 기본값은 `true`입니다. 켜면 `ccwatch hook`이
    /// 기록 파일 경로를 `<state>/usage/paths/<세션 id>`에 기기 안으로만 적고, 에이전트의
    /// 수집기가 그 기록 파일의 응답마다 든 토큰 수를 모델·1시간 묶음으로 더해 허브로
    /// 보냅니다. 끄면 hook은 경로를 쓰지 않고 수집기도 돌지 않습니다. `ccwatch usage
    /// backfill`은 이 값과 상관없이 돕니다(운영자가 직접 부르는 명령이라서입니다).
    pub usage: bool,
}

impl AgentConfig {
    /// 표가 없을 때의 기본값입니다. 토큰 파일만 `home_dir`에 따라 달라집니다.
    pub fn default_with(home_dir: impl AsRef<Path>) -> Self {
        Self {
            hub_url: None,
            token_file: default_token_file(home_dir.as_ref()),
            heartbeat_secs: DEFAULT_HEARTBEAT_SECS,
            use_session_registry: true,
            spool_keep_days: DEFAULT_SPOOL_KEEP_DAYS,
            remote_actions: Vec::new(),
            claude_path: None,
            usage: true,
        }
    }

    /// 파일에 있는 `[agent]` 표를 검증하여 만듭니다.
    fn from_file(file: Option<AgentFile>, home_dir: &Path) -> Result<Self, ConfigError> {
        let Some(file) = file else {
            return Ok(Self::default_with(home_dir));
        };
        let invalid = |key: &'static str, reason: &str| ConfigError::InvalidAgent {
            key,
            reason: reason.to_owned(),
        };
        let hub_url = match file.hub_url {
            Some(url) => {
                let lower = url.to_ascii_lowercase();
                if !(lower.starts_with("http://") || lower.starts_with("https://")) {
                    return Err(invalid("hub_url", "must start with http:// or https://"));
                }
                Some(url)
            }
            None => None,
        };
        let heartbeat_secs = file.heartbeat_secs.unwrap_or(DEFAULT_HEARTBEAT_SECS);
        if heartbeat_secs == 0 {
            return Err(invalid("heartbeat_secs", "must be at least 1"));
        }
        if heartbeat_secs > MAX_HEARTBEAT_SECS {
            return Err(invalid("heartbeat_secs", "must be at most 86400 (one day)"));
        }
        let token_file = match file.token_file {
            Some(path) if path.trim().is_empty() => {
                return Err(invalid("token_file", "must not be empty"));
            }
            Some(path) => PathBuf::from(expand_tilde(&path, home_dir)),
            None => default_token_file(home_dir),
        };
        let remote_actions = remote_actions(file.remote_actions.as_deref(), &invalid)?;
        let claude_path = match file.claude_path {
            Some(path) if path.trim().is_empty() => {
                return Err(invalid("claude_path", "must not be empty"));
            }
            Some(path) => Some(PathBuf::from(expand_tilde(&path, home_dir))),
            None => None,
        };
        Ok(Self {
            hub_url,
            token_file,
            heartbeat_secs,
            use_session_registry: file.use_session_registry.unwrap_or(true),
            spool_keep_days: file.spool_keep_days.unwrap_or(DEFAULT_SPOOL_KEEP_DAYS),
            remote_actions,
            claude_path,
            usage: file.usage.unwrap_or(true),
        })
    }
}

/// `remote_actions` 목록을 검증합니다. `kill`·`resume`만 받고, 겹치면 안 됩니다.
///
/// 오타(`resum`)가 조용히 무시되면 켜려 한 원격 조작이 꺼진 채로 남고, 겹친 항목은
/// 설정을 잘못 적은 것이므로 둘 다 오류입니다. 적지 않으면 비어 있습니다.
fn remote_actions(
    list: Option<&[String]>,
    invalid: &dyn Fn(&'static str, &str) -> ConfigError,
) -> Result<Vec<ActionKind>, ConfigError> {
    let mut actions: Vec<ActionKind> = Vec::new();
    for value in list.unwrap_or_default() {
        let Some(kind) = ActionKind::parse(value) else {
            return Err(invalid(
                "remote_actions",
                &format!("{value:?} is not one of kill, resume"),
            ));
        };
        if actions.contains(&kind) {
            return Err(invalid(
                "remote_actions",
                &format!("{kind} appears more than once"),
            ));
        }
        actions.push(kind);
    }
    Ok(actions)
}

/// 하트비트 주기의 기본값(초)입니다(§5.2).
pub const DEFAULT_HEARTBEAT_SECS: u64 = 30;

/// 하트비트 주기의 상한(초)입니다. 하루에 한 번보다 드물면 기기 상태를 지킬 수 없습니다.
pub const MAX_HEARTBEAT_SECS: u64 = 86_400;

/// spool 보관 일수의 기본값입니다.
pub const DEFAULT_SPOOL_KEEP_DAYS: u64 = 7;

/// 토큰 파일의 기본 경로입니다: `<홈>/.config/ccwatch/token` (§9).
pub fn default_token_file(home_dir: &Path) -> PathBuf {
    home_dir.join(".config/ccwatch/token")
}

/// 기기 설정입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// 기기 이름입니다.
    pub host: String,
    /// 프롬프트 앞부분을 수집할지 여부입니다. 기본값은 `true`입니다.
    pub capture_prompts: bool,
    /// 프롬프트를 수집하지 않을 경로의 glob 목록입니다. `~`는 이미 확장되어 있습니다.
    pub redact_paths: Vec<String>,
    /// 에이전트 설정(`[agent]` 표)입니다.
    pub agent: AgentConfig,
    /// `~` 확장과 `cwd` 축약의 기준이 되는 홈 디렉터리입니다.
    home_dir: PathBuf,
    /// [`Config::redact_paths`]를 검증하여 컴파일한 것입니다.
    ///
    /// `…/**` 꼴은 디렉터리 자신에도 맞아야 하므로 `/**`를 뗀 패턴을 함께 넣습니다.
    patterns: Vec<Pattern>,
}

/// 경로 glob의 매칭 옵션입니다. 대소문자를 구분하고 `*`가 `/`를 넘지 못하게 합니다.
const MATCH_OPTIONS: MatchOptions = MatchOptions {
    case_sensitive: true,
    require_literal_separator: true,
    require_literal_leading_dot: false,
};

/// `~`로 시작하는 경로를 홈 디렉터리로 확장합니다.
///
/// `~`는 홈 디렉터리가 되고 `~/나머지`는 `<홈>/나머지`가 됩니다. `~user` 꼴은
/// 건드리지 않습니다.
pub fn expand_tilde(text: &str, home_dir: &Path) -> String {
    match text.strip_prefix('~') {
        Some("") => home_dir.to_string_lossy().into_owned(),
        Some(rest) if rest.starts_with('/') => {
            format!("{}/{}", home_dir.display(), &rest[1..])
        }
        _ => text.to_owned(),
    }
}

impl Config {
    /// 설정 파일이 없을 때의 기본값입니다.
    ///
    /// 프롬프트 수집은 켜져 있고 `redact_paths`는 비어 있습니다(§4.1, v0.2 결정).
    pub fn default_with(host: impl Into<String>, home_dir: impl Into<PathBuf>) -> Self {
        let home_dir = home_dir.into();
        Self {
            host: host.into(),
            capture_prompts: true,
            redact_paths: Vec::new(),
            agent: AgentConfig::default_with(&home_dir),
            home_dir,
            patterns: Vec::new(),
        }
    }

    /// TOML 본문을 해석합니다.
    ///
    /// `host` 키가 없거나 비어 있으면 `default_host`를 씁니다. `redact_paths`의
    /// glob이 잘못되었으면 파일을 통째로 거절합니다. `[agent]` 표도 같습니다.
    pub fn from_toml(
        src: &str,
        default_host: &str,
        home_dir: impl Into<PathBuf>,
    ) -> Result<Self, ConfigError> {
        let file: ConfigFile = toml::from_str(src)?;
        let host = match file.host.as_deref() {
            Some("") | None => default_host.to_owned(),
            Some(host) => host.to_owned(),
        };
        let home_dir = home_dir.into();

        let redact_paths: Vec<String> = file
            .redact_paths
            .unwrap_or_default()
            .iter()
            .map(|entry| normalize_glob(&expand_tilde(entry, &home_dir)))
            .collect();

        let mut patterns = Vec::with_capacity(redact_paths.len());
        for expanded in &redact_paths {
            patterns.push(compile_glob(expanded)?);
            // `…/**`는 그 아래 모든 경로에 맞지만 디렉터리 자신에는 맞지 않습니다.
            if let Some(dir) = expanded.strip_suffix("/**") {
                patterns.push(compile_glob(dir)?);
            }
        }

        Ok(Self {
            host,
            capture_prompts: file.capture_prompts.unwrap_or(true),
            redact_paths,
            agent: AgentConfig::from_file(file.agent, &home_dir)?,
            home_dir,
            patterns,
        })
    }

    /// `redact_paths`에 패턴을 더합니다.
    ///
    /// 설정에 적은 패턴을 다른 경로로도 쓴 것을 더할 때 씁니다. 예: 심볼릭 링크로
    /// 적은 패턴을 실제 경로로 바꿔 더합니다(M2 §6). [`Config::redact_paths`]는
    /// 사용자가 적은 목록 그대로 둡니다.
    pub fn add_redact_patterns(&mut self, patterns: Vec<String>) -> Result<(), ConfigError> {
        for expanded in patterns {
            self.patterns.push(compile_glob(&expanded)?);
            // `…/**`는 그 아래 모든 경로에 맞지만 디렉터리 자신에는 맞지 않습니다.
            if let Some(dir) = expanded.strip_suffix("/**") {
                self.patterns.push(compile_glob(dir)?);
            }
        }
        Ok(())
    }

    /// `~` 확장과 `cwd` 축약의 기준이 되는 홈 디렉터리입니다.
    ///
    /// 읽기 전용입니다. 에이전트가 홈 아래의 기본 경로(`~/.local/bin/claude`,
    /// `~/.claude`)를 찾을 때 씁니다.
    pub fn home_dir(&self) -> &Path {
        &self.home_dir
    }

    /// `cwd`가 `redact_paths` 중 하나에 걸리는지 알려 줍니다.
    pub fn is_private_cwd(&self, cwd: &str) -> bool {
        let path = Path::new(cwd);
        self.patterns
            .iter()
            .any(|pattern| pattern.matches_path_with(path, MATCH_OPTIONS))
    }

    /// 봉투에 `redact_paths` 규칙을 적용합니다(§4.1).
    ///
    /// `cwd`가 걸리면 프롬프트에서 나온 `data.prompt_excerpt`와 `data.prompt_kind`를
    /// 빼고 `cwd`를 홈 뒤 두 단계까지만 남긴 값으로 바꿉니다(예:
    /// `~/working/client-x`).
    pub fn apply_privacy(&self, envelope: &mut Envelope) {
        if !self.is_private_cwd(&envelope.cwd) {
            return;
        }
        self.redact_envelope(envelope);
    }

    /// 프롬프트에서 나온 것을 빼고 `cwd`를 줄입니다(§4.1).
    ///
    /// 호출자가 이미 이 세션이 `redact_paths`에 걸린다는 것을 알고 있을 때 씁니다.
    /// 예: `cwd` 그대로는 걸리지 않지만 실제 경로(심볼릭 링크를 푼 경로)로는 걸릴
    /// 때입니다. [`Config::apply_privacy`]가 검사를 건너뛴 뒤의 일만 합니다.
    pub fn redact_envelope(&self, envelope: &mut Envelope) {
        // 글이 아니라 "하네스 메시지다"라는 종류 표시도 프롬프트에서 나온 정보입니다.
        envelope.data.remove("prompt_excerpt");
        envelope.data.remove("prompt_kind");
        envelope.cwd = shorten_cwd(&envelope.cwd, &self.home_dir);
    }
}

/// glob에서 특별한 뜻인 글자들입니다. `*`(임의의 글자), `?`(한 글자), `[`(문자
/// 묶음 시작), `\`(이스케이프)입니다.
const GLOB_METACHARS: [char; 4] = ['*', '?', '[', '\\'];

/// glob 패턴에서 첫 glob 글자 앞의 부분입니다. 경로를 글자 그대로 적은 부분입니다.
///
/// glob 글자가 없으면 패턴 전체이고, 패턴이 glob 글자로 시작하면 빈 글자입니다.
/// 호출자(바이너리)가 이 부분이 가리키는 곳을 `canonicalize`해 심볼릭 링크를 푼
/// 경로로 같은 패턴을 하나 더 만듭니다(M2 §6). 이 크레이트는 파일을 읽지 않으므로
/// 그 일은 하지 않습니다.
pub fn glob_literal_prefix(pattern: &str) -> &str {
    match pattern.find(GLOB_METACHARS) {
        Some(at) => &pattern[..at],
        None => pattern,
    }
}

fn compile_glob(pattern: &str) -> Result<Pattern, ConfigError> {
    if pattern.is_empty() {
        return Err(ConfigError::EmptyGlob);
    }
    Pattern::new(pattern).map_err(|source| ConfigError::Glob {
        pattern: pattern.to_owned(),
        source,
    })
}

/// glob의 끝에 있는 `/`를 뗍니다. `~/a/b/`도 `~/a/b`와 같게 취급하기 위해서입니다.
/// 루트 `/`는 그대로 둡니다.
fn normalize_glob(pattern: &str) -> String {
    let trimmed = pattern.trim_end_matches('/');
    if trimmed.is_empty() { pattern } else { trimmed }.to_owned()
}

/// `cwd`를 홈 뒤 두 단계까지만 남깁니다(§4.1).
///
/// - 홈 아래 경로: `~/working/client-x/...` → `~/working/client-x`
/// - 홈이 아닌 경로: 절대 경로의 앞 두 단계(`/opt/data/x` → `/opt/data`)
/// - 홈 자신: `~`
pub fn shorten_cwd(cwd: &str, home_dir: &Path) -> String {
    let path = Path::new(cwd);
    let (mut shortened, rest) = match path.strip_prefix(home_dir) {
        Ok(rest) => (PathBuf::from("~"), rest),
        Err(_) => (PathBuf::new(), path),
    };
    let mut kept = 0usize;
    for component in rest.components() {
        if let Component::Normal(_) = component {
            kept += 1;
            if kept > 2 {
                break;
            }
        }
        shortened.push(component.as_os_str());
    }
    shortened.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envelope::Envelope;
    use crate::envelope::EnvelopeContext;
    use crate::envelope::Timestamp;
    use crate::envelope::build_envelope;
    use serde_json::Value;
    use serde_json::json;

    const HOME: &str = "/Users/alice";
    const PRIVATE: &str = "/Users/alice/working/client-x";

    fn parse(src: &str) -> Result<Config, ConfigError> {
        Config::from_toml(src, "mac-a", HOME)
    }

    /// `redact_paths`에 사적 프로젝트 디렉터리를 둔 설정입니다.
    fn private_config() -> Config {
        parse(&format!("redact_paths = [\"{PRIVATE}/**\"]")).expect("valid config")
    }

    /// 페이로드로 봉투를 만듭니다.
    fn envelope(raw: Value, config: &Config) -> Envelope {
        build_envelope(
            &raw,
            &EnvelopeContext {
                host: "mac-a",
                seq: 1,
                ts: Timestamp::UNIX_EPOCH,
                claude_pid: None,
                proc_start: None,
                parent_claude_pid: None,
                parent_proc_start: None,
                entrypoint: None,
                config,
            },
        )
        .expect("valid payload")
    }

    fn prompt_event(cwd: &str) -> Value {
        json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "s-1",
            "cwd": cwd,
            "prompt": "이 문서를 정리해 줘",
        })
    }

    #[test]
    fn defaults_collect_prompts_and_redact_nothing() {
        let config = Config::default_with("mac-b", HOME);
        assert_eq!(config.host, "mac-b");
        assert!(config.capture_prompts);
        assert!(config.redact_paths.is_empty());
        assert!(!config.is_private_cwd(PRIVATE));
    }

    #[test]
    fn empty_toml_is_defaults_with_fallback_host() {
        let config = parse("").expect("empty config");
        assert_eq!(config, Config::default_with("mac-a", HOME));
    }

    #[test]
    fn parses_all_fields() {
        let config =
            parse("host = 'mac-b'\ncapture_prompts = false\nredact_paths = ['/srv/private']\n")
                .expect("valid config");
        assert_eq!(config.host, "mac-b");
        assert!(!config.capture_prompts);
        assert_eq!(config.redact_paths, ["/srv/private"]);
        assert!(config.is_private_cwd("/srv/private"));
    }

    #[test]
    fn blank_host_falls_back_to_default_host() {
        let config = parse("host = ''").expect("valid config");
        assert_eq!(config.host, "mac-a");
    }

    #[test]
    fn tilde_is_expanded_in_redact_paths() {
        let config = parse("redact_paths = ['~', '~/secret', '~other/x']").expect("valid");
        assert_eq!(
            config.redact_paths,
            [HOME, &format!("{HOME}/secret"), "~other/x"]
        );
        // 디렉터리를 그대로 적으면 그 경로만 맞습니다. 더 깊은 경로까지 맞히려면 `/**`을 붙입니다.
        assert!(config.is_private_cwd(&format!("{HOME}/secret")));
        assert!(!config.is_private_cwd(&format!("{HOME}/secret/a/b")));
    }

    #[test]
    fn unknown_key_is_rejected() {
        // `capture_prompt`(s 빠짐) 같은 오타가 조용히 넘어가면 끄려 한 수집이 켜집니다.
        let err = parse("capture_prompt = false").expect_err("typo must fail");
        assert!(err.to_string().contains("capture_prompt"), "{err}");
    }

    #[test]
    fn wrong_type_is_rejected() {
        assert!(parse("capture_prompts = 'no'").is_err());
        assert!(parse("redact_paths = 'x'").is_err());
    }

    #[test]
    fn invalid_toml_is_rejected() {
        assert!(parse("host = ").is_err());
    }

    #[test]
    fn invalid_glob_is_rejected() {
        let err = parse("redact_paths = ['[unclosed']").expect_err("bad glob");
        assert!(matches!(err, ConfigError::Glob { .. }), "{err:?}");
    }

    #[test]
    fn empty_glob_entry_is_rejected() {
        let err = parse("redact_paths = ['']").expect_err("empty glob");
        assert!(matches!(err, ConfigError::EmptyGlob), "{err:?}");
    }

    #[test]
    fn private_cwd_matching() {
        let config = private_config();
        for cwd in [
            PRIVATE,
            &format!("{PRIVATE}/"),
            &format!("{PRIVATE}/project-a"),
            &format!("{PRIVATE}/project-a/.hidden/src/deep"),
        ] {
            assert!(config.is_private_cwd(cwd), "should match {cwd}");
        }
        for cwd in [
            "/Users/alice/working/apps/project-a",
            "/Users/alice/working/client-x-other",
            "/Users/alice/working",
            "/Users/bob/working/client-x",
            "",
        ] {
            assert!(!config.is_private_cwd(cwd), "should not match {cwd}");
        }
    }

    #[test]
    fn trailing_slash_in_glob_is_tolerated() {
        let config = parse(&format!("redact_paths = ['{PRIVATE}/']")).expect("valid");
        assert!(config.is_private_cwd(PRIVATE));
    }

    #[test]
    fn single_star_stays_inside_one_component() {
        let config = parse("redact_paths = ['/Users/alice/working/client-*']").expect("valid");
        assert!(config.is_private_cwd(PRIVATE));
        assert!(
            !config.is_private_cwd(&format!("{PRIVATE}/project-a")),
            "`*` must not cross `/`; use `/**` for that"
        );
    }

    #[test]
    fn matching_cwd_drops_prompt_and_shortens_cwd() {
        let config = private_config();
        let envelope = envelope(prompt_event(&format!("{PRIVATE}/project-a")), &config);
        assert_eq!(envelope.cwd, "~/working/client-x");
        assert!(envelope.data.get("prompt_excerpt").is_none());
        assert_eq!(envelope.event, "UserPromptSubmit");
    }

    #[test]
    fn matching_cwd_drops_the_kind_of_a_harness_message_too() {
        // 프롬프트에서 나온 것은 무엇이든 나가지 않습니다. 글이 아니라 종류 표시라도
        // 그렇습니다.
        let config = private_config();
        let mut raw = prompt_event(&format!("{PRIVATE}/project-a"));
        raw["prompt"] = json!("<system-reminder>사적 디렉터리의 배경 정보</system-reminder>");
        let private = envelope(raw, &config);
        assert!(private.data.is_empty(), "{:?}", private.data);
        assert_eq!(private.cwd, "~/working/client-x");

        // 걸리지 않는 경로에서는 글 대신 종류만 남습니다.
        let mut raw = prompt_event("/Users/alice/work");
        raw["prompt"] = json!("<system-reminder>배경 정보</system-reminder>");
        let public = envelope(raw, &config);
        assert_eq!(public.data["prompt_kind"], "system");
        assert!(public.data.get("prompt_excerpt").is_none());
    }

    #[test]
    fn privacy_applies_to_the_directory_itself() {
        let envelope = envelope(prompt_event(PRIVATE), &private_config());
        assert_eq!(envelope.cwd, "~/working/client-x");
        assert!(envelope.data.get("prompt_excerpt").is_none());
    }

    #[test]
    fn other_cwd_keeps_prompt_and_cwd() {
        let cwd = "/Users/alice/working/apps/project-a";
        let envelope = envelope(prompt_event(cwd), &private_config());
        assert_eq!(envelope.cwd, cwd);
        assert_eq!(envelope.data["prompt_excerpt"], "이 문서를 정리해 줘");
    }

    #[test]
    fn cwd_changed_into_private_dir_is_shortened_in_envelope_cwd() {
        // 결정: CwdChanged의 새 cwd는 봉투 `cwd`에만 들어가고 `data`에는 되풀이하지 않습니다.
        let raw = json!({
            "hook_event_name": "CwdChanged",
            "session_id": "s-1",
            "cwd": format!("{PRIVATE}/project-a"),
        });
        let envelope = envelope(raw, &private_config());
        assert_eq!(envelope.cwd, "~/working/client-x");
        assert!(envelope.data.is_empty());
    }

    #[test]
    fn shorten_cwd_cases() {
        let home = Path::new(HOME);
        assert_eq!(
            shorten_cwd(&format!("{PRIVATE}/project-a/src"), home),
            "~/working/client-x"
        );
        assert_eq!(shorten_cwd(PRIVATE, home), "~/working/client-x");
        assert_eq!(shorten_cwd("/Users/alice/Documents", home), "~/Documents");
        assert_eq!(shorten_cwd(HOME, home), "~");
        assert_eq!(shorten_cwd("/Users/alice/working", home), "~/working");
        assert_eq!(shorten_cwd("/opt/data/project", home), "/opt/data");
        assert_eq!(shorten_cwd("/opt", home), "/opt");
        assert_eq!(shorten_cwd("/", home), "/");
        assert_eq!(shorten_cwd("/Users/bob/x", home), "/Users/bob");
        assert_eq!(
            shorten_cwd("/srv/alice2/x", Path::new("/srv/alice")),
            "/srv/alice2"
        );
        assert_eq!(shorten_cwd("", home), "");
    }

    #[test]
    fn expand_tilde_cases() {
        let home = Path::new(HOME);
        assert_eq!(expand_tilde("~", home), HOME);
        assert_eq!(expand_tilde("~/a", home), format!("{HOME}/a"));
        assert_eq!(expand_tilde("~other/a", home), "~other/a");
        assert_eq!(expand_tilde("/plain", home), "/plain");
        assert_eq!(expand_tilde("a~b", home), "a~b");
    }

    /// 기본 `[agent]` 값입니다. 토큰 파일 경로만 홈에 따라 정해집니다.
    fn default_agent() -> AgentConfig {
        AgentConfig {
            hub_url: None,
            token_file: PathBuf::from(format!("{HOME}/.config/ccwatch/token")),
            heartbeat_secs: 30,
            use_session_registry: true,
            spool_keep_days: 7,
            remote_actions: Vec::new(),
            claude_path: None,
            usage: true,
        }
    }

    #[test]
    fn agent_table_is_optional_and_defaults_when_absent() {
        let config = parse("").expect("empty config");
        assert_eq!(config.agent, default_agent());
        let config = parse("[agent]\n").expect("empty table");
        assert_eq!(
            config.agent,
            default_agent(),
            "an empty table is all defaults"
        );
    }

    #[test]
    fn agent_table_parses_every_field() {
        let config = parse(
            "[agent]\nhub_url = 'https://ccwatch-hub.example.ts.net'\ntoken_file = '/etc/ccwatch/token'\nheartbeat_secs = 5\nuse_session_registry = false\nspool_keep_days = 2\nremote_actions = ['kill', 'resume']\nclaude_path = '~/tools/claude'\nusage = false\n",
        )
        .expect("valid config");
        assert_eq!(
            config.agent.hub_url.as_deref(),
            Some("https://ccwatch-hub.example.ts.net")
        );
        assert_eq!(config.agent.token_file, PathBuf::from("/etc/ccwatch/token"));
        assert_eq!(config.agent.heartbeat_secs, 5);
        assert!(!config.agent.use_session_registry);
        assert_eq!(config.agent.spool_keep_days, 2);
        assert_eq!(
            config.agent.remote_actions,
            [ActionKind::Kill, ActionKind::Resume]
        );
        assert_eq!(
            config.agent.claude_path,
            Some(PathBuf::from(format!("{HOME}/tools/claude"))),
            "`~`는 이미 확장되어 있습니다"
        );
        assert!(!config.agent.usage);
        // hook·ls가 쓰는 표는 그대로입니다.
        assert_eq!(config.host, "mac-a");
        assert!(config.capture_prompts);
    }

    #[test]
    fn usage_collection_is_on_unless_turned_off() {
        // 기본값은 켜짐입니다. 표가 없어도, 비어 있어도, off를 적어도 기본값은 같습니다.
        assert!(parse("").expect("defaults").agent.usage);
        assert!(parse("[agent]\n").expect("empty table").agent.usage);
        assert!(parse("[agent]\nusage = true\n").expect("on").agent.usage);
        // 끄면 hook이 경로를 쓰지 않고 수집기도 돌지 않습니다.
        assert!(!parse("[agent]\nusage = false\n").expect("off").agent.usage);
        // 오타는 조용히 넘어가면 켜진 채로 남습니다. 글이 아닌 값도 오류입니다.
        for (src, needle) in [
            ("[agent]\nusge = false\n", "usge"),
            ("[agent]\nusage = 'no'\n", "usage"),
            ("[agent]\nusage = 1\n", "usage"),
        ] {
            let err = parse(src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
        }
    }

    #[test]
    fn agent_token_file_expands_tilde() {
        let config = parse("[agent]\ntoken_file = '~/secrets/ccwatch-token'\n").expect("valid");
        assert_eq!(
            config.agent.token_file,
            PathBuf::from(format!("{HOME}/secrets/ccwatch-token"))
        );
        let config = parse("[agent]\ntoken_file = '~'\n").expect("valid");
        assert_eq!(config.agent.token_file, PathBuf::from(HOME));
    }

    #[test]
    fn remote_actions_are_off_by_default_and_turn_on_explicitly() {
        // 기본값은 비어 있습니다. 적지 않은 기기는 원격 조작을 하나도 받지 않습니다.
        assert!(parse("").expect("defaults").agent.remote_actions.is_empty());
        assert!(
            parse("[agent]\n")
                .expect("empty table")
                .agent
                .remote_actions
                .is_empty()
        );
        assert!(
            parse("[agent]\nremote_actions = []\n")
                .expect("explicit empty")
                .agent
                .remote_actions
                .is_empty()
        );
        // 하나만 켤 수 있고, 순서는 적은 그대로입니다.
        assert_eq!(
            parse("[agent]\nremote_actions = ['resume']\n")
                .expect("resume only")
                .agent
                .remote_actions,
            [ActionKind::Resume]
        );
        assert_eq!(
            parse("[agent]\nremote_actions = [\"resume\", \"kill\"]\n")
                .expect("both")
                .agent
                .remote_actions,
            [ActionKind::Resume, ActionKind::Kill]
        );
        // 원격 조작을 켜지 않아도 `claude_path`는 적을 수 있습니다.
        assert_eq!(
            parse("[agent]\nclaude_path = '/opt/claude'\n")
                .expect("a path")
                .agent
                .claude_path,
            Some(PathBuf::from("/opt/claude"))
        );
        assert_eq!(parse("").expect("defaults").agent.claude_path, None);
        // 홈 디렉터리는 읽기 전용으로 드러납니다.
        assert_eq!(parse("").expect("defaults").home_dir(), Path::new(HOME));
    }

    #[test]
    fn remote_actions_reject_anything_but_kill_and_resume() {
        for (src, needle) in [
            // 오타. 조용히 무시되면 켜려 한 조작이 꺼진 채로 남습니다.
            ("[agent]\nremote_actions = ['resum']\n", "resum"),
            ("[agent]\nremote_actions = ['Kill']\n", "Kill"),
            ("[agent]\nremote_actions = [' kill']\n", "kill"),
            ("[agent]\nremote_actions = ['']\n", "remote_actions"),
            ("[agent]\nremote_actions = ['restart']\n", "restart"),
            // 겹침.
            (
                "[agent]\nremote_actions = ['kill', 'kill']\n",
                "kill appears more than once",
            ),
            (
                "[agent]\nremote_actions = ['resume', 'kill', 'resume']\n",
                "resume appears more than once",
            ),
        ] {
            let err = parse(src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
        }
        // 목록이 아니라 글자 하나·숫자 하나입니다. 자료형 오류로 거절합니다.
        assert!(parse("[agent]\nremote_actions = 'kill,resume'\n").is_err());
        assert!(parse("[agent]\nremote_actions = 1\n").is_err());
        assert!(parse("[agent]\nremote_actions = [1]\n").is_err());
    }

    #[test]
    fn claude_path_must_not_be_blank() {
        for blank in ["  ", ""] {
            let err = parse(&format!("[agent]\nclaude_path = '{blank}'\n"))
                .expect_err("must be rejected");
            assert!(err.to_string().contains("claude_path"), "{err}");
        }
        // 경로가 아니라 숫자입니다.
        assert!(parse("[agent]\nclaude_path = 7\n").is_err());
    }

    #[test]
    fn agent_table_rejects_unknown_keys_and_bad_values() {
        // 오타(`heartbeat_sec`)가 조용히 넘어가면 기본 30초로 도는 줄도 모릅니다.
        for (src, needle) in [
            ("[agent]\nheartbeat_sec = 5\n", "heartbeat_sec"),
            (
                "[agent]\nhub_url = 'ccwatch-hub.example.ts.net'\n",
                "hub_url",
            ),
            ("[agent]\nhub_url = 'ftp://x'\n", "hub_url"),
            ("[agent]\nheartbeat_secs = 0\n", "heartbeat_secs"),
            ("[agent]\nheartbeat_secs = 86401\n", "heartbeat_secs"),
            ("[agent]\nheartbeat_secs = '30'\n", "heartbeat_secs"),
            ("[agent]\ntoken_file = '  '\n", "token_file"),
            (
                "[agent]\nuse_session_registry = 'yes'\n",
                "use_session_registry",
            ),
            ("[agent]\nspool_keep_days = -1\n", "spool_keep_days"),
        ] {
            let err = parse(src).expect_err("must be rejected");
            assert!(err.to_string().contains(needle), "{src:?} -> {err}");
        }
    }

    #[test]
    fn agent_table_does_not_disturb_the_m0_keys() {
        // 최상위 키는 `[agent]` 표 앞에 둡니다. 표 뒤에 두면 그 표의 키로 읽혀 거절됩니다.
        let config =
            parse("host = 'mac-b'\n\n[agent]\nhub_url = 'http://127.0.0.1:7878'\n").expect("valid");
        assert_eq!(config.host, "mac-b");
        assert_eq!(
            config.agent.hub_url.as_deref(),
            Some("http://127.0.0.1:7878")
        );
        let err = parse("[agent]\nhub_url = 'http://127.0.0.1:7878'\nhost = 'mac-b'\n")
            .expect_err("a top-level key after the table belongs to the table");
        assert!(err.to_string().contains("unknown field `host`"), "{err}");
    }

    #[test]
    fn glob_literal_prefix_ends_at_the_first_glob_character() {
        assert_eq!(glob_literal_prefix("/srv/private"), "/srv/private");
        assert_eq!(glob_literal_prefix("/srv/priv*/**"), "/srv/priv");
        // 첫 glob 글자 바로 앞까지라 `/`가 남습니다.
        assert_eq!(glob_literal_prefix("/srv/private/**"), "/srv/private/");
        assert_eq!(glob_literal_prefix("/srv/?/x"), "/srv/");
        assert_eq!(glob_literal_prefix("/srv/[ab]/**"), "/srv/");
        assert_eq!(glob_literal_prefix("/srv/\\*/**"), "/srv/");
        // glob 글자로 시작하면 글자 그대로 적은 부분이 없습니다.
        assert_eq!(glob_literal_prefix("*.log"), "");
        assert_eq!(glob_literal_prefix(""), "");
        // `]`는 짝이 없으면 글자 그대로입니다.
        assert_eq!(glob_literal_prefix("/a]b/**"), "/a]b/");
    }

    #[test]
    fn extra_patterns_match_like_configured_ones() {
        // 심볼릭 링크를 푼 실제 경로로 쓴 같은 패턴을 더합니다(M2 §6).
        let mut config = parse("redact_paths = ['/Users/alice/working/secret/**']").expect("valid");
        config
            .add_redact_patterns(vec![
                "/Volumes/ExtDisk2/Users/alice/working/secret/**".to_owned(),
            ])
            .expect("valid patterns");
        // 사용자가 적은 목록은 그대로입니다.
        assert_eq!(config.redact_paths, ["/Users/alice/working/secret/**"]);
        for cwd in [
            "/Users/alice/working/secret/client",
            "/Users/alice/working/secret",
            "/Volumes/ExtDisk2/Users/alice/working/secret/client/report",
            "/Volumes/ExtDisk2/Users/alice/working/secret",
        ] {
            assert!(config.is_private_cwd(cwd), "should match {cwd}");
        }
        for cwd in [
            "/Volumes/ExtDisk2/Users/alice/working/other",
            "/Volumes/ExtDisk2/Users/alice/working/secret-other",
        ] {
            assert!(!config.is_private_cwd(cwd), "should not match {cwd}");
        }
        // 걸리면 프롬프트가 빠지고 `cwd`가 줄어듭니다.
        let envelope = envelope(
            prompt_event("/Volumes/ExtDisk2/Users/alice/working/secret/client"),
            &config,
        );
        assert!(envelope.data.get("prompt_excerpt").is_none());
        assert_eq!(envelope.cwd, "/Volumes/ExtDisk2");
        // 잘못된 glob은 거절합니다.
        let mut config = parse("").expect("valid");
        assert!(
            config
                .add_redact_patterns(vec!["[unclosed".to_owned()])
                .is_err()
        );
    }

    #[test]
    fn redact_envelope_strips_without_asking() {
        // 호출자가 이미 걸린다는 것을 알 때 씁니다. 검사 없이 글을 빼고 `cwd`를
        // 줄입니다.
        let config = parse("").expect("valid");
        let mut built = envelope(prompt_event(PRIVATE), &config);
        assert_eq!(built.data["prompt_excerpt"], "이 문서를 정리해 줘");
        config.redact_envelope(&mut built);
        assert!(built.data.get("prompt_excerpt").is_none());
        assert_eq!(built.cwd, "~/working/client-x");
    }
}
