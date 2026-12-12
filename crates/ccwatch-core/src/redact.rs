//! 비밀값 가림 처리.
//!
//! hook이 spool에 쓰기 **전에** 프롬프트 앞부분과 알림 메시지에 적용합니다.
//! 이 모듈은 순수 함수 하나([`redact`])만 노출합니다.
//!
//! 원칙은 "덜 가리는 것보다 더 가리는 쪽"입니다. 애매하면 가립니다.

use std::sync::LazyLock;

use regex::Regex;

/// 가려진 자리에 들어가는 표식입니다.
pub const MASK: &str = "[REDACTED]";

/// 컴파일된 가림 패턴 묶음입니다.
struct Patterns {
    /// 일치한 부분을 통째로 가리는 패턴들입니다.
    whole: Vec<Regex>,
    /// `key = 값` 꼴에서 값만 가리는 패턴입니다. 2번 캡처가 값입니다.
    key_value: Regex,
}

/// 일치한 부분을 통째로 가리는 패턴의 원본입니다.
///
/// PEM 블록과 `Bearer …`은 다른 패턴보다 넓게 일치하므로 목록 앞에 둡니다.
/// 실제로는 모든 패턴의 일치를 합집합으로 가리므로 순서는 결과에 영향을 주지
/// 않습니다.
///
/// 덩어리 패턴의 머리에 있는 `(?-u:\b)`는 ASCII 단어 경계입니다. 기본 `\b`는
/// 유니코드 단어 문자를 기준으로 삼아서 `키deadbeef…`처럼 한글 바로 뒤에 붙은
/// 덩어리를 못 봅니다. ASCII 경계를 쓰면 한글·공백·기호 뒤에 온 ASCII 덩어리를
/// 놓치지 않습니다.
const WHOLE_SOURCES: &[&str] = &[
    // PEM 블록. 여러 줄에 걸치며 라벨에는 `-`가 없습니다.
    r"-----BEGIN [^-]*-----[\s\S]*?-----END [^-]*-----",
    // 인증 헤더. 대소문자를 가리지 않습니다(`bearer …`도 가립니다).
    r"(?i)bearer\s+\S+",
    r"sk-[A-Za-z0-9_-]{16,}",
    r"ghp_[A-Za-z0-9]{20,}",
    r"github_pat_[A-Za-z0-9_]{20,}",
    r"AKIA[0-9A-Z]{16}",
    r"xox[abprs]-[A-Za-z0-9-]{10,}",
    // 32자 이상 hex 덩어리.
    r"(?-u:\b)[0-9a-fA-F]{32,}",
    // 40자 이상 base64 비슷한 덩어리. 뒤의 `=` 패딩은 선택적입니다.
    r"(?-u:\b)[A-Za-z0-9+/]{40,}={0,2}",
];

/// `key|token|secret|password|passwd|api_key = 값` 꼴. 값만 가립니다.
const KEY_VALUE_SOURCE: &str = r"(?i)(key|token|secret|password|passwd|api_key)\s*[:=]\s*(\S+)";

static PATTERNS: LazyLock<Result<Patterns, String>> = LazyLock::new(|| {
    compile().map_err(|err| format!("redaction patterns failed to compile: {err}"))
});

/// 패턴을 컴파일합니다. 패턴은 소스에 고정되어 있으므로 실패는 프로그램 결함입니다.
fn compile() -> Result<Patterns, regex::Error> {
    let mut whole = Vec::with_capacity(WHOLE_SOURCES.len());
    for src in WHOLE_SOURCES {
        whole.push(Regex::new(src)?);
    }
    Ok(Patterns {
        whole,
        key_value: Regex::new(KEY_VALUE_SOURCE)?,
    })
}

/// 입력 문자열에서 비밀값으로 보이는 부분을 `[REDACTED]`로 바꿉니다.
///
/// - 접두사가 있는 키(`sk-…`, `ghp_…` 등), `Bearer …`, PEM 블록, 긴 hex·base64
///   덩어리는 통째로 가립니다.
/// - `key|token|secret|password|passwd|api_key = 값` 꼴에서는 **값만** 가립니다.
/// - 서로 맞닿은 가림 구간은 표식 하나로 합칩니다.
/// - 그 외의 일반 문장과 한글은 그대로 둡니다.
///
/// 패턴을 컴파일할 수 없으면 입력 전체를 가립니다(fail-closed). 이 경우는
/// 정상적인 빌드에서 일어나지 않으며, 테스트가 막습니다.
pub fn redact(input: &str) -> String {
    let patterns = match &*PATTERNS {
        Ok(patterns) => patterns,
        Err(_) => return MASK.to_owned(),
    };

    // 바이트 단위로 "가림" 여부를 표시했다가 한 번에 출력합니다.
    // 모든 패턴을 원문 전체에 적용하므로, 한 패턴이 가린 뒤에 다른 패턴이
    // 놓치는 일이 없습니다.
    let mut masked = vec![false; input.len()];
    for re in &patterns.whole {
        for found in re.find_iter(input) {
            masked[found.start()..found.end()].fill(true);
        }
    }
    for caps in patterns.key_value.captures_iter(input) {
        if let Some(value) = caps.get(2) {
            masked[value.start()..value.end()].fill(true);
        }
    }

    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while cursor < masked.len() {
        let is_masked = masked[cursor];
        let mut end = cursor;
        while end < masked.len() && masked[end] == is_masked {
            end += 1;
        }
        if is_masked {
            out.push_str(MASK);
        } else {
            // 정규식 일치는 항상 char 경계에서 끝나므로 슬라이스는 유효한 UTF-8입니다.
            out.push_str(&input[cursor..end]);
        }
        cursor = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 가림 처리 뒤 원문 비밀값이 조금도 남아 있지 않은지 확인합니다.
    fn assert_masked(input: &str, secret_fragment: &str) {
        let out = redact(input);
        assert!(
            !out.contains(secret_fragment),
            "secret fragment {secret_fragment:?} survived in {out:?}"
        );
        assert!(out.contains(MASK), "no mask produced for {input:?}");
    }

    #[test]
    fn patterns_compile() {
        PATTERNS.as_ref().expect("redaction patterns must compile");
    }

    #[test]
    fn openai_style_key() {
        assert_eq!(
            redact("이 키 좀 봐줘 sk-abcdefghijklmnopqrstuvwxyz0123 써야 해"),
            "이 키 좀 봐줘 [REDACTED] 써야 해"
        );
    }

    #[test]
    fn short_sk_prefix_is_left_alone() {
        // 16자 미만은 키가 아니므로 가리지 않습니다.
        assert_eq!(redact("sk-short123"), "sk-short123");
    }

    #[test]
    fn github_classic_token() {
        assert_eq!(
            redact("ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
            "[REDACTED]"
        );
        // 경계 미만(19자)은 가리지 않습니다.
        assert_eq!(redact("ghp_abcdefghi"), "ghp_abcdefghi");
    }

    #[test]
    fn github_fine_grained_pat() {
        assert_masked(
            "github_pat_abcdefghijklmnopqrstuvwxyz0123 넣어 줘",
            "github_pat_abcdefghijklmnopqrstuvwxyz0123",
        );
    }

    #[test]
    fn aws_access_key_id() {
        assert_eq!(
            redact("AWS 키는 AKIAIOSFODNN7EXAMPLE 입니다"),
            "AWS 키는 [REDACTED] 입니다"
        );
    }

    #[test]
    fn slack_tokens() {
        for token in [
            "xoxb-1234567890-abcdefghij",
            "xoxa-1234567890-abcdefghij",
            "xoxp-1234567890-abcdefghij",
            "xoxr-1234567890-abcdefghij",
            "xoxs-1234567890-abcdefghij",
        ] {
            assert_masked(&format!("slack {token} 바꿔 줘"), token);
        }
    }

    #[test]
    fn bearer_header() {
        let out = redact("curl -H 'Authorization: Bearer abc.def.ghi' https://x");
        // `\S+`는 공백이 아닌 것을 끝까지 잡으므로 뒤따르는 작은따옴표도 함께 가립니다.
        assert_eq!(out, "curl -H 'Authorization: [REDACTED] https://x");
    }

    #[test]
    fn bearer_is_case_insensitive() {
        assert_eq!(
            redact("authorization: bearer abc"),
            "authorization: [REDACTED]"
        );
    }

    #[test]
    fn pem_block_multiline() {
        let pem = "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEAverylongbase64line\nmore\n-----END RSA PRIVATE KEY-----";
        let out = redact(&format!("키 파일:\n{pem}\n끝"));
        assert_eq!(out, "키 파일:\n[REDACTED]\n끝");
    }

    #[test]
    fn pem_without_end_still_hides_body() {
        // 200자에서 잘려 END가 없어도 본문 줄은 base64 규칙에 걸립니다.
        let out = redact(
            "-----BEGIN PRIVATE KEY-----\nMIIEowIBAAKCAQEAverylongbase64line0123456789abcdefg",
        );
        assert!(!out.contains("MIIEowIBAAKCAQEAverylongbase64line"), "{out}");
    }

    #[test]
    fn key_value_forms_mask_value_only() {
        let cases = [
            ("password = hunter2topsecret", "password = [REDACTED]"),
            ("API_KEY: abcdef1234567890abcdef", "API_KEY: [REDACTED]"),
            ("token: qwer", "token: [REDACTED]"),
            ("secret=hunter2topsecret", "secret=[REDACTED]"),
            ("passwd: hunter2topsecret", "passwd: [REDACTED]"),
            ("api_key = \"abc\"", "api_key = [REDACTED]"),
        ];
        for (input, expected) in cases {
            assert_eq!(redact(input), expected, "input: {input}");
        }
    }

    #[test]
    fn key_value_masks_only_the_value_not_the_rest_of_the_sentence() {
        assert_eq!(
            redact("password = hunter2topsecret 그 다음에 빌드해 줘"),
            "password = [REDACTED] 그 다음에 빌드해 줘"
        );
    }

    #[test]
    fn key_value_is_case_insensitive() {
        assert_eq!(redact("PASSWORD=abc"), "PASSWORD=[REDACTED]");
        assert_eq!(redact("Token: abc"), "Token: [REDACTED]");
    }

    #[test]
    fn key_value_requires_separator() {
        // `key` 뒤에 `=`/`:`가 없으면 할당이 아니므로 그대로 둡니다.
        assert_eq!(
            redact("press the key then enter"),
            "press the key then enter"
        );
        assert_eq!(redact("tokens: 3"), "tokens: 3");
    }

    #[test]
    fn long_hex_run() {
        let hex = "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef";
        assert_eq!(
            redact(&format!("commit {hex} 봐 줘")),
            "commit [REDACTED] 봐 줘"
        );
    }

    #[test]
    fn hex_run_glued_to_korean_is_masked() {
        let hex = "deadbeefdeadbeefdeadbeefdeadbeef";
        assert_eq!(redact(&format!("키{hex}입니다")), "키[REDACTED]입니다");
    }

    #[test]
    fn short_hex_is_untouched() {
        assert_eq!(redact("sha: deadbeef"), "sha: deadbeef");
        let exactly_31 = "a".repeat(31);
        assert_eq!(redact(&exactly_31), exactly_31);
    }

    #[test]
    fn long_base64_run() {
        let b64 = "QmFzZTY0U3RyaW5nVGhhdElzVmVyeUxvbmdJbmRlZWQh";
        assert_eq!(redact(&format!("data {b64}")), "data [REDACTED]");
    }

    #[test]
    fn base64_run_with_slashes_and_padding() {
        let b64 = "QmFzZTY0U3RyaW5nVGhhdElzVmVyeUxvbmc+WITH/slash/and/more0123456789abcdefg==";
        assert_masked(
            &format!("data {b64}"),
            "QmFzZTY0U3RyaW5nVGhhdElzVmVyeUxvbmc",
        );
    }

    #[test]
    fn short_base64_is_untouched() {
        let exactly_39 = "Q".repeat(39);
        assert_eq!(redact(&exactly_39), exactly_39);
    }

    #[test]
    fn normal_prose_untouched() {
        let prose =
            "Refactor the parser so it handles nested quotes, then run cargo test --workspace.";
        assert_eq!(redact(prose), prose);
    }

    #[test]
    fn korean_text_untouched() {
        let korean =
            "프롬프트 앞부분 200자를 보냅니다. 가림 처리는 hook에서 합니다. 한글·기호‘’“” 그대로";
        assert_eq!(redact(korean), korean);
    }

    #[test]
    fn korean_mixed_with_secret() {
        let out = redact("비밀번호는 password: 비밀번호123 입니다");
        assert_eq!(out, "비밀번호는 password: [REDACTED] 입니다");
    }

    #[test]
    fn empty_input() {
        assert_eq!(redact(""), "");
    }

    #[test]
    fn multiple_secrets_in_one_line() {
        let out = redact("sk-abcdefghijklmnopqrstuvwxyz0123 그리고 AKIAIOSFODNN7EXAMPLE");
        assert_eq!(out, "[REDACTED] 그리고 [REDACTED]");
    }

    #[test]
    fn overlapping_runs_collapse_to_one_mask() {
        // hex 32자는 두 패턴(hex, base64-ish)에 동시에 걸립니다. 표식은 하나여야 합니다.
        assert_eq!(redact("deadbeefdeadbeefdeadbeefdeadbeef"), "[REDACTED]");
        // `token: ghp_…`는 key/value와 ghp_ 패턴이 같은 구간을 가리킵니다.
        let ghp = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
        assert_eq!(redact(&format!("token: {ghp}")), "token: [REDACTED]");
    }
}
