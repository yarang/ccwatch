//! 세션 사이 메시지 경로 (M9 1단계, docs/tasks/m9.md §1): 머리글 해석과 보낸 세션 짝짓기.
//!
//! `activity`·`usage`·`map`과 같은 나눔입니다. 이 모듈의 함수는 모두 **순수 함수**라 DB나
//! HTTP를 모릅니다. 저장소 조회와 쓰기는 [`crate::store::links`]에, 끝점은
//! [`crate::http::links`]에 있습니다.
//!
//! - [`parse_header`]: `UserPromptSubmit`의 `prompt_excerpt` 앞부분에 붙은
//!   `<cross-session-message …>` 여는 태그만 읽습니다. 본문은 절대 읽지 않습니다.
//! - [`match_sender`]: 4단계 규칙(`name+tool` → `name` → `tool` → `none`)으로 보낸 세션을
//!   찾습니다. 받는 세션 자신은 후보에서 제외합니다.
//! - [`LinksResponse`]·[`LinkRow`]: `GET /api/v1/links` 응답의 모양입니다.
//! - [`SessionMessageMeta`]: `GET /api/v1/activity`와 SSE `activity`에 싣는 `session_message`
//!   항목의 추가 필드입니다.
//!
//! **개인정보 경계.** 이 모듈은 머리글의 속성(`from`·`from-name`·`from-mode`)과 세션·기기
//! 식별자·표시 이름만 다룹니다. 메시지 본문은 어떤 경로에서도 저장하거나 내보내지 않습니다.

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::filter::truncate_chars;
use serde::Serialize;
use time::Duration;

use crate::map::id8;
use crate::map::session_title;

/// 머리글 각 속성 값의 최대 길이입니다(유니코드 스칼라 값 개수).
pub const MAX_ATTR_CHARS: usize = 200;

/// 1번 규칙(`name+tool`)의 시간 창입니다(받은 시각 전 60초).
pub const NAME_TOOL_WINDOW: Duration = Duration::seconds(60);

/// 2번 규칙(`name`)의 활동 확인 창입니다(받은 시각 전 24시간).
pub const NAME_ACTIVITY_WINDOW: Duration = Duration::hours(24);

/// 3번 규칙(`tool`)의 시간 창입니다(받은 시각 전 10초).
pub const TOOL_WINDOW: Duration = Duration::seconds(10);

/// `GET /api/v1/links`의 기본 기간입니다(최근 24시간).
pub const DEFAULT_RANGE: Duration = Duration::hours(24);

/// `GET /api/v1/links`의 최대 기간입니다(7일). 넘으면 400 `range_too_long`입니다.
pub const MAX_RANGE: Duration = Duration::days(7);

/// `GET /api/v1/links`가 한 번에 돌려주는 최대 행 수입니다. 넘으면 `truncated = true`입니다.
pub const LINKS_MAX: usize = 5_000;

/// `<cross-session-message …>` 여는 태그에서 뽑은 속성입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    /// `from` 속성입니다(필수, 제어 문자 제거·공백 정리·200자 상한).
    pub from: String,
    /// `from-name` 속성입니다. 없거나 비어 있으면 `None`입니다.
    pub from_name: Option<String>,
    /// `from-mode` 속성입니다. 없거나 비어 있으면 `None`입니다.
    pub from_mode: Option<String>,
}

/// 보낸 쪽의 종류입니다(`session_links.sender_kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SenderKind {
    /// ccwatch가 아는 세션과 짝지어졌습니다.
    Session,
    /// 같은 기기 쪽 외부 노드(`from`이 `local_`로 시작하거나 그 밖의 미지 형식).
    Local,
    /// 원격·브리지 외부 노드(`from`이 `bridge:`로 시작).
    Bridge,
}

impl SenderKind {
    /// DB 열에 저장하는 문자열입니다.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Local => "local",
            Self::Bridge => "bridge",
        }
    }

    /// DB 열의 문자열을 되읽습니다.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "session" => Some(Self::Session),
            "local" => Some(Self::Local),
            "bridge" => Some(Self::Bridge),
            _ => None,
        }
    }
}

/// 어떤 규칙으로 보낸 세션을 찾았는지입니다(`session_links.matched_by`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum MatchedBy {
    /// 1번 규칙: `name == from-name`이고 60초 안에 `SendMessage` `PreToolUse` 있음.
    #[serde(rename = "name+tool")]
    NameTool,
    /// 2번 규칙: `name == from-name`인 세션이 24시간 활동 기준 하나뿐임.
    #[serde(rename = "name")]
    Name,
    /// 3번 규칙: 기기 무관하게 10초 안에 `SendMessage` `PreToolUse`를 낸 세션이 하나뿐임.
    #[serde(rename = "tool")]
    Tool,
    /// 4번 규칙: 못 찾음(외부 노드).
    #[serde(rename = "none")]
    None,
}

impl MatchedBy {
    /// DB 열에 저장하는 문자열입니다.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NameTool => "name+tool",
            Self::Name => "name",
            Self::Tool => "tool",
            Self::None => "none",
        }
    }

    /// DB 열의 문자열을 되읽습니다.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "name+tool" => Some(Self::NameTool),
            "name" => Some(Self::Name),
            "tool" => Some(Self::Tool),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    /// 늦게 도착한 보낸 쪽 `SendMessage`로 기존 매칭(`old`)을 갱신(격상)해야 하는지입니다.
    ///
    /// 기존이 `none`이면 1번(`name+tool`)이나 3번(`tool`)으로 격상하고, 기존이 `name`이면
    /// 1번(`name+tool`)으로만 격상합니다. 2번(`name`)을 약한 3번(`tool`)으로 내리지 않습니다.
    pub const fn is_late_upgrade_from(self, old: Self) -> bool {
        match old {
            Self::None => matches!(self, Self::NameTool | Self::Tool),
            Self::Name => matches!(self, Self::NameTool),
            Self::NameTool | Self::Tool => false,
        }
    }

    /// 매칭 신뢰도 순위입니다(`name+tool` > `name` > `tool` > `none`).
    ///
    /// 구조 맵에서 같은 두 끝점 사이의 여러 링크를 한 엣지로 묶을 때 가장 강한 규칙
    /// (`best_matched_by`)을 고르는 데 씁니다.
    pub const fn strength(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Tool => 1,
            Self::Name => 2,
            Self::NameTool => 3,
        }
    }

    /// 두 규칙 가운데 신뢰도가 더 높은 쪽을 돌려줍니다.
    pub const fn stronger(self, other: Self) -> Self {
        if self.strength() >= other.strength() {
            self
        } else {
            other
        }
    }
}

/// 짝짓기 후보 세션 하나입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SenderCandidate {
    /// 후보 세션 id입니다.
    pub session_id: String,
    /// 후보 세션의 `sessions.name`입니다.
    pub name: Option<String>,
    /// 받은 시각 이전(포함)의 가장 최근 활동 시각입니다(2번 규칙의 24시간 확인용).
    pub last_activity_at: Option<Timestamp>,
    /// 받은 시각 이전(포함)의 가장 최근 `SendMessage` `PreToolUse` 시각입니다(1·3번 규칙용).
    pub last_send_message_at: Option<Timestamp>,
}

/// 짝짓기 결과입니다. `session_links` 한 행에 저장할 값들입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkMatch {
    /// 찾은 보낸 세션 id입니다. 외부 노드면 `None`입니다.
    pub sender_session: Option<String>,
    /// 화면에 보일 보낸 쪽 이름입니다.
    pub sender_label: String,
    /// 보낸 쪽 종류입니다(`session`·`local`·`bridge`).
    pub sender_kind: SenderKind,
    /// 머리글의 `from` 값입니다(같은 외부 보낸 이를 묶는 데 씁니다).
    pub sender_ref: String,
    /// 적용된 규칙입니다.
    pub matched_by: MatchedBy,
}

/// 활동 항목(`kind = "session_message"`)에 붙는 링크 정보입니다.
///
/// `GET /api/v1/activity`와 SSE `activity` 둘 다 이 필드를 그대로 싣습니다. 늦게 도착한
/// 보낸 쪽으로 링크가 격상되면 **같은 `link_id`**로 새 `session_message` SSE 항목을 다시
/// 보내 클라이언트가 교체할 수 있게 합니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMessageMeta {
    /// `session_links.id`입니다. 격상 시 같은 id로 재발행됩니다.
    pub link_id: i64,
    /// 받는 세션 id입니다(`ActivityItem.session_id`와 같습니다).
    pub receiver_session: String,
    /// 보낸 세션 id입니다. 외부 노드면 `None`입니다.
    pub sender_session: Option<String>,
    /// 보낸 쪽 표시 이름입니다.
    pub sender_label: String,
    /// 보낸 쪽 종류입니다.
    pub sender_kind: SenderKind,
    /// 적용된 규칙입니다.
    pub matched_by: MatchedBy,
}

/// `GET /api/v1/links`의 한 행입니다(최신 것부터).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinkRow {
    /// `session_links.id`입니다.
    pub id: i64,
    /// 받은 메시지의 이벤트 시각입니다.
    pub ts: Timestamp,
    /// 받는 세션 id입니다.
    pub receiver_session: String,
    /// 받는 세션의 표시 이름입니다(세션 행이 있으면 채움, 프롬프트 본문은 쓰지 않음).
    pub receiver_name: Option<String>,
    /// 받는 세션의 기기 이름입니다(알 수 있을 때).
    pub receiver_host: Option<String>,
    /// 보낸 세션 id입니다(외부 노드면 `null`).
    pub sender_session: Option<String>,
    /// 보낸 세션의 표시 이름입니다(세션 행이 있으면 채움, 프롬프트 본문은 쓰지 않음).
    pub sender_name: Option<String>,
    /// 보낸 세션의 기기 이름입니다(알 수 있을 때).
    pub sender_host: Option<String>,
    /// 보낸 쪽 표시 이름표입니다.
    pub sender_label: String,
    /// 보낸 쪽 종류입니다(`session`·`local`·`bridge`).
    pub sender_kind: SenderKind,
    /// 머리글의 `from` 값입니다(외부 노드 묶기용).
    pub sender_ref: String,
    /// 적용된 규칙입니다(`name+tool`·`name`·`tool`·`none`).
    pub matched_by: MatchedBy,
}

/// `GET /api/v1/links`의 응답 본문입니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinksResponse {
    /// 조회 시작 시각입니다(포함).
    pub from: Timestamp,
    /// 조회 끝 시각입니다(포함).
    pub to: Timestamp,
    /// 응답을 만든 허브 시각입니다.
    pub server_time: Timestamp,
    /// 최신 것부터 최대 [`LINKS_MAX`]개입니다.
    pub links: Vec<LinkRow>,
    /// [`LINKS_MAX`]개를 넘어 오래된 행을 덜어냈으면 참입니다.
    pub truncated: bool,
}

/// 세션 행이 있을 때 표시 이름을 정합니다(이름 → `프로젝트 · id8` → `id8`).
///
/// `last_prompt_excerpt`는 의도적으로 넘기지 않습니다. 교차 세션 메시지를 받은 직후의
/// `last_prompt_excerpt`에는 원문 태그와 본문 앞부분이 들어 있으므로 링크 API나
/// `session_message` 제목에 절대 섞이지 않게 하기 위해서입니다.
pub fn session_display_name(session_id: &str, name: Option<&str>, project: Option<&str>) -> String {
    session_title(name, None, project, &id8(session_id))
}

/// 외부 노드의 종류를 `from` 접두사로 정합니다.
///
/// `bridge:`로 시작하면 [`SenderKind::Bridge`], `local_`이나 그 밖은 [`SenderKind::Local`]입니다.
pub fn external_sender_kind(from: &str) -> SenderKind {
    if from.starts_with("bridge:") {
        SenderKind::Bridge
    } else {
        SenderKind::Local
    }
}

/// `prompt_excerpt` 앞부분의 `<cross-session-message …>` 여는 태그만 해석합니다.
///
/// - 앞의 여는 태그만 읽고 닫는 `>`를 만나는 즉시 멈춥니다(본문은 절대 읽지 않음).
/// - 속성 순서는 무관하고, 모르는 속성은 문법만 확인한 뒤 무시합니다.
/// - XML 따옴표(`"` 또는 `'`)와 5개 기본 엔티티(`&quot; &amp; &lt; &gt; &apos;`)를
///   한 번의 순회로 풀어 냅니다(`&amp;quot;`는 `&quot;`로 남음).
/// - 값은 제어 문자를 제거하고 앞뒤 공백을 뗀 뒤 [`MAX_ATTR_CHARS`](200자)에서 자릅니다.
/// - 잘린 태그, 닫는 `>` 없음, 잘못된 속성 문법, 중복 속성, `from` 누락·빈 값은 모두
///   `None`입니다.
pub fn parse_header(excerpt: &str) -> Option<Header> {
    let trimmed = excerpt.trim_start();
    let rest = trimmed.strip_prefix("<cross-session-message")?;
    let bytes = rest.as_bytes();
    // 태그 이름 직후에는 반드시 ASCII 공백이 와야 합니다(`>`만 있거나 `-other`로 이어지면 거절).
    if bytes.first().is_none_or(|b| !b.is_ascii_whitespace()) {
        return None;
    }

    let mut pos = 0;
    let mut from: Option<String> = None;
    let mut from_name: Option<String> = None;
    let mut from_mode: Option<String> = None;
    let mut seen_attrs: Vec<&str> = Vec::new();

    loop {
        pos = skip_ascii_ws(bytes, pos);
        let &ch = bytes.get(pos)?;
        if ch == b'>' {
            // 여는 태그가 닫혔습니다. 본문은 읽지 않고 여기서 끝냅니다.
            break;
        }
        // 속성 이름: [A-Za-z_][A-Za-z0-9_-]*
        let name_start = pos;
        if !(ch.is_ascii_alphabetic() || ch == b'_') {
            return None;
        }
        pos += 1;
        while let Some(&b) = bytes.get(pos) {
            if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                pos += 1;
            } else {
                break;
            }
        }
        let attr_name = &rest[name_start..pos];
        if seen_attrs.contains(&attr_name) {
            return None;
        }
        seen_attrs.push(attr_name);

        pos = skip_ascii_ws(bytes, pos);
        if bytes.get(pos) != Some(&b'=') {
            return None;
        }
        pos += 1;
        pos = skip_ascii_ws(bytes, pos);

        let quote = match bytes.get(pos) {
            Some(&b'"') => b'"',
            Some(&b'\'') => b'\'',
            _ => return None,
        };
        pos += 1;
        let val_start = pos;
        while let Some(&b) = bytes.get(pos) {
            if b == quote {
                break;
            }
            pos += 1;
        }
        // 닫는 따옴표가 없으면 잘린 태그입니다.
        if bytes.get(pos) != Some(&quote) {
            return None;
        }
        let raw_value = &rest[val_start..pos];
        pos += 1;

        // 닫는 따옴표 뒤에는 반드시 공백 또는 `>`가 와야 합니다.
        match bytes.get(pos) {
            Some(&b) if b == b'>' || b.is_ascii_whitespace() => {}
            _ => return None,
        }

        match attr_name {
            "from" => from = clean_attr_value(raw_value),
            "from-name" => from_name = clean_attr_value(raw_value),
            "from-mode" => from_mode = clean_attr_value(raw_value),
            _ => {}
        }
    }

    let from = from?;
    Some(Header {
        from,
        from_name,
        from_mode,
    })
}

fn skip_ascii_ws(bytes: &[u8], mut pos: usize) -> usize {
    while let Some(&b) = bytes.get(pos) {
        if b.is_ascii_whitespace() {
            pos += 1;
        } else {
            break;
        }
    }
    pos
}

/// XML 엔티티를 한 번의 순회로 풀고, 제어 문자를 빼고 앞뒤 공백을 정리한 뒤 200자에서
/// 자릅니다. 결과가 비면 `None`입니다.
fn clean_attr_value(raw: &str) -> Option<String> {
    let unescaped = unescape_xml(raw);
    let no_ctrl: String = unescaped.chars().filter(|c| !c.is_control()).collect();
    let trimmed = no_ctrl.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(truncate_chars(trimmed, MAX_ATTR_CHARS).to_owned())
}

/// XML 5개 기본 엔티티(`&quot; &amp; &lt; &gt; &apos;`)를 한 번의 순회로 풉니다.
///
/// 한 번만 훑으므로 `&amp;quot;`는 `&quot;`가 되고 `"`로 이중 해석되지 않습니다.
/// 알 수 없는 `&…` 시퀀스는 글자 그대로 둡니다.
fn unescape_xml(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let tail = &rest[amp..];
        if let Some(after) = tail.strip_prefix("&quot;") {
            out.push('"');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("&amp;") {
            out.push('&');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("&lt;") {
            out.push('<');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("&gt;") {
            out.push('>');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("&apos;") {
            out.push('\'');
            rest = after;
        } else {
            out.push('&');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

/// 4단계 규칙(m9.md §1)으로 보낸 세션을 찾습니다.
///
/// 1. `name == from-name`이고 `[rx_ts - 60s, rx_ts]`에 `SendMessage` `PreToolUse`가 있는
///    후보 가운데 가장 가까운 것(동률이면 `session_id` 오름차순) → `name+tool`.
/// 2. `name == from-name`이고 `[rx_ts - 24h, rx_ts]`에 활동이 있는 후보가 **하나뿐**이면
///    → `name`.
/// 3. 기기 무관하게 `[rx_ts - 10s, rx_ts]`에 `SendMessage` `PreToolUse`가 있는 후보가
///    **하나뿐**이면 → `tool`.
/// 4. 그 밖은 외부 노드(`local` 또는 `bridge`, `sender_session = None`) → `none`.
///
/// 받는 세션(`receiver_session`) 자신은 모든 규칙에서 후보가 될 수 없습니다.
pub fn match_sender(
    receiver_session: &str,
    rx_ts: Timestamp,
    header: &Header,
    candidates: &[SenderCandidate],
) -> LinkMatch {
    let within = |at: Option<Timestamp>, window: Duration| -> Option<Timestamp> {
        let at = at?;
        if at > rx_ts {
            return None;
        }
        let earliest = rx_ts.checked_sub(window)?;
        (at >= earliest).then_some(at)
    };

    // 규칙 1: `name == from-name` + 60초 안 `SendMessage` → 가장 가까운 것.
    if let Some(from_name) = header.from_name.as_deref() {
        let mut best: Option<(Timestamp, &SenderCandidate)> = None;
        for cand in candidates {
            if cand.session_id == receiver_session {
                continue;
            }
            if cand.name.as_deref() != Some(from_name) {
                continue;
            }
            let Some(sent_at) = within(cand.last_send_message_at, NAME_TOOL_WINDOW) else {
                continue;
            };
            let better = match best {
                None => true,
                Some((best_at, best_cand)) => {
                    sent_at > best_at
                        || (sent_at == best_at && cand.session_id < best_cand.session_id)
                }
            };
            if better {
                best = Some((sent_at, cand));
            }
        }
        if let Some((_, winner)) = best {
            return LinkMatch {
                sender_session: Some(winner.session_id.clone()),
                sender_label: from_name.to_owned(),
                sender_kind: SenderKind::Session,
                sender_ref: header.from.clone(),
                matched_by: MatchedBy::NameTool,
            };
        }

        // 규칙 2: `name == from-name` + 24시간 안 활동이 있는 세션이 정확히 하나.
        let mut unique: Option<&SenderCandidate> = None;
        let mut count = 0usize;
        for cand in candidates {
            if cand.session_id == receiver_session {
                continue;
            }
            if cand.name.as_deref() != Some(from_name) {
                continue;
            }
            if within(cand.last_activity_at, NAME_ACTIVITY_WINDOW).is_some() {
                unique = Some(cand);
                count += 1;
            }
        }
        if count == 1
            && let Some(winner) = unique
        {
            return LinkMatch {
                sender_session: Some(winner.session_id.clone()),
                sender_label: from_name.to_owned(),
                sender_kind: SenderKind::Session,
                sender_ref: header.from.clone(),
                matched_by: MatchedBy::Name,
            };
        }
    }

    // 규칙 3: 10초 안 `SendMessage` `PreToolUse`를 낸 세션이 정확히 하나(기기 무관).
    let mut unique_tool: Option<&SenderCandidate> = None;
    let mut tool_count = 0usize;
    for cand in candidates {
        if cand.session_id == receiver_session {
            continue;
        }
        if within(cand.last_send_message_at, TOOL_WINDOW).is_some() {
            unique_tool = Some(cand);
            tool_count += 1;
        }
    }
    if tool_count == 1
        && let Some(winner) = unique_tool
    {
        let label = header
            .from_name
            .clone()
            .or_else(|| winner.name.clone())
            .unwrap_or_else(|| header.from.clone());
        return LinkMatch {
            sender_session: Some(winner.session_id.clone()),
            sender_label: label,
            sender_kind: SenderKind::Session,
            sender_ref: header.from.clone(),
            matched_by: MatchedBy::Tool,
        };
    }

    // 규칙 4: 외부 노드.
    LinkMatch {
        sender_session: None,
        sender_label: header
            .from_name
            .clone()
            .unwrap_or_else(|| header.from.clone()),
        sender_kind: external_sender_kind(&header.from),
        sender_ref: header.from.clone(),
        matched_by: MatchedBy::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_764_891_283; // 2025-12-04T23:34:43Z

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid")
    }

    fn at_ms(secs: i64, millis: i64) -> Timestamp {
        at(secs)
            .checked_add(Duration::milliseconds(millis))
            .expect("valid")
    }

    fn candidate(
        id: &str,
        name: Option<&str>,
        activity: Option<Timestamp>,
        send_at: Option<Timestamp>,
    ) -> SenderCandidate {
        SenderCandidate {
            session_id: id.to_owned(),
            name: name.map(str::to_owned),
            last_activity_at: activity,
            last_send_message_at: send_at,
        }
    }

    #[test]
    fn parses_both_real_header_shapes() {
        let local = concat!(
            r#"<cross-session-message from="local_0d7126b0-83db-4635-bc50-42cae9a87c2f" "#,
            r#"from-name="project-a 설계 문서 정리">"#,
            "\n여기는 본문입니다. 읽으면 안 됩니다."
        );
        assert_eq!(
            parse_header(local),
            Some(Header {
                from: "local_0d7126b0-83db-4635-bc50-42cae9a87c2f".to_owned(),
                from_name: Some("project-a 설계 문서 정리".to_owned()),
                from_mode: None,
            })
        );

        let bridge = concat!(
            r#"<cross-session-message from="bridge:session_011i11gvFme6sFrDcePmc4Lh" "#,
            r#"from-name="서버 및 개발 환경 설정" from-mode="prompting">"#,
            "\n비밀 본문"
        );
        assert_eq!(
            parse_header(bridge),
            Some(Header {
                from: "bridge:session_011i11gvFme6sFrDcePmc4Lh".to_owned(),
                from_name: Some("서버 및 개발 환경 설정".to_owned()),
                from_mode: Some("prompting".to_owned()),
            })
        );
    }

    #[test]
    fn attributes_can_appear_in_any_order_and_unknown_ones_are_ignored() {
        let reordered = r#"<cross-session-message extra="ignored" from-mode="prompting" from-name='제목' x_1="ok" from="local_abc">"#;
        assert_eq!(
            parse_header(reordered),
            Some(Header {
                from: "local_abc".to_owned(),
                from_name: Some("제목".to_owned()),
                from_mode: Some("prompting".to_owned()),
            })
        );
        // `from-name`이 없어도 `from`만 있으면 유효합니다.
        let minimal = r#"<cross-session-message from="local_only">"#;
        assert_eq!(
            parse_header(minimal),
            Some(Header {
                from: "local_only".to_owned(),
                from_name: None,
                from_mode: None,
            })
        );
    }

    #[test]
    fn unescapes_xml_entities_in_a_single_pass_and_cleans_values() {
        let escaped = r#"<cross-session-message from="local_1" from-name="  &quot;A &amp; B&quot; &lt;C&gt; &apos;D&apos; &amp;quot;  ">"#;
        assert_eq!(
            parse_header(escaped),
            Some(Header {
                from: "local_1".to_owned(),
                from_name: Some(r#""A & B" <C> 'D' &quot;"#.to_owned()),
                from_mode: None,
            })
        );

        // 제어 문자 제거·공백 정리·200자 상한.
        let long_name = "가".repeat(250);
        let with_ctrl = format!(
            "<cross-session-message from=\" \x00local_2\x07\t \" from-name=\"\x01{long_name}\x1f\" from-mode=\"\n\r\">"
        );
        let parsed = parse_header(&with_ctrl).expect("valid");
        assert_eq!(parsed.from, "local_2");
        assert_eq!(parsed.from_name.as_deref(), Some("가".repeat(200).as_str()));
        assert_eq!(parsed.from_mode, None);

        // 알 수 없는 `&`는 글자 그대로 둡니다.
        let bare_amp = r#"<cross-session-message from="local_3" from-name="R&D &unknown;">"#;
        assert_eq!(
            parse_header(bare_amp).and_then(|h| h.from_name),
            Some("R&D &unknown;".to_owned())
        );
    }

    #[test]
    fn cut_or_malformed_headers_return_none() {
        for bad in [
            "",
            "일반 프롬프트입니다",
            r#"앞에 글 <cross-session-message from="local_1" from-name="A">"#,
            r#"<cross-session-message-extra from="local_1">"#,
            "<cross-session-message>",
            r#"<cross-session-message from="local_1" from-name="잘려서 닫는 따옴표가 없"#,
            r#"<cross-session-message from="local_1" from-name="꺾쇠가 없음""#,
            r#"<cross-session-message from-name="from이 없음">"#,
            r#"<cross-session-message from="   ">"#,
            "<cross-session-message from=\"\x00\n\">",
            r#"<cross-session-message from=local_1>"#,
            r#"<cross-session-message from="local_1"from-name="공백없음">"#,
            r#"<cross-session-message from="local_1" from="local_2">"#,
            r#"<cross-session-message from="local_1" />"#,
        ] {
            assert_eq!(parse_header(bad), None, "should reject: {bad:?}");
        }
    }

    #[test]
    fn handles_injection_like_values_and_never_reads_body() {
        // 이스케이프된 `"><script>`는 일반 텍스트 값으로 해석됩니다.
        let escaped_inj = concat!(
            r#"<cross-session-message from="local_1" "#,
            r#"from-name="&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt;">"#,
            "\nbody from=\"evil\" from-name=\"evil\""
        );
        let parsed = parse_header(escaped_inj).expect("valid escaped");
        assert_eq!(
            parsed.from_name.as_deref(),
            Some(r#""><script>alert(1)</script>"#)
        );

        // 따옴표 안의 날 `><script>`는 태그를 닫지 않고 값으로 들어갑니다.
        let raw_gt =
            r#"<cross-session-message from="local_1" from-name="><script>alert(1)</script>">"#;
        let parsed = parse_header(raw_gt).expect("valid inside quotes");
        assert_eq!(
            parsed.from_name.as_deref(),
            Some("><script>alert(1)</script>")
        );

        // 따옴표 탈출 `"><script>`: 빈 from-name에서 태그가 닫히고 `<script>`는 본문으로 무시됩니다.
        let breakout =
            r#"<cross-session-message from="local_1" from-name=""><script>alert(1)</script>">"#;
        let parsed = parse_header(breakout).expect("tag closed before body");
        assert_eq!(parsed.from, "local_1");
        assert_eq!(parsed.from_name, None);

        // 본문에 깨진 태그나 다른 속성이 있어도 읽지 않습니다.
        let dirty_body = "<cross-session-message from=\"local_1\" from-name=\"정상\">\n<cross-session-message from=\"evil\"";
        let parsed = parse_header(dirty_body).expect("body ignored");
        assert_eq!(parsed.from, "local_1");
        assert_eq!(parsed.from_name.as_deref(), Some("정상"));
    }

    #[test]
    fn matcher_rule_1_picks_nearest_name_and_tool_within_60s() {
        let rx = at_ms(T0, 371);
        let header = Header {
            from: "local_app".to_owned(),
            from_name: Some("시스템 분석 및 진행 파일 검토".to_owned()),
            from_mode: None,
        };
        let candidates = vec![
            // 받는 세션 자신은 더 가까워도 제외됩니다.
            candidate(
                "rx-self",
                Some("시스템 분석 및 진행 파일 검토"),
                Some(at_ms(T0, 350)),
                Some(at_ms(T0, 350)),
            ),
            // 61초 전은 창 밖입니다.
            candidate(
                "too-old",
                Some("시스템 분석 및 진행 파일 검토"),
                Some(at(T0 - 61)),
                Some(at(T0 - 61)),
            ),
            // 40초 전 후보.
            candidate(
                "farther",
                Some("시스템 분석 및 진행 파일 검토"),
                Some(at(T0 - 40)),
                Some(at(T0 - 40)),
            ),
            // 0.184초 전 후보(가장 가까움).
            candidate(
                "448742ec",
                Some("시스템 분석 및 진행 파일 검토"),
                Some(at_ms(T0, 187)),
                Some(at_ms(T0, 187)),
            ),
            // 미래 시각은 제외됩니다.
            candidate(
                "future",
                Some("시스템 분석 및 진행 파일 검토"),
                Some(at(T0 + 5)),
                Some(at(T0 + 5)),
            ),
        ];
        let matched = match_sender("rx-self", rx, &header, &candidates);
        assert_eq!(matched.sender_session.as_deref(), Some("448742ec"));
        assert_eq!(matched.sender_kind, SenderKind::Session);
        assert_eq!(matched.matched_by, MatchedBy::NameTool);
        assert_eq!(matched.sender_label, "시스템 분석 및 진행 파일 검토");
        assert_eq!(matched.sender_ref, "local_app");

        // 정확히 60초 전도 포함됩니다.
        let boundary = vec![candidate(
            "edge60",
            Some("시스템 분석 및 진행 파일 검토"),
            Some(rx.checked_sub(Duration::seconds(60)).expect("sub")),
            Some(rx.checked_sub(Duration::seconds(60)).expect("sub")),
        )];
        let matched = match_sender("rx-self", rx, &header, &boundary);
        assert_eq!(matched.sender_session.as_deref(), Some("edge60"));
        assert_eq!(matched.matched_by, MatchedBy::NameTool);
    }

    #[test]
    fn matcher_rule_2_requires_unique_name_active_within_24h() {
        let rx = at(T0);
        let header = Header {
            from: "local_app".to_owned(),
            from_name: Some("작업 세션".to_owned()),
            from_mode: None,
        };

        // 24시간 안에 활동한 유일한 세션 → name.
        let one = vec![
            candidate("rx-self", Some("작업 세션"), Some(at(T0 - 10)), None),
            candidate("stale", Some("작업 세션"), Some(at(T0 - 86_401)), None),
            candidate("active", Some("작업 세션"), Some(at(T0 - 86_400)), None),
        ];
        let matched = match_sender("rx-self", rx, &header, &one);
        assert_eq!(matched.sender_session.as_deref(), Some("active"));
        assert_eq!(matched.matched_by, MatchedBy::Name);
        assert_eq!(matched.sender_kind, SenderKind::Session);

        // 같은 이름의 활성 세션이 둘이면 모호하므로 규칙 2 실패 → 규칙 4(none).
        let two = vec![
            candidate("a", Some("작업 세션"), Some(at(T0 - 100)), None),
            candidate("b", Some("작업 세션"), Some(at(T0 - 200)), None),
        ];
        let matched = match_sender("rx-self", rx, &header, &two);
        assert_eq!(matched.sender_session, None);
        assert_eq!(matched.matched_by, MatchedBy::None);
        assert_eq!(matched.sender_kind, SenderKind::Local);

        // 24시간 초과(1초 밖)면 규칙 2 실패.
        let old = vec![candidate(
            "old",
            Some("작업 세션"),
            Some(at(T0 - 86_401)),
            None,
        )];
        let matched = match_sender("rx-self", rx, &header, &old);
        assert_eq!(matched.matched_by, MatchedBy::None);
    }

    #[test]
    fn matcher_rule_3_requires_unique_send_message_within_10s() {
        let rx = at(T0);
        let header = Header {
            from: "local_app".to_owned(),
            from_name: Some("이름이 다름".to_owned()),
            from_mode: None,
        };

        // 10초 안 SendMessage가 유일함 → tool (이름이 달라도).
        let one = vec![
            candidate("rx-self", None, Some(at(T0 - 1)), Some(at(T0 - 1))),
            candidate("far", Some("딴이름"), Some(at(T0 - 11)), Some(at(T0 - 11))),
            candidate(
                "sender-mac-c",
                Some("mac-c 세션"),
                Some(at(T0 - 10)),
                Some(at(T0 - 10)),
            ),
        ];
        let matched = match_sender("rx-self", rx, &header, &one);
        assert_eq!(matched.sender_session.as_deref(), Some("sender-mac-c"));
        assert_eq!(matched.matched_by, MatchedBy::Tool);
        assert_eq!(matched.sender_kind, SenderKind::Session);
        assert_eq!(matched.sender_label, "이름이 다름");

        // 10초 안에 둘이 보냈으면 모호하므로 규칙 3 실패 → none.
        let two = vec![
            candidate("s1", Some("A"), Some(at(T0 - 2)), Some(at(T0 - 2))),
            candidate("s2", Some("B"), Some(at(T0 - 3)), Some(at(T0 - 3))),
        ];
        let matched = match_sender("rx-self", rx, &header, &two);
        assert_eq!(matched.sender_session, None);
        assert_eq!(matched.matched_by, MatchedBy::None);
    }

    #[test]
    fn matcher_rule_4_classifies_external_nodes() {
        let rx = at(T0);
        for (from, expected_kind) in [
            ("local_0d7126b0", SenderKind::Local),
            ("bridge:session_011i11", SenderKind::Bridge),
            ("unknown_prefix", SenderKind::Local),
        ] {
            let header = Header {
                from: from.to_owned(),
                from_name: Some("원격 세션".to_owned()),
                from_mode: Some("prompting".to_owned()),
            };
            let matched = match_sender("rx", rx, &header, &[]);
            assert_eq!(matched.sender_session, None);
            assert_eq!(matched.sender_kind, expected_kind, "{from}");
            assert_eq!(matched.sender_label, "원격 세션");
            assert_eq!(matched.sender_ref, from);
            assert_eq!(matched.matched_by, MatchedBy::None);
        }

        // `from-name`이 없으면 `from`을 표시 이름으로 씁니다.
        let bare = Header {
            from: "bridge:session_xyz".to_owned(),
            from_name: None,
            from_mode: None,
        };
        let matched = match_sender("rx", rx, &bare, &[]);
        assert_eq!(matched.sender_label, "bridge:session_xyz");
        assert_eq!(matched.sender_kind, SenderKind::Bridge);
    }

    #[test]
    fn late_upgrade_predicate_never_downgrades() {
        assert!(MatchedBy::NameTool.is_late_upgrade_from(MatchedBy::None));
        assert!(MatchedBy::Tool.is_late_upgrade_from(MatchedBy::None));
        assert!(!MatchedBy::Name.is_late_upgrade_from(MatchedBy::None));
        assert!(!MatchedBy::None.is_late_upgrade_from(MatchedBy::None));

        assert!(MatchedBy::NameTool.is_late_upgrade_from(MatchedBy::Name));
        assert!(!MatchedBy::Tool.is_late_upgrade_from(MatchedBy::Name));
        assert!(!MatchedBy::Name.is_late_upgrade_from(MatchedBy::Name));
        assert!(!MatchedBy::None.is_late_upgrade_from(MatchedBy::Name));

        assert!(!MatchedBy::NameTool.is_late_upgrade_from(MatchedBy::NameTool));
        assert!(!MatchedBy::NameTool.is_late_upgrade_from(MatchedBy::Tool));
    }
}
