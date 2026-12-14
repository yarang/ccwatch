//! `ccwatch` — Claude Code 세션 관제 도구.
//!
//! 여덟 하위 명령입니다.
//!
//! - `hook`: Claude Code가 부릅니다. stdin JSON을 spool에 한 줄로 씁니다. 토큰 사용량
//!   수집(M8)이 켜져 있으면 기록 파일의 경로를 `<state>/usage/paths/`에도 적습니다.
//! - `ls`: spool을 접어 로컬 세션 상태를 보여 줍니다.
//! - `install-hooks` / `uninstall-hooks`: `settings.json`에 ccwatch hook을
//!   덧붙이고 뺍니다.
//! - `agent`: 상주합니다. spool을 허브로 옮기고 하트비트를 보냅니다 (M1). 설정
//!   `[agent] remote_actions`로 켠 원격 조작(kill·resume)을 허브에서 가져가 실행합니다 (M3).
//!   `--check`는 설정·토큰·허브 연결을 한 번만 확인하고 끝납니다 (M4).
//! - `hub`: 여러 기기의 세션을 모아 화면으로 내보냅니다 (M1). `hub notify-test`는
//!   알림 설정을 시험합니다 (M2). 화면이 요청한 원격 조작을 기기에 건네고 결과를
//!   적습니다 (M3). `[dist]`가 있으면 설치 스크립트와 실행 파일도 내보냅니다 (M4).
//!   `hub prune`은 유령 세션 후보와 사유를 출력하고 `--apply`로 숨깁니다 (되돌릴 수
//!   있는 표시일 뿐 데이터를 지우지 않습니다).
//! - `token`: 기기가 자기 토큰을 만들고(`token init`) 허브에 보낼 해시 블록을
//!   출력합니다(M4). 토큰 자체는 기기 밖으로 나가지 않습니다.
//! - `usage`: 토큰 사용량(M8). `usage backfill`이 과거 기록 파일의 토큰 수를 모델·
//!   1시간 묶음으로 더해 허브로 보냅니다. 기기 밖으로 나가는 것은 숫자뿐입니다.
//!
//! `main`은 인자를 해석해 해당 모듈을 부르는 일만 합니다. tokio 런타임은
//! 필요한 하위 명령(`agent`, `hub`) 안에서만 만들어, `hook`이 가볍게 남습니다.

mod agent_cmd;
mod config_file;
mod hook;
mod hooks_cmd;
mod hub_cmd;
mod logging;
mod ls;
mod paths;
mod table;
mod token_cmd;
mod usage_cmd;

use std::path::PathBuf;
use std::process::ExitCode;

use ccwatch_core::duration::parse_duration;
use clap::Args;
use clap::Parser;
use clap::Subcommand;
use time::Duration;

/// CLI 정의입니다.
#[derive(Parser)]
#[command(
    name = "ccwatch",
    version = ccwatch_core::version::CLI_VERSION,
    about = "Claude Code 세션 관제 도구",
    long_about = "Claude Code 세션 상태를 hook으로 수집해 한 화면에서 봅니다."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

/// 하위 명령입니다.
#[derive(Subcommand)]
enum Command {
    /// Claude Code hook: stdin JSON을 읽어 spool에 한 줄씩 덧붙입니다
    Hook,
    /// spool을 접어 로컬 세션 상태를 보여 줍니다
    Ls(LsArgs),
    /// settings.json의 16 이벤트에 ccwatch hook을 덧붙입니다
    InstallHooks(InstallArgs),
    /// settings.json에서 ccwatch hook만 지웁니다
    UninstallHooks(UninstallArgs),
    /// 상주하며 spool을 허브로 옮기고 하트비트를 보냅니다 (SIGTERM·SIGINT로 멈춤)
    Agent(AgentArgs),
    /// 여러 기기의 세션을 모으는 허브 서버 (SIGTERM·SIGINT로 멈춤)
    Hub(HubArgs),
    /// 기기 토큰을 만들고 허브에 보낼 [[hosts]] 해시 블록을 출력합니다 (토큰은 출력하지 않음)
    Token(TokenArgs),
    /// 토큰 사용량 (M8): 과거 기록 파일의 토큰 수를 한 번에 허브로 보냅니다
    Usage(UsageArgs),
}

/// `agent`의 인자입니다.
#[derive(Args)]
struct AgentArgs {
    /// 기기 설정 파일 경로 (기본값: $CCWATCH_CONFIG 또는 ~/.config/ccwatch/config.toml)
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,

    /// 상주하지 않고 설정·토큰·허브 연결을 한 번 확인하고 끝냅니다 (0: 정상, 1: 실패)
    #[arg(long)]
    check: bool,
}

/// `token`의 인자입니다.
#[derive(Args)]
struct TokenArgs {
    #[command(subcommand)]
    action: TokenAction,
}

/// `token`의 보조 동작입니다.
#[derive(Subcommand)]
enum TokenAction {
    /// 토큰 파일이 없으면 만들고(권한 0600) 허브에 보낼 [[hosts]] 블록을 출력합니다
    Init {
        /// 토큰 파일 경로 (기본값: 설정의 `[agent] token_file`, 없으면 ~/.config/ccwatch/token)
        #[arg(long, value_name = "PATH")]
        token_file: Option<PathBuf>,

        /// 블록에 적을 기기 이름 (기본값: 설정의 `host`, 없으면 짧은 호스트 이름)
        #[arg(long, value_name = "NAME")]
        host: Option<String>,
    },
    /// 있는 토큰 파일의 [[hosts]] 블록을 출력합니다
    ShowHash {
        /// 토큰 파일 경로 (기본값: 설정의 `[agent] token_file`, 없으면 ~/.config/ccwatch/token)
        #[arg(long, value_name = "PATH")]
        token_file: Option<PathBuf>,

        /// 블록에 적을 기기 이름 (기본값: 설정의 `host`, 없으면 짧은 호스트 이름)
        #[arg(long, value_name = "NAME")]
        host: Option<String>,
    },
}

/// `usage`의 인자와 보조 동작입니다.
#[derive(Args)]
struct UsageArgs {
    #[command(subcommand)]
    action: UsageAction,
}

/// `usage`의 보조 동작입니다.
#[derive(Subcommand)]
enum UsageAction {
    /// `--since` 안에 바뀐 기록 파일을 읽어 묶음별 누계를 허브로 보냅니다 (다시 실행해도 같습니다)
    Backfill {
        /// 읽을 기간 (예: 30d, 12h, 1w). 이 안에 수정된 기록 파일만 읽습니다
        #[arg(
            long,
            default_value = usage_cmd::DEFAULT_SINCE,
            value_name = "DURATION",
            value_parser = usage_cmd::parse_since
        )]
        since: time::Duration,

        /// 보낼 묶음 수와 합계만 출력하고 보내지 않습니다 (경로·내용은 출력하지 않음)
        #[arg(long)]
        dry_run: bool,

        /// 기기 설정 파일 경로 (기본값: $CCWATCH_CONFIG 또는 ~/.config/ccwatch/config.toml)
        #[arg(long, value_name = "PATH")]
        config: Option<PathBuf>,
    },
}

/// `hub`의 인자입니다.
#[derive(Args)]
struct HubArgs {
    #[command(subcommand)]
    action: Option<HubAction>,

    /// 허브 설정 파일 경로
    // 보조 동작(`gen-token`·`notify-test`) 앞뒤 어디에 와도 받습니다. `notify-test --config …`
    // 처럼 보조 동작 뒤에 쓰는 꼴을 안내 문서에 적었기 때문입니다.
    #[arg(
        long,
        global = true,
        value_name = "PATH",
        default_value = "/etc/ccwatch/hub.toml"
    )]
    config: PathBuf,
}

/// `hub`의 보조 동작입니다. 없으면 서버를 돌립니다.
#[derive(Subcommand)]
enum HubAction {
    /// 새 기기 토큰과 그 [[hosts]] 블록을 출력합니다 (파일은 쓰지 않음)
    GenToken {
        /// 기기 이름 (기기 설정의 `host`와 같아야 합니다)
        name: String,
    },
    /// 알림 sink마다 시험 메시지를 한 건 보내고 결과를 한 줄씩 출력합니다 (허브를 띄우지 않음)
    NotifyTest,
    /// 유령 세션 후보와 사유를 출력합니다 (기본은 시험 실행, --apply로 숨김 적용)
    Prune {
        /// 후보만 출력하고 아무것도 쓰지 않습니다 (명시적으로 쓰지 않아도 기본 동작입니다)
        #[arg(long)]
        dry_run: bool,

        /// 판정 결과대로 숨김을 적용합니다 (데이터는 지우지 않고 show=ghosts로 다시 볼 수 있음)
        #[arg(long, conflicts_with = "dry_run")]
        apply: bool,
    },
}

/// `ls`의 인자입니다.
#[derive(Args)]
struct LsArgs {
    /// 끝난 세션도 보입니다
    #[arg(long)]
    all: bool,

    /// `waiting_input`이 이 시간을 넘으면 `idle`로 보입니다 (예: 30m, 90s, 2h)
    #[arg(long, default_value = "30m", value_name = "DURATION", value_parser = parse_idle_after)]
    idle_after: Duration,

    /// 세션 보기를 JSON 배열로 출력합니다
    #[arg(long)]
    json: bool,
}

/// `install-hooks`의 인자입니다.
#[derive(Args)]
struct InstallArgs {
    /// 덧붙일 settings.json 경로 (기본값: ~/.claude/settings.json)
    #[arg(long, value_name = "PATH")]
    settings: Option<PathBuf>,

    /// 바뀌는 줄만 보여 주고 쓰지 않습니다
    #[arg(long)]
    dry_run: bool,

    /// hook으로 실행할 ccwatch 실행 파일 (기본값: 지금 실행 중인 파일의 절대 경로)
    #[arg(long, value_name = "PATH")]
    bin: Option<PathBuf>,
}

/// `uninstall-hooks`의 인자입니다.
#[derive(Args)]
struct UninstallArgs {
    /// 고칠 settings.json 경로 (기본값: ~/.claude/settings.json)
    #[arg(long, value_name = "PATH")]
    settings: Option<PathBuf>,

    /// 바뀌는 줄만 보여 주고 쓰지 않습니다
    #[arg(long)]
    dry_run: bool,
}

/// `--idle-after`의 값을 읽습니다.
fn parse_idle_after(text: &str) -> Result<Duration, String> {
    parse_duration(text).map_err(|err| err.to_string())
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    let result = match cli.command {
        // hook은 어떤 경우에도 exit 0이고 stdout·stderr에 아무것도 쓰지 않습니다.
        Command::Hook => return hook::run(),
        Command::Ls(args) => ls::run(ls::LsOptions {
            all: args.all,
            idle_after: args.idle_after,
            json: args.json,
        }),
        Command::InstallHooks(args) => hooks_cmd::run_install(hooks_cmd::InstallOptions {
            settings: args.settings,
            dry_run: args.dry_run,
            bin: args.bin,
        }),
        Command::UninstallHooks(args) => hooks_cmd::run_uninstall(hooks_cmd::UninstallOptions {
            settings: args.settings,
            dry_run: args.dry_run,
        }),
        // 오래 도는 두 명령은 시작 검사에 실패하면 그 이유를 stderr에 남기고
        // exit 1입니다(아래 공통 경로). launchd·systemd가 그 줄을 로그로 남깁니다.
        Command::Agent(args) => {
            let agent_args = agent_cmd::AgentArgs {
                config: args.config,
            };
            if args.check {
                // 확인은 로그를 켜지 않습니다. stdout에는 결과 한 줄만 담깁니다.
                return agent_cmd::check(agent_args);
            }
            logging::init();
            agent_cmd::run(agent_args)
        }
        Command::Hub(args) => {
            let hub_args = hub_cmd::HubArgs {
                config: args.config,
            };
            match args.action {
                // 토큰 만들기와 알림 시험, 유령 정리는 로그를 켜지 않습니다. stdout에는
                // 결과만 담깁니다. 시험이 하나라도 실패하면 exit 1입니다.
                Some(HubAction::GenToken { name }) => hub_cmd::gen_token(&name),
                Some(HubAction::NotifyTest) => hub_cmd::notify_test(hub_args),
                Some(HubAction::Prune { apply, .. }) => hub_cmd::prune(hub_args, apply),
                None => {
                    logging::init();
                    hub_cmd::serve(hub_args)
                }
            }
        }
        // 토큰 만들기는 로그를 켜지 않습니다. stdout에는 블록만 담깁니다.
        Command::Token(args) => {
            let (action, token_file, host) = match args.action {
                TokenAction::Init { token_file, host } => {
                    (token_cmd::Action::Init, token_file, host)
                }
                TokenAction::ShowHash { token_file, host } => {
                    (token_cmd::Action::ShowHash, token_file, host)
                }
            };
            token_cmd::run(action, token_cmd::TokenArgs { token_file, host })
        }
        // 사용량 채우기는 로그를 켜지 않습니다. stdout에는 숫자 줄만 담깁니다.
        Command::Usage(args) => match args.action {
            UsageAction::Backfill {
                since,
                dry_run,
                config,
            } => usage_cmd::backfill(usage_cmd::BackfillArgs {
                config,
                since,
                dry_run,
            }),
        },
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("ccwatch: {err:#}");
            ExitCode::FAILURE
        }
    }
}
