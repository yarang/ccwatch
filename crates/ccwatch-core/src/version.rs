//! 빌드 메타데이터가 포함된 버전 문자열입니다.
//!
//! - [`CLI_VERSION`]: `ccwatch --version` 출력용 (`0.1.0 (abc1234 2026-12-12)`)
//! - [`FULL_VERSION`]: 하트비트 `agent_version`·로그용 SemVer 빌드 메타데이터
//!   (`0.1.0+abc1234`, dirty 트리면 `0.1.0+abc1234-dirty`, git 정보 없으면 `0.1.0+unknown`)

/// `Cargo.toml`의 패키지 버전입니다(예: `"0.1.0"`).
pub const PKG_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 빌드 시점의 짧은 커밋 해시입니다(변경된 트리면 `-dirty`, git 정보 없으면 `"unknown"`).
pub const BUILD_COMMIT: &str = env!("CCWATCH_RESOLVED_COMMIT");

/// 빌드 날짜(`YYYY-MM-DD`, UTC)입니다.
pub const BUILD_DATE: &str = env!("CCWATCH_RESOLVED_DATE");

/// 하트비트 `agent_version`과 로그에 쓰는 버전 문자열입니다(예: `"0.1.0+abc1234"`).
pub const FULL_VERSION: &str = env!("CCWATCH_FULL_VERSION");

/// `ccwatch --version`에 쓰는 버전 문자열입니다(예: `"0.1.0 (abc1234 2026-12-12)"`).
pub const CLI_VERSION: &str = env!("CCWATCH_CLI_VERSION");

/// 커밋 문자열을 정규화합니다(7자 초과 16진수 SHA는 앞 7자리로 줄임).
#[must_use]
pub fn normalize_commit(raw: &str) -> String {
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

/// SemVer 빌드 메타데이터 형식의 전체 버전 문자열을 만듭니다.
#[must_use]
pub fn format_full_version(pkg_version: &str, commit: &str) -> String {
    format!("{pkg_version}+{}", normalize_commit(commit))
}

/// `ccwatch --version` 형식의 버전 문자열을 만듭니다.
#[must_use]
pub fn format_cli_version(pkg_version: &str, commit: &str, date: &str) -> String {
    format!("{pkg_version} ({} {date})", normalize_commit(commit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiled_constants_have_expected_shapes() {
        // 실제 커밋 해시에 의존하지 않고 구조만 검증합니다.
        assert_eq!(PKG_VERSION, env!("CARGO_PKG_VERSION"));
        assert!(!BUILD_COMMIT.is_empty());
        assert!(
            BUILD_COMMIT
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-'),
            "{BUILD_COMMIT}"
        );
        assert_eq!(BUILD_DATE.len(), 10, "{BUILD_DATE}");
        assert_eq!(&BUILD_DATE[4..5], "-");
        assert_eq!(&BUILD_DATE[7..8], "-");
        assert_eq!(FULL_VERSION, format!("{PKG_VERSION}+{BUILD_COMMIT}"));
        assert_eq!(
            CLI_VERSION,
            format!("{PKG_VERSION} ({BUILD_COMMIT} {BUILD_DATE})")
        );
    }

    #[test]
    fn normalize_commit_handles_full_sha_short_dirty_and_unknown() {
        let full_sha = format!("ABCDEF1{}", "0".repeat(33));
        assert_eq!(normalize_commit(&full_sha), "abcdef1");
        assert_eq!(normalize_commit("abc1234"), "abc1234");
        assert_eq!(normalize_commit("abc1234-dirty"), "abc1234-dirty");
        assert_eq!(normalize_commit("  "), "unknown");
        assert_eq!(normalize_commit(""), "unknown");
        assert_eq!(normalize_commit("!!!"), "unknown");
    }

    #[test]
    fn formatters_match_cli_and_heartbeat_contracts() {
        assert_eq!(format_full_version("0.1.0", "abc1234"), "0.1.0+abc1234");
        assert_eq!(
            format_full_version("0.1.0", "abc1234-dirty"),
            "0.1.0+abc1234-dirty"
        );
        assert_eq!(format_full_version("0.1.0", ""), "0.1.0+unknown");
        assert_eq!(
            format_cli_version("0.1.0", "abc1234", "2026-12-12"),
            "0.1.0 (abc1234 2026-12-12)"
        );
        assert_eq!(
            format_cli_version("0.1.0", "", "2026-12-12"),
            "0.1.0 (unknown 2026-12-12)"
        );
    }
}
