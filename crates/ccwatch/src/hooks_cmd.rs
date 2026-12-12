//! `ccwatch install-hooks` / `ccwatch uninstall-hooks`.
//!
//! settings.json을 건드리는 일은 이 모듈만 합니다. 병합 규칙 자체는
//! `ccwatch_core::hooks`(순수 계산)에 있고, 여기서는 읽기·백업·쓰기만 합니다.
//!
//! - 덮어쓰기 전에 원본을 `<settings>.bak-<YYYYMMDD-HHMMSS>`로 복사합니다.
//! - 새 내용은 같은 디렉터리의 임시 파일에 썼다가 이름을 바꿔 넣습니다. 쓰다가
//!   멈춰도 원본이 절반으로 남지 않습니다.
//! - `--dry-run`은 줄 단위 차이만 보여 주고 아무것도 쓰지 않습니다.

use std::path::Path;
use std::path::PathBuf;

use anyhow::Context;
use anyhow::Result;
use anyhow::bail;
use ccwatch_core::diff::DiffLine;
use ccwatch_core::diff::line_diff;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::hooks::EVENTS;
use ccwatch_core::hooks::plan_install;
use ccwatch_core::hooks::plan_uninstall;
use serde_json::Value;
use serde_json::json;

/// `install-hooks`의 선택지입니다.
#[derive(Debug, Clone)]
pub struct InstallOptions {
    /// `settings.json` 경로입니다. `None`이면 `~/.claude/settings.json`입니다.
    pub settings: Option<PathBuf>,
    /// 차이만 보여 주고 쓰지 않습니다.
    pub dry_run: bool,
    /// hook으로 실행할 ccwatch 실행 파일의 절대 경로입니다. `None`이면 지금
    /// 실행 중인 파일입니다.
    pub bin: Option<PathBuf>,
}

/// `uninstall-hooks`의 선택지입니다.
#[derive(Debug, Clone)]
pub struct UninstallOptions {
    /// `settings.json` 경로입니다. `None`이면 `~/.claude/settings.json`입니다.
    pub settings: Option<PathBuf>,
    /// 차이만 보여 주고 쓰지 않습니다.
    pub dry_run: bool,
}

/// 대상 경로를 정합니다. `None`이면 `~/.claude/settings.json`입니다.
fn settings_path(explicit: Option<PathBuf>) -> Result<PathBuf> {
    match explicit {
        Some(path) => Ok(path),
        None => crate::paths::default_settings_path(),
    }
}

/// `settings.json`의 상위 디렉터리가 있어야 합니다. 디렉터리는 만들지 않습니다.
///
/// 경로를 잘못 적었을 때 쓸데없는 곳에 `settings.json`이 생기는 일을 막습니다.
fn ensure_parent_dir(settings: &Path) -> Result<()> {
    let parent = settings
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    match std::fs::metadata(parent) {
        Ok(meta) if meta.is_dir() => Ok(()),
        _ => bail!(
            "{} does not exist; create it first or pass --settings <dir>/settings.json",
            parent.display()
        ),
    }
}

/// `settings.json`을 읽습니다. 파일이 없거나 비어 있으면 빈 객체 `{}`입니다.
///
/// 돌려주는 문자열은 파일에 있는 그대로의 내용입니다(`--dry-run`의 차이에
/// 씁니다). 파일이 없으면 `None`입니다.
fn load_settings(settings: &Path) -> Result<(Value, Option<String>)> {
    let text = match std::fs::read_to_string(settings) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok((json!({}), None));
        }
        Err(err) => {
            return Err(err).with_context(|| format!("cannot read {}", settings.display()));
        }
    };
    let value: Value = if text.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(&text).with_context(|| {
            format!(
                "{} is not valid JSON; fix it by hand first",
                settings.display()
            )
        })?
    };
    Ok((value, Some(text)))
}

/// 파일에 쓰는 꼴입니다: 들여쓰기 2칸, 끝에 개행.
fn settings_text(value: &Value) -> Result<String> {
    let mut text = serde_json::to_string_pretty(value).context("cannot serialize settings")?;
    text.push('\n');
    Ok(text)
}

/// 원본을 `<settings>.bak-<YYYYMMDD-HHMMSS>`로 복사합니다.
///
/// 시각은 UTC입니다. 같은 초에 만든 백업이 이미 있으면 `-1`, `-2`…를 붙입니다.
fn backup_original(settings: &Path) -> Result<PathBuf> {
    let base = format!(
        "{}.bak-{}",
        settings.display(),
        Timestamp::now().utc_compact()
    );
    let mut backup = PathBuf::from(&base);
    let mut suffix = 1_u32;
    while backup.exists() {
        backup = PathBuf::from(format!("{base}-{suffix}"));
        suffix += 1;
    }
    std::fs::copy(settings, &backup)
        .with_context(|| format!("cannot copy {} to {}", settings.display(), backup.display()))?;
    Ok(backup)
}

/// 새 내용을 임시 파일에 쓴 뒤 이름을 바꿔 `settings`를 대체합니다.
///
/// 원본이 있었으면 그 권한을 그대로 물려받습니다.
fn replace_file(settings: &Path, text: &str) -> Result<()> {
    let name = settings
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("settings.json");
    let parent = settings
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let tmp = parent.join(format!(".{name}.ccwatch-tmp-{}", std::process::id()));

    let write = || -> Result<()> {
        std::fs::write(&tmp, text).with_context(|| format!("cannot write {}", tmp.display()))?;
        let permissions = std::fs::metadata(settings).map(|meta| meta.permissions());
        if let Ok(permissions) = permissions {
            std::fs::set_permissions(&tmp, permissions)?;
        }
        std::fs::rename(&tmp, settings)
            .with_context(|| format!("cannot move {} over {}", tmp.display(), settings.display()))
    };
    let outcome = write();
    if outcome.is_err() {
        // 실패했으면 임시 파일을 남기지 않습니다.
        let _ = std::fs::remove_file(&tmp);
    }
    outcome
}

/// 줄 단위 차이를 보여 주고 바뀌는 줄 수를 돌려줍니다.
fn print_diff(before: Option<&str>, after: &str) -> usize {
    let lines = line_diff(before.unwrap_or(""), after);
    let mut changed = 0;
    for line in &lines {
        let (mark, counts_as_change) = match line {
            DiffLine::Removed(_) => ('-', true),
            DiffLine::Added(_) => ('+', true),
            DiffLine::Context(_) => (' ', false),
        };
        changed += usize::from(counts_as_change);
        println!("{mark}{}", line.text());
    }
    changed
}

/// `ccwatch install-hooks`의 본체입니다.
pub fn run_install(options: InstallOptions) -> Result<()> {
    let settings = settings_path(options.settings)?;
    let bin = match options.bin {
        Some(bin) => bin,
        None => std::env::current_exe()
            .context("cannot locate the current executable; pass --bin <path>")?,
    };
    let bin = bin
        .to_str()
        .with_context(|| format!("--bin {} is not valid UTF-8", bin.display()))?
        .to_owned();

    ensure_parent_dir(&settings)?;
    let (original, original_text) = load_settings(&settings)?;
    let plan = plan_install(&original, &bin)?;
    for conflict in &plan.conflicts {
        eprintln!(
            "ccwatch: `{}` already points at `{}`; run `ccwatch uninstall-hooks` first",
            conflict.event, conflict.program
        );
    }

    if plan.is_noop() {
        println!(
            "ccwatch: `{bin} hook` is already installed in all {} events of {}; nothing to do",
            EVENTS.len(),
            settings.display()
        );
        return Ok(());
    }

    let after_text = settings_text(&plan.settings)?;
    if options.dry_run {
        let changed = print_diff(original_text.as_deref(), &after_text);
        println!(
            "ccwatch: dry run — {changed} line(s) would change in {}; nothing written",
            settings.display()
        );
        return Ok(());
    }

    if original_text.is_some() {
        let backup = backup_original(&settings)?;
        println!("ccwatch: backed up to {}", backup.display());
    }
    replace_file(&settings, &after_text)?;
    println!(
        "ccwatch: installed `{bin} hook` in {} event(s) of {}",
        plan.added.len(),
        settings.display()
    );
    Ok(())
}

/// `ccwatch uninstall-hooks`의 본체입니다.
pub fn run_uninstall(options: UninstallOptions) -> Result<()> {
    let settings = settings_path(options.settings)?;
    let (original, original_text) = load_settings(&settings)?;
    let Some(original_text) = original_text else {
        println!(
            "ccwatch: {} does not exist; nothing to do",
            settings.display()
        );
        return Ok(());
    };

    let plan = plan_uninstall(&original)?;
    if plan.removed == 0 {
        println!(
            "ccwatch: no ccwatch hooks in {}; nothing to do",
            settings.display()
        );
        return Ok(());
    }

    let after_text = settings_text(&plan.settings)?;
    if options.dry_run {
        let changed = print_diff(Some(&original_text), &after_text);
        println!(
            "ccwatch: dry run — {changed} line(s) would change in {}; nothing written",
            settings.display()
        );
        return Ok(());
    }

    let backup = backup_original(&settings)?;
    println!("ccwatch: backed up to {}", backup.display());
    replace_file(&settings, &after_text)?;
    println!(
        "ccwatch: removed {} hook(s) from {} event(s) of {}",
        plan.removed,
        plan.events.len(),
        settings.display()
    );
    Ok(())
}
