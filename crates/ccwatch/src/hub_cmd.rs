//! `ccwatch hub`: 허브 서버와 토큰·알림·유령 정리 도구 (M1, M2, 2026-12-14 설계 §1).

use std::path::PathBuf;

use anyhow::Result;
use anyhow::anyhow;
use ccwatch_hub::GhostCandidate;
use ccwatch_hub::HUB_VERSION;
use ccwatch_hub::HubConfig;
use ccwatch_hub::HubOptions;
use ccwatch_hub::Store;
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

/// `ccwatch hub prune`: 유령 세션 후보를 사유와 함께 출력합니다
/// (docs/ghost-cleanup-state-colors-design-2026-12-14.md §1).
///
/// 기본(`--dry-run`)은 후보만 출력하고 아무것도 쓰지 않습니다. `--apply`는 판정
/// 결과대로 숨김 표를 맞춥니다: 유령이면 숨기고 다시 살아난 세션이면 숨김을 풉니다.
/// 어느 쪽도 데이터를 지우거나 옮기지 않습니다(보관·삭제는 이후 단계). 숨긴 세션은
/// 허브 화면(`?show=ghosts`)에서 사유와 함께 다시 볼 수 있습니다.
///
/// 허브가 켜져 있어도 같은 데이터베이스를 읽고 씁니다(WAL). 서버를 띄우지 않습니다.
pub(crate) fn prune(args: HubArgs, apply: bool) -> Result<()> {
    let config = HubConfig::load(&args.config).map_err(anyhow::Error::new)?;
    let store = Store::open(&config.db, config.idle_after).map_err(|err| {
        anyhow!(
            "cannot open the hub database at {}: {err}",
            config.db.display()
        )
    })?;
    let now = ccwatch_core::envelope::Timestamp::now();
    let candidates = store
        .ghost_candidates(now)
        .map_err(|err| anyhow!("cannot classify ghost sessions: {err}"))?;
    for candidate in &candidates {
        println!("{}", prune_line(candidate, now));
    }
    if !apply {
        println!(
            "유령 후보 {}개 — 확인한 뒤 `--apply`로 숨김을 적용하세요 (데이터는 지우지 않습니다)",
            candidates.len()
        );
        return Ok(());
    }
    let report = store
        .apply_ghost_hides(now)
        .map_err(|err| anyhow!("cannot apply the hides: {err}"))?;
    println!(
        "유령 후보 {}개 — {}개 숨김, {}개 숨김 유지, {}개 숨김 해제 (허브 화면에서 ?show=ghosts로 다시 볼 수 있습니다)",
        candidates.len(),
        report.hidden,
        report.kept,
        report.unhidden
    );
    Ok(())
}

/// 후보 한 줄입니다: 사유(코드·이름)와 세션을 알아볼 정보입니다.
fn prune_line(candidate: &GhostCandidate, now: ccwatch_core::envelope::Timestamp) -> String {
    let id8: String = candidate.session_id.chars().take(8).collect();
    let title = candidate
        .name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .or(candidate.project.as_deref())
        .unwrap_or("(이름 없음)");
    format!(
        "{:<12} {:<8} {:<12} {:<24} 마지막 활동 {:<10} {}",
        candidate.reason.as_str(),
        candidate.reason.label(),
        candidate.host,
        id8,
        age(now, candidate.last_active_at),
        title
    )
}

/// 마지막 활동에서 지난 시간입니다(사람이 읽는 대략의 값).
fn age(now: ccwatch_core::envelope::Timestamp, at: ccwatch_core::envelope::Timestamp) -> String {
    let secs = (now.unix_timestamp() - at.unix_timestamp()).max(0);
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let minutes = (secs % 3_600) / 60;
    if days > 0 {
        format!("{days}일 {hours}시간 전")
    } else if hours > 0 {
        format!("{hours}시간 {minutes}분 전")
    } else {
        format!("{minutes}분 전")
    }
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
