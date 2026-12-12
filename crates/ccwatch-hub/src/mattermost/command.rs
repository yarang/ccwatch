//! Mattermost 슬래시 명령 `/ccw`의 해석 (docs/tasks/m5.md §2·§3).
//!
//! - [`parse_form`]: Mattermost가 보내는 폼 본문에서 쓸 네 필드를 읽습니다.
//! - [`parse_command`]: `text`의 첫 낱말로 명령을 정합니다.
//! - [`requested_by`]: 원격 조작 이력에 남길 보낸 곳입니다.
//!
//! 어느 함수도 저장소나 네트워크를 건드리지 않습니다.

use std::fmt;

use serde::Deserialize;

use ccwatch_core::wire::ActionKind;

use crate::error::AppError;

/// 폼 본문을 읽지 못했을 때의 응답 글입니다.
///
/// 해석 오류 메시지를 되풀이하지 않습니다. 폼의 값(토큰이 들어 있습니다)이 메시지에
/// 섞일 수 있어서입니다.
const FORM_ERROR: &str = "the request body is not an application/x-www-form-urlencoded form";

/// `kill`·`resume` 인자(id8)의 글자 수입니다.
const ID8_CHARS: usize = 8;

/// `requested_by`에 쓰는 사용자 이름의 상한입니다(글자 수).
const USER_NAME_CHARS: usize = 32;

/// Mattermost가 보내는 필드 가운데 쓰는 것입니다. 그 밖의 필드(`team_id`·
/// `channel_id`·`response_url`·`trigger_id`…)는 모두 무시합니다.
///
/// 네 필드 모두 "없을 수 있는 글"입니다. 빠진 필드는 그 다음 검사에서 거절됩니다
/// (토큰 없음 → 401, 사용자 id 없음 → 권한 없음). 같은 필드가 두 번 있으면 어떤
/// 것을 뜻하는지 알 수 없어 400입니다.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct CommandForm {
    /// 슬래시 명령을 만들 때 발급된 토큰입니다. **비밀입니다.** 로그와 오류 메시지에
    /// 적지 않습니다.
    pub token: Option<String>,
    /// 명령을 친 사용자의 Mattermost id입니다.
    pub user_id: Option<String>,
    /// 같은 사용자의 이름(`username`)입니다. [`requested_by`]에만 씁니다.
    pub user_name: Option<String>,
    /// `/ccw` 뒤에 적힌 글입니다.
    pub text: Option<String>,
}

impl fmt::Debug for CommandForm {
    /// 토큰은 보이지 않습니다.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandForm")
            .field("token", &self.token.as_deref().map(|_| "<redacted>"))
            .field("user_id", &self.user_id)
            .field("user_name", &self.user_name)
            .field("text", &self.text)
            .finish()
    }
}

/// `application/x-www-form-urlencoded` 본문을 [`CommandForm`]으로 읽습니다.
///
/// 못 읽으면 400이 될 오류입니다. 오류 메시지에는 본문을 쓰지 않습니다.
pub(crate) fn parse_form(body: &[u8]) -> Result<CommandForm, AppError> {
    serde_urlencoded::from_bytes(body).map_err(|_| AppError::BadRequest(FORM_ERROR.to_owned()))
}

/// `/ccw` 명령 하나입니다(`text`의 첫 낱말).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Command {
    /// 빈 값·`help`입니다. 인자가 맞지 않는 명령(예: `kill`에 인자가 없거나 여럿)도
    /// 여기에 둡니다. 사용법을 보여 줍니다.
    Help,
    /// `ls`(끝난 세션 제외) 또는 `ls all`(끝난 세션 포함)입니다.
    List {
        /// 끝난 세션을 포함하는지입니다.
        all: bool,
    },
    /// `show <접두사>`입니다.
    Show {
        /// 세션 id의 앞부분입니다.
        prefix: String,
    },
    /// `map`입니다 (M6 4단계, docs/tasks/m6.md §4). 인자가 없습니다. 범위를 고르는
    /// 인자는 두지 않았습니다. 끝난 세션까지 보려면 `ls all`을 쓰고, 죽은 세션까지
    /// 모든 구조는 `GET /api/v1/map?all=1`로 봅니다.
    Map,
    /// `kill <id8>` 또는 `resume <id8>`입니다.
    Act {
        /// 원격 조작의 종류입니다.
        kind: ActionKind,
        /// 세션 id의 앞 8자입니다.
        id8: String,
    },
    /// 모르는 명령입니다. 적은 낱말 그대로입니다(응답에 옮길 때 이스케이프합니다).
    Unknown {
        /// 첫 낱말입니다.
        word: String,
    },
}

/// `text`를 명령으로 해석합니다. 첫 낱말이 명령 이름입니다.
///
/// 명령 이름은 글자까지 같아야 합니다(`LS`는 모르는 명령). 명령마다 인자의 수가
/// 정해져 있고, `kill`·`resume`의 인자는 정확히 8글자여야 합니다. 인자가 맞지
/// 않으면 [`Command::Help`]입니다. "그런 세션은 없습니다"라고 하지 않습니다. 적은
/// 것이 명령의 일부조차 아니었기 때문입니다.
pub(crate) fn parse_command(text: &str) -> Command {
    let mut words = text.split_whitespace();
    let Some(word) = words.next() else {
        return Command::Help;
    };
    let argument = words.next();
    // 인자가 하나 더 있습니다(예: `show ab cd`).
    let too_many = words.next().is_some();
    match (word, argument) {
        ("help", None) => Command::Help,
        ("ls", None) => Command::List { all: false },
        ("ls", Some("all")) if !too_many => Command::List { all: true },
        ("show", Some(prefix)) if !too_many => Command::Show {
            prefix: prefix.to_owned(),
        },
        // `map`은 인자를 받지 않습니다(`map all`은 사용법입니다).
        ("map", None) => Command::Map,
        ("kill", Some(id8)) if !too_many => action(ActionKind::Kill, id8),
        ("resume", Some(id8)) if !too_many => action(ActionKind::Resume, id8),
        // 아는 명령인데 인자가 맞지 않습니다(없거나, `ls foo`, `map all`, `help x`,
        // `show ab cd`).
        ("help" | "ls" | "show" | "map" | "kill" | "resume", _) => Command::Help,
        (other, _) => Command::Unknown {
            word: other.to_owned(),
        },
    }
}

/// `kill`·`resume` 하나를 해석합니다. 인자는 정확히 8글자여야 합니다.
fn action(kind: ActionKind, id8: &str) -> Command {
    if id8.chars().count() != ID8_CHARS {
        return Command::Help;
    }
    Command::Act {
        kind,
        id8: id8.to_owned(),
    }
}

/// 원격 조작 이력에 남길 보낸 곳입니다: `mattermost@<사용자 이름>`.
///
/// 사용자 이름은 Mattermost가 보낸 그대로입니다. 이력은 화면과 API에 그대로 보이므로,
/// 쓸 수 있는 글자(`[a-z0-9._-]`)만 남기고 32글자로 자릅니다. 남는 것이 없으면(이름이
/// 없거나 모두 걸러지면) `unknown`입니다.
pub(crate) fn requested_by(user_name: Option<&str>) -> String {
    format!("{REQUESTED_BY_PREFIX}@{}", safe_user_name(user_name))
}

/// `requested_by`의 머리에 붙는 이름입니다. 웹 화면(`ui@…`)과 구별합니다.
const REQUESTED_BY_PREFIX: &str = "mattermost";

/// 이력에 적을 수 있는 글자만 남긴 사용자 이름입니다([`requested_by`]의 `@` 뒷부분).
/// 쓸 수 있는 글자(`[a-z0-9._-]`)만 남기고 [`USER_NAME_CHARS`]글자로 자르며, 남는
/// 것이 없으면 `unknown`입니다.
pub(crate) fn safe_user_name(name: Option<&str>) -> String {
    let name: String = name
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
        .take(USER_NAME_CHARS)
        .collect();
    if name.is_empty() {
        "unknown".to_owned()
    } else {
        name
    }
}

/// 대화상자를 제출한 사용자의 이름입니다 (M5 3단계 docs/tasks/m5-3.md §4.2). 이름은
/// [`requested_by`]와 같은 규칙으로 정리합니다. 대화상자 제출에는 `user_name`이 없어
/// `user_id`를 그 규칙으로 정리해 씁니다. 이력의 `requested_by`와 채널에 올리는 글의
/// `{user}`가 같은 이름을 씁니다.
pub(crate) fn dialog_user(user_name: Option<&str>, user_id: Option<&str>) -> String {
    // 비어 있거나 공백뿐인 이름은 없는 것과 같습니다.
    safe_user_name(user_name.filter(|name| !name.trim().is_empty()).or(user_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 폼 해석 결과를 돌려줍니다. 오류는 글자로 바꿉니다(`AppError`는 `PartialEq`가
    /// 아닙니다).
    fn form(body: &str) -> Result<CommandForm, String> {
        parse_form(body.as_bytes()).map_err(|err| err.to_string())
    }

    fn fields(
        token: Option<&str>,
        user_id: Option<&str>,
        user_name: Option<&str>,
        text: Option<&str>,
    ) -> CommandForm {
        CommandForm {
            token: token.map(str::to_owned),
            user_id: user_id.map(str::to_owned),
            user_name: user_name.map(str::to_owned),
            text: text.map(str::to_owned),
        }
    }

    #[test]
    fn the_four_fields_are_read_and_everything_else_is_ignored() {
        // Mattermost가 보내는 모양입니다. 쓰지 않는 필드가 섞여 있습니다.
        let parsed = form(
            "token=tk-1&team_id=t1&team_domain=ops&channel_id=c1&channel_name=town-square&\
             user_id=u-1&user_name=ops.user_1&command=%2Fccw&text=ls+all&response_url=http%3A%2F%2Fx\
             &trigger_id=tr&channel_type=D",
        )
        .expect("a form");
        assert_eq!(
            parsed,
            fields(
                Some("tk-1"),
                Some("u-1"),
                Some("ops.user_1"),
                Some("ls all")
            )
        );
        // percent 표기와 `+`는 풀리고, 한국어와 개행도 그대로입니다.
        assert_eq!(
            form("text=%EC%8A%AC%EB%9D%BC%EC%9D%B4%EB%93%9C%0Aline2")
                .expect("a form")
                .text,
            Some("슬라이드\nline2".to_owned())
        );
        // 토큰에 들어갈 수 있는 글자(`+`·`/`·`=`)도 풀립니다.
        assert_eq!(
            form("token=a%2Bb%2Fc%3D").expect("a form").token,
            Some("a+b/c=".to_owned())
        );
        // 값 없는 키는 빈 글입니다.
        assert_eq!(
            form("token=&user_id=&text=&user_name=").expect("a form"),
            fields(Some(""), Some(""), Some(""), Some(""))
        );
    }

    #[test]
    fn missing_fields_are_none_not_an_error() {
        let empty = fields(None, None, None, None);
        assert_eq!(form("").expect("an empty body"), empty);
        assert_eq!(form("&").expect("an empty body"), empty);
        // 모르는 필드끼리만 있는 본문도 읽습니다. 거절은 토큰 검사가 합니다(401).
        assert_eq!(form("team_id=t1&other").expect("a form"), empty);
    }

    #[test]
    fn a_form_that_cannot_be_read_is_a_400_without_its_content() {
        // 같은 필드가 두 번 있으면 어느 것을 뜻하는지 알 수 없습니다. 오류 글에
        // 필드의 값이 섞이지 않습니다.
        for body in [
            "token=SECRET-ONE&token=SECRET-TWO&user_id=u",
            "user_id=SECRET-ONE&user_id=SECRET-TWO",
            "text=ls&text=help&token=SECRET-ONE",
        ] {
            let err = form(body).expect_err("a duplicated field");
            assert_eq!(err, FORM_ERROR, "{body:?}");
        }
        assert_eq!(
            FORM_ERROR,
            "the request body is not an application/x-www-form-urlencoded form"
        );
    }

    #[test]
    fn bytes_that_are_not_text_are_read_lossily_and_cannot_become_the_token() {
        // 글이 아닌 바이트는 읽을 수 없는 글자(U+FFFD)로 바뀝니다. 오류가 아니지만,
        // 토큰은 설정 토큰과 글자까지 같아야 하므로(해시 비교) 이 경로로 인증을
        // 지나갈 수 없습니다.
        let parsed = parse_form(b"token=\xff\xfe\x00&user_id=SECRET-ONE").expect("read lossily");
        assert_eq!(parsed.token.as_deref(), Some("\u{FFFD}\u{FFFD}\0"));
        assert_eq!(parsed.user_id.as_deref(), Some("SECRET-ONE"));
        assert_ne!(
            parsed.token.as_deref(),
            Some("SECRET-ONE"),
            "the bytes are not turned into text"
        );
    }

    #[test]
    fn commands_are_parsed_from_the_first_word() {
        let show = |prefix: &str| Command::Show {
            prefix: prefix.to_owned(),
        };
        let act = |kind: ActionKind, id8: &str| Command::Act {
            kind,
            id8: id8.to_owned(),
        };
        let cases = [
            ("", Command::Help),
            ("   ", Command::Help),
            ("\t\n", Command::Help),
            ("help", Command::Help),
            ("  help  ", Command::Help),
            ("ls", Command::List { all: false }),
            (" ls ", Command::List { all: false }),
            ("ls all", Command::List { all: true }),
            ("ls\tall", Command::List { all: true }),
            ("ls   all ", Command::List { all: true }),
            ("show", Command::Help),
            ("show abcdef", show("abcdef")),
            ("show 0b1d96c1", show("0b1d96c1")),
            ("show 한글", show("한글")),
            // 구조 맵은 인자가 없습니다(M6 4단계).
            ("map", Command::Map),
            ("  map  ", Command::Map),
            ("map\t", Command::Map),
            ("map all", Command::Help),
            ("map x", Command::Help),
            ("kill 0b1d96c1", act(ActionKind::Kill, "0b1d96c1")),
            ("resume 0b1d96c1", act(ActionKind::Resume, "0b1d96c1")),
            // 인자의 수가 맞지 않으면 사용법입니다.
            ("show ab cd", Command::Help),
            ("ls all x", Command::Help),
            ("ls foo", Command::Help),
            ("help me", Command::Help),
            ("kill", Command::Help),
            ("resume", Command::Help),
            ("kill ", Command::Help),
            ("kill 0b1d96c1 extra", Command::Help),
            // 인자는 정확히 8글자여야 합니다.
            ("kill 0b1d96c", Command::Help),
            ("kill 0b1d96c12", Command::Help),
        ];
        for (text, command) in cases {
            assert_eq!(parse_command(text), command, "{text:?}");
        }
        assert_eq!(ID8_CHARS, 8);
    }

    #[test]
    fn an_unknown_command_keeps_its_word() {
        for (text, word) in [
            ("lst", "lst"),
            ("LS", "LS"),
            ("Help", "Help"),
            ("슬라이드에 Mattermost 지원", "슬라이드에"),
            ("@channel", "@channel"),
            ("killx 0b1d96c1", "killx"),
            // 글자까지 같아야 아는 명령입니다(`Map`·`maps`는 모르는 명령).
            ("Map", "Map"),
            ("maps", "maps"),
        ] {
            assert_eq!(
                parse_command(text),
                Command::Unknown {
                    word: word.to_owned()
                },
                "{text:?}"
            );
        }
    }

    #[test]
    fn the_id8_argument_counts_characters_not_bytes() {
        // 글자 수로 셉니다. 한국어 8글자도 8자로 보지만, 세션 id와는 맞지 않습니다.
        assert_eq!(
            parse_command("kill 한글한글한글한글"),
            Command::Act {
                kind: ActionKind::Kill,
                id8: "한글한글한글한글".to_owned()
            }
        );
        assert_eq!(parse_command("kill 한글한글한글한"), Command::Help);
        // `short_id`도 글자 단위의 앞 8자입니다.
        assert_eq!(
            ccwatch_core::wire::short_id("0b1d96c1-2222-4333-8444-555566667777"),
            "0b1d96c1"
        );
    }

    #[test]
    fn requested_by_keeps_only_safe_characters_and_cuts_at_32() {
        assert_eq!(
            requested_by(Some("ops.user_1-x")),
            "mattermost@ops.user_1-x"
        );
        // 대문자·공백·특수 글자는 뺍니다. 글자를 바꾸지 않고 뺍니다.
        assert_eq!(
            requested_by(Some("Ops Admin@evil\r\nb")),
            "mattermost@psdminevilb"
        );
        assert_eq!(
            requested_by(Some("<script>alert(1)</script>")),
            "mattermost@scriptalert1script"
        );
        // 남는 글자가 없으면 `unknown`입니다.
        for name in ["한글", "!!!", ""] {
            assert_eq!(requested_by(Some(name)), "mattermost@unknown", "{name:?}");
        }
        assert_eq!(requested_by(None), "mattermost@unknown");
        // 32글자까지만 적습니다.
        let long = "a".repeat(USER_NAME_CHARS + 10);
        assert_eq!(
            requested_by(Some(&long)),
            format!("mattermost@{}", "a".repeat(USER_NAME_CHARS))
        );
        assert_eq!(
            requested_by(Some(&"A".repeat(40))),
            "mattermost@unknown",
            "걸러진 글자는 길이에 들어가지 않습니다"
        );
        assert_eq!(USER_NAME_CHARS, 32);
    }

    #[test]
    fn a_dialog_names_its_user_by_name_or_else_by_the_cleaned_user_id() {
        // 대화상자 제출에는 `user_name`이 없습니다. 그때는 `user_id`를 같은 규칙으로
        // 정리해 씁니다(소문자·숫자·`.`, `_`, `-`만 남습니다).
        assert_eq!(
            dialog_user(None, Some("user01example0000000000001")),
            "user01example0000000000001"
        );
        assert_eq!(dialog_user(None, Some("U-1")), "-1");
        // 이름이 있으면 이름을 씁니다. 빈 이름은 없는 것과 같습니다.
        assert_eq!(dialog_user(Some("ops.user_1"), Some("u-1")), "ops.user_1");
        assert_eq!(
            dialog_user(Some("Ops Admin@evil\r\nx"), Some("u-1")),
            "psdminevilx"
        );
        assert_eq!(dialog_user(Some(""), Some("u-1")), "u-1");
        assert_eq!(dialog_user(Some("  "), Some("u-1")), "u-1");
        // 둘 다 없거나 쓸 수 있는 글자가 없으면 `unknown`입니다.
        for (name, id) in [(None, None), (Some("한글"), Some("")), (None, Some("!"))] {
            assert_eq!(dialog_user(name, id), "unknown", "{name:?} {id:?}");
        }
        // 이름이 있으면 채널에 올리는 글의 `{user}`는 `requested_by`의 `@` 뒷부분과
        // 글자까지 같습니다.
        for name in [
            Some("ops.user_1-x"),
            Some("<script>alert(1)</script>"),
            Some("한글"),
        ] {
            assert_eq!(
                requested_by(name),
                format!("{}@{}", REQUESTED_BY_PREFIX, dialog_user(name, Some("u-1"))),
                "{name:?}"
            );
        }
        assert_eq!(requested_by(None), "mattermost@unknown");
        assert_eq!(REQUESTED_BY_PREFIX, "mattermost");
    }

    #[test]
    fn the_form_never_shows_its_token_in_debug_output() {
        let parsed = form("token=SECRET-TOKEN&user_id=u&text=ls").expect("a form");
        let shown = format!("{parsed:?}");
        assert!(!shown.contains("SECRET"), "{shown}");
        assert!(shown.contains("token: Some(\"<redacted>\")"), "{shown}");
        assert!(shown.contains("user_id: Some(\"u\")"), "{shown}");
        assert!(shown.contains("text: Some(\"ls\")"), "{shown}");
        // 토큰이 없을 때는 `None` 그대로입니다.
        let shown = format!("{:?}", fields(None, None, None, None));
        assert!(shown.contains("token: None"), "{shown}");
    }
}
