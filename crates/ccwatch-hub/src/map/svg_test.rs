//! 두 SVG 렌더러(구조 맵·타임라인)의 시험이 같이 쓰는 그림 읽기 도구입니다.
//!
//! 렌더러가 쓰는 꼴(`이름="값"`인 속성, 겹따옴표)만 받습니다. 모델을 모르고 그림의
//! 글만 봅니다. 요소의 자리·글·설명을 읽고, XML로서 성립하는지 봅니다.

use std::collections::BTreeMap;

/// `<rect>`의 자리입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Rect {
    pub(super) x: i64,
    pub(super) y: i64,
    pub(super) width: i64,
    pub(super) height: i64,
}

impl Rect {
    pub(super) fn right(&self) -> i64 {
        self.x + self.width
    }

    pub(super) fn bottom(&self) -> i64 {
        self.y + self.height
    }

    pub(super) fn contains(&self, other: &Rect) -> bool {
        self.x <= other.x
            && other.right() <= self.right()
            && self.y <= other.y
            && other.bottom() <= self.bottom()
    }

    pub(super) fn overlaps(&self, other: &Rect) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }
}

/// 읽은 요소 하나입니다: 속성과, 자기 닫음이 아니면 안쪽 글.
pub(super) struct Tag<'a> {
    pub(super) attrs: BTreeMap<&'a str, &'a str>,
    pub(super) inner: &'a str,
}

impl Tag<'_> {
    pub(super) fn number(&self, name: &str) -> i64 {
        self.attrs
            .get(name)
            .unwrap_or_else(|| panic!("no {name} attribute"))
            .parse()
            .expect("a number")
    }
}

/// 한 줄 글을 옮긴 것입니다.
#[derive(Debug)]
pub(super) struct Text<'a> {
    pub(super) x: i64,
    pub(super) y: i64,
    /// `text-anchor="end"`입니다(글의 오른쪽이 `x`에 맞습니다).
    pub(super) end_anchored: bool,
    /// `text-anchor`의 값입니다. 없으면 `None`입니다.
    pub(super) anchor: Option<&'a str>,
    pub(super) body: String,
}

/// 글자 참조를 되돌립니다(`&amp;`는 맨 마지막에).
pub(super) fn decode(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#10;", "\n")
        .replace("&#13;", "\r")
        .replace("&#9;", "\t")
        .replace("&amp;", "&")
}

/// `svg`에서 `<tag class="class" …>`인 요소들을 차례로 읽습니다. 렌더러가 쓰는
/// 꼴(`이름="값"`인 속성만)만 받습니다. 안쪽 글은 같은 이름의 첫 닫는 태그
/// 까지라, 같은 요소를 감싸는 요소에는 쓰지 않습니다.
pub(super) fn tags<'a>(svg: &'a str, tag: &str, class: &str) -> Vec<Tag<'a>> {
    let needle = format!("<{tag} class=\"{class}\"");
    let mut out = Vec::new();
    let mut rest = svg;
    while let Some(at) = rest.find(&needle) {
        let after = &rest[at..];
        let end = after.find('>').expect("the tag ends");
        let closed = after[..end].ends_with('/');
        let inner = if closed {
            ""
        } else {
            let close = after
                .find(&format!("</{tag}>"))
                .expect("the element is closed");
            &after[end + 1..close]
        };
        let attrs = after[..end]
            .trim_end_matches('/')
            .split(' ')
            .skip(2)
            .filter_map(|part| part.split_once('='))
            .map(|(name, value)| (name, value.trim_matches('"')))
            .collect();
        out.push(Tag { attrs, inner });
        rest = &rest[at + needle.len()..];
    }
    out
}

/// `class`를 가진 `<rect>`들의 자리를 차례로 옮깁니다.
pub(super) fn rects(svg: &str, class: &str) -> Vec<Rect> {
    tags(svg, "rect", class)
        .into_iter()
        .map(|tag| Rect {
            x: tag.number("x"),
            y: tag.number("y"),
            width: tag.number("width"),
            height: tag.number("height"),
        })
        .collect()
}

/// `class`를 가진 글들을 차례로 옮깁니다. 본문에서 `<title>`은 빼고 글자 참조는
/// 되돌립니다.
pub(super) fn texts<'a>(svg: &'a str, class: &str) -> Vec<Text<'a>> {
    tags(svg, "text", class)
        .into_iter()
        .map(|tag| {
            let mut inner = tag.inner;
            if let Some(close) = inner.find("</title>") {
                inner = &inner[close + "</title>".len()..];
            }
            Text {
                x: tag.number("x"),
                y: tag.number("y"),
                end_anchored: tag.attrs.get("text-anchor").copied() == Some("end"),
                anchor: tag.attrs.get("text-anchor").copied(),
                body: decode(inner),
            }
        })
        .collect()
}

/// 본문을 옮긴 목록입니다.
pub(super) fn bodies(svg: &str, class: &str) -> Vec<String> {
    texts(svg, class)
        .into_iter()
        .map(|item| item.body)
        .collect()
}

/// 뿌리의 `viewBox` 크기입니다.
pub(super) fn viewbox(svg: &str) -> (i64, i64) {
    let start = svg.find("viewBox=\"0 0 ").expect("a viewBox") + "viewBox=\"0 0 ".len();
    let end = svg[start..].find('"').expect("the attribute ends") + start;
    let mut parts = svg[start..end]
        .split(' ')
        .map(|part| part.parse::<i64>().expect("a number"));
    let width = parts.next().expect("a width");
    let height = parts.next().expect("a height");
    assert_eq!(parts.next(), None);
    (width, height)
}

/// 글이 XML의 글 또는 속성 값으로서 성립하는지 봅니다: 날 `<`가 없고 `&`는 아는
/// 글자 참조만입니다.
pub(super) fn assert_plain(text: &str) {
    assert!(!text.contains('<'), "a raw `<`: {text:?}");
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        let after = &rest[at + 1..];
        let end = after
            .find(';')
            .unwrap_or_else(|| panic!("a stray `&` in {text:?}"));
        let name = &after[..end];
        let named = matches!(name, "amp" | "lt" | "gt" | "quot" | "apos");
        let numeric = name.strip_prefix('#').is_some_and(|digits| {
            !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
        });
        assert!(
            named || numeric,
            "an unknown reference `&{name};` in {text:?}"
        );
        rest = &after[end + 1..];
    }
}

/// SVG가 XML로서 성립하는지 봅니다. 요소의 짝이 맞고 글·속성 값에 날 글자가
/// 없습니다. 브라우저는 하나만 어긋나도 문서 전체를 버리므로 이스케이프의 마지막
/// 확인입니다.
pub(super) fn assert_well_formed(svg: &str) {
    let stops = |c: char| c == ' ' || c == '>' || c == '/';
    let mut stack: Vec<&str> = Vec::new();
    let mut at = 0;
    while let Some(offset) = svg[at..].find('<') {
        let open = at + offset;
        assert_plain(&svg[at..open]);
        let after = &svg[open + 1..];
        let end = after.find('>').expect("the tag ends");
        if after.starts_with('/') {
            assert_eq!(
                stack.pop(),
                Some(&after[1..end]),
                "a mismatched closing tag after {open} bytes"
            );
            at = open + 1 + end + 1;
            continue;
        }
        let mut cursor = svg[open + 1..].find(stops).expect("the name ends") + open + 1;
        let name = &svg[open + 1..cursor];
        assert!(!name.is_empty());
        loop {
            let stop = svg[cursor..].find(stops).expect("the tag ends") + cursor;
            if svg.as_bytes()[stop] == b'/' {
                assert!(svg[stop..].starts_with("/>"), "a self-closing tag");
                at = stop + 2;
                break;
            }
            if svg.as_bytes()[stop] == b'>' {
                stack.push(name);
                at = stop + 1;
                break;
            }
            // 속성 하나입니다. 값은 겹따옴표로 감쌉니다.
            let equals = svg[stop..].find('=').expect("an attribute") + stop;
            assert_eq!(svg.as_bytes()[equals + 1], b'"', "a quoted value");
            let value_start = equals + 2;
            let value_end = svg[value_start..].find('"').expect("the value ends") + value_start;
            assert_plain(&svg[value_start..value_end]);
            cursor = value_end + 1;
        }
    }
    assert!(stack.is_empty(), "unclosed elements: {stack:?}");
}
