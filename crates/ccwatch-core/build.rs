//! 빌드 시점의 git 커밋·날짜 메타데이터를 컴파일 타임 환경 변수로 내보냅니다.
//!
//! - `CCWATCH_RESOLVED_COMMIT`: `CCWATCH_BUILD_COMMIT` 환경 변수(CI에서 `GITHUB_SHA`
//!   주입)를 우선 읽고, 없으면 `git rev-parse --short=7 HEAD`(+ 변경된 추적 파일이 있으면
//!   `-dirty`), git 정보가 없으면 `"unknown"`입니다.
//! - `CCWATCH_RESOLVED_DATE`: `CCWATCH_BUILD_DATE` → `SOURCE_DATE_EPOCH` →
//!   `git log -1 --format=%cs HEAD` → 현재 UTC 날짜(`YYYY-MM-DD`) 순으로 정합니다.
//! - `CCWATCH_FULL_VERSION`: `<CARGO_PKG_VERSION>+<commit>` (예: `0.1.0+abc1234`)
//! - `CCWATCH_CLI_VERSION`: `<CARGO_PKG_VERSION> (<commit> <date>)`

use std::env;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=CCWATCH_BUILD_COMMIT");
    println!("cargo:rerun-if-env-changed=CCWATCH_BUILD_DATE");
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");

    let manifest_dir = env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));

    emit_git_rerun_hints(&manifest_dir);

    let pkg_version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_owned());
    let commit = resolve_commit(&manifest_dir);
    let date = resolve_date(&manifest_dir);

    let full_version = format!("{pkg_version}+{commit}");
    let cli_version = format!("{pkg_version} ({commit} {date})");

    println!("cargo:rustc-env=CCWATCH_RESOLVED_COMMIT={commit}");
    println!("cargo:rustc-env=CCWATCH_RESOLVED_DATE={date}");
    println!("cargo:rustc-env=CCWATCH_FULL_VERSION={full_version}");
    println!("cargo:rustc-env=CCWATCH_CLI_VERSION={cli_version}");
}

/// `.git/HEAD`, 현재 브랜치 ref, `packed-refs`, `index`가 바뀔 때 빌드 스크립트를 다시
/// 돌립니다. 존재하는 파일만 등록해 git 없는 소스 배포본에서 매번 재빌드되는 일을 막습니다.
fn emit_git_rerun_hints(dir: &Path) {
    if let Some(head) = git_path(dir, "HEAD")
        && head.is_file()
    {
        println!("cargo:rerun-if-changed={}", head.display());
        if let Ok(contents) = std::fs::read_to_string(&head)
            && let Some(reference) = contents.trim().strip_prefix("ref: ")
            && let Some(ref_path) = git_path(dir, reference.trim())
            && ref_path.is_file()
        {
            println!("cargo:rerun-if-changed={}", ref_path.display());
        }
    }
    for name in ["packed-refs", "index"] {
        if let Some(path) = git_path(dir, name)
            && path.is_file()
        {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
}

fn git_path(dir: &Path, item: &str) -> Option<PathBuf> {
    let raw = git_output(dir, &["rev-parse", "--git-path", item])?;
    let path = PathBuf::from(raw);
    if path.is_absolute() {
        Some(path)
    } else {
        Some(dir.join(path))
    }
}

fn resolve_commit(dir: &Path) -> String {
    if let Ok(from_env) = env::var("CCWATCH_BUILD_COMMIT") {
        let trimmed = from_env.trim();
        if !trimmed.is_empty() {
            return normalize_commit(trimmed);
        }
    }

    let Some(short_sha) = git_output(dir, &["rev-parse", "--short=7", "HEAD"]) else {
        return "unknown".to_owned();
    };
    let mut commit = normalize_commit(&short_sha);
    if commit == "unknown" {
        return commit;
    }

    // 추적 중인 파일에 커밋되지 않은 변경이 있으면 `-dirty`를 붙입니다.
    if let Some(status) = git_output(dir, &["status", "--porcelain", "--untracked-files=no"])
        && !status.is_empty()
        && !commit.ends_with("-dirty")
    {
        commit.push_str("-dirty");
    }
    commit
}

/// 커밋 문자열을 정규화합니다. 7자보다 긴 순수 16진수 SHA는 앞 7자리로 줄입니다.
fn normalize_commit(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "unknown".to_owned();
    }
    if trimmed.len() > 7 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return trimmed[..7].to_ascii_lowercase();
    }
    let cleaned: String = trimmed
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-')
        .collect();
    if cleaned.is_empty() {
        "unknown".to_owned()
    } else {
        cleaned
    }
}

fn resolve_date(dir: &Path) -> String {
    if let Ok(from_env) = env::var("CCWATCH_BUILD_DATE") {
        let trimmed = from_env.trim();
        if is_iso_date(trimmed) {
            return trimmed.to_owned();
        }
    }
    if let Ok(epoch) = env::var("SOURCE_DATE_EPOCH")
        && let Ok(secs) = epoch.trim().parse::<u64>()
    {
        return format_unix_date(secs);
    }
    if let Some(commit_date) = git_output(dir, &["log", "-1", "--format=%cs", "HEAD"])
        && is_iso_date(&commit_date)
    {
        return commit_date;
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_unix_date(secs)
}

fn is_iso_date(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
}

fn git_output(dir: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    Some(text.trim().to_owned())
}

/// UNIX 초를 UTC `YYYY-MM-DD` 문자열로 바꿉니다(Howard Hinnant `civil_from_days`).
fn format_unix_date(secs: u64) -> String {
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}
