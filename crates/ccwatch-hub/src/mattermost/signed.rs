//! 서명된 버튼 값 (docs/tasks/m5-3.md §2).
//!
//! 버튼의 `integration.context`와 대화상자의 `state`에는 "어느 세션에 무슨 조작을,
//! 언까지"가 적힙니다. 그 값은 Mattermost 글에 그대로 들어가므로 누구나 고칠 수
//! 있습니다. 그래서 허브의 서명 키로 HMAC-SHA256을 덧씌우고, 요청이 돌아올 때
//! 검사합니다. 웹 화면과 `/ccw kill <id8>`의 "앞 8자 직접 입력" 확인을 버튼에서도
//! 그대로 지키기 위한 것입니다.
//!
//! - 서명 대상은 `v1\n{a}\n{s}\n{exp}`입니다. `a`는 조작의 종류(`kill`·`resume`),
//!   `s`는 세션 id 전체, `exp`는 유닉스 초입니다.
//! - 버튼의 `context`는 `{"a","s","exp","sig"}`이고, 대화상자의 `state`는 글이라
//!   `"{a}.{s}.{exp}.{sig}"`로 이어 붙입니다.
//! - 검사에 실패하는 경우(서명 틀림·만료·모양 오류)는 하나로 같습니다. 어디가
//!   틀렸는지는 밖에 알리지 않습니다. 서명 비교는 상수 시간입니다.
//!
//! HMAC은 `hmac` 크레이트를 더하지 않고 `sha2`로 RFC 2104를 직접 씁니다. 짧은
//! 코드라 RFC 4231의 시험 벡터로 바로 확인할 수 있습니다.
//!
//! 어느 함수도 저장소나 네트워크를 모릅니다. `now`는 호출자가 넘깁니다.

use ccwatch_core::wire::ActionKind;
use ccwatch_core::wire::lower_hex;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

use crate::mattermost::action::Target;
use crate::token::constant_time_eq;

/// 서명 대상의 머리표입니다. 꼴이 바뀌면 이 값을 바꿔 옛 서명이 모두 못 쓰게
/// 합니다(`v2`).
const VERSION: &str = "v1";

/// SHA-256의 블록 길이입니다(RFC 2104의 B).
const BLOCK: usize = 64;

/// HMAC-SHA256의 바이트 수입니다.
const MAC: usize = 32;

/// 서명(`sig`)의 글자 수입니다: 소문자 16진수 64자.
const SIG_CHARS: usize = MAC * 2;

/// 검사를 마친 서명된 값의 내용입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Claim {
    /// 조작의 종류입니다(`a`).
    pub kind: ActionKind,
    /// 세션 id 전체입니다(`s`).
    pub session_id: String,
    /// 유닉스 초입니다. 이 시각부터 만료입니다(`exp`). 그 전까지 유효합니다.
    pub expires_at: i64,
}

impl Claim {
    /// 이 값이 가리키는 대상입니다.
    pub(crate) fn target(&self) -> Target {
        Target {
            kind: self.kind,
            session_id: self.session_id.clone(),
        }
    }
}

/// HMAC-SHA256(RFC 2104)입니다.
///
/// 키가 블록보다 길면 먼저 해시하고, 짧으면 0으로 채웁니다. 안쪽 해시는 키의 각
/// 바이트에 `0x36`을 XOR 한 블록 뒤에 메시지를 이어 붙인 것이고, 바깥 해시는
/// `0x5c`를 XOR 한 블록 뒤에 안쪽 해시를 이어 붙인 것입니다.
pub(crate) fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; MAC] {
    let mut block = [0_u8; BLOCK];
    if key.len() > BLOCK {
        block[..MAC].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(BLOCK + message.len());
    let mut outer = Vec::with_capacity(BLOCK + MAC);
    for byte in block {
        inner.push(byte ^ 0x36);
        outer.push(byte ^ 0x5c);
    }
    inner.extend_from_slice(message);
    outer.extend_from_slice(&Sha256::digest(&inner));
    let mut mac = [0_u8; MAC];
    mac.copy_from_slice(&Sha256::digest(&outer));
    mac
}

/// 서명 대상입니다: `v1\n{a}\n{s}\n{exp}`. `expires`는 받은 글 그대로입니다.
/// 서명이 그 글자까지 덮으므로 `exp`를 고쳐 쓰면 서명이 맞지 않습니다.
fn signed_text(kind: ActionKind, session_id: &str, expires: &str) -> String {
    format!("{VERSION}\n{}\n{session_id}\n{expires}", kind.as_str())
}

/// `kind`·`session_id`·`expires`의 소문자 16진수 서명입니다.
fn signature(key: &[u8], kind: ActionKind, session_id: &str, expires: &str) -> String {
    lower_hex(&hmac_sha256(
        key,
        signed_text(kind, session_id, expires).as_bytes(),
    ))
}

/// 버튼의 `integration.context`입니다. `expires_at`(유닉스 초) 전까지 유효합니다.
pub(crate) fn context(key: &[u8], target: &Target, expires_at: i64) -> Value {
    json!({
        "a": target.kind.as_str(),
        "s": target.session_id,
        "exp": expires_at,
        "sig": signature(key, target.kind, &target.session_id, &expires_at.to_string()),
    })
}

/// 대화상자의 `state`입니다: `"{a}.{s}.{exp}.{sig}"`.
pub(crate) fn state(key: &[u8], kind: ActionKind, session_id: &str, expires_at: i64) -> String {
    let expires = expires_at.to_string();
    format!(
        "{}.{session_id}.{expires}.{}",
        kind.as_str(),
        signature(key, kind, session_id, &expires)
    )
}

/// 버튼의 `context`를 검사합니다 (§2). `now`는 유닉스 초입니다.
///
/// 받아들이는 모양은 [`context`]가 만드는 것뿐입니다. 네 필드가 정확히 있어야 하고
/// `exp`는 숫자이거나 숫자 글자로만 된 글입니다(Mattermost가 JSON을 거치며 숫자를
/// 글로 바꾸는 경우를 위한 여유입니다). 어긋나면 `None`입니다.
pub(crate) fn verify_context(key: &[u8], context: &Value, now: i64) -> Option<Claim> {
    let object = context.as_object()?;
    if object.len() != 4 {
        return None;
    }
    verify(
        key,
        object.get("a")?.as_str()?,
        object.get("s")?.as_str()?,
        &expiration(object.get("exp")?)?,
        object.get("sig")?.as_str()?,
        now,
    )
}

/// `context`의 `exp`를 서명 대상이 된 글로 돌려줍니다.
fn expiration(value: &Value) -> Option<String> {
    match value {
        Value::Number(number) => number
            .as_u64()
            .filter(|secs| i64::try_from(*secs).is_ok())
            .map(|secs| secs.to_string()),
        Value::String(text) if is_digits(text) => Some(text.clone()),
        _ => None,
    }
}

/// 대화상자의 `state`를 검사합니다 (§2). `now`는 유닉스 초입니다.
///
/// `state`는 `"{a}.{s}.{exp}.{sig}"`입니다. 세션 id에 `.`이 섞여 있어도 뒤에서 두
/// 번째 `.`가 `s`와 `exp`의 경계입니다(`exp`와 `sig`에는 `.`이 없습니다).
pub(crate) fn verify_state(key: &[u8], state: &str, now: i64) -> Option<Claim> {
    let (kind, rest) = state.split_once('.')?;
    let (head, sig) = rest.rsplit_once('.')?;
    let (session_id, expires) = head.rsplit_once('.')?;
    verify(key, kind, session_id, expires, sig, now)
}

/// 공통 검사입니다. 하나라도 어긋나면 `None`이고, 그 이유는 구별하지 않습니다.
fn verify(
    key: &[u8],
    kind: &str,
    session_id: &str,
    expires: &str,
    sig: &str,
    now: i64,
) -> Option<Claim> {
    let kind = ActionKind::parse(kind)?;
    if session_id.is_empty() || !is_lower_hex(sig) || !is_digits(expires) {
        return None;
    }
    let expires_at: i64 = expires.parse().ok()?;
    if now >= expires_at {
        return None;
    }
    let expected = signature(key, kind, session_id, expires);
    if !constant_time_eq(expected.as_bytes(), sig.as_bytes()) {
        return None;
    }
    Some(Claim {
        kind,
        session_id: session_id.to_owned(),
        expires_at,
    })
}

/// 비어 있지 않은 숫자 글자뿐인지입니다. 부호·공백·소수점은 받지 않습니다.
fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// 소문자 16진수 64자인지입니다. 대문자·짧은 값은 모양 오류입니다.
fn is_lower_hex(text: &str) -> bool {
    text.len() == SIG_CHARS
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 32바이트의 시험용 키입니다.
    const KEY: &[u8] = b"0123456789abcdef0123456789abcdef";
    /// 시험의 "지금"입니다: 2026-12-09T00:00:00Z.
    const NOW: i64 = 1_796_774_400;
    /// 하루입니다(초).
    const DAY: i64 = 86_400;
    const SESSION: &str = "0b1d96c1-2222-4333-8444-555566667777";

    /// 16진수 글을 바이트로 되돌립니다. 시험 벡터는 RFC에 적힌 글 그대로 둡니다.
    fn unhex(text: &str) -> Vec<u8> {
        assert!(text.len().is_multiple_of(2), "{text}");
        text.as_bytes()
            .chunks(2)
            .map(|pair| {
                let pair = std::str::from_utf8(pair).expect("hex digits");
                u8::from_str_radix(pair, 16).expect("a byte")
            })
            .collect()
    }

    fn target(kind: ActionKind, session_id: &str) -> Target {
        Target {
            kind,
            session_id: session_id.to_owned(),
        }
    }

    /// `context`의 `sig` 글입니다.
    fn sig_of(context: &Value) -> String {
        context["sig"].as_str().unwrap_or_default().to_owned()
    }

    /// 서명의 첫 글자를 바꿉니다(검증되지 않을 값).
    fn spoiled(sig: &str) -> String {
        let first = match sig.as_bytes().first() {
            Some(b'0') => '1',
            _ => '0',
        };
        format!("{first}{}", &sig[1..])
    }

    #[test]
    fn hmac_sha256_matches_rfc_4231() {
        // RFC 4231의 HMAC-SHA256 시험 벡터 1~7입니다. 5번은 RFC가 128비트로
        // 잘라 적었지만 여기서는 256비트 전체를 비교합니다.
        let repeated = |byte: u8, count: usize| vec![byte; count];
        let cases: [(Vec<u8>, Vec<u8>, &str); 7] = [
            // 1. 20바이트 키(블록보다 짧습니다)와 짧은 메시지.
            (
                repeated(0x0b, 20),
                b"Hi There".to_vec(),
                "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7", // check-public: allow-test-vector
            ),
            // 2. 4바이트 키.
            (
                b"Jefe".to_vec(),
                b"what do ya want for nothing?".to_vec(),
                "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843", // check-public: allow-test-vector
            ),
            // 3. 20바이트 키와 0xdd 50바이트.
            (
                repeated(0xaa, 20),
                repeated(0xdd, 50),
                "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe", // check-public: allow-test-vector
            ),
            // 4. 25바이트 키와 0xcd 50바이트.
            (
                unhex("0102030405060708090a0b0c0d0e0f10111213141516171819"), // check-public: allow-test-vector
                repeated(0xcd, 50),
                "82558a389a443c0ea4cc819899f2083a85f0faa3e578f8077a2e3ff46729665b", // check-public: allow-test-vector
            ),
            // 5. 20바이트 키.
            (
                repeated(0x0c, 20),
                b"Test With Truncation".to_vec(),
                "a3b6167473100ee06e0c796c2955552bfa6f7c0a6a8aef8b93f860aab0cd20c5", // check-public: allow-test-vector
            ),
            // 6. 131바이트 키. 블록(64바이트)보다 길어 먼저 해시합니다.
            (
                repeated(0xaa, 131),
                b"Test Using Larger Than Block-Size Key - Hash Key First".to_vec(),
                "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54", // check-public: allow-test-vector
            ),
            // 7. 131바이트 키와 긴 메시지.
            (
                repeated(0xaa, 131),
                b"This is a test using a larger than block-size key and a larger than block-size data. The key needs to be hashed before being used by the HMAC algorithm.".to_vec(),
                "9b09ffa71b942fcb27635fbcd5b0e944bfdc63644f0713938a7f51535c3a35e2", // check-public: allow-test-vector
            ),
        ];
        for (key, data, expected) in &cases {
            assert_eq!(lower_hex(&hmac_sha256(key, data)), *expected, "{data:?}");
        }
        assert_eq!(MAC, 32);
        assert_eq!(BLOCK, 64);
    }

    #[test]
    fn the_signed_text_is_the_version_and_the_three_fields() {
        assert_eq!(
            signed_text(ActionKind::Kill, SESSION, "1796774400"),
            "v1\nkill\n0b1d96c1-2222-4333-8444-555566667777\n1796774400"
        );
        assert_eq!(VERSION, "v1");
        // 같은 글과 키에 대한 HMAC-SHA256을 openssl으로 따로 계산한 값입니다:
        // `printf 'v1\nkill\n<id>\n1796774400' | openssl dgst -sha256 -hmac <KEY>`.
        assert_eq!(
            signature(KEY, ActionKind::Kill, SESSION, "1796774400"),
            "ecc1daaf368789fe869a9701984c69d17b4a1a867af3af2ecd83595bd80efa3a" // check-public: allow-test-vector
        );
        assert_eq!(
            signature(KEY, ActionKind::Resume, SESSION, "1797609600"),
            "2423abf38a45fd853922abfd9d4d31581409f8fc467567d274bf59abab388d95" // check-public: allow-test-vector
        );
    }

    #[test]
    fn a_context_round_trips_until_it_expires() {
        let expires_at = NOW + 7 * DAY;
        let context = context(KEY, &target(ActionKind::Kill, SESSION), expires_at);
        // 명세의 네 필드만 이 순서로 있습니다. `exp`는 숫자입니다.
        let keys: Vec<&str> = context
            .as_object()
            .map(|object| object.keys().map(String::as_str).collect())
            .unwrap_or_default();
        assert_eq!(keys, ["a", "s", "exp", "sig"]);
        assert_eq!(context["a"], "kill");
        assert_eq!(context["s"], SESSION);
        assert_eq!(context["exp"], expires_at);
        assert!(is_lower_hex(&sig_of(&context)), "{context}");
        // 받은 그대로 검사하면 같은 내용이 나옵니다.
        for now in [NOW, NOW + DAY, expires_at - 1] {
            assert_eq!(
                verify_context(KEY, &context, now),
                Some(Claim {
                    kind: ActionKind::Kill,
                    session_id: SESSION.to_owned(),
                    expires_at,
                }),
                "now = {now}"
            );
        }
    }

    #[test]
    fn changing_any_field_breaks_the_signature() {
        let expires_at = NOW + DAY;
        let original = context(KEY, &target(ActionKind::Resume, SESSION), expires_at);
        let sig = sig_of(&original);
        assert!(verify_context(KEY, &original, NOW).is_some());
        for (field, value) in [
            ("a", json!("kill")),
            ("a", json!("Kill")),
            ("a", json!("")),
            ("s", json!("0b1d96c1-2222-4333-8444-555566667778")),
            ("s", json!("0b1d96c1")),
            ("s", json!("")),
            ("exp", json!(expires_at + 1)),
            ("exp", json!(expires_at - 1)),
            ("sig", json!(spoiled(&sig))),
        ] {
            let mut changed = original.clone();
            changed[field] = value;
            assert!(
                verify_context(KEY, &changed, NOW).is_none(),
                "{field} was changed: {changed}"
            );
        }
        // 같은 세션에 같은 만료라도 종류가 다르면 다른 서명입니다.
        let other = context(KEY, &target(ActionKind::Kill, SESSION), expires_at);
        assert_ne!(sig, sig_of(&other));
        // 다른 키로는 검사되지 않습니다.
        let other_key = b"another-key-that-is-long-enough-0000";
        assert!(verify_context(other_key, &original, NOW).is_none());
    }

    #[test]
    fn an_expired_context_is_rejected_even_when_signed_correctly() {
        let expires_at = NOW + DAY;
        let context = context(KEY, &target(ActionKind::Kill, SESSION), expires_at);
        assert_eq!(
            verify_context(KEY, &context, expires_at - 1).map(|claim| claim.expires_at),
            Some(expires_at),
            "the last second is still valid"
        );
        assert!(
            verify_context(KEY, &context, expires_at).is_none(),
            "the expiry second"
        );
        assert!(
            verify_context(KEY, &context, expires_at + DAY).is_none(),
            "later"
        );
    }

    // ---- state ----

    #[test]
    fn a_state_round_trips_with_the_same_content() {
        let expires_at = NOW + DAY;
        let context = context(KEY, &target(ActionKind::Resume, SESSION), expires_at);
        let state = state(KEY, ActionKind::Resume, SESSION, expires_at);
        // state는 네 값을 `.`로 이은 것이고, 서명은 context와 같습니다.
        assert_eq!(
            state,
            format!("resume.{SESSION}.{expires_at}.{}", sig_of(&context))
        );
        assert_eq!(
            verify_state(KEY, &state, NOW),
            Some(Claim {
                kind: ActionKind::Resume,
                session_id: SESSION.to_owned(),
                expires_at,
            })
        );
        assert!(verify_state(KEY, &state, expires_at).is_none());
    }

    #[test]
    fn a_malformed_context_or_state_is_rejected() {
        let expires_at = NOW + DAY;
        let good = context(KEY, &target(ActionKind::Kill, SESSION), expires_at);
        let good_state = state(KEY, ActionKind::Kill, SESSION, expires_at);
        let sig = sig_of(&good);
        let other = SESSION.replace("0b1d", "0b1e");
        assert!(verify_context(KEY, &good, NOW).is_some());
        assert!(verify_state(KEY, &good_state, NOW).is_some());

        // 글이 아닌 필드, 모양이 다른 만료 시각·서명, 빠진 필드, 남는 필드입니다.
        let with = |field: &str, value: Value| {
            let mut changed = good.clone();
            changed[field] = value;
            changed
        };
        for (label, context) in [
            ("null", Value::Null),
            ("array", json!(["kill", SESSION, expires_at, sig])),
            ("string", json!(good_state)),
            ("empty", json!({})),
            (
                "missing sig",
                json!({ "a": "kill", "s": SESSION, "exp": expires_at }),
            ),
            (
                "missing exp",
                json!({ "a": "kill", "s": SESSION, "sig": sig }),
            ),
            ("extra field", with("note", json!("x"))),
            ("number kind", with("a", json!(1))),
            ("number session", with("s", json!(5))),
            ("negative expiry", with("exp", json!(-1))),
            ("float expiry", with("exp", json!(1.5))),
            ("huge expiry", with("exp", json!(u64::MAX))),
            ("expiry with a sign", with("exp", json!("+1796860800"))),
            ("padded expiry", with("exp", json!(" 1796860800"))),
            ("empty expiry", with("exp", json!(""))),
            ("null expiry", with("exp", Value::Null)),
            ("number signature", with("sig", json!(1234))),
            ("short signature", with("sig", json!("abcd"))),
            ("empty signature", with("sig", json!(""))),
            (
                "upper-case signature",
                with("sig", json!(sig.to_uppercase())),
            ),
            (
                "non-hex signature",
                with("sig", json!("g".repeat(SIG_CHARS))),
            ),
        ] {
            assert!(
                verify_context(KEY, &context, NOW).is_none(),
                "{label}: {context}"
            );
        }
        // `exp`가 숫자 글로 오면(Mattermost가 글로 바꾼 경우) 같은 값으로 봅니다.
        assert!(verify_context(KEY, &with("exp", json!(expires_at.to_string())), NOW).is_some());

        let with_sig = |head: &str| format!("{head}{sig}");
        for state in [
            "".to_owned(),
            ".".to_owned(),
            "kill".to_owned(),
            "kill.abc".to_owned(),
            "kill.abc.5".to_owned(),
            "kill.abc.5.".to_owned(),
            "kill.abc.5.x".to_owned(),
            with_sig("nope.abc.5."),
            with_sig("kill.abc.-5."),
            with_sig("kill.abc.0x5."),
            with_sig("kill..5."),
            with_sig(&format!("kill.{other}.{expires_at}.")),
            with_sig(&format!("kill.{SESSION}.x.")),
            with_sig(&format!("kill.{SESSION}.{}.", expires_at - DAY)),
            with_sig(&format!("Kill.{SESSION}.{expires_at}.")),
            with_sig(&format!("resume.{SESSION}.{expires_at}.")),
            with_sig(&format!("kill.{SESSION}.0{expires_at}.")),
            with_sig(&format!("kill.{SESSION}.+{expires_at}.")),
            with_sig(&format!(" kill.{SESSION}.{expires_at}.")),
            format!("{good_state} "),
            format!("kill.{SESSION}.{expires_at}.{}", spoiled(&sig)),
        ] {
            assert!(verify_state(KEY, &state, NOW).is_none(), "{state:?}");
        }
        // 뒤에서 두 번째 `.`가 세션 id와 만료 시각의 경계입니다. id에 `.`이 있어도
        // 읽습니다.
        assert!(verify_state(KEY, &with_sig("kill.a.b.5."), NOW).is_none());
        let dotted = state(KEY, ActionKind::Kill, "a.b", NOW + DAY);
        assert_eq!(
            verify_state(KEY, &dotted, NOW).map(|claim| claim.session_id),
            Some("a.b".to_owned())
        );
    }
}
