//! 줄 단위 차이. `install-hooks --dry-run`이 바뀌는 부분을 보여 주는 데 씁니다.

/// 차이의 한 줄입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLine<'a> {
    /// 바뀌기 전에만 있던 줄입니다.
    Removed(&'a str),
    /// 바뀐 뒤에만 있는 줄입니다.
    Added(&'a str),
    /// 양쪽에 그대로 있는 줄입니다.
    Context(&'a str),
}

impl DiffLine<'_> {
    /// 줄의 글자입니다.
    pub fn text(&self) -> &str {
        match self {
            DiffLine::Removed(text) | DiffLine::Added(text) | DiffLine::Context(text) => text,
        }
    }
}

/// 최장 공통 부분수열(LCS) 표의 최대 칸 수입니다.
///
/// 이보다 크면 표가 메모리를 너무 쓰므로 바뀐 중간 부분을 통째로 지웠다가 다시
/// 넣는 것으로 표현합니다. settings.json은 보통 수십 줄이라 실제로는 쓰이지 않습니다.
const MAX_LCS_CELLS: usize = 4 * 1024 * 1024;

/// 두 글자의 줄 단위 차이를 만듭니다.
///
/// 1. 앞뒤로 같은 줄은 바로 문맥으로 둡니다.
/// 2. 가운데 다른 부분은 최장 공통 부분수열로 맞춰 봅니다.
/// 3. 같은 자리에서는 지운 줄을 먼저, 새 줄을 그다음에 둡니다.
pub fn line_diff<'a>(before: &'a str, after: &'a str) -> Vec<DiffLine<'a>> {
    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();

    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();

    let mid_old = &old[prefix..old.len() - suffix];
    let mid_new = &new[prefix..new.len() - suffix];

    let mut out: Vec<DiffLine<'a>> = old[..prefix]
        .iter()
        .map(|line| DiffLine::Context(line))
        .collect();
    if mid_old.len() * mid_new.len() > MAX_LCS_CELLS {
        out.extend(mid_old.iter().map(|line| DiffLine::Removed(line)));
        out.extend(mid_new.iter().map(|line| DiffLine::Added(line)));
    } else {
        out.extend(lcs_diff(mid_old, mid_new));
    }
    out.extend(
        old[old.len() - suffix..]
            .iter()
            .map(|line| DiffLine::Context(line)),
    );
    out
}

/// 다른 부분끼리 최장 공통 부분수열로 맞춥니다.
fn lcs_diff<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<DiffLine<'a>> {
    let (rows, cols) = (old.len(), new.len());
    let width = cols + 1;
    // `table[i * width + j]`는 `old[i..]`와 `new[j..]`의 LCS 길이입니다.
    let mut table = vec![0u32; (rows + 1) * width];
    for i in (0..rows).rev() {
        for j in (0..cols).rev() {
            table[i * width + j] = if old[i] == new[j] {
                table[(i + 1) * width + j + 1] + 1
            } else {
                table[(i + 1) * width + j].max(table[i * width + j + 1])
            };
        }
    }

    let mut out = Vec::with_capacity(rows + cols);
    let (mut i, mut j) = (0, 0);
    while i < rows && j < cols {
        if old[i] == new[j] {
            out.push(DiffLine::Context(old[i]));
            i += 1;
            j += 1;
        } else if table[(i + 1) * width + j] >= table[i * width + j + 1] {
            out.push(DiffLine::Removed(old[i]));
            i += 1;
        } else {
            out.push(DiffLine::Added(new[j]));
            j += 1;
        }
    }
    out.extend(old[i..].iter().map(|line| DiffLine::Removed(line)));
    out.extend(new[j..].iter().map(|line| DiffLine::Added(line)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `DiffLine` 목록을 `-줄` / `+줄` / ` 줄` 꼴로 바꿉니다.
    fn render<'a>(lines: &[DiffLine<'a>]) -> Vec<String> {
        lines
            .iter()
            .map(|line| match line {
                DiffLine::Removed(text) => format!("-{text}"),
                DiffLine::Added(text) => format!("+{text}"),
                DiffLine::Context(text) => format!(" {text}"),
            })
            .collect()
    }

    #[test]
    fn identical_text_has_only_context() {
        let lines = line_diff("a\nb\nc\n", "a\nb\nc\n");
        assert_eq!(
            lines,
            [
                DiffLine::Context("a"),
                DiffLine::Context("b"),
                DiffLine::Context("c")
            ]
        );
    }

    #[test]
    fn empty_to_something_is_all_added() {
        let lines = line_diff("", "x\ny\n");
        assert_eq!(render(&lines), ["+x", "+y"]);
        let lines = line_diff("x\ny\n", "");
        assert_eq!(render(&lines), ["-x", "-y"]);
        assert!(line_diff("", "").is_empty());
    }

    #[test]
    fn insertion_keeps_context_around_it() {
        let lines = line_diff("a\nb\nc\n", "a\nb\nNEW\nc\n");
        assert_eq!(render(&lines), [" a", " b", "+NEW", " c"]);
    }

    #[test]
    fn change_is_removed_then_added() {
        let lines = line_diff("a\nold\nc\n", "a\nnew\nc\n");
        assert_eq!(render(&lines), [" a", "-old", "+new", " c"]);
    }

    #[test]
    fn repeats_match_the_closest_lines() {
        // 같은 줄이 여러 번 있어도 결과를 이어 붙으면 입력과 일치합니다.
        let before = "x\nx\nx\nx\n";
        let after = "x\nx\n";
        let lines = line_diff(before, after);
        let old: Vec<_> = lines
            .iter()
            .filter_map(|l| match l {
                DiffLine::Removed(t) | DiffLine::Context(t) => Some(*t),
                DiffLine::Added(_) => None,
            })
            .collect();
        let new: Vec<_> = lines
            .iter()
            .filter_map(|l| match l {
                DiffLine::Added(t) | DiffLine::Context(t) => Some(*t),
                DiffLine::Removed(_) => None,
            })
            .collect();
        assert_eq!(old, ["x", "x", "x", "x"]);
        assert_eq!(new, ["x", "x"]);
        assert_eq!(
            lines
                .iter()
                .filter(|l| matches!(l, DiffLine::Removed(_)))
                .count(),
            2
        );
    }

    #[test]
    fn every_line_ends_up_on_the_right_side() {
        let before = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
        let after = "0\n2\n3\n5\n6\n9\n10\n";
        let lines = line_diff(before, after);
        let old: Vec<_> = lines
            .iter()
            .filter_map(|l| match l {
                DiffLine::Removed(t) | DiffLine::Context(t) => Some(*t),
                DiffLine::Added(_) => None,
            })
            .collect();
        let new: Vec<_> = lines
            .iter()
            .filter_map(|l| match l {
                DiffLine::Added(t) | DiffLine::Context(t) => Some(*t),
                DiffLine::Removed(_) => None,
            })
            .collect();
        assert_eq!(old, ["1", "2", "3", "4", "5", "6", "7", "8", "9"]);
        assert_eq!(new, ["0", "2", "3", "5", "6", "9", "10"]);
        // 바뀐 줄 수는 줄어들지 않습니다: 지운 4줄, 새 2줄.
        assert_eq!(
            lines
                .iter()
                .filter(|l| matches!(l, DiffLine::Removed(_)))
                .count(),
            4
        );
        assert_eq!(
            lines
                .iter()
                .filter(|l| matches!(l, DiffLine::Added(_)))
                .count(),
            2
        );
    }

    #[test]
    fn huge_changes_fall_back_to_whole_block() {
        // LCS 표가 너무 커지면 가운데를 통째로 바꾼 것으로 표현합니다.
        let before: String = "a\n".repeat(3_000);
        let after: String = "b\n".repeat(3_000);
        let lines = line_diff(&before, &after);
        assert_eq!(lines.len(), 6_000);
        assert!(
            lines[..3_000]
                .iter()
                .all(|l| matches!(l, DiffLine::Removed("a")))
        );
        assert!(
            lines[3_000..]
                .iter()
                .all(|l| matches!(l, DiffLine::Added("b")))
        );
    }

    #[test]
    fn text_accessor_returns_the_line() {
        assert_eq!(DiffLine::Removed("r").text(), "r");
        assert_eq!(DiffLine::Added("a").text(), "a");
        assert_eq!(DiffLine::Context("c").text(), "c");
    }

    #[test]
    fn handles_missing_trailing_newline() {
        let lines = line_diff("a\nb", "a\nc");
        assert_eq!(render(&lines), [" a", "-b", "+c"]);
    }
}
