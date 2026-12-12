//! `ccwatch agent --check` (docs/tasks/m4.md §3): 한 번만 확인하고 끝냅니다.
//!
//! 설치 스크립트의 마지막 단계가 부르고, 사용자도 직접 부릅니다. 상주하지
//! 않습니다. spool과 커서는 건드리지 않습니다.
//!
//! ```text
//! 설정·토큰·능력 준비 ──▶ GET /healthz ──▶ 하트비트 하나 ──▶ OK host=… hub=…
//!        │ 실패                 │ 실패            │ 실패
//!        ▼                     ▼                 ▼
//!   FAIL config/token     FAIL health      FAIL heartbeat
//! ```
//!
//! 차례로 묻는 이유는 실패를 겹치지 않게 알리기 위해서입니다. 허브에 닿지도
//! 않았는데 "토큰이 거절됐다"고 쓰면 사용자는 hub.toml을 고치러 갑니다.
//!
//! 하트비트가 **401**로 거절되면 이 기기 토큰의 해시가 허브의 `hub.toml`에 아직
//! 없다는 뜻입니다. 처음 설치하면 늘 한 번은 지나는 단계라, 실패 줄에 그렇게
//! 적고 다음에 할 일을 안내합니다.
//!
//! 줄에는 토큰이 들어가지 않습니다. 설정 경로·허브 주소·상태 코드만 적힙니다.

use ccwatch_core::wire::Capabilities;
use reqwest::StatusCode;

use crate::client::HttpFailure;
use crate::error::AgentError;
use crate::run::AgentOptions;
use crate::run::BeatError;
use crate::run::Prepared;
use crate::run::send_heartbeat;

/// 확인 결과 한 줄입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckReport {
    /// 모든 단계를 통과했는지입니다.
    pub ok: bool,
    /// 출력할 줄입니다. 통과하면 `OK …`이고 실패하면 `FAIL <단계>: …`입니다.
    pub line: String,
}

/// 확인 단계입니다. 실패 줄에 이름으로 적힙니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// 설정 파일을 읽지 못했거나 값이 쓸 수 없습니다.
    Config,
    /// 토큰 파일이 없거나 비어 있거나 권한이 `0600`이 아닙니다.
    Token,
    /// 허브의 `/healthz`에 닿지 않았습니다.
    Health,
    /// 하트비트를 만들지 못했거나 허브가 받지 않았습니다.
    Heartbeat,
    /// 비동기 런타임을 만들지 못했습니다.
    Runtime,
}

impl Step {
    /// 실패 줄에 적히는 이름입니다.
    const fn name(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Token => "token",
            Self::Health => "health",
            Self::Heartbeat => "heartbeat",
            Self::Runtime => "runtime",
        }
    }
}

impl CheckReport {
    /// 실패 줄입니다: `FAIL <단계>: <이유>`.
    pub fn failed(step: Step, reason: &str) -> Self {
        Self {
            ok: false,
            line: format!("FAIL {}: {reason}", step.name()),
        }
    }

    /// 종료 코드입니다. 통과는 0, 실패는 1입니다.
    pub fn exit_code(&self) -> u8 {
        u8::from(!self.ok)
    }
}

/// 설정·토큰·허브 연결을 한 번 확인합니다.
///
/// 에이전트를 띄울 때와 같은 준비([`Prepared::prepare`])를 거치고, 같은 하트비트
/// ([`send_heartbeat`])를 하나 보냅니다. 그래서 이 확인을 통과한 기기는 에이전트를
/// 띄울 수 있습니다.
pub async fn check(options: &AgentOptions) -> CheckReport {
    let prepared = match Prepared::prepare(options) {
        Ok(prepared) => prepared,
        Err(err) => return CheckReport::failed(step_of(&err), &err.to_string()),
    };
    if let Err(failure) = prepared.client.health().await {
        let reason = match failure {
            HttpFailure::Transport(ref err) => format!(
                "cannot reach the hub at {url}: {err} — check `hub_url` and the tailnet \
                 (WSL: is Tailscale running on Windows?)",
                url = prepared.hub_url
            ),
            HttpFailure::Status(status) => {
                format!("the hub answered {status} for /healthz; is this really a ccwatch hub?")
            }
        };
        return CheckReport::failed(Step::Health, &reason);
    }
    match send_heartbeat(
        &prepared.client,
        &prepared.host,
        &prepared.registry,
        &prepared.capabilities,
    )
    .await
    {
        Ok(_) => CheckReport {
            ok: true,
            line: ok_line(&prepared.host, &prepared.hub_url, &prepared.capabilities),
        },
        Err(BeatError::Processes(err)) => CheckReport::failed(
            Step::Heartbeat,
            &format!("cannot list the claude processes: {err}"),
        ),
        Err(BeatError::Hub(failure)) => {
            CheckReport::failed(Step::Heartbeat, &heartbeat_reason(&failure, &prepared.host))
        }
    }
}

/// [`check`]를 돌리고 끝냅니다. 바이너리의 끝점입니다.
///
/// 자신의 tokio 런타임을 만듭니다. 런타임을 만들지 못했을 때만 `Err`입니다.
pub fn run(options: &AgentOptions) -> Result<CheckReport, AgentError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .thread_name("ccwatch-check")
        .enable_all()
        .build()
        .map_err(AgentError::Runtime)?;
    Ok(runtime.block_on(check(options)))
}

/// 시작 검사 오류가 어느 단계에서 난 것인지입니다.
fn step_of(err: &AgentError) -> Step {
    match err {
        AgentError::TokenUnreadable { .. }
        | AgentError::TokenEmpty { .. }
        | AgentError::TokenMode { .. } => Step::Token,
        _ => Step::Config,
    }
}

/// 하트비트가 거절되거나 닿지 않은 이유입니다. 상태 코드마다 다음에 할 일을
/// 적습니다.
fn heartbeat_reason(failure: &HttpFailure, host: &str) -> String {
    match failure {
        HttpFailure::Transport(err) => {
            format!("cannot reach the hub for the heartbeat: {err}")
        }
        HttpFailure::Status(StatusCode::UNAUTHORIZED) => {
            "the hub answered 401 Unauthorized: hash not in hub.toml yet — the SHA-256 of \
             this device's token is not in the hub's hub.toml. Run `ccwatch token \
             show-hash`, send the [[hosts]] block to the operator, have it added to \
             hub.toml, and restart the hub"
                .to_owned()
        }
        HttpFailure::Status(StatusCode::FORBIDDEN) => format!(
            "the hub answered 403 Forbidden: `host` in config.toml ({host}) is not the \
             `[[hosts]]` name this token's hash is registered under"
        ),
        HttpFailure::Status(status) => {
            format!("the hub answered {status} ({})", failure.advice())
        }
    }
}

/// 통과 줄입니다: `OK host=<이름> hub=<주소> remote_actions=[…] tmux=<bool>`.
pub fn ok_line(host: &str, hub_url: &str, capabilities: &Capabilities) -> String {
    format!(
        "OK host={host} hub={} remote_actions=[{}] tmux={}",
        hub_url.trim_end_matches('/'),
        capabilities.remote_actions.join(","),
        capabilities.tmux
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(kinds: &[&str], tmux: bool) -> Capabilities {
        Capabilities {
            remote_actions: kinds.iter().map(|kind| (*kind).to_owned()).collect(),
            tmux,
        }
    }

    #[test]
    fn the_ok_line_follows_the_spec_shape() {
        assert_eq!(
            ok_line("linux-a", "http://100.64.0.10:7878", &caps(&[], false)),
            "OK host=linux-a hub=http://100.64.0.10:7878 remote_actions=[] tmux=false"
        );
        assert_eq!(
            ok_line(
                "mac-b",
                "https://hub.example/",
                &caps(&["kill", "resume"], true)
            ),
            "OK host=mac-b hub=https://hub.example remote_actions=[kill,resume] tmux=true"
        );
        // 쓸 준비가 안 된 resume은 능력 목록에 없습니다. 그대로 보입니다.
        assert_eq!(
            ok_line("box", "http://hub:1", &caps(&["kill"], false)),
            "OK host=box hub=http://hub:1 remote_actions=[kill] tmux=false"
        );
    }

    #[test]
    fn a_failed_report_names_its_step_and_exits_1() {
        let report = CheckReport::failed(Step::Token, "the token file has mode 0644");
        assert_eq!(report.line, "FAIL token: the token file has mode 0644");
        assert!(!report.ok);
        assert_eq!(report.exit_code(), 1);
        let report = CheckReport {
            ok: true,
            line: ok_line("linux-a", "http://hub", &caps(&[], false)),
        };
        assert_eq!(report.exit_code(), 0);
        for (step, name) in [
            (Step::Config, "config"),
            (Step::Token, "token"),
            (Step::Health, "health"),
            (Step::Heartbeat, "heartbeat"),
            (Step::Runtime, "runtime"),
        ] {
            assert_eq!(
                CheckReport::failed(step, "x").line,
                format!("FAIL {name}: x")
            );
        }
    }

    #[test]
    fn a_401_says_the_hash_is_not_in_hub_toml_yet() {
        let reason = heartbeat_reason(&HttpFailure::Status(StatusCode::UNAUTHORIZED), "linux-a");
        assert!(reason.contains("hash not in hub.toml yet"), "{reason}");
        assert!(reason.contains("ccwatch token show-hash"), "{reason}");
        // "토큰이 틀렸다"가 아닙니다. 토큰은 맞고 허브가 아직 모르는 것입니다.
        assert!(!reason.contains("wrong"), "{reason}");
    }

    #[test]
    fn other_heartbeat_failures_name_their_cause() {
        let forbidden = heartbeat_reason(&HttpFailure::Status(StatusCode::FORBIDDEN), "linux-a");
        assert!(
            forbidden.contains("403 Forbidden") && forbidden.contains("(linux-a)"),
            "{forbidden}"
        );
        let server = heartbeat_reason(
            &HttpFailure::Status(StatusCode::SERVICE_UNAVAILABLE),
            "linux-a",
        );
        assert!(server.contains("503"), "{server}");
        assert!(server.contains("right now"), "{server}");
    }

    #[test]
    fn start_errors_are_sorted_into_config_and_token() {
        let token = AgentError::TokenMode {
            path: "/t".into(),
            mode: 0o644,
        };
        assert_eq!(step_of(&token), Step::Token);
        assert_eq!(
            step_of(&AgentError::TokenEmpty { path: "/t".into() }),
            Step::Token
        );
        assert_eq!(step_of(&AgentError::MissingHubUrl), Step::Config);
        assert_eq!(
            step_of(&AgentError::InvalidHubUrl("x".to_owned())),
            Step::Config
        );
    }
}
