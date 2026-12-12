//! `ccwatch hub`: 허브 서버와 토큰·알림 도구 (M1, M2).

use std::path::PathBuf;

use anyhow::Result;
use anyhow::anyhow;
use ccwatch_hub::HUB_VERSION;
use ccwatch_hub::HubConfig;
use ccwatch_hub::HubOptions;
use ccwatch_hub::generate;
use ccwatch_hub::host_block;
use ccwatch_hub::notify_test as send_test_notifications;
use ccwatch_hub::run;
use ccwatch_hub::sha256_hex;

/// `ccwatch hub`의 인자입니다.
#[derive(Debug, Clone)]
pub(crate) struct HubArgs {
    /// 허브 설정 파일 경로입니다. 기본값은 `/etc/ccwatch/hub.toml`입니다.
    pub(crate) config: PathBuf,
}

/// 새 기기 토큰과 그 `[[hosts]]` 블록을 출력합니다. 파일은 아무것도 쓰지 않습니다.
///
/// 첫 줄이 토큰입니다. 기기의 토큰 파일에 그대로 넣습니다. 그 뒤의 블록은
/// `hub.toml`에 붙여 넣습니다.
pub(crate) fn gen_token(name: &str) -> Result<()> {
    let token = generate();
    let block = host_block(name, &sha256_hex(&token))
        .map_err(|err| anyhow!("cannot make a hosts block: {err}"))?;
    println!("{token}");
    println!();
    print!("{block}");
    Ok(())
}

/// 허브를 SIGTERM·SIGINT까지 돌립니다.
pub(crate) fn serve(args: HubArgs) -> Result<()> {
    let config = HubConfig::load(&args.config).map_err(anyhow::Error::new)?;
    tracing::info!(version = HUB_VERSION, config = %args.config.display(), "ccwatch hub");
    run(config, HubOptions::default()).map_err(anyhow::Error::new)
}

/// `ccwatch hub notify-test`: 알림 sink마다 시험 메시지를 한 건 보냅니다.
///
/// 결과는 sink마다 한 줄입니다. 주소와 토큰은 출력하지 않습니다. 하나라도 실패하면
/// `Err`가 되어 exit 1입니다. 허브를 띄우지 않고 데이터베이스도 열지 않습니다.
pub(crate) fn notify_test(args: HubArgs) -> Result<()> {
    let config = HubConfig::load(&args.config).map_err(anyhow::Error::new)?;
    let reports = send_test_notifications(&config).map_err(|err| {
        anyhow!(
            "cannot test the notifications configured in {}: {err}",
            args.config.display()
        )
    })?;
    for report in &reports {
        println!("{}", report.line());
    }
    let failed = reports.iter().filter(|report| !report.is_ok()).count();
    if failed > 0 {
        return Err(anyhow!(
            "{failed} of {} notification sinks failed",
            reports.len()
        ));
    }
    Ok(())
}
