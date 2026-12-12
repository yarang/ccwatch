//! 설치 스크립트와 실행 파일 내보내기 (docs/tasks/m4.md §2).
//!
//! `hub.toml`에 `[dist]` 표가 있으면 허브가 두 가지를 내보냅니다. 표가 없으면 그
//! 끝점은 404입니다.
//!
//! - `GET /install.sh`: 설치 스크립트(`deploy/install.sh`). 실행 파일에 포함되어
//!   있고, 자리표시자 [`HUB_URL_PLACEHOLDER`] 하나만 `public_url`로 바꿉니다.
//! - `GET /dist/<이름>`: `[dist] dir`에 있는 [`SUMS_NAME`]과 `ccwatch-<대상>` 실행
//!   파일.
//!
//! # 이름은 허용 목록과 글자 하나까지 같아야 합니다
//!
//! `<이름>`은 `dir`에 이어 붙여 파일을 여는 데 쓰입니다. 검사하지 않은 이름을
//! 이어 붙이면 `..`로 디렉터리 밖의 파일을 읽힐 수 있습니다. 그래서 이름을
//! 해석하거나 정규화하지 않고 [`is_artifact_name`]의 목록과 **글자 하나까지**
//! 같은지를 본 뒤에만 경로를 만듭니다([`file_path`]). 경로를 만드는 곳은 그 함수
//! 하나뿐입니다. 그 밖의 이름은 무엇이든 404입니다.
//!
//! # 인증 없음
//!
//! 이 끝점에는 기기 토큰을 요구하지 않습니다. 첫 설치의 한 줄은 토큰이 없는
//! 상태에서 시작하기 때문입니다. 화면과 같은 이유로 허브는 tailnet 안에서만
//! 공개합니다(`docs/deploy.md`). 내보내는 것은 공개용 실행 파일과 체크섬뿐이고
//! 비밀은 없습니다.

use std::path::PathBuf;

use crate::config::DistConfig;

/// 실행 파일에 포함된 설치 스크립트입니다(`deploy/install.sh`).
pub const INSTALL_SCRIPT: &str = include_str!("../../../deploy/install.sh");

/// 설치 스크립트에서 허브 주소로 바뀌는 자리표시자입니다. 스크립트에 정확히 한
/// 번 들어 있습니다([`installer`]가 모두 바꿉니다).
pub const HUB_URL_PLACEHOLDER: &str = "__CCWATCH_HUB_URL__";

/// `GET /install.sh` 의 경로입니다.
pub const INSTALL_PATH: &str = "/install.sh";

/// `GET /dist/<이름>` 의 경로 템플릿입니다. `{name}` 은 슬래시 없는 이름 한
/// 조각입니다.
pub const DIST_FILE_PATH: &str = "/dist/{name}";

/// 체크섬 파일의 이름입니다. 실행 파일 이름이 아니라 여기만 따로 둡니다.
pub const SUMS_NAME: &str = "SHA256SUMS";

/// 내보낼 수 있는 실행 파일의 이름입니다.
///
/// `scripts/build-dist.sh`가 만드는 세 개(`aarch64-apple-darwin`,
/// `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`)와, 명세의 허용
/// 목록 `^ccwatch-(x86_64|aarch64)-(apple-darwin|unknown-linux-musl)$`에 드는
/// 나머지 하나입니다. 그 하나(`x86_64-apple-darwin`)는 Intel Mac이 없어 빌드하지
/// 않으므로 요청하면 파일이 없어 404입니다.
const ARTIFACT_NAMES: [&str; 4] = [
    "ccwatch-aarch64-apple-darwin",
    "ccwatch-aarch64-unknown-linux-musl",
    "ccwatch-x86_64-apple-darwin",
    "ccwatch-x86_64-unknown-linux-musl",
];

/// 이 이름의 실행 파일을 내보낼 수 있는지입니다.
pub fn is_artifact_name(name: &str) -> bool {
    ARTIFACT_NAMES.contains(&name)
}

/// `dist.dir`에 있는 `name`의 경로입니다. 내보낼 수 없는 이름이면 `None`입니다.
///
/// **경로를 만드는 곳은 여기뿐입니다.** 호출자는 돌려받은 경로만 열어야 합니다.
pub fn file_path(dist: &DistConfig, name: &str) -> Option<PathBuf> {
    if name == SUMS_NAME || is_artifact_name(name) {
        Some(dist.dir.join(name))
    } else {
        None
    }
}

/// 내보낼 설치 스크립트입니다. 자리표시자를 `public_url`로 바꿉니다.
///
/// 그 밖의 글자는 건드리지 않습니다. 스크립트 안의 plist·systemd 유닛 조각은
/// 설치 때 스크립트 스스로 채웁니다.
pub fn installer(dist: &DistConfig) -> String {
    INSTALL_SCRIPT.replace(HUB_URL_PLACEHOLDER, &dist.public_url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn dist() -> DistConfig {
        DistConfig {
            dir: PathBuf::from("/var/lib/ccwatch/dist"),
            public_url: "http://100.64.0.10:7878".to_owned(),
        }
    }

    #[test]
    fn the_installer_is_embedded_and_has_exactly_one_placeholder() {
        assert!(
            INSTALL_SCRIPT.starts_with("#!/bin/sh\n"),
            "{INSTALL_SCRIPT}"
        );
        assert_eq!(
            INSTALL_SCRIPT.matches(HUB_URL_PLACEHOLDER).count(),
            1,
            "the hub templates exactly one thing"
        );
        // 허브가 바꿀 자리표시자는 그 하나뿐입니다. 스크립트에 든 plist 조각의
        // `__HOME__` 은 설치 때 스크립트가 바꿉니다.
        let others: Vec<&str> = INSTALL_SCRIPT
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|word| word.starts_with("__CCWATCH_"))
            .collect();
        assert_eq!(others, [HUB_URL_PLACEHOLDER], "{others:?}");
    }

    #[test]
    fn the_installer_gets_the_public_url_and_nothing_else() {
        let script = installer(&dist());
        assert_eq!(
            script.matches(HUB_URL_PLACEHOLDER).count(),
            0,
            "no placeholder reaches the device"
        );
        assert!(
            script.contains("CCW_HUB='http://100.64.0.10:7878'\n"),
            "{script}"
        );
        // 길이 차이는 자리표시자와 주소의 차이뿐입니다. 다른 글자는 바뀌지 않았습니다.
        assert_eq!(
            script.len() - INSTALL_SCRIPT.len(),
            "http://100.64.0.10:7878".len() - HUB_URL_PLACEHOLDER.len()
        );
        assert!(script.ends_with("main \"$@\" </dev/null\n"), "{script}");
    }

    #[test]
    fn only_the_sums_file_and_the_four_whitelisted_artifacts_have_paths() {
        let dist = dist();
        assert_eq!(
            file_path(&dist, SUMS_NAME),
            Some(PathBuf::from("/var/lib/ccwatch/dist/SHA256SUMS"))
        );
        for name in [
            "ccwatch-aarch64-apple-darwin",
            "ccwatch-aarch64-unknown-linux-musl",
            "ccwatch-x86_64-apple-darwin",
            "ccwatch-x86_64-unknown-linux-musl",
        ] {
            assert!(is_artifact_name(name), "{name}");
            assert_eq!(
                file_path(&dist, name),
                Some(Path::new("/var/lib/ccwatch/dist").join(name))
            );
        }
        // 그 밖의 이름은 무엇이든 경로가 없습니다. 순회(traversal) 시도를 포함해서요.
        for name in [
            "",
            ".",
            "..",
            "../hub.toml",
            "..%2Fhub.toml",
            "%2e%2e/hub.toml",
            "ccwatch-x86_64-unknown-linux-gnu",
            "ccwatch-x86_64-unknown-linux-musl.tmp",
            "ccwatch-x86_64-unknown-linux-musl/",
            "ccwatch-x86_64-unknown-linux-musl/../x",
            "ccwatch-x86_64-unknown-linux-muslx",
            "ccwatch-mips64el-unknown-linux-musl",
            "ccwatch-aarch64-unknown-linux-gnu",
            "CCWATCH-X86_64-UNKNOWN-LINUX-MUSL",
            "ccwatch-x86_64-unknown-linux-musl.",
            "ccwatch--unknown-linux-musl",
            "ccwatch-x86_64-",
            "SHA256SUMS.bak",
            "sha256sums",
            "hub.db",
            "ccwatch",
            "install.sh",
            "a/b",
        ] {
            assert!(!is_artifact_name(name), "{name:?}");
            assert_eq!(file_path(&dist, name), None, "{name:?}");
        }
        // 목록 자체에 디렉터리 글자가 들어 있지 않습니다.
        for name in ARTIFACT_NAMES {
            assert!(!name.contains('/'), "{name}");
        }
        assert_eq!(INSTALL_PATH, "/install.sh");
        assert_eq!(DIST_FILE_PATH, "/dist/{name}");
    }

    /// 스크립트의 자리표시자는 작은따옴표 안에 있습니다. 주소에 셸에서 특별한 뜻인
    /// 글자가 섞여도 그대로 한 단어입니다.
    #[test]
    fn the_placeholder_sits_in_a_single_quoted_shell_word() {
        let at = INSTALL_SCRIPT
            .find(HUB_URL_PLACEHOLDER)
            .expect("a placeholder");
        let before = &INSTALL_SCRIPT[..at];
        assert!(
            before.ends_with("CCW_HUB='"),
            "the placeholder must be inside single quotes: {before:?}"
        );
        assert!(
            INSTALL_SCRIPT[at + HUB_URL_PLACEHOLDER.len()..].starts_with('\''),
            "the placeholder must be closed by a single quote"
        );
    }

    /// `deploy/` 원본입니다. 스크립트가 **사실상 한 복사본**이게 하는 시험이
    /// 이 둘과 비교합니다.
    const PLIST: &str = include_str!("../../../deploy/launchd/com.ccwatch.agent.plist");
    const UNIT: &str = include_str!("../../../deploy/systemd/ccwatch-agent.service");

    /// 스크립트에서 `opener` 로 시작하는 here-doc 의 본문입니다. 본문은 여는 줄
    /// 끝의 개행 다음부터 `terminator` 줄 앞의 개행까지(그 개행 포함)입니다.
    fn here_doc(script: &str, opener: &str, terminator: &str) -> String {
        let at = script
            .find(opener)
            .unwrap_or_else(|| panic!("no {opener} in the script"));
        let start = at + opener.len();
        assert!(
            script[start..].starts_with('\n'),
            "the here-doc body starts on the next line"
        );
        // 여는 줄 끝의 개행 다음부터입니다.
        let body = &script[start + 1..];
        let end = body
            .find(&format!("\n{terminator}\n"))
            .unwrap_or_else(|| panic!("the here-doc is never closed with {terminator}"));
        body[..end + 1].to_owned()
    }

    /// 두 글에서 처음으로 다른 줄을 짚어 주는 메시지입니다.
    fn first_difference(left: &str, right: &str) -> String {
        for (index, (a, b)) in left.lines().zip(right.lines()).enumerate() {
            if a != b {
                return format!("line {}:\n  script: {a:?}\n  deploy/: {b:?}", index + 1);
            }
        }
        format!(
            "the script has {} lines and deploy/ has {}",
            left.lines().count(),
            right.lines().count()
        )
    }

    #[test]
    fn the_launchagent_plist_in_the_script_is_the_deploy_file() {
        let embedded = here_doc(INSTALL_SCRIPT, "<<'CCWATCH_PLIST'", "CCWATCH_PLIST");
        assert!(
            embedded == PLIST,
            "the plist in deploy/install.sh differs from deploy/launchd/…: {}",
            first_difference(&embedded, PLIST)
        );
        // 자리표시자는 그대로입니다. 설치 때 스크립트가 `__HOME__` 만 바꿉니다.
        assert!(embedded.contains("<string>__HOME__/.local/bin/ccwatch</string>"));
        assert_eq!(
            embedded.matches("__HOME__").count(),
            PLIST.matches("__HOME__").count()
        );
        assert!(embedded.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
        assert!(embedded.ends_with("</plist>\n"));
    }

    #[test]
    fn the_systemd_unit_in_the_script_is_the_deploy_file() {
        let embedded = here_doc(INSTALL_SCRIPT, "<<'CCWATCH_UNIT'", "CCWATCH_UNIT");
        assert!(
            embedded == UNIT,
            "the unit in deploy/install.sh differs from deploy/systemd/…: {}",
            first_difference(&embedded, UNIT)
        );
        // 유닛에는 `%h`(systemd 가 바꿈)만 있고 스크립트가 바꿀 자리표시자는 없습니다.
        assert!(embedded.contains("Environment=PATH=%h/.local/bin:/usr/local/bin:/usr/bin:/bin\n"));
        assert!(embedded.contains("RestartSec=10\n"));
        assert!(embedded.contains("TimeoutStopSec=75\n"));
        assert!(!embedded.contains("__HOME__"));
    }

    #[test]
    fn the_installer_substitutes_only_the_home_placeholder() {
        // 스크립트가 plist 에서 `__HOME__` 두 곳을 바꿉니다(실행 파일·설정·로그).
        for expected in [
            "<string>__HOME__/.local/bin/ccwatch</string>",
            "<string>__HOME__/.config/ccwatch/config.toml</string>",
            "<string>__HOME__/.local/state/ccwatch/agent.log</string>",
        ] {
            assert!(
                PLIST.contains(expected),
                "the plist no longer has {expected}"
            );
        }
        // 그리고 그 일을 하는 sed 명령이 스크립트에 있습니다. 로그 경로가 먼저
        // 바뀌어야 일반 `__HOME__` 치환이 로그 줄을 먼저 가져가지 않습니다.
        let render = INSTALL_SCRIPT
            .find("render_plist() {")
            .expect("the script renders the plist");
        let body = &INSTALL_SCRIPT[render..];
        let log_first = body
            .find("s|__HOME__/.local/state/ccwatch/agent.log|")
            .expect("the log path substitution");
        let home_next = body
            .find("-e \"s|__HOME__|$CCW_HOME_SED|g\"")
            .expect("the home substitution");
        assert!(log_first < home_next, "{body}");
    }
}
