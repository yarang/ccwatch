//! 내장 웹 UI (설계 §7.1·§7.2).
//!
//! HTML 한 파일입니다. CSS와 JavaScript가 안에 있고, 외부 자원(CDN, 폰트)을
//! 전혀 쓰지 않습니다. 프레임워크도 빌드 단계도 없습니다. 빌드 때 실행 파일에
//! 포함되므로 허브는 `ccwatch` 하나만 배포하면 됩니다.
//!
//! 첫 화면(목록), 구조 맵, 타임라인, 흐름 보기, 토큰 사용량, 세션 상세 화면이 같은
//! 파일 안에 있습니다.
//! 상세는 주소 조각 `#/s/<id>`로 열리고 목록은 `#/` 또는 `#/?<필터>`입니다(M2 §3·§4).
//! 구조 맵은 `#/map`·`#/map?at=<시각>`(M6 2단계), 타임라인은 `#/timeline?from=&to=`(M6
//! 3단계), 흐름 보기는 `#/flow?win=&host=&project=`이고 거기에 `from`·`to`가 있으면
//! 다시보기입니다(M7 2·3단계). 토큰 사용량은 `#/usage`와 `#/usage?from=&to=&group=`
//! 머리글 아래의 "목록 | 맵 | 타임라인 | 흐름 | 사용량" 탭으로
//! 다닙니다. 타임라인·흐름 보기의 기기·프로젝트 걸러냄은 목록 화면의 필터와 같은 값입니다.
//!
//! 모든 글은 `textContent`로만 DOM에 넣습니다. 세션 이름·프롬프트 앞부분·`cwd`는
//! 사용자와 모델이 쓴 글이라 `innerHTML`에 넣으면 스크립트가 될 수 있습니다.
//!
//! 토큰 사용량(M8 2단계)은 어디에나 **제공자**와 **모델**을 함께 보입니다. 제공자는
//! 허브가 모델 이름으로 정해 응답(`usage.models[].provider`, `group=provider`)에
//! 넣으므로 페이지는 그것을 그대로 씁니다. 목록에는 "토큰" 열(줄임 표기, 마우스를
//! 올리면 네 부분·사고·모델별 내역), 상세에는 "사용량" 부분(모델별 표와 그 세션의
//! 1시간 묶음 그림)이 있고, `#/usage` 탭은 기간·묶는 기준·제공자·기기로 표와 그림을
//! 읽습니다. 숫자 표기와 표·합계 칸·주소와 요청의 질의는 순수 블록 `UsageModel`이
//! 정하고 페이지는 그 결과를 옮기기만 합니다. 캐시 읽기 숨기기는 그림과 합계 칸에만
//! 반영됩니다(표는 그대로입니다).
//!
//! 구조 맵·타임라인·사용량의 그림(SVG)만 노드를 옮겨 넣습니다. 같은 출처의
//! `/api/v1/map.svg`·`/api/v1/timeline.svg`·`/api/v1/usage.svg`를 `fetch`로 받아 형식을
//! 확인한 뒤 XML로 읽어(`DOMParser`) `importNode`로 문서에 넣습니다. `<img>`로 넣으면
//! 링크가 눌리지 않고 CSP를 넓히지도 않기 위해서입니다. 두 화면은 같은 장치로 그림을
//! 받습니다(1초 묶기, 받는 중 한 번 더, 숨겨진 탭). 사용량 탭과 세션 상세는 실시간이
//! 아니라서 조판을 바꿀 때만 같은 글 읽기(`parseSvg`)로 받습니다. 그림의 글은 허브의
//! 렌더러
//! ([`crate::map::svg`]·[`crate::map::svg_timeline`]·[`crate::map::svg_usage`])가
//! 이스케이프하지만, 페이지는 그 자리에서 `on*`
//! 속성과 스크립트·`foreignObject`를 한 번 더 걸러 냅니다. 상태 색과 한국어 이름은
//! [`crate::map::palette`]와 같은 값이어야 하므로 시험이 맞춰 봅니다(사용량 네 부분의
//! 색 [`crate::map::palette::PARTS`]도 같습니다).
//!
//! 세션 사이 메시지 경로(M9 3단계 B)는 메시지 본문을 쓰지 않고 제목·세션 id·기기·시각·
//! 짝짓기 규칙만으로 그립니다. 라이브 흐름·다시보기는 `session_message` 활동 항목을
//! 보낸 줄→받은 줄 화살표로 그리고(화면 밖 보낸 쪽은 맨 위 "다른 세션" 띠), 구조 맵은
//! 허브가 그린 카드 사이 선을 받으며("메시지 경로" 체크박스, `#/map?links=0`), 세션
//! 상세의 "대화 흐름"에는 "다른 세션" 세로줄이 생기고 이벤트 목록은 세션 사이 메시지를
//! `← 보낸 세션`·`→ 받는 세션` 링크로 보입니다.
//!
//! Content Security Policy는 [`CONTENT_SECURITY_POLICY`] 하나뿐이고 `GET /`의 응답
//! 헤더로 보냅니다. HTML 안에는 CSP `<meta>`가 없습니다.
//!
//! 여기의 시험은 페이지의 **글자**를 봅니다. 스크립트를 실행하지는 못합니다. 실행해
//! 보려면 `node`가 있는 곳에서 `node tests/ui/harness.js src/ui/index.html`을
//! 돌리십시오(가짜 DOM 위에서 실제 스크립트를 돌리는 시험 하네스입니다).
//!
//! 원격 조작(M3)의 단추·확인 패널·이력은 상세 화면에만 있습니다(`detail-*`). 목록
//! 행에는 "조작 중" 표시만 붙습니다.

/// 첫 화면의 HTML입니다.
pub const INDEX_HTML: &str = include_str!("ui/index.html");

/// 홈 화면에 추가할 때 쓰는 매니페스트입니다(M4 §5, `GET /manifest.webmanifest`).
///
/// `display: standalone`이라 홈 화면에서 열면 브라우저 틀 없이 화면이 차오릅니다.
/// 서비스 워커는 없습니다. 허브가 평문 HTTP 로 도는 tailnet 안에서는 쓸 수도
/// 없고, 화면이 살아 있으려면 허브에 닿아야 하기 때문입니다.
pub const MANIFEST: &str = include_str!("ui/manifest.webmanifest");

/// [`MANIFEST`]의 응답 형식입니다.
pub const MANIFEST_CONTENT_TYPE: &str = "application/manifest+json";

/// 앱 아이콘입니다(M4 §5, `GET /icon.svg`). 외부 자원도 스크립트도 없는 단순한
/// SVG 라서 그대로 `<link rel="icon">` 과 매니페스트 아이콘에 씁니다.
pub const ICON_SVG: &str = include_str!("ui/icon.svg");

/// [`ICON_SVG`]의 응답 형식입니다.
pub const ICON_CONTENT_TYPE: &str = "image/svg+xml";

/// SVG 를 문서로 직접 열었을 때의 Content Security Policy입니다. 아이콘(`GET /icon.svg`)
/// 과 세션 맵(`GET /api/v1/map.svg`, M6 2단계), 타임라인(`GET /api/v1/timeline.svg`,
/// M6 3단계), 토큰 사용량 그림(`GET /api/v1/usage.svg`, M8 2단계)이 같은 정책을 씁니다.
///
/// 아이콘에는 아무것도 불러오는 것이 없고, 세션 맵·타임라인·사용량 그림에는 사용자와
/// 모델이 쓴 글(세션 이름·경로·기기 이름·모델·제공자 이름)이 들어가지만 모두
/// 이스케이프되어 있고 부르는 것은
/// 없습니다. 무엇이 섞여 들어와도 실행되지 않게 모두 막고, 그림의 색을 정하는 인라인
/// 스타일만 허용합니다.
pub const SVG_CONTENT_SECURITY_POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// 첫 화면의 Content Security Policy입니다. `GET /`의 응답 헤더로 보냅니다.
///
/// 인라인 스크립트·스타일만 쓰는 한 파일이라 그 둘을 허용하고(`style-src`,
/// `script-src`), 데이터는 같은 출처의 API에서만 읽습니다(`connect-src 'self'`).
/// 매니페스트(`<link rel="manifest">`)도 같은 출처에서 읽습니다(`manifest-src
/// 'self'`). 이 지시어가 없으면 `default-src 'none'` 으로 되돌아가 매니페스트를
/// 읽지 못합니다. 나머지는 막고, `frame-ancestors 'none'`으로 다른 페이지에
/// 프레임으로 끼워 넣는 것도 막습니다.
///
/// 반드시 헤더로 보내야 합니다. `<meta http-equiv>`로 주면 브라우저가
/// `frame-ancestors`를 무시합니다.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

#[cfg(test)]
mod tests {
    use super::*;

    /// `innerHTML`에 넘기면 HTML로 해석되어 스크립트가 될 수 있는 DOM 메서드들입니다.
    const HTML_SINKS: [&str; 6] = [
        "innerHTML",
        "outerHTML",
        "insertAdjacentHTML",
        "document.write",
        "eval(",
        "new Function(",
    ];

    #[test]
    fn the_page_never_interprets_data_as_html_or_code() {
        for sink in HTML_SINKS {
            assert!(
                !INDEX_HTML.contains(sink),
                "the UI must not use {sink}; build DOM with textContent"
            );
        }
        assert!(INDEX_HTML.contains("textContent"));
    }

    #[test]
    fn the_page_is_self_contained() {
        // 외부 자원이 없어야 tailnet 안에서만 돌아도 화면이 깨지지 않습니다.
        assert!(!INDEX_HTML.contains("src=\"http"));
        assert!(!INDEX_HTML.contains("href=\"http"));
        assert!(!INDEX_HTML.contains("@import"));
        assert!(INDEX_HTML.contains("EventSource"));
        assert!(INDEX_HTML.contains("lang=\"ko\""));
    }

    #[test]
    fn the_csp_is_delivered_as_a_header_not_a_meta_tag() {
        // `<meta http-equiv>`로 주면 `frame-ancestors`를 브라우저가 무시합니다. 정책은
        // 응답 헤더로만 주므로 HTML에 CSP `<meta>`가 있어서는 안 됩니다. 둘에 있으면
        // 한쪽만 고쳐져 서로 어긋납니다.
        assert!(!INDEX_HTML.contains("Content-Security-Policy"));
        assert!(!INDEX_HTML.contains("http-equiv"));

        // 정책은 페이지가 쓰는 것만 허용합니다: 인라인 스크립트·스타일과 같은 출처
        // API. 나머지는 막고 프레임 삽입도 막습니다.
        for directive in [
            "default-src 'none'",
            "style-src 'unsafe-inline'",
            "script-src 'unsafe-inline'",
            "connect-src 'self'",
            "img-src 'self' data:",
            // 매니페스트 링크(M4 §5). 없으면 default-src 'none' 이 막습니다.
            "manifest-src 'self'",
            "base-uri 'none'",
            "form-action 'none'",
            "frame-ancestors 'none'",
        ] {
            assert!(
                CONTENT_SECURITY_POLICY.contains(directive),
                "{directive:?} is missing from the policy"
            );
        }
    }

    // ---- M4: 휴대폰 화면(홈 화면 추가) ----

    #[test]
    fn the_page_links_the_manifest_and_the_icon_served_by_the_hub() {
        // `<link rel="manifest">` 이 있어야 브라우저가 "홈 화면에 추가"를 내놓습니다.
        // 주소는 허브가 내보내는 두 경로와 글자 하나까지 같아야 합니다.
        assert!(
            INDEX_HTML.contains("<link rel=\"manifest\" href=\"/manifest.webmanifest\">"),
            "the manifest link is missing"
        );
        assert!(
            INDEX_HTML.contains("<link rel=\"icon\" href=\"/icon.svg\" type=\"image/svg+xml\">"),
            "the icon link is missing"
        );
        assert_eq!(INDEX_HTML.matches("rel=\"manifest\"").count(), 1);
        // 서비스 워커는 없습니다. 허브가 평문 HTTP 로 도는 tailnet 안에서는 못 쓰고,
        // 화면이 살아 있으려면 허브에 닿아야 하기 때문입니다.
        for absent in ["serviceWorker", "ServiceWorker", "manifest.json\""] {
            assert!(!INDEX_HTML.contains(absent), "{absent} must not be used");
        }
    }

    #[test]
    fn the_manifest_is_standalone_ccwatch_with_the_page_colours() {
        let manifest: serde_json::Value =
            serde_json::from_str(MANIFEST).expect("the manifest is JSON");
        assert_eq!(manifest["name"], "ccwatch");
        assert_eq!(manifest["short_name"], "ccwatch");
        assert_eq!(manifest["display"], "standalone");
        assert_eq!(manifest["start_url"], "/");
        assert_eq!(manifest["scope"], "/");
        assert_eq!(manifest["icons"][0]["src"], "/icon.svg");
        assert_eq!(manifest["icons"][0]["type"], "image/svg+xml");
        assert_eq!(MANIFEST_CONTENT_TYPE, "application/manifest+json");
        assert_eq!(ICON_CONTENT_TYPE, "image/svg+xml");

        // 색은 화면의 CSS 변수에서 옵니다. 둘이 어긋나면 홈 화면 아이콘 주변과
        // 화면 위쪽의 색이 다르게 보입니다.
        let css_variable = |name: &str| -> String {
            let at = INDEX_HTML
                .find(&format!("{name}: "))
                .unwrap_or_else(|| panic!("the CSS has {name}"));
            let rest = &INDEX_HTML[at + name.len() + 2..];
            let end = rest
                .find(';')
                .unwrap_or_else(|| panic!("{name} ends with a semicolon"));
            rest[..end].trim().to_owned()
        };
        let background = css_variable("--bg");
        assert_eq!(background, "#f4f7f6", "the light theme background");
        assert_eq!(manifest["theme_color"], background);
        assert_eq!(manifest["background_color"], background);
    }

    #[test]
    fn the_icon_is_a_small_self_contained_svg() {
        assert!(ICON_SVG.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(ICON_SVG.trim_end().ends_with("</svg>"));
        // 스크립트·외부 참조·이벤트 속성이 없습니다.
        for absent in [
            "<script",
            "<foreignObject",
            "href=",
            "xlink:",
            " onload=",
            "<animate",
            "@import",
        ] {
            assert!(
                !ICON_SVG.contains(absent),
                "{absent} must not be in the icon"
            );
        }
        assert!(!SVG_CONTENT_SECURITY_POLICY.contains("unsafe-inline'; script-src"));
        assert!(SVG_CONTENT_SECURITY_POLICY.starts_with("default-src 'none'"));
    }

    // ---- M2: 글자로 확인할 수 있는 것들 ----

    /// `<script>`과 `</script>` 사이의 본문입니다.
    fn script() -> &'static str {
        let (_, rest) = INDEX_HTML.split_once("<script>").expect("one <script>");
        let (body, _) = rest.split_once("</script>").expect("the script ends");
        body
    }

    /// 스크립트가 `$('…')`로 찾는 아이디들입니다.
    fn looked_up_ids() -> Vec<&'static str> {
        let mut ids = Vec::new();
        let mut rest = script();
        while let Some(at) = rest.find("$('") {
            let after = &rest[at + "$('".len()..];
            let Some(end) = after.find('\'') else {
                break;
            };
            ids.push(&after[..end]);
            rest = &after[end..];
        }
        ids
    }

    #[test]
    fn every_element_the_script_looks_up_is_in_the_markup() {
        // 머리글을 그릴 때 만드는 요소입니다. 정적인 HTML에는 없습니다.
        let made_at_runtime = ["detail-age", "ack", "detail-title"];
        let ids = looked_up_ids();
        assert!(ids.len() >= 20, "{ids:?}");
        for id in &ids {
            if made_at_runtime.contains(id) {
                continue;
            }
            assert!(
                INDEX_HTML.contains(&format!("id=\"{id}\"")),
                "the script looks up #{id} but the markup has no such element"
            );
        }
        // 정적인 아이디 가운데 스크립트가 찾지 않는 것도 문제입니다(오타).
        for id in [
            "clock",
            "counts",
            "hosts",
            "rows",
            "list-view",
            "detail-view",
            "back",
        ] {
            assert!(ids.contains(&id), "#{id} is never looked up");
        }
    }

    #[test]
    fn every_element_handle_the_script_uses_is_defined() {
        // `els.X`로 쓰는 손잡이는 모두 `els` 객체에 정의돼 있어야 합니다.
        let script = script();
        let mut handles = Vec::new();
        let mut rest = script;
        while let Some(at) = rest.find("els.") {
            let after = &rest[at + "els.".len()..];
            let end = after
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(after.len());
            handles.push(&after[..end]);
            rest = &after[end..];
        }
        assert!(handles.len() >= 40, "{} handles used", handles.len());
        for handle in &handles {
            assert!(
                script.contains(&format!("{handle}: $('")),
                "the script uses els.{handle} but the `els` object has no such handle"
            );
        }
    }

    /// 주석과 문자열의 안을 지운 스크립트입니다. 그래서 주석에 적힌 `3(미확인)` 같은
    /// 글을 함수 호출로 보지 않습니다. 정규식 리터럴은 따로 다루지 않습니다. 페이지의
    /// 정규식에는 따옴표와 `//`가 없습니다.
    fn script_without_comments_and_strings() -> String {
        let mut out = String::with_capacity(script().len());
        let mut chars = script().chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '/' if chars.peek() == Some(&'/') => {
                    out.push(' ');
                    for next in chars.by_ref() {
                        out.push(if next == '\n' { '\n' } else { ' ' });
                        if next == '\n' {
                            break;
                        }
                    }
                }
                '/' if chars.peek() == Some(&'*') => {
                    chars.next();
                    out.push_str("  ");
                    let mut previous = ' ';
                    for next in chars.by_ref() {
                        out.push(if next == '\n' { '\n' } else { ' ' });
                        if previous == '*' && next == '/' {
                            break;
                        }
                        previous = next;
                    }
                }
                quote @ ('\'' | '"') => {
                    out.push(' ');
                    while let Some(next) = chars.next() {
                        out.push(' ');
                        if next == '\\' {
                            // 이스케이프된 글자는 글자로 세지 않습니다(\' 따위).
                            if chars.next().is_some() {
                                out.push(' ');
                            }
                        } else if next == quote {
                            break;
                        }
                    }
                }
                other => out.push(other),
            }
        }
        out
    }

    /// 스크립트가 `name(`으로 부르는 이름들과 `function name(`으로 선언한 이름들입니다.
    /// `obj.name(` 꼴(메서드)은 세지 않습니다.
    fn calls_and_declarations() -> (Vec<String>, Vec<String>) {
        const TAIL: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_$";
        const HEAD: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ_$";
        let text = script_without_comments_and_strings();
        let bytes = text.as_bytes();
        let mut calls = Vec::new();
        let mut declared = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            if !HEAD.contains(&bytes[at]) {
                at += 1;
                continue;
            }
            let start = at;
            at += 1;
            while at < bytes.len() && TAIL.contains(&bytes[at]) {
                at += 1;
            }
            let word = text[start..at].to_owned();
            let mut after = at;
            while bytes.get(after) == Some(&b' ') {
                after += 1;
            }
            if bytes.get(after) != Some(&b'(') {
                continue;
            }
            let before = text[..start].trim_end();
            if before.ends_with("function") {
                declared.push(word);
            } else if !before.ends_with('.') {
                calls.push(word);
            }
        }
        (calls, declared)
    }

    #[test]
    fn the_script_brackets_balance() {
        // 주석과 문자열을 지운 뒤 괄호의 짝을 봅니다. 닫는 괄호 하나가 빠지면 스크립트
        // 전체가 문법 오류로 죽습니다. 페이지의 정규식 리터럴 안의 괄호도 짝이 맞습니다.
        let text = script_without_comments_and_strings();
        let mut stack: Vec<(char, usize)> = Vec::new();
        for (at, c) in text.char_indices() {
            match c {
                '(' | '[' | '{' => stack.push((c, at)),
                ')' | ']' | '}' => {
                    let (open, opened) = stack.pop().expect("a bracket to close");
                    assert!(
                        matches!((open, c), ('(', ')') | ('[', ']') | ('{', '}')),
                        "{c} at {at} closes {open} opened at {opened}"
                    );
                }
                _ => {}
            }
        }
        assert!(stack.is_empty(), "unclosed brackets: {stack:?}");
    }

    #[test]
    fn every_function_the_script_calls_is_declared_in_the_same_script() {
        let (calls, declared) = calls_and_declarations();
        // 브라우저가 주는 것들과, `(`가 뒤따르는 예약어입니다.
        let provided = [
            "if",
            "for",
            "while",
            "return",
            "catch",
            "fetch",
            "String",
            "Number",
            "Boolean",
            "Map",
            "Set",
            "Date",
            "Error",
            "URLSearchParams",
            "EventSource",
            // 구조 맵의 SVG 글을 XML로 읽습니다(M6 2단계).
            "DOMParser",
            "encodeURIComponent",
            "decodeURIComponent",
            "setTimeout",
            "clearTimeout",
            "setInterval",
            "clearInterval",
        ];
        // `function`이 아니라 화살표 함수로 정의한 것들입니다. 정의하는 글이 그대로
        // 있는지 함께 봅니다.
        let arrows = [
            ("$", "const $ = (id) => document.getElementById(id);"),
            ("take", "const take = (key, allowed) => {"),
        ];
        // 인자로 넘기는 함수들입니다. `(`로 부르지 않으므로 선언만 하고 부르지 않는
        // 것으로 보이면 안 됩니다.
        let passed_as_callback = [
            ("route", "addEventListener('hashchange', route)"),
            ("tick", "setInterval(tick, 1000)"),
            ("byNewest", "sort(byNewest)"),
            ("eventKey", ".map(eventKey)"),
            ("showReadError", ".catch(showReadError)"),
            (
                "cancelActionConfirm",
                "buttonNode('btn', '취소', cancelActionConfirm)",
            ),
            ("byNewestAction", ".sort(byNewestAction)"),
            (
                "onPictureVisible",
                "addEventListener('visibilitychange', onPictureVisible)",
            ),
            // 그림 장치에 넘기는 함수들입니다(받기 전에 창을 옮기고, 결과를 화면에
            // 놓습니다).
            ("slideTimeline", "slide: slideTimeline"),
            ("drawPicture", "drawPicture(els.mapScroll, svg)"),
        ];
        for name in &calls {
            let arrow = arrows.iter().any(|(other, definition)| {
                *other == name.as_str() && script().contains(definition)
            });
            assert!(
                declared.contains(name) || provided.contains(&name.as_str()) || arrow,
                "the script calls {name}() but never declares it (typo?)"
            );
        }
        // 선언만 하고 한 번도 부르지 않는 함수는 죽은 코드입니다.
        assert!(
            declared.len() >= 60,
            "{} functions declared: {declared:?}",
            declared.len()
        );
        for name in &declared {
            let passed = passed_as_callback
                .iter()
                .any(|(other, usage)| *other == name.as_str() && script().contains(usage));
            assert!(
                calls.contains(name) || passed,
                "function {name}() is never called"
            );
        }
        // 이름이 같은 함수가 둘 있으면 뒤의 것이 앞의 것을 가립니다.
        let mut sorted = declared.clone();
        sorted.sort_unstable();
        let count = sorted.len();
        sorted.dedup();
        assert_eq!(sorted.len(), count, "a function is declared twice");
    }

    #[test]
    fn the_ack_button_posts_with_the_header_the_hub_requires() {
        // M2 §2: "확인함"은 기기 토큰 없이 쓰는 첫 쓰기 끝점입니다. 다른 사이트의 폼으로는
        // 못 부르게 `X-Requested-With` 머리글을 요구합니다.
        let script = script();
        assert!(script.contains("'/ack'"));
        assert!(script.contains("method: 'POST'"));
        assert!(script.contains("headers: { 'X-Requested-With': 'ccwatch' }"));
        assert!(script.contains("'확인함'"), "the button label");
        // 죽음·오류이고 아직 확인하지 않은 세션에만 단추가 있습니다.
        assert!(script.contains("(shown === 'dead' || shown === 'errored') && !row.acked"));
        // 중복 제출: 보내는 동안 다시 보내지 않습니다.
        assert!(script.contains("if (detail.acking) return;"));
    }

    #[test]
    fn the_counters_leave_out_confirmed_deaths_and_errors() {
        let script = script();
        // 확인한 행은 `isConfirmed`로 가려내고, 숫자는 그것이 아닌 행만 셉니다.
        assert!(script.contains("row.acked === true"));
        assert!(script.contains("} else if (shown in tally) {"));
        assert!(
            script.contains("const ACKED_RANK = 4.5;"),
            "입력 대기(4) 뒤, 유휴(5) 앞"
        );
        assert!(script.contains("isConfirmed(row, shown) ? ACKED_RANK : rankOf(shown)"));
        assert!(script.contains("'(미확인)'"));
    }

    #[test]
    fn the_filters_and_markers_the_spec_asks_for_are_on_the_page() {
        // M2 §4: 프로젝트·진입점 필터, 주소 조각에 남는 필터, "발견됨" 표시.
        let script = script();
        for id in [
            "project-filter",
            "entrypoint-filter",
            "host-filter",
            "state-filter",
        ] {
            assert!(INDEX_HTML.contains(&format!("id=\"{id}\"")), "#{id}");
        }
        for option in [
            "<option value=\"desktop\">데스크톱</option>",
            "<option value=\"cli\">CLI</option>",
            "<option value=\"ide\">IDE</option>",
            "<option value=\"sdk\">SDK</option>",
            "<option value=\"unknown\">모름</option>",
        ] {
            assert!(INDEX_HTML.contains(option), "{option}");
        }
        for value in [
            "value === 'claude-desktop'",
            "value === 'cli'",
            "value === 'claude-vscode'",
            "value.startsWith('sdk-')",
        ] {
            assert!(script.contains(value), "{value}");
        }
        assert!(script.contains("params.set('project', filters.project)"));
        assert!(script.contains("params.set('entrypoint', filters.entrypoint)"));
        assert!(script.contains("params.set('host', filters.host)"));
        assert!(script.contains("params.set('state', filters.status)"));
        assert!(script.contains("'발견됨'"));
        assert!(script.contains("row.origin === 'heartbeat' && row.last_event_at === null"));
        // 계보·진입점을 골라 낸 목록은 허브의 세션 응답에서 옵니다.
        assert!(script.contains("sessions.projects"));
    }

    #[test]
    fn the_detail_view_is_in_the_same_file_and_opens_on_a_hash_route() {
        let script = script();
        assert_eq!(
            INDEX_HTML.matches("<script").count(),
            1,
            "no second script file"
        );
        assert!(INDEX_HTML.contains("id=\"list-view\""));
        assert!(INDEX_HTML.contains("id=\"detail-view\""));
        assert!(script.contains("return '#/s/' + encodeURIComponent(id);"));
        assert!(script.contains("addEventListener('hashchange', route)"));
        // 필터는 방문 기록에 새 항목을 만들지 않고 주소에만 남습니다.
        assert!(script.contains("history.replaceState(null, '', hash)"));
        // 상세를 열 때 세션 JSON과 이벤트 첫 쪽(기본 200)을 함께 읽습니다.
        assert!(script.contains("const EVENTS_PAGE = 200;"));
        assert!(script.contains("'/events'"));
        assert!(script.contains("'limit=' + EVENTS_PAGE + '&before_seq='"));
        // 실시간 신호가 온 뒤 1초에 한 번 이벤트를 다시 읽습니다.
        assert!(script.contains("const EVENTS_DEBOUNCE_MS = 1000;"));
        // 복사: Clipboard API, 없으면 글자를 골라 둡니다.
        assert!(script.contains("navigator.clipboard.writeText(text)"));
        assert!(script.contains("range.selectNodeContents(node);"));
        for text in [
            "더 보기",
            "(시스템 메시지)",
            "resume_command",
            "lineage",
            "계보",
            "타임라인",
        ] {
            assert!(
                INDEX_HTML.contains(text),
                "{text:?} is missing from the page"
            );
        }
        // 본문을 그릴 때 글자로만 넣습니다. 주소도 글자로 넣고요.
        assert!(script.contains("link.href = hash;"));
    }

    #[test]
    fn the_notification_history_is_read_from_the_history_endpoint() {
        let script = script();
        assert!(INDEX_HTML.contains("알림 기록"));
        assert!(script.contains("'/api/v1/notifications?limit=50'"));
        for status in ["pending", "sent", "failed", "suppressed"] {
            assert!(
                script.contains(&format!("{status}: ")),
                "status {status} has a label"
            );
        }
        for kind in [
            "approval",
            "errored",
            "dead",
            "offline",
            "online",
            "summary",
            "action_failed",
        ] {
            assert!(
                script.contains(&format!("{kind}: ")),
                "kind {kind} has a label"
            );
        }
    }

    // ---- M3: 원격 조작 ----

    #[test]
    fn the_remote_action_controls_follow_the_spec() {
        let script = script();
        // 단추·확인 패널·이력은 상세 화면 안에 있습니다. 목록 행에는 없습니다.
        assert!(INDEX_HTML.contains(
            "<section id=\"detail-actions\" class=\"dsec\" aria-labelledby=\"action-title\">"
        ));
        for text in [
            "원격 조작 이력",
            "원격 조작 기록이 없습니다.",
            "tmux 붙기",
            "조작 중",
        ] {
            assert!(
                INDEX_HTML.contains(text),
                "{text:?} is missing from the page"
            );
        }
        // 확인은 페이지 안의 패널로 합니다. `window.prompt`는 쓰지 않습니다. 주석과
        // 문자열을 지운 코드에서 봅니다(주석에 그 이름을 적어 두었으므로).
        let code = script_without_comments_and_strings();
        assert!(
            !code.contains("prompt("),
            "the confirm step must be an in-page panel, not a prompt dialog"
        );
        assert!(script.contains("'이 세션의 claude 프로세스(pid '"));
        assert!(script.contains("'ccw- tmux 세션에서 default 모드로 다시 엽니다.'"));
        assert!(
            script.contains("id.slice(0, 8)"),
            "the short id is the first 8 characters"
        );
        // 기기가 꺼져 있으면 단추를 막고 이유를 머리글에 적습니다.
        assert!(script.contains("'기기가 연결돼 있지 않습니다'"));
        assert!(script.contains("'요청 처리 중 ('"));
        // 기기가 광고한 능력만 보입니다. resume에는 tmux도 필요합니다.
        assert!(
            script.contains("list.includes(kind) && (kind !== 'resume' || caps.tmux === true)")
        );
        assert!(script.contains("const live = shown !== 'dead' && shown !== 'ended';"));
        // 요청도 확인 머리글을 싣습니다("확인함"과 같은 규칙).
        assert!(script.contains("sessionPath(id) + '/actions'"));
        assert!(script.matches("'X-Requested-With': 'ccwatch'").count() >= 2);
        // 실시간 `action` 메시지를 듣고, 목록 행에는 "조작 중" 표시를 붙입니다.
        assert!(script.contains("addEventListener('action'"));
        assert!(script.contains("badgeNode('조작 중', false)"));
        assert!(script.contains("commandNode('tmux 붙기', detail.attachCommand)"));
    }

    #[test]
    fn every_action_status_has_a_korean_label() {
        let script = script();
        for (status, label) in [
            ("pending", "대기"),
            ("delivered", "전달됨"),
            ("succeeded", "성공"),
            ("rejected", "거절"),
            ("failed", "실패"),
            ("expired", "만료"),
        ] {
            assert!(
                script.contains(&format!("{status}: '{label}'")),
                "status {status} has no label {label}"
            );
        }
        assert!(script.contains("const ACTION_OPEN = new Set(['pending', 'delivered']);"));
    }

    // ---- M6 2·3단계: 구조 맵·타임라인 탭 ----

    #[test]
    fn the_view_switch_offers_list_map_and_timeline() {
        // 보기 전환은 머리글 아래의 탭이고 주소 조각으로 다닙니다.
        assert!(INDEX_HTML.contains("<nav id=\"views\" class=\"views\" aria-label=\"보기\">"));
        assert!(
            INDEX_HTML.contains("<a id=\"view-list\" href=\"#/\" aria-current=\"page\">목록</a>")
        );
        assert!(INDEX_HTML.contains("<a id=\"view-map\" href=\"#/map\">맵</a>"));
        // 3단계부터 타임라인 탭이 보입니다.
        assert!(INDEX_HTML.contains("<a id=\"view-timeline\" href=\"#/timeline\">타임라인</a>"));

        // 맵 화면: "지금 / 시점 선택", 시각 입력, 내려받기, 안내 줄, 그림 자리.
        assert!(INDEX_HTML.contains("<section id=\"map-view\" class=\"map\" hidden"));
        for id in [
            "map-bar",
            "map-mode-live",
            "map-mode-at",
            "map-at-label",
            "map-at",
            "map-download",
            "map-note",
            "map-scroll",
        ] {
            assert!(INDEX_HTML.contains(&format!("id=\"{id}\"")), "#{id}");
        }
        assert!(INDEX_HTML.contains(
            "<button id=\"map-mode-live\" type=\"button\" aria-pressed=\"true\">지금</button>"
        ));
        assert!(INDEX_HTML.contains(
            "<button id=\"map-mode-at\" type=\"button\" aria-pressed=\"false\">시점 선택</button>"
        ));
        assert!(INDEX_HTML.contains("<label id=\"map-at-label\" class=\"map-at\" hidden>시점"));
        assert!(INDEX_HTML.contains("<input id=\"map-at\" type=\"datetime-local\">"));
        assert!(INDEX_HTML.contains(
            "<a id=\"map-download\" class=\"btn\" href=\"/api/v1/map.svg?download=1\" download>SVG 내려받기</a>"
        ));
        assert!(INDEX_HTML.contains("<p id=\"map-note\" class=\"map-note\" role=\"status\"></p>"));
        assert!(INDEX_HTML.contains("<div id=\"map-scroll\" class=\"map-scroll\"></div>"));
        // 그림은 자기 크기로 보이고 넓으면 가로로 스크롤합니다.
        assert!(INDEX_HTML.contains(".map-scroll { overflow-x: auto;"));
        assert!(
            INDEX_HTML
                .contains(".map-scroll svg { display: block; max-width: none; height: auto; }")
        );
    }

    #[test]
    fn pictures_are_fetched_as_svg_and_inserted_as_parsed_xml() {
        let script = script();
        // 주소 조각 `#/map`·`#/map?at=…`과 받는 주소입니다. 구조 맵과 타임라인이 같은
        // 장치(`pictures`)로 그림을 받습니다.
        assert!(script.contains("const isMap = raw === '/map' || raw.startsWith('/map?');"));
        assert!(script.contains(
            "return { name: 'map', query: raw.startsWith('/map?') ? raw.slice(5) : '' };"
        ));
        assert!(script.contains("const query = mapQuery();"));
        assert!(script.contains("return '/api/v1/map.svg' + (query ? '?' + query : '');"));
        // 같은 출처라 CSP를 넓히지 않고 `fetch`로 받습니다. 글은 HTML로 풀어 쓰지
        // 않고 XML로 읽어 노드를 옮깁니다. 넣기 전에 응답 형식을 확인합니다.
        assert!(script.contains("const response = await fetch(path, { cache: 'no-store' });"));
        assert!(script.contains("const MAP_SVG_TYPE = 'image/svg+xml';"));
        assert!(script.contains("response.headers.get('content-type')"));
        assert!(script.contains("if (mime !== MAP_SVG_TYPE) return { kind: 'error' };"));
        assert!(script.contains("new DOMParser().parseFromString(String(text), 'image/svg+xml')"));
        assert!(script.contains("document.importNode(root, true)"));
        assert!(script.contains("doc.getElementsByTagName('parsererror').length > 0"));
        // 이 페이지의 CSP는 인라인 처리기를 허용하므로 그림 안의 `on*` 속성과 스크립트는
        // 빼고 넣습니다.
        assert!(script.contains("if (/^on/i.test(name)) node.removeAttribute(name);"));
        assert!(
            script.contains("svg.querySelectorAll('script, foreignObject, iframe, object, embed')")
        );

        // 실시간: 네 가지 신호와 다시 접속이 그림을 다시 받게 하고 1초에 한 번
        // 묶습니다. 받는 중에 또 오면 끝난 뒤 한 번 더 받습니다. 그 화면을 보고 있고
        // 지금에 걸친 그림일 때만입니다. 구조 맵은 세션 사이 메시지(M9 3단계 B)가
        // 실시간으로 와도 다시 받습니다.
        assert!(script.contains("const MAP_DEBOUNCE_MS = 1000;"));
        assert!(
            script.contains(
                "if (pic.viewing() && pic.live()) schedulePicture(pic, MAP_DEBOUNCE_MS);"
            )
        );
        assert_eq!(
            script.matches("mapSignal();").count(),
            6,
            "host·session·action·reset 네 신호, 다시 접속, 세션 사이 메시지"
        );
        assert!(script.contains("if (pic.box.loading) {"));
        assert!(script.contains("pic.box.again = true;"));
        // 탭이 숨겨져 있으면 받지 않고 다시 보일 때 한 번 받습니다.
        assert!(script.contains("if (document.hidden) {"));
        assert!(script.contains("addEventListener('visibilitychange', onPictureVisible)"));

        // 지난 시점: 브라우저 시간대로 입력하고 UTC로 보내며 주소에 남깁니다.
        assert!(script.contains("function localInputToUtc(text) {"));
        assert!(script.contains("new Date(parts[0], parts[1] - 1, parts[2], parts[3], parts[4])"));
        assert!(script.contains("return '#/map' + (query ? '?' + query : '');"));
        assert!(script.contains("els.mapAt.addEventListener('change'"));
        // 기록 시작보다 이르면 "기록 시작: …"으로 알립니다.
        assert!(script.contains("'before_recorded_history'"));
        assert!(script.contains("'기록 시작: ' + formatDateTime(since)"));
        // 내려받기 링크는 보는 시점을 따라갑니다.
        assert!(script.contains("'/api/v1/map.svg?download=1' +"));
        // 카드의 링크는 `#/s/<id>`라 누르면 상세 화면이 열립니다(허브의 렌더러가 적습니다).
    }

    #[test]
    fn the_timeline_tab_keeps_its_range_and_filters_in_the_address() {
        // M6 §3: 기간의 빠른 선택과 직접 입력, 기기·프로젝트 필터(목록 화면의 필터 값),
        // 실시간 갱신, 내려받기.
        let script = script();
        assert!(INDEX_HTML.contains(
            "<section id=\"tl-view\" class=\"map\" hidden aria-labelledby=\"tl-title\">"
        ));
        for id in [
            "tl-view",
            "tl-bar",
            "tl-title",
            "tl-range-1",
            "tl-range-6",
            "tl-range-24",
            "tl-range-7d",
            "tl-from",
            "tl-to",
            "tl-host",
            "tl-project",
            "tl-download",
            "tl-note",
            "tl-scroll",
        ] {
            assert!(INDEX_HTML.contains(&format!("id=\"{id}\"")), "#{id}");
        }
        // 빠른 선택은 1시간·6시간·24시간·7일입니다(단추에 시간 단위의 길이가 있습니다).
        for (id, hours, label) in [
            ("tl-range-1", "1", "1시간</button>"),
            ("tl-range-6", "6", "6시간</button>"),
            ("tl-range-24", "24", "24시간</button>"),
            ("tl-range-7d", "168", "7일</button>"),
        ] {
            assert!(
                INDEX_HTML.contains(&format!(
                    "<button id=\"{id}\" type=\"button\" data-hours=\"{hours}\" aria-pressed=\"false\">{label}"
                )),
                "{id}"
            );
        }
        // 직접 입력은 브라우저 시간대의 `datetime-local`입니다.
        assert!(INDEX_HTML.contains("<input id=\"tl-from\" type=\"datetime-local\">"));
        assert!(INDEX_HTML.contains("<input id=\"tl-to\" type=\"datetime-local\">"));
        assert!(
            INDEX_HTML.contains("<select id=\"tl-host\"><option value=\"\">전체</option></select>")
        );
        assert!(
            INDEX_HTML
                .contains("<select id=\"tl-project\"><option value=\"\">전체</option></select>")
        );
        assert!(INDEX_HTML.contains(
            "<a id=\"tl-download\" class=\"btn\" href=\"/api/v1/timeline.svg?download=1\" download>SVG 내려받기</a>"
        ));
        assert!(INDEX_HTML.contains("<p id=\"tl-note\" class=\"map-note\" role=\"status\"></p>"));
        assert!(INDEX_HTML.contains("<div id=\"tl-scroll\" class=\"map-scroll\"></div>"));

        // 주소 조각은 `#/timeline?from=&to=&host=&project=`입니다.
        assert!(
            script.contains(
                "const isTimeline = raw === '/timeline' || raw.startsWith('/timeline?');"
            )
        );
        assert!(script.contains(
            "return { name: 'timeline', query: raw.startsWith('/timeline?') ? raw.slice(10) : '' };"
        ));
        assert!(
            script.contains("if (state.timeline.from) params.set('from', state.timeline.from);")
        );
        assert!(script.contains("if (state.timeline.to) params.set('to', state.timeline.to);"));
        assert!(script.contains("if (state.filters.host) params.set('host', state.filters.host);"));
        assert!(
            script.contains(
                "if (state.filters.project) params.set('project', state.filters.project);"
            )
        );
        assert!(script.contains("return '#/timeline' + (query ? '?' + query : '');"));
        // 기기·프로젝트는 목록 화면의 필터와 같은 값입니다. 주소에 없으면 목록의 값을
        // 이어 씁니다.
        assert!(
            script
                .contains("if (params.has('host')) state.filters.host = params.get('host') || '';")
        );
        assert!(script.contains(
            "if (params.has('project')) state.filters.project = params.get('project') || '';"
        ));
        // 기간은 7일까지이고, 끝이 지금부터 1분 안이면 지금으로 끝나는 기간입니다.
        // 그런 기간은 받을 때마다 창을 지금으로 옮깁니다(길이는 그대로).
        assert!(script.contains("const TIMELINE_LIVE_SLACK_MS = 60 * 1000;"));
        assert!(script.contains("const TIMELINE_MAX_MS = 7 * 24 * 60 * 60 * 1000;"));
        assert!(script.contains("if (pic.slide) pic.slide();"));
        assert!(script.contains("state.timeline.from = iso(from + (now - to));"));
        // 시각 입력은 브라우저 시간대로 읽어 UTC로 보냅니다.
        assert!(
            script.contains(
                "setTimelineRange(localInputToUtc(els.tlFrom.value), state.timeline.to);"
            )
        );
        assert!(
            script.contains(
                "setTimelineRange(state.timeline.from, localInputToUtc(els.tlTo.value));"
            )
        );
        // 그림 속 시각은 UTC이고 안내만 브라우저 시간대입니다.
        assert!(script.contains(
            "'지금까지의 기간입니다. 세션이 바뀌면 저절로 바뀝니다. 그림 속 시각은 UTC입니다.'"
        ));
        assert!(script.contains("'기간은 7일까지이고 시작이 끝보다 앞서야 합니다.'"));
        // 내려받기 링크는 보는 기간과 걸러냄을 따라갑니다.
        assert!(script.contains("'/api/v1/timeline.svg?download=1&' + timelineQuery()"));
    }

    /// CSS 블록의 변수들을 (이름, 값)으로 옮깁니다.
    fn css_variables(block: &str) -> Vec<(String, String)> {
        block
            .split(';')
            .filter_map(|part| part.split_once(':'))
            .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
            .collect()
    }

    #[test]
    fn the_page_colours_and_state_labels_are_the_map_palette() {
        use crate::map::palette::DARK;
        use crate::map::palette::LIGHT;
        use crate::map::palette::STATES;

        // 상태 색과 한국어 이름의 한 곳뿐인 원천은 `map::palette`입니다(Rust). 세션 맵
        // SVG가 거기서 그리므로 페이지가 같은 값을 쓰는지 봅니다. 색을 바꿀 때는
        // `palette.rs`와 이 페이지를 함께 바꿉니다.
        let style = INDEX_HTML
            .split_once("<style>")
            .expect("a style")
            .1
            .split_once("</style>")
            .expect("the style ends")
            .0;
        let light = style
            .split_once(":root {")
            .expect("a light theme")
            .1
            .split_once('}')
            .expect("the block ends")
            .0;
        let dark = style
            .split_once("@media (prefers-color-scheme: dark)")
            .expect("a dark theme")
            .1
            .split_once(":root {")
            .expect("a dark block")
            .1
            .split_once('}')
            .expect("the block ends")
            .0;
        let light = css_variables(light);
        let dark = css_variables(dark);
        /// 블록에서 변수 하나의 값입니다.
        fn value<'a>(vars: &'a [(String, String)], name: &str) -> Option<&'a str> {
            vars.iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        }

        for state in STATES {
            for (theme, vars, expected) in
                [("light", &light, state.light), ("dark", &dark, state.dark)]
            {
                assert_eq!(
                    value(vars, state.css),
                    Some(expected),
                    "{} {}: --{} in the page must be the palette's {expected}",
                    state.key,
                    theme,
                    state.css.trim_start_matches('-')
                );
            }
        }
        // 바탕색도 같습니다. SVG의 틀은 패널 색, 카드는 바탕 색입니다.
        for (page, palette_light, palette_dark) in [
            ("--bg", LIGHT.card, DARK.card),
            ("--panel", LIGHT.frame, DARK.frame),
            ("--line", LIGHT.line, DARK.line),
            ("--text", LIGHT.text, DARK.text),
            ("--dim", LIGHT.dim, DARK.dim),
            ("--focus", LIGHT.focus, DARK.focus),
        ] {
            assert_eq!(value(&light, page), Some(palette_light), "{page}");
            assert_eq!(value(&dark, page), Some(palette_dark), "{page}");
        }

        // 상태 사전(`STATES`)은 같은 낱말을 같은 차례로 씁니다. 차례는 화면의 정렬
        // 순서이자 SVG 범례의 차례입니다.
        let script = script();
        let table = script
            .split_once("const STATES = [")
            .expect("the state table")
            .1
            .split_once("];")
            .expect("the table ends")
            .0;
        let entries: Vec<&str> = table.split('{').skip(1).collect();
        assert_eq!(entries.len(), STATES.len(), "{table}");
        for (entry, state) in entries.iter().zip(STATES) {
            assert!(
                entry.contains(&format!("key: '{}',", state.key)),
                "{} in {entry}",
                state.key
            );
            assert!(
                entry.contains(&format!("label: '{}'", state.label)),
                "{} in {entry}",
                state.key
            );
        }
    }

    #[test]
    fn the_page_styles_unknown_approval_and_ghost_per_the_design() {
        // 2026-12-14 설계 §2: unknown은 사선 무늬(채우기 색 없음), approval은 점멸
        // 배지, ghost는 점선 테두리 + 40% 투명도.
        assert!(INDEX_HTML.contains(".cf-band.s-unknown { fill: url(#cf-hatch); }"));
        assert!(INDEX_HTML.contains(".cf-hatch-line { stroke: var(--unknown);"));
        assert!(INDEX_HTML.contains(
            "repeating-linear-gradient(45deg, var(--unknown) 0 2px, transparent 2px 6px) 1;"
        ));
        // 흐름 그림의 `<defs>`에 무늬가 한 번 정의됩니다.
        assert_eq!(INDEX_HTML.matches("id', 'cf-hatch'").count(), 1);
        // 승인 배지: 진한 amber에 점멸. 움직임을 줄이는 화면에서는 깜빡이지 않습니다.
        assert!(INDEX_HTML.contains(".badge.is-approval { color: var(--approval);"));
        assert!(INDEX_HTML.contains("@media (prefers-reduced-motion: no-preference)"));
        assert!(INDEX_HTML.contains(
            ".badge.is-approval { animation: approval-blink 1.6s ease-in-out infinite; }"
        ));
        assert_eq!(
            INDEX_HTML
                .matches("badgeNode('개입 필요', false, 'is-approval')")
                .count(),
            2
        );
        // 유령 행(2026-12-14 설계 §1): `show=ghosts`로 읽은 행의 `ghost_reason`이
        // 점선·투명도와 사유 배지를 켭니다.
        assert!(INDEX_HTML.contains(".sessions tr.is-ghost { opacity: .4; }"));
        assert!(INDEX_HTML.contains(".sessions tr.is-ghost td.state { border-left-style: dashed;"));
        let script = script();
        assert!(script.contains("if (ghostReason) tr.classList.add('is-ghost');"));
        assert!(script.contains("const GHOST_REASONS = new Map(Object.entries({"));
        assert!(script.contains(
            "badgeNode('유령 · ' + (GHOST_REASONS.get(ghostReason) || ghostReason), false)"
        ));
    }

    // ---- M8 2단계: 토큰 사용량 (목록의 열·상세의 부분·`#/usage` 탭) ----

    #[test]
    fn the_usage_tab_and_the_session_usage_follow_the_spec() {
        let script = script();
        // 보기 전환 탭에 "사용량"이 있고 다른 탭들과 같은 꼴입니다.
        assert!(
            INDEX_HTML.contains("<a id=\"view-usage\" href=\"#/usage\">사용량</a>"),
            "the usage tab"
        );
        assert!(INDEX_HTML.contains(
            "<section id=\"usage-view\" class=\"map\" hidden aria-labelledby=\"usage-title\">"
        ));
        // 조판: 빠른 기간(오늘·7일·30일), 직접 입력, 묶는 기준 다섯, 제공자·기기 선택
        // 상자(선택지는 데이터로 채움), 캐시 읽기 숨기기(기본 꺼짐), 내려받기, 안내 줄,
        // 합계 칸, 그림 자리, 표.
        for id in [
            "usage-bar",
            "usage-title",
            "usage-range-today",
            "usage-range-7d",
            "usage-range-30d",
            "usage-from",
            "usage-to",
            "usage-group",
            "usage-provider",
            "usage-host",
            "usage-hide",
            "usage-download",
            "usage-note",
            "usage-totals",
            "usage-scroll",
            "usage-thead",
            "usage-rows",
            "usage-table-note",
        ] {
            assert!(INDEX_HTML.contains(&format!("id=\"{id}\"")), "#{id}");
        }
        for (id, days, label) in [
            ("usage-range-today", "today", "오늘</button>"),
            ("usage-range-7d", "7", "7일</button>"),
            ("usage-range-30d", "30", "30일</button>"),
        ] {
            assert!(
                INDEX_HTML.contains(&format!(
                    "<button id=\"{id}\" type=\"button\" data-days=\"{days}\" aria-pressed=\"false\">{label}"
                )),
                "{id}"
            );
        }
        // 직접 입력은 타임라인과 같은 뜻의 `datetime-local`입니다.
        assert!(INDEX_HTML.contains("<input id=\"usage-from\" type=\"datetime-local\">"));
        assert!(INDEX_HTML.contains("<input id=\"usage-to\" type=\"datetime-local\">"));
        for (value, label) in [
            ("provider", "제공자"),
            ("model", "모델"),
            ("host", "기기"),
            ("day", "날짜"),
            ("session", "세션 (상위 20)"),
        ] {
            assert!(
                INDEX_HTML.contains(&format!("<option value=\"{value}\">{label}</option>")),
                "the grouping {value}"
            );
        }
        assert!(
            INDEX_HTML.contains(
                "<select id=\"usage-provider\"><option value=\"\">전체</option></select>"
            )
        );
        assert!(
            INDEX_HTML
                .contains("<select id=\"usage-host\"><option value=\"\">전체</option></select>")
        );
        // 숨기기는 기본 꺼짐입니다(`checked`가 없습니다).
        assert!(
            INDEX_HTML.contains("<input type=\"checkbox\" id=\"usage-hide\"> 캐시 읽기 숨기기")
        );
        assert!(
            INDEX_HTML.contains(
                "<a id=\"usage-download\" class=\"btn\" href=\"/api/v1/usage.svg?download=1\" download>SVG 내려받기</a>"
            )
        );
        assert!(
            INDEX_HTML.contains("<p id=\"usage-note\" class=\"map-note\" role=\"status\"></p>")
        );
        assert!(INDEX_HTML.contains("<div id=\"usage-scroll\" class=\"map-scroll\"></div>"));
        // 그림은 줄이지 않고 가로로 스크롤하고, 표는 넓으면 용기 안에서 스크롤합니다.
        assert!(
            INDEX_HTML.contains(".utable td.wrap { white-space: normal; overflow-wrap: anywhere;")
        );
        assert!(INDEX_HTML.contains(".table-scroll { overflow-x: auto;"));

        // 순수 블록 `UsageModel`(숫자 표기·표·합계 칸·주소와 요청의 질의)이 있습니다.
        assert!(script.contains("const UsageModel = (() => {"));
        // 주소 조각은 `#/usage?from=&to=&group=&provider=&host=&hide=1`입니다.
        assert!(script.contains("const isUsage = raw === '/usage' || raw.startsWith('/usage?');"));
        assert!(script.contains(
            "return { name: 'usage', query: raw.startsWith('/usage?') ? raw.slice(7) : '' };"
        ));
        assert!(script.contains("if (target.name === 'usage') {"));
        assert!(script.contains("openUsage(target.query);"));
        assert!(script.contains("closeUsage();"));
        assert!(script.contains("[els.viewFlow, 'flow'], [els.viewUsage, 'usage'],"));
        assert!(script.contains("els.usageView.hidden = name !== 'usage';"));
        // 숨김은 주소에만 남고 표의 요청에는 없습니다.
        assert!(script.contains("const params = new URLSearchParams(usageQuery(state));"));
        assert!(script.contains("if (state.hide) params.set('hide', '1');"));
        assert!(script.contains("return '#/usage?' + params.toString();"));
        assert!(script.contains("params.set('group', state.group);"));
        // 그림의 요청은 기간·걸러내기에 깃발을 더합니다(허브 `http::usage`).
        for flag in [
            "parts.push('hide_cache_read=1');",
            "parts.push('hourly=1');",
            "parts.push('download=1');",
        ] {
            assert!(script.contains(flag), "{flag}");
        }
        assert!(script.contains("const USAGE_SVG_PATH = '/api/v1/usage.svg';"));
        assert!(
            script.contains("fetchJson('/api/v1/usage?' + UsageModel.query(tab)).catch(nothing),")
        );
        // 그림은 맵·타임라인과 같은 글 읽기(`readPicture`)와 같은 넣기(`parseSvg`)를 씁니다.
        assert!(script.contains(".then((response) => readPicture(response))"));
        assert!(script.contains("Promise.resolve({ kind: 'kept' })"));
        // 표와 그림으로 볼 수 있는 기간은 400일까지(허브의 상한)이고 세션으로 묶으면
        // 앞의 20행만 보입니다.
        assert!(script.contains("const MAX_MS = 400 * DAY;"));
        assert!(script.contains("const SESSIONS_SHOWN = 20;"));

        // 목록의 "토큰" 열: 줄임 표기이고 마우스 설명에 내역이 있습니다.
        assert!(INDEX_HTML.contains("<th class=\"num col-tok\">토큰</th>"));
        assert!(script.contains(
            "const tok = el('td', 'num tok' + (usage ? '' : ' is-empty'), UsageModel.cell(usage));"
        ));
        assert!(script.contains("tok.dataset.label = '토큰';"));
        assert!(script.contains("if (usage) tok.title = UsageModel.tip(usage);"));
        // 실시간 `session` 메시지에는 사용량이 없어 마지막으로 읽은 값을 남깁니다.
        assert!(script.contains("if (row.usage === undefined) {"));
        assert!(script.contains(
            "if (known && known.usage) row = Object.assign({}, row, { usage: known.usage });"
        ));

        // 세션 상세의 "사용량" 부분: 모델별 표(제공자 포함)와 그 세션의 그림.
        assert!(
            INDEX_HTML.contains(
                "<section id=\"detail-usage\" class=\"dsec\" aria-labelledby=\"usage-detail-title\" hidden>"
            )
        );
        for id in [
            "usage-detail-title",
            "usage-detail-download",
            "usage-detail-thead",
            "usage-detail-rows",
            "usage-detail-note",
            "usage-detail-scroll",
        ] {
            assert!(INDEX_HTML.contains(&format!("id=\"{id}\"")), "#{id}");
        }
        assert!(INDEX_HTML.contains("<h3 id=\"usage-detail-title\">사용량</h3>"));
        assert!(script.contains("els.detailUsage.hidden = !usageOf;"));
        assert!(script.contains("fillUsageTable(els.detailUsageThead, els.detailUsageRows, UsageModel.detailTable(usageOf));"));
        // 세션 상세 그림은 세션 id만 싣습니다. 기간과 막대 단위(1시간 아니면 하루)는
        // 허브가 그 세션의 처음·마지막 묶음에서 정합니다(`http::usage`의 세션 그림).
        // 페이지가 세션 JSON의 `started_at`으로 정하면 오프라인에서 작업한 뒤 나중에
        // 보낸 세션은 그림이 비게 됩니다.
        assert!(script.contains("params.set('session', String(id));"));
        assert!(
            script
                .contains("return usageFlags(params.toString(), { download: Boolean(download) });")
        );
        assert!(script.contains("USAGE_SVG_PATH + '?' + UsageModel.sessionQuery(detail.id, true)"));
        assert!(script.contains("USAGE_SVG_PATH + '?' + UsageModel.sessionQuery(detail.id),"));
        assert!(
            !script.contains("detailSpan"),
            "the page must not compute the session span"
        );
        assert!(
            !script.contains("usageSpan"),
            "the page must not compute the session span"
        );
        // 모든 글은 글자로만 넣습니다(제공자·모델 이름은 사용자와 모델이 쓴 글입니다).
        assert!(script.contains("const td = el('td', names.join(' '), cell.text);"));
    }

    #[test]
    fn usage_parts_in_the_page_are_the_picture_palette_in_the_same_order() {
        use crate::map::palette::PARTS;

        // 순수 블록 `UsageModel`의 부분 표는 허브 그림(`palette::PARTS`)과 같은 차례·
        // 열쇠·이름이어야 합니다. 차례는 막대를 아래에서 위로 쌓는 차례입니다.
        let at = script()
            .find("const PARTS = [")
            .expect("the usage part table in UsageModel");
        let table = script()[at..].split_once("];").expect("the table ends").0;
        let entries: Vec<&str> = table.split('{').skip(1).collect();
        assert_eq!(entries.len(), PARTS.len(), "{table}");
        for (entry, part) in entries.iter().zip(PARTS) {
            assert!(
                entry.contains(&format!("key: '{}',", part.key)),
                "{} in {entry}",
                part.key
            );
            assert!(
                entry.contains(&format!("label: '{}'", part.label)),
                "{} in {entry}",
                part.key
            );
        }
        // 숨길 수 있는 부분은 캐시 읽기 하나입니다.
        assert!(table.contains("hideable: true"));
        assert_eq!(table.matches("hideable: true").count(), 1);

        // 합계 칸의 색 조각(`.u-k-<부분>`)은 CSS 변수로 팔레트와 같은 색을 씁니다:
        // 입력은 `--waiting`, 캐시 생성은 `--flow-notice`, 캐시 읽기는 `--flow-user`,
        // 출력은 `--flow-assistant`(허브 `palette::PARTS`가 고른 짝과 같습니다).
        let style = INDEX_HTML
            .split_once("<style>")
            .expect("a style")
            .1
            .split_once("</style>")
            .expect("the style ends")
            .0;
        let light = style
            .split_once(":root {")
            .expect("a light theme")
            .1
            .split_once('}')
            .expect("the block ends")
            .0;
        let dark = style
            .split_once("@media (prefers-color-scheme: dark)")
            .expect("a dark theme")
            .1
            .split_once(":root {")
            .expect("a dark block")
            .1
            .split_once('}')
            .expect("the block ends")
            .0;
        let light = css_variables(light);
        let dark = css_variables(dark);
        /// 블록에서 변수 하나의 값입니다.
        fn value<'a>(vars: &'a [(String, String)], name: &str) -> Option<&'a str> {
            vars.iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        }
        for (part, variable) in [
            ("input", "--waiting"),
            ("cache_creation", "--flow-notice"),
            ("cache_read", "--flow-user"),
            ("output", "--flow-assistant"),
        ] {
            let part = crate::map::palette::PARTS
                .iter()
                .find(|entry| entry.key == part)
                .expect("a usage part");
            assert!(
                INDEX_HTML.contains(&format!(".u-k-{} {{ --c: var({variable}); }}", part.key)),
                "{}",
                part.key
            );
            assert_eq!(value(&light, variable), Some(part.light), "{}", part.key);
            assert_eq!(value(&dark, variable), Some(part.dark), "{}", part.key);
        }
    }

    // ---- M9 3단계 A: 하위 실행 접기 (목록·맵·타임라인·흐름·상세) ----

    #[test]
    fn headless_folding_controls_and_detail_sections_are_on_the_page() {
        let script = script();
        for id in [
            "headless-toggle",
            "map-headless",
            "tl-headless",
            "flow-headless",
            "detail-children",
            "detail-children-list",
            "detail-children-note",
        ] {
            assert!(INDEX_HTML.contains(&format!("id=\"{id}\"")), "#{id}");
        }
        for label in [
            "임시 실행 모두 보기",
            "하위 실행",
            "백그라운드 실행",
            "상위 세션: ",
        ] {
            assert!(INDEX_HTML.contains(label), "{label:?} is missing");
        }
        assert!(script.contains("params.set('headless', 'all')"));
        assert!(script.contains("'/api/v1/sessions?all=1&parent='"));
        assert!(script.contains("aria-expanded"));
    }

    // ---- M9 3단계 B: 세션 사이 메시지 경로 (흐름 화살표·맵 선·상세 "다른 세션" 세로줄) ----

    #[test]
    fn message_paths_are_on_the_flow_the_map_and_the_session_detail() {
        let script = script();
        // 구조 맵의 "메시지 경로" 체크박스는 기본 켜짐이고 꺼두면 주소에 `links=0`으로 남습니다.
        assert!(INDEX_HTML.contains(
            "<label class=\"map-at toggle\"><input type=\"checkbox\" id=\"map-links\" checked> 메시지 경로</label>"
        ));
        assert!(script.contains("mapLinks: $('map-links')"));
        assert!(script.contains("if (!state.mapLinks) params.set('links', '0');"));
        assert!(script.contains("state.mapLinks = params.get('links') !== '0';"));

        // 흐름: `session_message` 항목은 표식이 아니라 링크(`links`)로 넣고 같은 `link_id`는
        // 덮어씁니다. 화면 밖 보낸 쪽은 맨 위 "다른 세션" 띠에서 출발합니다.
        assert!(script.contains("'tool', 'subagent_start', 'subagent_stop', 'session_message',"));
        assert!(script.contains("if (kind === 'session_message') {"));
        assert!(script.contains("function flowApplyLink(model, raw) {"));
        assert!(script.contains("label: '다른 세션',"));
        assert!(INDEX_HTML.contains(".cf-msg-arrow.is-fresh { opacity: .95; }"));
        assert!(INDEX_HTML.contains(".cf-msg-arrow.is-dashed .cf-msg-path { stroke: var(--dim);"));
        assert!(INDEX_HTML.contains(".cf-other-label { fill: var(--dim);"));
        // 설명: `보낸 → 받은 · 시각`과 짝짓기 한계.
        assert!(script.contains("tip += '\\n시각으로 짐작함'"));
        assert!(script.contains("tip += '\\n보낸 세션을 모름'"));

        // 세션 상세: "다른 세션" 세로줄(X)과 받은(`msg_in`)·보낸(`msg_out`) 메시지 행. 상대
        // 제목은 상세 화면으로 가는 링크이고 mermaid 글은 seqSafe를 거칩니다.
        assert!(script.contains("msg_in: '다른 세션에서 받은 메시지',"));
        assert!(script.contains("msg_out: '다른 세션으로 보낸 메시지',"));
        assert!(script.contains("const OTHER_LABEL = '다른 세션';"));
        assert!(script.contains("href: row.peer ? '#/s/' + encodeURIComponent(row.peer) : '',"));
        assert!(script.contains("svgEl('a', 'cs-peer-link')"));
        assert!(INDEX_HTML.contains(".cs-k-msg_in, .cs-k-msg_out { --c: var(--waiting); }"));
        assert!(INDEX_HTML.contains(".cs-peer-link .cs-label { fill: var(--focus); }"));
        assert!(INDEX_HTML.contains(".cs-life-other { stroke-dasharray: 4 3; }"));
        // 보낸 메시지(이 세션이 보낸 것)는 링크로만 알 수 있어 `/api/v1/links?session=`로 읽습니다.
        assert!(script.contains("fetchJson('/api/v1/links?' + params.toString())"));
        assert!(script.contains("params.set('session', detail.id);"));
        assert!(script.contains("const LINK_MATCH_MS = 60 * 1000;"));

        // 이벤트 목록의 세션 사이 메시지 행: "← 보낸 세션"·"→ 받는 세션"과 상대 세션 링크.
        assert!(script.contains("cross.dir === 'in' ? '← ' : '→ '"));
        assert!(script.contains("cell.appendChild(linkNode('ev-link',"));
        assert!(
            INDEX_HTML.contains(".ev .ev-link { color: var(--focus); text-decoration: none; }")
        );
    }
}
