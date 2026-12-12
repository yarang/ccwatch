//! 표 출력을 위한 글자 폭 계산.
//!
//! 터미널은 한글·한자·이모지를 2열로, 결합 문자는 0열로 펼칩니다. 글자 수로만
//! 패딩하면 한글 세션 이름이 있는 행이 어긋납니다. 여기서는 자주 쓰는 넓은
//! 글자 범위만 가려냅니다. 정확한 유니코드 동아시아 폭 표는 쓰지 않습니다.

/// 넓은 글자(2열)의 코드 범위입니다.
const WIDE_RANGES: [(u32, u32); 10] = [
    (0x1100, 0x115F), // 한글 자모 초성
    (0x2E80, 0x303E), // CJK 부수·강희자전 부수·CJK 기호
    (0x3041, 0x33FF), // 가나·한자 표음·호환 한자
    (0x3400, 0x4DBF), // 한자 확장 A
    (0x4E00, 0x9FFF), // 한자
    (0xA000, 0xA4CF), // 이 문자
    (0xAC00, 0xD7A3), // 한글 음절
    (0xF900, 0xFAFF), // 한자 호환
    (0xFE30, 0xFE4F), // 세로쓰기·호환 형식
    (0xFF00, 0xFF60), // 전각 문자
];

/// 폭이 0인 글자(결합 문자)의 코드 범위입니다.
const ZERO_RANGES: [(u32, u32); 5] = [
    (0x0300, 0x036F), // 결합 분음 부호
    (0x1160, 0x11FF), // 한글 자모 중성·종성
    (0x200D, 0x200D), // 폭 없는 결합자(ZWJ)
    (0xD7B0, 0xD7FF), // 한글 자모 확장
    (0xFE00, 0xFE0F), // 변형 선택자
];

fn in_ranges(code: u32, ranges: &[(u32, u32)]) -> bool {
    ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(&code))
}

/// 글자 하나의 터미널 폭입니다: 0, 1 또는 2.
fn char_width(c: char) -> usize {
    let code = u32::from(c);
    if in_ranges(code, &ZERO_RANGES) {
        0
    } else if in_ranges(code, &WIDE_RANGES)
        || matches!(code, 0xFFE0..=0xFFE6 | 0x1F300..=0x1F64F | 0x1F900..=0x1F9FF | 0x20000..=0x3FFFD)
    {
        2
    } else {
        1
    }
}

/// 터미널에서 글이 차지하는 열 수입니다.
pub fn display_width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

/// 한 줄로 정리한 글입니다.
///
/// - 줄바꿈·탭·공백은 한 칸 공백으로 합칩니다.
/// - ANSI 이스케이프 시퀀스(CSI `ESC [ … m`, OSC `ESC ] … BEL`)는 통째로 걷어냅니다.
///   프롬프트에 터미널 출력이 붙어 들어올 수 있기 때문입니다.
/// - 그 밖의 제어 문자는 공백으로 바꿉니다.
///
/// 표의 한 셀에 넣기 전에 씁니다. 이스케이프 문자가 터미널을 조작하지 못하게
/// 하는 효과도 있습니다.
pub fn single_line(text: &str) -> String {
    const ESC: char = '\u{1b}';
    const BEL: char = '\u{7}';

    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == ESC {
            match chars.peek() {
                // CSI: 0x40..=0x7E 글자 하나로 끝납니다.
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&next) {
                            break;
                        }
                    }
                }
                // OSC: BEL 또는 ESC `\`로 끝납니다.
                Some(']') => {
                    chars.next();
                    while let Some(&next) = chars.peek() {
                        chars.next();
                        if next == BEL {
                            break;
                        }
                        if next == ESC {
                            chars.next();
                            break;
                        }
                    }
                }
                // 홀로 있는 ESC는 시퀀스가 아니므로 다른 제어 문자처럼 공백이 됩니다.
                _ => pending_space = true,
            }
            continue;
        }
        if c.is_whitespace() || c.is_control() {
            pending_space = true;
        } else {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(c);
        }
    }
    out
}

/// 글을 `width`열 안에 맞춥니다. 길면 잘라내고 끝에 `…`를 붙입니다.
///
/// char를 쪼개지 않습니다. 제어 문자는 [`single_line`]으로 먼저 정리한 글에
/// 쓰는 것으로 가정합니다.
pub fn fit(text: &str, width: usize) -> String {
    if display_width(text) <= width {
        return text.to_owned();
    }
    let budget = width.saturating_sub(1);
    let mut out = String::with_capacity(text.len());
    let mut used = 0usize;
    for c in text.chars() {
        let w = char_width(c);
        if used + w > budget {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
    out
}

/// 글을 한 칸 공백으로 정리하고 `width`열에 맞춘 뒤 오른쪽을 공백으로 채웁니다.
///
/// 넓은 글자만큼 패딩을 줄여 열을 맞춥니다. `None`은 빈 셀입니다.
pub fn cell(text: Option<&str>, width: usize) -> String {
    let content = match text {
        Some(text) => fit(&single_line(text), width),
        None => fit("—", width),
    };
    let pad = width.saturating_sub(display_width(&content));
    let mut out = String::with_capacity(width);
    out.push_str(&content);
    out.extend(std::iter::repeat_n(' ', pad));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths() {
        assert_eq!(display_width("abc"), 3);
        assert_eq!(display_width(""), 0);
        assert_eq!(display_width("한글"), 4);
        assert_eq!(display_width("project-a 정리"), 14);
        assert_eq!(display_width("한국어"), 6);
        assert_eq!(display_width("日本語"), 6);
        assert_eq!(display_width("👍"), 2);
        assert_eq!(display_width("e\u{301}"), 1);
        assert_eq!(display_width("가"), 2);
    }

    #[test]
    fn single_line_collapses_whitespace_and_strips_controls() {
        assert_eq!(single_line("  a\n\tb  c\r\n"), "a b c");
        // ANSI 색상·커서 이동 시퀀스는 흔적 없이 걷어냅니다.
        assert_eq!(single_line("x\u{1b}[31my\u{1b}[0m"), "xy");
        assert_eq!(single_line("a\u{1b}[2J\u{1b}[1;1Hb"), "ab");
        assert_eq!(single_line("a\u{1b}]0;title\u{7}b"), "ab");
        assert_eq!(single_line("a\u{1b}]8;;http://x\u{1b}\\b"), "ab");
        // 홀로 있는 ESC와 다른 제어 문자는 공백이 됩니다.
        assert_eq!(single_line("a\u{1b}b\u{0}c"), "a b c");
        assert_eq!(single_line(""), "");
        assert_eq!(single_line("\n\t "), "");
        assert_eq!(single_line("한글 그대로"), "한글 그대로");
    }

    #[test]
    fn fit_truncates_without_splitting_chars() {
        assert_eq!(fit("abc", 5), "abc");
        assert_eq!(fit("abcdef", 5), "abcd…");
        assert_eq!(fit("가나다라마바", 7), "가나다…");
        assert_eq!(fit("anything", 1), "…");
        assert_eq!(fit("anything", 0), "…");
        assert_eq!(fit("", 3), "");
    }

    #[test]
    fn cells_line_up_for_wide_text() {
        let ascii = cell(Some("working"), 14);
        let korean = cell(Some("승인 대기 중"), 14);
        assert_eq!(display_width(&ascii), display_width(&korean));
        assert_eq!(display_width(&korean), 14);
        assert_eq!(cell(None, 4), "—   ");
    }
}
