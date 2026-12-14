//! 상태의 색과 이름표 (docs/tasks/m6.md §2.1): SVG 렌더러가 쓰는 한 곳의 표입니다.
//!
//! 구조 맵·타임라인 SVG는 웹 UI(`ui/index.html`)와 **같은 색, 같은 낱말**로 상태를
//! 보여야 합니다. 색을 두 벌(밝은·어두운 테마)씩 여기에 두고, SVG는 이 값으로
//! `<style>`을 만듭니다. 웹 UI의 CSS 변수와 상태 사전이 이 표와 어긋나면 `ui` 모듈의
//! 시험이 알려 줍니다([`crate::ui`] 참고). 색을 바꿀 때는 이 표와 `index.html`을
//! 함께 바꿉니다.
//!
//! 차례는 화면의 정렬 순서([`DisplayState::sort_rank`])입니다. 범례도 이 차례로
//! 그립니다.
//!
//! 타임라인의 **메시지 표시**(사용자 메시지·Claude 응답 완료·알림, "M6 후속")도
//! 같은 꼴의 표([`MARKS`])로 여기에 두고 렌더러가 `<style>`을 만듭니다. 이 색은
//! 그림에만 쓰는 정해진 값이라 웹 UI에 짝이 없습니다.
//!
//! 토큰 사용량 그림(M8 2단계)의 **네 부분**(입력·캐시 생성·캐시 읽기·출력)도 같은 꼴의
//! 표([`PARTS`])로 여기에 둡니다. 새 색을 만들지 않고 위의 표에서 골랐습니다. 웹 UI의
//! 합계 칸이 같은 색을 CSS 변수(`--waiting`·`--flow-notice`·`--flow-user`·
//! `--flow-assistant`)로 쓰며 시험이 맞춰 봅니다.

use ccwatch_core::state::DisplayState;

use super::timeline::MessageKind;

/// 화면 상태 하나의 꾸밈입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateStyle {
    /// 상태의 이름입니다. JSON 키워드([`DisplayState::as_str`])와 같고, SVG의 클래스
    /// 이름(`cm-s-<이름>`)에도 씁니다.
    pub key: &'static str,
    /// 화면에 보이는 한국어 이름입니다.
    pub label: &'static str,
    /// 웹 UI의 CSS 변수 이름입니다(`--approval`). 시험이 두 곳의 색을 맞춰 보는 데
    /// 씁니다.
    pub css: &'static str,
    /// 밝은 테마의 색입니다.
    pub light: &'static str,
    /// 어두운 테마의 색입니다.
    pub dark: &'static str,
}

/// `needs_approval`의 꾸밈입니다. 개입 필요 1순위라 두 테마 모두에서 가장 눈에 띄는
/// 진한 amber입니다(2026-12-14 설계 §2. 웹 UI에는 점멸 배지가 함께 갑니다).
const NEEDS_APPROVAL: StateStyle = StateStyle {
    key: "needs_approval",
    label: "승인 대기",
    css: "--approval",
    light: "#b45309",
    dark: "#f2b544",
};

/// `errored`의 꾸밈입니다.
const ERRORED: StateStyle = StateStyle {
    key: "errored",
    label: "오류",
    css: "--error",
    light: "#c02d2d",
    dark: "#f2685f",
};

/// `dead`의 꾸밈입니다. 죽은 세션이 화면을 지배하지 않게 채도를 낮춘 보라입니다
/// (2026-12-14 설계 §2: 배경으로 물러나게).
const DEAD: StateStyle = StateStyle {
    key: "dead",
    label: "죽음",
    css: "--dead",
    light: "#8a7a9e",
    dark: "#a08fb5",
};

/// `working`의 꾸밈입니다.
const WORKING: StateStyle = StateStyle {
    key: "working",
    label: "작업 중",
    css: "--working",
    light: "#0d7a66",
    dark: "#5fd0b0",
};

/// `waiting_input`의 꾸밈입니다.
const WAITING_INPUT: StateStyle = StateStyle {
    key: "waiting_input",
    label: "입력 대기",
    css: "--waiting",
    light: "#245ca3",
    dark: "#7fb3f0",
};

/// `idle`의 꾸밈입니다.
const IDLE: StateStyle = StateStyle {
    key: "idle",
    label: "유휴",
    css: "--idle",
    light: "#667884",
    dark: "#8496a2",
};

/// `starting`의 꾸밈입니다. 짧게만 나타나야 정상인 상태라 회녹색입니다(2026-12-14
/// 설계 §2).
const STARTING: StateStyle = StateStyle {
    key: "starting",
    label: "시작",
    css: "--starting",
    light: "#6b7c74",
    dark: "#8fa3a0",
};

/// `unknown`의 꾸밈입니다. 색을 빼고 투명한 바탕에 사선 무늬로 그리는 상태라
///(2026-12-14 설계 §2) 이 색은 채우기가 아니라 **사선의 선 색**입니다. 렌더러가
/// 무늬를 만들 때 씁니다.
const UNKNOWN: StateStyle = StateStyle {
    key: "unknown",
    label: "모름",
    css: "--unknown",
    light: "#8a9691",
    dark: "#a4b0ab",
};

/// `ended`의 꾸밈입니다.
const ENDED: StateStyle = StateStyle {
    key: "ended",
    label: "종료",
    css: "--ended",
    light: "#a3aeaa",
    dark: "#7c8a86",
};

/// 아홉 상태의 꾸밈입니다. 화면의 정렬 순서([`DisplayState::sort_rank`])입니다.
/// 범례가 이 차례로 그려집니다.
pub const STATES: &[StateStyle] = &[
    NEEDS_APPROVAL,
    ERRORED,
    DEAD,
    WORKING,
    WAITING_INPUT,
    IDLE,
    STARTING,
    UNKNOWN,
    ENDED,
];

/// 상태의 꾸밈입니다. 아홉 상태 모두에 대해 있으며 `match`가 빠진 상태를 컴파일
/// 때 알려 줍니다.
pub fn style(state: DisplayState) -> &'static StateStyle {
    match state {
        DisplayState::NeedsApproval => &NEEDS_APPROVAL,
        DisplayState::Errored => &ERRORED,
        DisplayState::Dead => &DEAD,
        DisplayState::Working => &WORKING,
        DisplayState::WaitingInput => &WAITING_INPUT,
        DisplayState::Idle => &IDLE,
        DisplayState::Starting => &STARTING,
        DisplayState::Unknown => &UNKNOWN,
        DisplayState::Ended => &ENDED,
    }
}

/// 상태의 한국어 이름입니다(웹 UI의 상태 사전과 같은 낱말).
pub fn label(state: DisplayState) -> &'static str {
    style(state).label
}

/// 타임라인에 그리는 메시지 표시 한 종류의 꾸밈니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarkStyle {
    /// 종류입니다.
    pub kind: MessageKind,
    /// 종류의 이름입니다. JSON 키워드([`MessageKind`])와 같고 SVG의 클래스 이름
    /// (`ct-k-<이름>`)에도 씁니다.
    pub key: &'static str,
    /// 화면에 보이는 한국어 이름입니다(표시의 설명과 범례).
    pub label: &'static str,
    /// 밝은 테마의 색입니다.
    pub light: &'static str,
    /// 어두운 테마의 색입니다.
    pub dark: &'static str,
}

/// `user`의 꾸밈입니다: 사용자가 보낸 메시지(`UserPromptSubmit`).
const USER: MarkStyle = MarkStyle {
    kind: MessageKind::User,
    key: "user",
    label: "사용자 메시지",
    light: "#534AB7",
    dark: "#AFA9EC",
};

/// `assistant`의 꾸밈입니다: Claude의 응답이 끝난 것(`Stop`).
const ASSISTANT: MarkStyle = MarkStyle {
    kind: MessageKind::Assistant,
    key: "assistant",
    label: "Claude 응답 완료",
    light: "#0F6E56",
    dark: "#5DCAA5",
};

/// `notice`의 꾸밈입니다: Claude가 알리거나 묻는 것(`Notification`).
const NOTICE: MarkStyle = MarkStyle {
    kind: MessageKind::Notice,
    key: "notice",
    label: "알림",
    light: "#BA7517",
    dark: "#EF9F27",
};

/// `session_message`의 꾸밈입니다: 다른 Claude 세션에서 받은 메시지(M9 3단계).
/// 입력 대기(`--waiting`)의 색을 그대로 씁니다(대화 흐름의 받은 메시지 화살표와 같은 색).
const SESSION_MESSAGE: MarkStyle = MarkStyle {
    kind: MessageKind::SessionMessage,
    key: "session_message",
    label: "세션 메시지",
    light: WAITING_INPUT.light,
    dark: WAITING_INPUT.dark,
};

/// 네 종류의 메시지 표시 꾸밈입니다. 범례가 이 차례로 그려집니다.
pub const MARKS: &[MarkStyle] = &[USER, ASSISTANT, NOTICE, SESSION_MESSAGE];

/// 메시지 종류의 꾸밈입니다. 네 종류 모두에 대해 있으며 `match`가 빠진 종류를
/// 컴파일 때 알려 줍니다.
pub fn mark_style(kind: MessageKind) -> &'static MarkStyle {
    match kind {
        MessageKind::User => &USER,
        MessageKind::Assistant => &ASSISTANT,
        MessageKind::Notice => &NOTICE,
        MessageKind::SessionMessage => &SESSION_MESSAGE,
    }
}

/// 토큰 사용량 그림의 부분 하나(입력·캐시 생성·캐시 읽기·출력)의 꾸밈입니다
/// (M8 2단계, [`PARTS`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartStyle {
    /// 부분의 이름입니다. 응답 JSON의 누계 열쇠(`input`·`cache_creation`·
    /// `cache_read`·`output`)와 같고 SVG의 클래스 이름(`cu-k-<이름>`)에도 씁니다.
    pub key: &'static str,
    /// 화면에 보이는 한국어 이름입니다(범례와 합계 칸).
    pub label: &'static str,
    /// 밝은 테마의 색입니다.
    pub light: &'static str,
    /// 어두운 테마의 색입니다.
    pub dark: &'static str,
}

/// `input`의 꾸밈입니다: 입력. 상태 `waiting_input`(입력 대기)의 색을 그대로 씁니다.
const PART_INPUT: PartStyle = PartStyle {
    key: "input",
    label: "입력",
    light: WAITING_INPUT.light,
    dark: WAITING_INPUT.dark,
};

/// `cache_creation`의 꾸밈입니다: 캐시 생성. 타임라인 알림 표시의 색을 그대로 씁니다.
const PART_CACHE_CREATION: PartStyle = PartStyle {
    key: "cache_creation",
    label: "캐시 생성",
    light: NOTICE.light,
    dark: NOTICE.dark,
};

/// `cache_read`의 꾸밈입니다: 캐시 읽기. 타임라인 사용자 메시지 표시의 색을 그대로
/// 씁니다.
const PART_CACHE_READ: PartStyle = PartStyle {
    key: "cache_read",
    label: "캐시 읽기",
    light: USER.light,
    dark: USER.dark,
};

/// `output`의 꾸밈입니다: 출력. 타임라인의 Claude 응답 완료 표시의 색을 그대로 씁니다
/// (모델의 답변은 어느 그림에서나 같은 색입니다).
const PART_OUTPUT: PartStyle = PartStyle {
    key: "output",
    label: "출력",
    light: ASSISTANT.light,
    dark: ASSISTANT.dark,
};

/// 토큰 사용량 그림의 네 부분입니다. 막대를 **아래에서 위로** 쌓는 차례이자 범례의
/// 차례입니다(입력 → 캐시 생성 → 캐시 읽기 → 출력).
///
/// 색은 이 표의 다른 곳에서 골랐습니다. 맞닿은 두 부분이 색맹·일반 시력에서 서로
/// 구별되도록 고른 차례입니다(입력-캐시 생성, 캐시 생성-캐시 읽기, 캐시 읽기-출력).
/// 부분은 누계의 열쇠([`UsageCounters`](ccwatch_core::wire::UsageCounters)의 열)와
/// 하나로 이어지므로 렌더러는 이 표를 차례대로 돌 뿐 이름으로 찾지 않습니다.
pub const PARTS: &[PartStyle] = &[
    PART_INPUT,
    PART_CACHE_CREATION,
    PART_CACHE_READ,
    PART_OUTPUT,
];
/// 상태 색에 얹히는 바탕색들입니다. 웹 UI의 `:root` 변수와 값이 같습니다.
///
/// SVG 안에서는 상태 색과 구별하려고 `--m-` 로 시작하는 이름으로 씁니다. 웹 UI에
/// 같은 SVG를 넣을 때 페이지의 변수(`--bg` 따위)와 섞이지 않습니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Neutral {
    /// 바깥 틀의 바탕입니다(웹 UI의 `--panel`).
    pub frame: &'static str,
    /// 세션 카드와 프로젝트 상자의 바탕입니다(웹 UI의 `--bg`).
    pub card: &'static str,
    /// 테두리와 구분선입니다(웹 UI의 `--line`).
    pub line: &'static str,
    /// 글자의 색입니다(웹 UI의 `--text`).
    pub text: &'static str,
    /// 보조 글자의 색입니다(웹 UI의 `--dim`).
    pub dim: &'static str,
    /// 강조 색입니다(웹 UI의 `--focus`). 연결된 기기의 점에 씁니다.
    pub focus: &'static str,
    /// 상태 색 막대 위에 적는 글자의 색입니다(타임라인의 도구 이름, M6 3단계).
    /// 밝은 테마에서는 흰 글자, 어두운 테마에서는 바탕에 가까운 어두운 글자입니다.
    /// 웹 UI에는 짝이 없는 그림만의 색입니다.
    pub bar_text: &'static str,
}

/// 밝은 테마의 바탕색입니다(웹 UI의 `:root`).
pub const LIGHT: Neutral = Neutral {
    frame: "#ffffff",
    card: "#f4f7f6",
    line: "#d5e0dc",
    text: "#17211f",
    dim: "#5c6f6a",
    focus: "#0f7f6b",
    bar_text: "#ffffff",
};

/// 어두운 테마의 바탕색입니다(웹 UI의 `prefers-color-scheme: dark` 칸).
pub const DARK: Neutral = Neutral {
    frame: "#151e21",
    card: "#0f1618",
    line: "#27353a",
    text: "#e2eaea",
    dim: "#8fa3a0",
    focus: "#5fd0b0",
    bar_text: "#0f1618",
};

#[cfg(test)]
mod tests {
    use super::*;
    use ccwatch_core::state::DisplayState;

    #[test]
    fn every_state_is_in_the_table_in_screen_order() {
        assert_eq!(STATES.len(), 9, "the nine screen states");
        for (rank, entry) in STATES.iter().enumerate() {
            let state = match entry.key {
                "needs_approval" => DisplayState::NeedsApproval,
                "errored" => DisplayState::Errored,
                "dead" => DisplayState::Dead,
                "working" => DisplayState::Working,
                "waiting_input" => DisplayState::WaitingInput,
                "idle" => DisplayState::Idle,
                "starting" => DisplayState::Starting,
                "unknown" => DisplayState::Unknown,
                "ended" => DisplayState::Ended,
                other => panic!("unknown state {other:?}"),
            };
            assert_eq!(u8::try_from(rank).ok(), Some(state.sort_rank()));
            assert_eq!(style(state).key, entry.key);
            assert_eq!(label(state), entry.label);
            assert!(!entry.label.is_empty());
            assert_ne!(entry.light, entry.dark, "{}", entry.key);
        }
        let keys: Vec<&str> = STATES.iter().map(|entry| entry.key).collect();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), keys.len(), "keys are unique");
    }

    /// 색이 `#`와 여섯 자리의 16진수인지 봅니다.
    fn check(name: &str, value: &str) {
        let digits = value
            .strip_prefix('#')
            .unwrap_or_else(|| panic!("{name} = {value:?} has no `#`"));
        assert_eq!(digits.len(), 6, "{name} = {value:?}");
        assert!(
            digits.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "{name} = {value:?}"
        );
    }

    #[test]
    fn every_message_kind_is_in_the_table_with_its_decided_colour() {
        assert_eq!(MARKS.len(), 4, "the four message kinds");
        let kinds = [
            (MessageKind::User, "user", "#534AB7", "#AFA9EC"),
            (MessageKind::Assistant, "assistant", "#0F6E56", "#5DCAA5"),
            (MessageKind::Notice, "notice", "#BA7517", "#EF9F27"),
            (
                MessageKind::SessionMessage,
                "session_message",
                "#245ca3",
                "#7fb3f0",
            ),
        ];
        for ((kind, key, light, dark), entry) in kinds.iter().zip(MARKS) {
            assert_eq!((mark_style(*kind).key, entry.key), (*key, *key));
            assert_eq!((entry.light, entry.dark), (*light, *dark), "{key}");
            check(key, entry.light);
            check(key, entry.dark);
            assert_ne!(entry.light, entry.dark, "{key}");
            assert!(!entry.label.is_empty());
        }
        let keys: Vec<&str> = MARKS.iter().map(|entry| entry.key).collect();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), keys.len(), "keys are unique");
        // 상태의 클래스 이름(`ct-s-…`)과 메시지 표시의 클래스 이름(`ct-k-…`)은
        // 접두사가 달라 섞이지 않습니다.
        assert!(STATES.iter().all(|state| !keys.contains(&state.key)),);
    }

    #[test]
    fn colours_follow_the_2026_12_14_design_table() {
        // docs/ghost-cleanup-state-colors-design-2026-12-14.md §2. 바뀐 세 가지:
        // approval은 진한 amber, starting은 회녹색, dead는 채도를 낮춘 보라.
        // `unknown`은 채우기가 아니라 사선 무늬의 선 색이므로 값은 그대로입니다.
        let decided = [
            ("needs_approval", "#b45309", "#f2b544"),
            ("errored", "#c02d2d", "#f2685f"),
            ("dead", "#8a7a9e", "#a08fb5"),
            ("working", "#0d7a66", "#5fd0b0"),
            ("waiting_input", "#245ca3", "#7fb3f0"),
            ("idle", "#667884", "#8496a2"),
            ("starting", "#6b7c74", "#8fa3a0"),
            ("unknown", "#8a9691", "#a4b0ab"),
            ("ended", "#a3aeaa", "#7c8a86"),
        ];
        for (key, light, dark) in decided {
            let entry = STATES
                .iter()
                .find(|state| state.key == key)
                .unwrap_or_else(|| panic!("no state {key}"));
            assert_eq!((entry.light, entry.dark), (light, dark), "{key}");
        }
    }

    #[test]
    fn colours_are_six_hex_digits() {
        for state in STATES {
            check(state.key, state.light);
            check(state.key, state.dark);
        }
        for (name, value) in [
            ("frame", LIGHT.frame),
            ("card", LIGHT.card),
            ("line", LIGHT.line),
            ("text", LIGHT.text),
            ("dim", LIGHT.dim),
            ("focus", LIGHT.focus),
            ("bar_text", LIGHT.bar_text),
            ("frame", DARK.frame),
            ("card", DARK.card),
            ("line", DARK.line),
            ("text", DARK.text),
            ("dim", DARK.dim),
            ("focus", DARK.focus),
            ("bar_text", DARK.bar_text),
        ] {
            check(name, value);
        }
        // 막대 위의 글자는 두 테마에서 서로 반대입니다(밝은 막대에는 어두운 글자가,
        // 짙은 막대에는 밝은 글자가 놓입니다).
        assert_eq!(LIGHT.bar_text, LIGHT.frame);
        assert_eq!(DARK.bar_text, DARK.card);
    }

    #[test]
    fn usage_parts_reuse_the_colours_of_the_other_tables() {
        // 토큰 사용량 그림의 네 부분(M8 2단계)은 새 색이 아니라 이 표의 다른 곳의
        // 색입니다. 차례는 막대를 아래에서 위로 쌓는 차례입니다.
        assert_eq!(
            PARTS.iter().map(|part| part.key).collect::<Vec<_>>(),
            ["input", "cache_creation", "cache_read", "output"]
        );
        assert_eq!(
            PARTS.iter().map(|part| part.label).collect::<Vec<_>>(),
            ["입력", "캐시 생성", "캐시 읽기", "출력"]
        );
        // 입력은 입력 대기, 캐시 생성은 알림 표시, 캐시 읽기는 사용자 메시지 표시,
        // 출력은 응답 완료 표시와 같은 색입니다. 웹 UI의 합계 칸이 같은 짝의 CSS
        // 변수(`--waiting`·`--flow-notice`·`--flow-user`·`--flow-assistant`)를 씁니다.
        let pairs = [
            (
                style(DisplayState::WaitingInput).light,
                style(DisplayState::WaitingInput).dark,
            ),
            (
                mark_style(MessageKind::Notice).light,
                mark_style(MessageKind::Notice).dark,
            ),
            (
                mark_style(MessageKind::User).light,
                mark_style(MessageKind::User).dark,
            ),
            (
                mark_style(MessageKind::Assistant).light,
                mark_style(MessageKind::Assistant).dark,
            ),
        ];
        for (part, (light, dark)) in PARTS.iter().zip(pairs) {
            assert_eq!((part.light, part.dark), (light, dark), "{}", part.key);
            check(part.key, part.light);
            check(part.key, part.dark);
            assert_ne!(part.light, part.dark, "{}", part.key);
        }
        // 네 부분의 색은 서로 다릅니다(맞닿은 부분을 색만으로 구별할 수 있습니다).
        let lights: Vec<&str> = PARTS.iter().map(|part| part.light).collect();
        let darks: Vec<&str> = PARTS.iter().map(|part| part.dark).collect();
        let unique = |list: &[&str]| {
            let mut sorted = list.to_vec();
            sorted.sort_unstable();
            sorted.dedup();
            sorted.len()
        };
        assert_eq!(unique(&lights), PARTS.len());
        assert_eq!(unique(&darks), PARTS.len());
    }
}
