//! `tracing` 초기화.
//!
//! 오래 도는 두 하위 명령(`ccwatch agent`, `ccwatch hub`)만 씁니다. hook과 ls는
//! 출력에 대한 약속이 엄격하므로(stdout·stderr에 아무것도 쓰지 않음) 로그를
//! 켜지 않습니다.
//!
//! - **stderr**로 씁니다. launchd와 systemd가 stderr를 받아 로그로 남깁니다.
//!   `tracing_subscriber::fmt`의 기본 출력은 stdout이라 반드시 바꿔야 합니다.
//! - `RUST_LOG`로 수준을 정합니다. 없으면 `info`입니다. 쓸 수 없는 값이면 알리고
//!   `info`로 갑니다.

use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// `RUST_LOG`이 없을 때의 기본 수준입니다.
const DEFAULT_FILTER: &str = "info";

/// 전역 구독자를 설치합니다. 두 번 부르면 두 번째는 아무것도 하지 않습니다.
pub(crate) fn init() {
    // `RUST_LOG`이 없는 것이 평소입니다. 그때는 조용히 기본 수준을 씁니다.
    let filter = if std::env::var_os("RUST_LOG").is_none() {
        EnvFilter::new(DEFAULT_FILTER)
    } else {
        match EnvFilter::try_from_default_env() {
            Ok(filter) => filter,
            Err(err) => {
                // 구독자가 아직 없으니 이 한 줄만 직접 씁니다.
                eprintln!("ccwatch: ignoring RUST_LOG ({err}); using `{DEFAULT_FILTER}`");
                EnvFilter::new(DEFAULT_FILTER)
            }
        }
    };
    let result = tracing_subscriber::registry()
        .with(filter)
        .with(
            tracing_subscriber::fmt::layer()
                .with_target(false)
                .with_writer(std::io::stderr),
        )
        .try_init();
    if let Err(err) = result {
        eprintln!("ccwatch: logging is already initialised ({err})");
    }
}
