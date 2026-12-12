//! 기기 토큰: 만들기, 해시, 상수 시간 비교 (M1 명세 "Wire protocol").
//!
//! 허브는 토큰을 **저장하지 않습니다.** SHA-256 해시만 들고 있고, 요청마다 받은
//! 토큰의 해시와 비교합니다. 토큰 하나는 기기 이름 하나를 가리킵니다.

use base64::Engine;
use sha2::Digest;
use sha2::Sha256;

use crate::config::HostEntry;

/// 토큰의 무작위 바이트 수입니다.
pub const TOKEN_BYTES: usize = 32;

/// 새 기기 토큰을 만듭니다: 무작위 32바이트를 URL 안전 base64(채움 없음)로
/// 쓴 43자입니다.
pub fn generate() -> String {
    let bytes: [u8; TOKEN_BYTES] = rand::random();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// SHA-256 해시를 소문자 16진수(64자)로 돌려줍니다.
pub fn sha256_hex(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

/// `hosts` 설정에서 `token`이 가리키는 기기를 찾습니다. 모르는 토큰이면 `None`입니다.
///
/// 해시는 **상수 시간**으로 비교합니다([`constant_time_eq`]). 비교 시간이 토큰의
/// 앞부분이 맞는지에 따라 달라지면, 공격자가 글자를 하나씩 맞혀 가는 타이밍
/// 공격이 가능해집니다.
pub fn find_host<'a>(hosts: &'a [HostEntry], token: &str) -> Option<&'a HostEntry> {
    let presented = sha256_hex(token);
    let mut found = None;
    // 찾아도 끝까지 돕니다. 어느 위치에서 멈췄는지도 새어 나가지 않게 합니다.
    for host in hosts {
        if constant_time_eq(presented.as_bytes(), host.token_sha256.as_bytes()) {
            found = Some(host);
        }
    }
    found
}

/// 길이와 내용을 모두 상수 시간에 비교합니다.
///
/// 길이가 다르면 바로 `false`입니다. 해시끼리 비교할 때는 길이가 항상 같아(64자)
/// 길이 차이가 정보를 새지 않습니다.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut difference = 0_u8;
    for (x, y) in a.iter().zip(b) {
        difference |= x ^ y;
    }
    difference == 0
}

/// 바이트를 소문자 16진수로 씁니다.
fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// `token_sha256`이 64자의 16진수인지 검사합니다.
pub fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(name: &str, token: &str) -> HostEntry {
        HostEntry {
            name: name.to_owned(),
            token_sha256: sha256_hex(token),
        }
    }

    #[test]
    fn generated_tokens_have_the_specified_shape() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..64 {
            let token = generate();
            assert_eq!(token.len(), 43, "32 bytes of base64 without padding");
            assert!(
                token
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
                "URL-safe alphabet: {token}"
            );
            assert!(seen.insert(token), "tokens must not repeat");
        }
        // 32바이트가 그대로 들어 있습니다.
        let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(generate())
            .expect("decodable");
        assert_eq!(decoded.len(), TOKEN_BYTES);
    }

    #[test]
    fn sha256_is_lowercase_hex() {
        assert_eq!(
            sha256_hex(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855" // check-public: allow-test-vector
        );
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad" // check-public: allow-test-vector
        );
        assert!(is_sha256_hex(&sha256_hex("x")));
        assert!(!is_sha256_hex("abc"));
        assert!(!is_sha256_hex(&"g".repeat(64)));
    }

    #[test]
    fn a_token_maps_to_exactly_one_host() {
        let hosts = [
            host("mac-b", "token-a"),
            host("mac-c", "token-b"),
            host("mac-a", "token-c"),
        ];
        assert_eq!(
            find_host(&hosts, "token-a").map(|h| h.name.as_str()),
            Some("mac-b")
        );
        assert_eq!(
            find_host(&hosts, "token-c").map(|h| h.name.as_str()),
            Some("mac-a")
        );
        assert_eq!(find_host(&hosts, "token-c "), None, "no trimming");
        assert_eq!(find_host(&hosts, ""), None);
        assert_eq!(find_host(&hosts, "token-d"), None);
        assert_eq!(find_host(&[], "token-a"), None);
    }

    #[test]
    fn constant_time_comparison_checks_every_byte() {
        let a = b"abcdef";
        assert!(constant_time_eq(a, b"abcdef"));
        // 한 글자만 달라도 거짓이며, 그 글자가 어디 있든 같은 길이를 살핍니다.
        for index in 0..a.len() {
            let mut b = a.to_vec();
            b[index] ^= 1;
            assert!(!constant_time_eq(a, &b), "byte {index}");
        }
        assert!(!constant_time_eq(a, b"abcde"));
        assert!(!constant_time_eq(a, b"abcdefg"));
        assert!(!constant_time_eq(a, b""));
        assert!(constant_time_eq(b"", b""));
        // 길이가 다르면 내용이 같아도 거짓입니다.
        assert!(!constant_time_eq(b"abc\0", b"abc"));
    }
}
