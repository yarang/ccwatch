//! Mattermost로 보내는 응답 글 (docs/tasks/m5.md §3·§4, docs/tasks/m5-2.md §4,
//! docs/tasks/m5-4.md §2, docs/tasks/m6.md §4).
//!
//! 세션 행(`sessions_json`이 돌려주는 JSON), 시점의 구조([`crate::map::Snapshot`])와
//! 원격 조작을 마크다운으로 바꿉니다. 어느 함수도 저장소나 네트워크를 모릅니다.
//! `now`는 호출자가 넘깁니다.
//!
//! - [`escape`]: 세션에서 온 글과 사용자 입력을 표·글에 넣기 전에 이스케이프합니다.
//! - [`table`]: 세션 행을 표의 데이터 행으로 바꿉니다. `ls`와 고정 상태 글이 같은
//!   표를 쓰는 곳입니다.
//! - [`mattermost_order`]: Mattermost 글의 행 순서입니다(`needs_approval` → `working` →
//!   `starting` → 나머지는 `sessions_json` 순서). `ls`와 고정 상태 글이 같은 순서를
//!   씁니다.
//! - [`list`]: `ls`의 표입니다.
//! - [`detail`]: `show`의 키-값 목록입니다.
//! - [`elapsed`]: 지속 시간 표기입니다.
//! - [`map`]: `/ccw map`의 기기별 요약입니다(M6 4단계). 구조 맵과 같은 모델에서 상태별
//!   개수를 세어 글로 옮깁니다.
//! - [`status_post`]: 채널에 고정해 두는 "현재 세션" 글입니다(M5 2단계).
//! - [`find_by_id`]·[`dialog_introduction`]·[`action_requested`]: Mattermost 버튼·대화상자가
//!   쓰는 글입니다(M5 3단계 docs/tasks/m5-3.md).
//!
//! # 하위 실행 접기 (M9 2단계, docs/tasks/m9.md §2)
//!
//! `ls`·고정 상태 글·`map`은 임시 실행(`kind = "headless"`, `claude -p`)을 자기 줄로
//! 세지 않습니다([`fold`]). 다른 Claude Code 세션의 Bash 도구가 수십 개씩 띄웠다
//! 끝내는 실행이라, 줄로 세면 정작 봐야 할 대화형 세션이 밀리기 때문입니다.
//!
//! - 부모 세션(`parent_session_id`)의 줄이 같은 글에 있는 임시 실행은 그 줄의
//!   ` +N`으로만 셉니다. N은 그 줄에 접힌 **살아 있는** 하위 실행의 수입니다.
//!   임시 실행이 다시 임시 실행을 띄웠으면 손자도 자기 줄을 가진 가장 가까운 조상의
//!   줄에 셉니다.
//! - 부모의 줄이 없는 임시 실행(부모를 모르거나, 끝난 세션을 뺀 글에서 부모가 이미
//!   끝난 경우)은 맨 뒤 한 줄 `백그라운드 실행 N개`로 셉니다.
//! - 임시 실행이 하나도 없으면 글은 접기 전과 글자 하나까지 같습니다. 머리줄의 세션
//!   수와 상태별 개수는 바꾸지 않습니다. 세션을 세는 것이지 줄을 세는 것이 아니기
//!   때문입니다. `map`에서는 기기 줄의 상태별 개수가 곧 줄이라, 거기서는 뺍니다.
//! - `/ccw show`·`kill`·`resume`은 모든 세션을 그대로 찾습니다. 접는 것은 목록
//!   글뿐입니다.
//!
//! # 시각 (M5 4단계 §2)
//!
//! 시각이 들어가는 함수는 시간대(`jiff::tz::TimeZone`)를 받아 그 시간대의 벽시계로
//! 적습니다. `/ccw show`는 명령을 친 사용자, 고정 상태 글은 `allowed_user_ids`의 첫
//! 사용자의 시간대입니다. 어느 사용자의 시간대인지는 부르는 쪽이 정합니다
//! ([`super::timezone`]). 시간대 표기는 약어(`KST`)이고, 약어가 숫자뿐이거나 없는
//! 시간대는 오프셋(`(+09:00)`)입니다. 지속 시간(`12분`)은 상대값이라 시간대와 무관합니다.
//!
//! # 이스케이프 (§4)
//!
//! 프롬프트·프로젝트·cwd·이름·모델·도구는 기기가 보낸 글 그대로입니다. 채널에
//! 멘션을 치거나 링크를 심거나 표를 깨는 데 쓰이지 못하게 표에 넣기 전에
//! 이스케이프합니다. 개행·CR·탭은 공백으로, 남은 제어 문자는 지우고, `|`는 `\|`로,
//! `` ` ``는 `'`로 바꾸며 `*` `_` `~` `[` `]` `<` `>` `#` `@` 앞에 `\`를 놓습니다.
//! 자를 때는 `char` 단위입니다.
//!
//! 백슬래시(`\`)도 `\\`로 이스케이프합니다. 명세의 목록에는 없지만, 그대로 두면
//! 다른 이스케이프를 되돌릴 수 있습니다. `\@channel`처럼 앞에 이미 백슬래시가 든
//! 입력이 `\\@channel`이 되는데, 앞의 `\\`는 글자 `\`로 풀리고 뒤의 `@channel`은
//! 멘션으로 남습니다. 표의 `\|`도 같은 방식으로 셀 구분자를 되살립니다. 백슬래시를
//! 먼저 이스케이프해야 뒤의 이스케이프가 늘 온전한 쌍으로 남습니다.

use std::collections::HashMap;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::filter::truncate_chars;
use ccwatch_core::wire::ActionKind;
use ccwatch_core::wire::OperatorAction;
use ccwatch_core::wire::short_id;
use jiff::civil::DateTime;
use jiff::tz::Offset;
use jiff::tz::TimeZone;
use jiff::tz::TimeZoneOffsetInfo;
use serde_json::Value;

use crate::map::HostGroup;
use crate::map::SessionCard;
use crate::map::Snapshot;
use crate::map::snapshot::HostStatus;
use crate::store::SessionKind;

/// `ls`의 표에 넣는 최대 행 수입니다(§3.1).
pub(crate) const TABLE_ROWS: usize = 30;

/// 표의 열 이름 줄과 구분 줄입니다. `ls`(§3.1)와 고정 상태 글(M5 2단계 §4)이 같은
/// 표를 씁니다.
const TABLE_HEAD: &str =
    "| 상태 | 기기 | 프로젝트 | id | 마지막 프롬프트 | 지속 |\n|---|---|---|---|---|---|\n";

/// 고정 상태 글의 표에 넣는 최대 행 수입니다(M5 2단계 §4).
pub(crate) const STATUS_ROWS: usize = 40;

/// 고정 상태 글 전체의 길이 상한입니다(글자 수, M5 2단계 §4). Mattermost가 받는 글의
/// 상한(16,383글자)보다 여유 있게 둡니다.
pub(crate) const STATUS_MAX_CHARS: usize = 16_000;

/// 고정 상태 글의 마지막 줄입니다.
const STATUS_FOOTER: &str = "_`/ccw ls`·`/ccw show <id>`로 자세히 볼 수 있습니다._";

/// 고정 상태 글에 표를 넣을 행이 없을 때 표 대신 적는 글입니다.
const STATUS_EMPTY: &str = "진행 중인 세션이 없습니다.";

/// 붙을 부모 줄이 없는 임시 실행을 한 줄로 세는 머리말입니다(M9 2단계). 뒤에
/// 개수가 옵니다: `백그라운드 실행 3개`.
const BACKGROUND_LINE: &str = "백그라운드 실행";

/// 화면 상태와 표기입니다 (§3.1). 목록의 순서가 목록 정렬이자 고정 상태 글의 요약
/// 줄 순서입니다. 목록에 없는 상태는 `unknown`과 같이 보입니다.
const STATE_LABELS: [(&str, &str); 9] = [
    ("needs_approval", "⏳ 승인 대기"),
    ("errored", "❗ 오류"),
    ("dead", "💀 죽음"),
    ("working", "🔵 작업 중"),
    ("waiting_input", "💬 입력 대기"),
    ("idle", "💤 유휴"),
    ("starting", "🟢 시작"),
    ("unknown", "❔ 모름"),
    ("ended", "⚪ 종료"),
];

/// [`STATE_LABELS`]에서 `unknown`의 위치입니다. 모르는 상태가 세이는 곳입니다.
const UNKNOWN_STATE: usize = 7;

/// 표의 마지막 프롬프트 열의 길이입니다(글자 수).
const PROMPT_CHARS: usize = 30;

/// 상세의 마지막 프롬프트 길이입니다(글자 수).
const DETAIL_PROMPT_CHARS: usize = 100;

/// 상세에 보이는 최근 원격 조작의 건수입니다.
const DETAIL_ACTIONS: usize = 3;

/// 사용자 입력(모르는 명령의 낱말)을 되돌려 쓸 때의 길이입니다(글자 수).
const WORD_CHARS: usize = 40;

/// `show` 접두사의 길이 범위입니다(§3.2).
const PREFIX_MIN: usize = 4;
const PREFIX_MAX: usize = 36;

/// 겹치는 접두사의 후보를 보이는 최대 개수입니다.
const CANDIDATES: usize = 5;

/// 값이 없을 때 쓰는 표기입니다.
const NONE: &str = "-";

/// `/ccw map` 머리 줄에 적는 범위입니다 (docs/tasks/m6.md §1.3·§4). `GET /api/v1/map`의
/// 기본 포함 규칙 그대로입니다.
const MAP_SCOPE: &str = "끝난 세션과 24시간 넘게 죽은 세션 제외";

/// 구조 맵에 기기가 하나도 없을 때 적는 글입니다. 구조 맵 SVG의 빈 상태 글
/// ([`crate::map::svg::EMPTY_TEXT`])과 같은 낱말에 마침표를 붙인 것입니다(`ls`의
/// "없습니다" 글과 같습니다).
const MAP_EMPTY: &str = "표시할 세션이 없습니다.";

/// `/ccw map`에서 세션이 하나도 없는 기기의 줄에 적는 글입니다.
const MAP_NO_SESSIONS: &str = "세션 없음";

/// `/ccw map`에서 끊긴 기기의 이름 뒤에 붙는 표시입니다.
const MAP_OFFLINE: &str = "(오프라인)";

/// `/ccw map`이 링크로 거는 웹 UI의 화면들입니다: (화면에 보이는 글, 기본 주소 뒤에 오는
/// 조각 `#/<이름>`의 이름). 차례대로 적습니다.
const MAP_LINKS_HEAD: &str = "웹 화면: ";
const MAP_SCREENS: [(&str, &str); 2] = [("구조 맵", "map"), ("타임라인", "timeline")];

/// `/ccw map`이 건 링크의 기본 주소가 설정되지 않았을 때 링크 대신 적는 한 줄입니다.
/// 어느 설정 키인지는 인라인 코드로 적어 마크다운이 되지 않게 합니다.
const MAP_NO_LINKS: &str = "웹 화면 주소(`[mattermost.actions] hub_url` 또는 \
    `[dist] public_url`)가 설정되지 않아 링크를 걸지 않습니다.";

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// 사용법입니다. `help`와 모르는 명령에 씁니다.
const USAGE: &str = "**사용법** (`/ccw …`)\n\
- `ls` — 끝나지 않은 세션 목록\n\
- `ls all` — 끝난 세션까지 모두\n\
- `show <접두사>` — 세션 상세 (id 앞 4자 이상)\n\
- `map` — 기기별 상태 개수와 웹 화면의 구조 맵·타임라인 링크\n\
- `kill <id8>` — 살아 있는 세션의 `claude` 프로세스를 끝냅니다 (id 앞 8자)\n\
- `resume <id8>` — 죽었거나 끝난 세션을 다시 엽니다 (id 앞 8자)";

// ---- 이스케이프 (§4) ----

/// 표·글에 넣을 수 없는 글자를 이스케이프합니다 (§4).
///
/// - 공백 글자(개행·CR·탭과 유니코드 줄바꿈까지)는 한 칸 공백으로 두고, 남은
///   제어 문자는 지웁니다.
/// - `\`는 `\\`로, `|`는 `\|`로, `` ` ``는 `'`로 바꾸고 `*` `_` `~` `[` `]` `<` `>`
///   `#` `@` 앞에 `\`를 놓습니다.
pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            c if c.is_whitespace() => out.push(' '),
            c if c.is_control() => {}
            '\\' => out.push_str("\\\\"),
            '|' => out.push_str("\\|"),
            '`' => out.push('\''),
            '*' | '_' | '~' | '[' | ']' | '<' | '>' | '#' | '@' => {
                out.push('\\');
                out.push(c);
            }
            other => out.push(other),
        }
    }
    out
}

/// 끝에 이어진 백슬래시의 개수입니다.
fn trailing_backslashes(text: &str) -> usize {
    text.len() - text.trim_end_matches('\\').len()
}

/// 이스케이프한 글에서 `max`글자에 해당하는 앞부분입니다.
///
/// 자른 끝이 홀수 개의 `\`로 끝나면 마지막 `\`는 이스케이프 쌍의 반쪽입니다. 그대로
/// 두면 뒤에 오는 `…`나 표의 `|`를 이스케이프해 셀 구분자가 사라지므로 한 글자를
/// 더 뗍니다. `max`는 1 이상입니다.
fn cut(escaped: &str, max: usize) -> &str {
    debug_assert!(max >= 1, "cut needs a limit of at least one character");
    let cut = truncate_chars(escaped, max);
    if trailing_backslashes(cut) % 2 == 1 {
        truncate_chars(escaped, max - 1)
    } else {
        cut
    }
}

/// 한 줄로 만들고 이스케이프한 뒤 `max`글자로 자릅니다. 잘랐으면 `…`를 붙입니다.
fn clip(text: &str, max: usize) -> String {
    let escaped = escape(text);
    if escaped.chars().count() <= max {
        return escaped;
    }
    format!("{}…", cut(&escaped, max))
}

/// 사용자 입력을 응답에 되돌려 쓸 때 씁니다: 이스케이프한 뒤 [`WORD_CHARS`]글자로
/// 자릅니다 (§3).
fn echo(input: &str) -> String {
    cut(&escape(input), WORD_CHARS).to_owned()
}

// ---- 지속 시간 (§3.1) ----

/// `since`부터 `now`까지를 읽기 쉬운 한국어로 씁니다: `59초`, `12분`, `3시간 5분`,
/// `2일 4시간`.
///
/// 가장 큰 두 단위까지 쓰고 나머지는 버립니다. 0인 작은 단위는 적지 않습니다
/// (`1시간`, `1일`). `since`가 `now`보다 뒤면(시계가 어긋난 저장 상태) `0초`입니다.
pub(crate) fn elapsed(since: Timestamp, now: Timestamp) -> String {
    let secs = now
        .unix_timestamp()
        .saturating_sub(since.unix_timestamp())
        .max(0);
    if secs < MINUTE {
        format!("{secs}초")
    } else if secs < HOUR {
        format!("{}분", secs / MINUTE)
    } else if secs < DAY {
        match (secs % HOUR) / MINUTE {
            0 => format!("{}시간", secs / HOUR),
            minutes => format!("{}시간 {minutes}분", secs / HOUR),
        }
    } else {
        match (secs % DAY) / HOUR {
            0 => format!("{}일", secs / DAY),
            hours => format!("{}일 {hours}시간", secs / DAY),
        }
    }
}

// ---- 시각 (M5 4단계 §2) ----

/// RFC 3339 시각을 `zone` 시간대로 씁니다: `2026-12-09 15:12:33 KST`. 읽을 수 없으면
/// `-`입니다.
fn clock(value: &str, zone: &TimeZone) -> String {
    Timestamp::parse(value)
        .map(|at| clock_at(at, zone))
        .unwrap_or_else(|_| NONE.to_owned())
}

/// 시각을 `zone` 시간대로 씁니다: `2026-12-09 15:12:33 KST`.
///
/// 벽시계는 시간대의 규칙(여름 시간 포함)대로 바꾸고, 시간대는 약어(`KST`)로 적습니다.
/// 약어가 숫자뿐이거나 없는 시간대는 `(+09:00)`처럼 오프셋으로 적습니다. 허브가 도는
/// 기기의 시간대는 쓰지 않습니다. 시간대는 읽는 사람의 것이어야 하기 때문입니다
/// (M5 4단계 §4).
fn clock_at(at: Timestamp, zone: &TimeZone) -> String {
    zoned(at, zone, true).unwrap_or_else(|| NONE.to_owned())
}

/// `at`을 `zone`의 벽시계와 시간대 표기로 씁니다. `seconds`가 거짓이면 분까지만
/// 씁니다(`2026-12-09 15:10 KST`). 시각이 표현할 수 없는 범위면 `None`입니다.
///
/// 순간에서 벽시계로 가는 길은 모호하지 않습니다. 한 순간에는 벽시계가 하나입니다.
/// 모호한 것은 거꾸로(벽시계 → 순간)이고, 여기서는 쓰지 않습니다.
fn zoned(at: Timestamp, zone: &TimeZone, seconds: bool) -> Option<String> {
    let instant = jiff::Timestamp::from_second(at.unix_timestamp()).ok()?;
    let info = zone.to_offset_info(instant);
    let wall_clock = wall_clock(info.offset().to_datetime(instant), seconds);
    Some(format!("{wall_clock} {}", zone_label(&info)))
}

/// 벽시계를 `2026-12-09 15:12:33`으로 씁니다(날짜와 시각 사이는 공백). `seconds`가
/// 거짓이면 분까지만입니다.
fn wall_clock(at: DateTime, seconds: bool) -> String {
    let mut out = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        at.year(),
        at.month(),
        at.day(),
        at.hour(),
        at.minute()
    );
    if seconds {
        out.push_str(&format!(":{:02}", at.second()));
    }
    out
}

/// 시간대 표기입니다 (M5 4단계 §2). 약어가 글로 읽히면 약어(`KST`), 숫자뿐이거나 없으면
/// `(+09:00)`입니다.
///
/// tzdb에는 글자 없이 숫자와 부호만 남은 약어도 있습니다. `Etc/GMT-9`의 `+09`가
/// 그렇습니다. 고정 오프셋 시간대의 약어는 오프셋 그대로입니다.
fn zone_label(info: &TimeZoneOffsetInfo<'_>) -> String {
    match info.abbreviation() {
        short if is_word(short) => short.to_owned(),
        _ => format!("({})", offset_text(info.offset())),
    }
}

/// 약어를 그대로 적어도 되는지입니다. 영문 글자가 하나 이상 있고 영숫자와 `+`·`-`로만
/// 된 약어입니다. 빈 약어와 숫자뿐인 약어는 거짓입니다.
///
/// 약어는 시스템 tzdb에서 온 것이라 글 그대로 적어도 됩니다. 다만 모양을 제한해 표를
/// 깨거나 멘션이 되는 글이 들어가지 않게 합니다.
fn is_word(abbreviation: &str) -> bool {
    abbreviation.bytes().any(|b| b.is_ascii_alphabetic())
        && abbreviation
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-'))
}

/// 오프셋을 `+09:00`·`-05:00` 꼴로 씁니다. 초 단위까지 있는 오프셋은 분까지만 씁니다.
fn offset_text(offset: Offset) -> String {
    let minutes = offset.seconds() / 60;
    format!(
        "{}{:02}:{:02}",
        if minutes < 0 { '-' } else { '+' },
        minutes.unsigned_abs() / 60,
        minutes.unsigned_abs() % 60
    )
}

// ---- 세션 행에서 읽기 ----

/// 행의 글자 열입니다. 없거나 비어 있으면 `None`입니다.
fn column<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row[key].as_str().filter(|value| !value.is_empty())
}

/// 세션 행의 시각 열로부터 지속을 씁니다. 열이 없거나 읽을 수 없으면 `None`입니다.
fn duration(row: &Value, now: Timestamp) -> Option<String> {
    let since = Timestamp::parse(column(row, "state_since")?).ok()?;
    Some(elapsed(since, now))
}

/// 세션 행의 `session_id`입니다. 없으면 빈 글입니다.
fn session_id(row: &Value) -> &str {
    row["session_id"].as_str().unwrap_or_default()
}

/// 행의 화면 상태(`display_state`)입니다. 없으면 빈 글입니다.
fn display_state(row: &Value) -> &str {
    row["display_state"].as_str().unwrap_or_default()
}

/// [`STATE_LABELS`]에서 상태의 위치입니다. 모르는 상태는 `unknown`의 위치입니다.
fn state_index(state: &str) -> usize {
    STATE_LABELS
        .iter()
        .position(|(name, _)| *name == state)
        .unwrap_or(UNKNOWN_STATE)
}

/// 화면 상태의 표기입니다 (§3.1). 모르는 상태는 `unknown`과 같이 보입니다.
fn state_label(state: &str) -> &'static str {
    STATE_LABELS[state_index(state)].1
}

/// 확인한 `dead`·`errored` 세션인지입니다(M2 §2). 상태 칸의 `(확인함)`과 고정 상태 글의
/// 표에서 빼는 판정이 같은 규칙을 씁니다. 다른 상태는 `acked`여도 해당하지 않습니다.
fn acknowledged(row: &Value) -> bool {
    matches!(display_state(row), "dead" | "errored") && row["acked"].as_bool().unwrap_or(false)
}

/// 임시 실행(`kind = "headless"`)인지입니다(M9 2단계). `kind`가 없는 행은 대화형으로
/// 봅니다.
fn is_headless(row: &Value) -> bool {
    row["kind"].as_str() == Some(SessionKind::Headless.as_str())
}

/// 살아 있는 세션인지입니다: 끝나지도 죽지도 않았습니다. ` +N`은 살아 있는 하위 실행만
/// 셉니다.
fn is_live(row: &Value) -> bool {
    live_state(display_state(row))
}

fn live_state(state: &str) -> bool {
    !matches!(state, "ended" | "dead")
}

/// 행의 부모 세션 id(`parent_session_id`)입니다. 없으면 `None`입니다.
fn parent_id(row: &Value) -> Option<&str> {
    column(row, "parent_session_id")
}

// ---- 하위 실행 접기 (M9 2단계) ----

/// 보일 자격이 있는 행 하나가 글에서 차지하는 자리입니다([`fold`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target<'a> {
    /// 자기 줄을 갖습니다.
    Line,
    /// 조상 세션의 줄에 ` +N`으로만 셉니다.
    Plus(&'a str),
    /// 붙을 줄이 없어 맨 뒤 `백그라운드 실행 N개`에만 셉니다.
    Background,
}

/// [`fold`]의 결과입니다.
#[derive(Debug, Default)]
pub(crate) struct Folded<'a> {
    /// 자기 줄을 갖는 행과 그 줄에 붙는 살아 있는 하위 실행의 수입니다. 들어온 차례
    /// 그대로입니다.
    pub(crate) lines: Vec<(&'a Value, usize)>,
    /// `백그라운드 실행 N개`로 세는 하위 실행의 수입니다.
    pub(crate) background: usize,
    /// 행마다 그 자리입니다.
    targets: HashMap<&'a str, Target<'a>>,
}

/// 보일 자격이 있는 세션 행에서 임시 실행을 접습니다(M9 2단계).
///
/// `rows`는 그 글에 들어갈 수 있는 행입니다(`ls`의 목록, 고정 상태 글에서는 확인한
/// 죽음·오류를 뺀 것). 그중 어느 행을 자기 줄로 세고 어느 행을 다른 줄에 접을지
/// 정합니다. `ls`와 고정 상태 글이 같은 규칙을 씁니다.
///
/// - 대화형 세션은 자기 줄을 갖습니다([`Target::Line`]).
/// - 부모 세션의 줄이 `rows`에 있는 임시 실행은 그 줄에 접힙니다([`Target::Plus`]).
///   부모도 임시 실행이면(임시 실행이 다시 임시 실행을 띄운 경우) 그 위로 올라가
///   자기 줄을 갖는 가장 가까운 조상의 줄에 접습니다.
/// - 그 밖의 임시 실행은 부모를 모르거나 부모의 줄이 이 글에 없는(끝난 세션을 뺀
///   목록, 확인한 죽음) 것으로, 한 줄로 셉니다([`Target::Background`]).
///
/// **살아 있는 세션이 글에서 빠지는 일은 없습니다.** 자기 줄을 갖거나, 어느 줄의
/// ` +N`에 들어가거나, `백그라운드 실행`에 들어갑니다.
fn fold<'a>(rows: &[&'a Value]) -> Folded<'a> {
    let by_id: HashMap<&str, &Value> = rows.iter().map(|row| (session_id(row), *row)).collect();
    let mut targets: HashMap<&str, Target> = HashMap::with_capacity(rows.len());
    for row in rows {
        let target = if !is_headless(row) {
            Target::Line
        } else {
            // 부모를 따라 올라가 자기 줄을 갖는 조상을 찾습니다. 사슬에 순환이 있어도
            // (저장소가 막지만) 행 수만큼만 올라가고 `Background`로 끝납니다.
            let mut current: &Value = row;
            let mut target = Target::Background;
            for _ in 0..=rows.len() {
                let Some(parent_row) = parent_id(current).and_then(|parent| by_id.get(parent))
                else {
                    break;
                };
                if !is_headless(parent_row) {
                    target = Target::Plus(session_id(parent_row));
                    break;
                }
                current = parent_row;
            }
            target
        };
        targets.insert(session_id(row), target);
    }
    let mut plus: HashMap<&str, usize> = HashMap::new();
    let mut background = 0;
    for row in rows {
        match targets[session_id(row)] {
            Target::Plus(parent) if is_live(row) => *plus.entry(parent).or_default() += 1,
            Target::Background => background += 1,
            _ => {}
        }
    }
    let lines = rows
        .iter()
        .filter(|row| targets[session_id(row)] == Target::Line)
        .map(|row| (*row, plus.get(session_id(row)).copied().unwrap_or(0)))
        .collect();
    Folded {
        lines,
        background,
        targets,
    }
}

/// 상태 칸입니다 (§3.1). 상태 표기 뒤에 ` +N`(그 줄에 접힌 살아 있는 하위 실행의 수,
/// M9 2단계)를 붙이고, 확인한 `dead`·`errored`에는 ` (확인함)`을 붙이고, 진행 중인
/// 원격 조작이 있으면 끝에 ` · kill 중`을 붙입니다. `plus`가 0이면 ` +N`은 없습니다.
fn state_cell_with_plus(row: &Value, plus: usize) -> String {
    let mut out = state_label(display_state(row)).to_owned();
    if plus > 0 {
        out.push_str(&format!(" +{plus}"));
    }
    if acknowledged(row) {
        out.push_str(" (확인함)");
    }
    if let Some(kind) = column(&row["pending_action"], "kind") {
        out.push_str(&format!(" · {} 중", escape(kind)));
    }
    out
}

/// [`state_cell_with_plus`]에서 하위 실행을 접지 않은 모양입니다(`show`의 상태 줄).
fn state_cell(row: &Value) -> String {
    state_cell_with_plus(row, 0)
}

/// 세션 id의 앞 8자를 인라인 코드로 씁니다.
fn id_code(session_id: &str) -> String {
    format!("`{}`", escape(short_id(session_id)))
}

/// 프로젝트입니다: `project`, 없으면 `cwd`의 마지막 경로 조각, 둘 다 없으면 `-`.
fn project(row: &Value) -> String {
    if let Some(project) = column(row, "project").filter(|project| !project.trim().is_empty()) {
        return escape(project);
    }
    column(row, "cwd")
        .map(|cwd| cwd.trim_end_matches('/'))
        .and_then(|cwd| cwd.rsplit('/').next())
        .filter(|last| !last.is_empty())
        .map_or_else(|| NONE.to_owned(), escape)
}

/// 마지막 프롬프트입니다. 한 줄로 만들어 `max`글자로 자릅니다. 없으면 `None`입니다.
fn prompt(row: &Value, max: usize) -> Option<String> {
    column(row, "last_prompt_excerpt").map(|prompt| clip(prompt, max))
}

/// 원격 조작 상태의 한국어 표기입니다. 모르는 상태는 그 글자를 그대로 보입니다.
fn status_label(status: &str) -> String {
    match status {
        "pending" => "대기".to_owned(),
        "delivered" => "전달됨".to_owned(),
        "succeeded" => "성공".to_owned(),
        "rejected" => "거절됨".to_owned(),
        "failed" => "실패".to_owned(),
        "expired" => "만료".to_owned(),
        other => escape(other),
    }
}

// ---- 명령별 응답 (§3) ----

/// 빈 값·`help`의 응답입니다: 사용법.
pub(crate) fn help() -> String {
    USAGE.to_owned()
}

/// 모르는 명령의 응답입니다: 모르는 명령이라는 글과 사용법. 적은 낱말은
/// 이스케이프해서 되돌려 씁니다.
pub(crate) fn unknown(word: &str) -> String {
    format!("모르는 명령입니다: {}\n\n{USAGE}", echo(word))
}

/// 허용되지 않은 사용자에게 보이는 글입니다 (§2).
pub(crate) fn not_allowed() -> String {
    "이 명령을 쓸 권한이 없습니다.".to_owned()
}

/// 세션 하나를 찾은 결과입니다 (§3.2·§3.3).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Match<'a> {
    /// 정확히 하나입니다.
    One(&'a Value),
    /// 없습니다.
    None,
    /// 여럿입니다. 맞는 세션들의 id입니다(앞의 몇 개만).
    Many(Vec<&'a str>),
}

/// `show`의 접두사가 쓸 수 있는 모양인지 검사합니다: 4~36자의 `[0-9a-f-]`.
pub(crate) fn check_prefix(prefix: &str) -> bool {
    (PREFIX_MIN..=PREFIX_MAX).contains(&prefix.chars().count())
        && prefix
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c) || c == '-')
}

/// 모든 세션(`all`을 넘긴 `sessions_json`의 행) 가운데 `session_id`가 `prefix`로
/// 시작하는 것을 찾습니다. 순서는 `sessions_json`이 준 그대로입니다.
pub(crate) fn find_by_prefix<'a>(rows: &'a [Value], prefix: &str) -> Match<'a> {
    find(rows, |row| session_id(row).starts_with(prefix))
}

/// 모든 세션 가운데 `short_id(session_id)`가 `id8`과 글자까지 같은 것을 찾습니다
/// (§3.3). 인자를 적는 일이 곧 웹 화면의 "앞 8자 입력" 확인입니다.
pub(crate) fn find_by_id8<'a>(rows: &'a [Value], id8: &str) -> Match<'a> {
    find(rows, |row| short_id(session_id(row)) == id8)
}

/// 조건에 맞는 행이 정확히 하나인지 봅니다. 여럿이면 그 id를 [`CANDIDATES`]개까지
/// 모으고 멈춥니다. "여럿"임을 알고 후보를 보이기에 충분한 수입니다.
fn find<'a>(rows: &'a [Value], matches: impl Fn(&Value) -> bool) -> Match<'a> {
    let mut found = rows.iter().filter(|row| matches(row));
    let Some(first) = found.next() else {
        return Match::None;
    };
    let rest: Vec<&str> = found.take(CANDIDATES - 1).map(session_id).collect();
    if rest.is_empty() {
        Match::One(first)
    } else {
        Match::Many(std::iter::once(session_id(first)).chain(rest).collect())
    }
}

/// `show <접두사>`의 접두사가 쓸 수 없을 때의 안내입니다.
pub(crate) fn prefix_hint() -> String {
    "세션 id 앞부분(4자 이상)을 적어 주세요.".to_owned()
}

/// 대상 세션이 없을 때의 글입니다.
pub(crate) fn no_session() -> String {
    "그런 세션이 없습니다.".to_owned()
}

/// 접두사가 여러 세션과 맞을 때의 글입니다 (§3.2). 후보를 최대 [`CANDIDATES`]개
/// 보입니다. `ids`는 그 세션들의 id입니다.
pub(crate) fn ambiguous_prefix(ids: &[&str]) -> String {
    let candidates = ids
        .iter()
        .take(CANDIDATES)
        .map(|id| id_code(id))
        .collect::<Vec<_>>()
        .join(", ");
    format!("여러 세션이 맞습니다: {candidates} … 더 길게 적어 주세요.")
}

/// id 앞 8자가 같은 세션이 여럿일 때의 글입니다 (§3.3).
pub(crate) fn ambiguous_id8() -> String {
    "id 앞 8자가 같은 세션이 여러 개입니다. 웹 화면에서 해 주세요.".to_owned()
}

/// Mattermost 글에 넣을 세션 행의 순서입니다: `needs_approval` 먼저, 그다음
/// `working`, `starting`, 나머지는 `sessions_json`이 준 순서 그대로입니다.
///
/// `/ccw ls`(§3.1)와 고정 상태 글(M5 2단계 §4)이 같은 순서를 씁니다. 승인을
/// 기다리는 세션과 지금 일하는 세션이 표 위쪽에 보이게 하려는 것입니다. 안정 정렬이라
/// 묶음 안에서는 들어온 순서가 남습니다. 저장소의 정렬(`Store::sessions_json`, 웹
/// 화면의 순서)은 바뀌지 않습니다. 두 글 모두 이 순서를 적용한 뒤에 행 수를 세므로
/// `needs_approval`·`working`·`starting` 행이 상한에 먼저 잘리지 않습니다.
fn mattermost_order(rows: &[Value]) -> Vec<&Value> {
    /// `needs_approval`은 0, `working`은 1, `starting`은 2, 나머지(모르는 상태와 상태
    /// 열이 없는 행)는 3입니다.
    fn rank(row: &Value) -> u8 {
        match display_state(row) {
            "needs_approval" => 0,
            "working" => 1,
            "starting" => 2,
            _ => 3,
        }
    }
    let mut ordered: Vec<&Value> = rows.iter().collect();
    ordered.sort_by_key(|row| rank(row));
    ordered
}

/// `ls`의 응답입니다 (§3.1). `rows`는 `sessions_json`이 준 행이고, 표의 순서는
/// [`mattermost_order`]입니다.
///
/// 최대 [`TABLE_ROWS`]줄입니다. 상한은 순서를 바꾼 뒤에 세므로 `needs_approval`·
/// `working`·`starting` 줄이 먼저 잘리지 않습니다. 넘으면 표 아래에 남은 줄 수를
/// 적고, 화면 주소가 있으면 함께 적습니다.
///
/// 임시 실행은 접습니다(M9 2단계, [`fold`]). 부모 줄의 ` +N`으로만 세거나, 붙을
/// 부모 줄이 없으면 표 아래 `백그라운드 실행 N개` 한 줄로 셉니다. 임시 실행이 없으면
/// 글은 접기 전과 같습니다. 표에 넣을 줄이 하나도 없으면(모두 `백그라운드 실행`이면)
/// 표 머리글 없이 머리줄과 그 줄만입니다.
pub(crate) fn list(rows: &[Value], all: bool, now: Timestamp, ui_base_url: Option<&str>) -> String {
    if rows.is_empty() {
        return if all {
            "세션이 없습니다.".to_owned()
        } else {
            "진행 중인 세션이 없습니다.".to_owned()
        };
    }
    let scope = if all {
        "끝난 세션 포함"
    } else {
        "끝난 세션 제외"
    };
    let mut out = format!("**세션 {}개** ({scope})\n", rows.len());
    // 순서를 정한 뒤 접습니다. 접은 줄도 같은 순서입니다.
    let folded = fold(&mattermost_order(rows));
    let lines = folded.lines.len();
    if lines > 0 {
        out.push_str(TABLE_HEAD);
        out.push_str(&table(folded.lines.into_iter().take(TABLE_ROWS), now));
    }
    if lines > TABLE_ROWS {
        out.push_str(&format!("…외 {}개", lines - TABLE_ROWS));
        // 주소는 `[notify] ui_base_url`로, 시작할 때 `http://`·`https://` 주소인지
        // 검사한 값입니다. 사용자 입력이 아니어서 그대로 적어야 링크로 됩니다.
        if let Some(base) = ui_base_url {
            out.push_str(&format!(" (웹 화면: {base})"));
        }
        out.push('\n');
    }
    if folded.background > 0 {
        out.push_str(&format!("{BACKGROUND_LINE} {}개\n", folded.background));
    }
    out.truncate(out.trim_end_matches('\n').len());
    out
}

/// 세션 행들을 표의 **데이터 행**으로 바꿉니다. 머리글(열 이름·구분 줄)은 없습니다.
///
/// `ls`(§3.1)와 고정 상태 글(M5 2단계 §4)이 같은 행을 만드는 곳입니다. 이스케이프·
/// 자르기·상태 표기가 둘에서 같습니다. 순서는 넘겨받은 그대로이고(`ls`와 고정 상태
/// 글은 [`mattermost_order`]의 순서를 넘깁니다), 자르지도 않습니다. 행이 몇 개인지는
/// 부르는 쪽이 정합니다.
///
/// 각 행은 그 줄에 접힌 살아 있는 하위 실행의 수와 쌍입니다(M9 2단계). 0보다 크면
/// 상태 칸에 ` +N`으로 적습니다. 접을 것이 없으면 0을 넘깁니다.
pub(crate) fn table<'a>(
    rows: impl IntoIterator<Item = (&'a Value, usize)>,
    now: Timestamp,
) -> String {
    let mut out = String::new();
    for (row, plus) in rows {
        let host = column(row, "host").map_or_else(|| NONE.to_owned(), escape);
        let prompt = prompt(row, PROMPT_CHARS).unwrap_or_else(|| NONE.to_owned());
        let since = duration(row, now).unwrap_or_else(|| NONE.to_owned());
        out.push_str(&format!(
            "| {} | {host} | {} | {} | {prompt} | {since} |\n",
            state_cell_with_plus(row, plus),
            project(row),
            id_code(session_id(row)),
        ));
    }
    out
}

// ---- 고정 상태 글 (docs/tasks/m5-2.md §4) ----

/// 고정 상태 글 하나입니다.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct StatusPost {
    /// **갱신 시각 줄을 뺀 본문**입니다. 지난번에 보낸 글과 같은지 비교하는 데 씁니다.
    /// 시각 줄은 보낼 때마다 달라지므로 비교에 넣지 않습니다.
    pub(crate) body: String,
    /// Mattermost에 보내는 글 전체입니다. 첫 줄이 갱신 시각입니다.
    pub(crate) post: String,
}

/// 채널에 고정해 두는 "현재 세션" 글을 만듭니다 (M5 2단계 §4). `rows`는
/// `sessions_json(now, false)`가 준 행이고, 표의 순서는 [`mattermost_order`]입니다.
///
/// ```text
/// #### 📋 현재 세션 — 갱신 2026-12-09 15:10 KST
/// **진행 중 12개** · ⏳ 승인 대기 1 · 🔵 작업 중 2 · 💬 입력 대기 3 · 💤 유휴 6
/// | 상태 | 기기 | 프로젝트 | id | 마지막 프롬프트 | 지속 |
/// |---|---|---|---|---|---|
/// …
/// _`/ccw ls`·`/ccw show <id>`로 자세히 볼 수 있습니다._
/// ```
///
/// - 시각은 `zone` 시간대로 적고 시간대도 함께 적습니다(M5 4단계 §2). 허브가 도는 기기의
///   시간대를 쓰지 않습니다. 시간대는 읽는 사람의 것이어야 하기 때문입니다. 고정 글은
///   `allowed_user_ids`의 첫 사용자의 시간대입니다(`show`가 명령을 친 사용자의 시간대인
///   것과 대비됩니다).
/// - 요약 줄은 상태별 개수입니다. 0인 상태는 적지 않고, 확인한 `dead`·`errored`도
///   **개수에는 포함**합니다.
/// - 표는 [`table`]이 만든 행을 [`mattermost_order`]의 순서로 두고 그중 앞의
///   [`STATUS_ROWS`]행입니다. 상한은 순서를 바꾼 뒤에 세므로 `needs_approval`·
///   `working`·`starting` 행이 먼저 잘리지 않습니다. 확인한(`acked`) `dead`·`errored`는
///   **표에서 뺍니다**. 오래된 죽은 세션이 글을 채우지 않게 하려는 것입니다. 행이
///   하나도 없으면 표 대신 `진행 중인 세션이 없습니다.`입니다.
/// - 글 전체가 [`STATUS_MAX_CHARS`]글자를 넘지 않게 뒤의 행부터 뺍니다. 넘은 행은
///   표 아래 `…외 N개`로 셉니다.
/// - 임시 실행은 접습니다(M9 2단계, [`fold`]). 부모 줄의 ` +N`으로만 세거나, 붙을
///   부모 줄이 없으면 표 아래 `백그라운드 실행 N개` 한 줄로 셉니다. 접힌 줄은
///   `…외 N개`에 세지 않습니다. 확인한 죽음·오류를 뺀 뒤에 접으므로, 확인한 부모에
///   딸린 살아 있는 하위 실행은 `백그라운드 실행`으로 셉니다. 표에 넣을 줄이 하나도
///   없어도 `백그라운드 실행`이 있으면 그 줄만 적습니다.
pub(crate) fn status_post(rows: &[Value], now: Timestamp, zone: &TimeZone) -> StatusPost {
    let head = format!(
        "#### 📋 현재 세션 — 갱신 {}\n",
        zoned(now, zone, false).unwrap_or_else(|| NONE.to_owned())
    );
    // 순서를 정하고 확인한 죽음·오류를 뺀 뒤 임시 실행을 접습니다. 접은 줄도 같은 순서입니다.
    let eligible: Vec<&Value> = mattermost_order(rows)
        .into_iter()
        .filter(|row| !acknowledged(row))
        .collect();
    let folded = fold(&eligible);
    let visible = folded.lines;
    let background = folded.background;
    let budget = STATUS_MAX_CHARS.saturating_sub(head.chars().count());
    let mut shown = visible.len().min(STATUS_ROWS);
    // 행은 길어야 수십 글자라 넉넉합니다. 기기·프로젝트 이름이 유난히 길 때만 줄어듭니다.
    // 한 행도 없으면 더 뺄 것이 없으니 거기서 멈춥니다.
    let body = loop {
        let body = status_body(rows, &visible, background, shown, now);
        if body.chars().count() <= budget || shown == 0 {
            break body;
        }
        shown -= 1;
    };
    StatusPost {
        post: format!("{head}{body}"),
        body,
    }
}

/// 고정 상태 글의 본문(요약 줄·표·안내 줄)입니다. `all`은 세션 행 전체(요약의 개수),
/// `visible`은 표에 넣을 수 있는 줄(확인한 죽음·오류를 빼고 임시 실행을 접은 것),
/// `background`는 붙을 줄이 없는 임시 실행의 수, `shown`은 표에 실제로 넣는 앞의 줄
/// 수입니다.
fn status_body(
    all: &[Value],
    visible: &[(&Value, usize)],
    background: usize,
    shown: usize,
    now: Timestamp,
) -> String {
    let mut out = format!("{}\n", summary(all));
    if visible.is_empty() && background == 0 {
        out.push_str(STATUS_EMPTY);
        out.push('\n');
    } else {
        if !visible.is_empty() {
            out.push_str(TABLE_HEAD);
            out.push_str(&table(visible[..shown].iter().copied(), now));
            // 자르거나 길이 때문에 뺀 줄의 수입니다. 확인한 죽음·오류와 접은 임시 실행은
            // 여기 세지 않습니다.
            if visible.len() > shown {
                out.push_str(&format!("…외 {}개\n", visible.len() - shown));
            }
        }
        if background > 0 {
            out.push_str(&format!("{BACKGROUND_LINE} {background}개\n"));
        }
    }
    out.push_str(STATUS_FOOTER);
    out
}

/// 요약 줄입니다: `**진행 중 N개**`와, 0이 아닌 상태의 표기와 개수입니다. 순서는
/// [`STATE_LABELS`]입니다.
fn summary(rows: &[Value]) -> String {
    let mut parts = vec![format!("**진행 중 {}개**", rows.len())];
    parts.extend(non_zero(&state_counts(rows.iter().map(display_state))));
    parts.join(" · ")
}

/// 상태별 개수입니다. 자리는 [`STATE_LABELS`] 차례이고 모르는 상태는 `unknown` 자리에
/// 셉니다. 고정 상태 글의 요약 줄과 `/ccw map`의 기기 줄이 같은 셈을 씁니다.
fn state_counts<'a>(states: impl IntoIterator<Item = &'a str>) -> [usize; STATE_LABELS.len()] {
    let mut counts = [0_usize; STATE_LABELS.len()];
    for state in states {
        counts[state_index(state)] += 1;
    }
    counts
}

/// 상태별 개수 가운데 0이 아닌 것의 표기와 개수입니다(`⏳ 승인 대기 1`). 차례는
/// [`STATE_LABELS`]입니다.
fn non_zero(counts: &[usize; STATE_LABELS.len()]) -> Vec<String> {
    counts
        .iter()
        .zip(STATE_LABELS)
        .filter(|(count, _)| **count > 0)
        .map(|(count, (_, label))| format!("{label} {count}"))
        .collect()
}

/// `show`의 응답입니다 (§3.2): 키-값 목록. `actions`는 그 세션의 최근 원격 조작입니다
/// (새 것부터). 앞의 [`DETAIL_ACTIONS`]건을 보입니다.
///
/// 시각(시작 시각·원격 조작 시각)은 `zone` 시간대로 적습니다(M5 4단계 §4). 명령을 친
/// 사용자의 시간대입니다. 지속 시간은 상대값이라 시간대와 무관합니다.
pub(crate) fn detail(
    row: &Value,
    actions: &[OperatorAction],
    now: Timestamp,
    zone: &TimeZone,
) -> String {
    let field = |name: &str, value: Option<String>| {
        format!("- {name}: {}", value.unwrap_or_else(|| NONE.to_owned()))
    };
    let pending = match (
        column(&row["pending_action"], "kind"),
        row["pending_action"]["status"].as_str(),
    ) {
        (Some(kind), Some(status)) => format!("{} ({})", escape(kind), status_label(status)),
        _ => "없음".to_owned(),
    };
    let recent: Vec<String> = actions
        .iter()
        .take(DETAIL_ACTIONS)
        .map(|action| {
            format!(
                "{} · {} · {}",
                action.kind,
                status_label(action.status.as_str()),
                clock_at(action.requested_at, zone)
            )
        })
        .collect();
    let recent = if recent.is_empty() {
        "없음".to_owned()
    } else {
        recent.join(" / ")
    };
    [
        format!("- 상태: {}", state_cell(row)),
        field("기기", column(row, "host").map(escape)),
        field("프로젝트", Some(project(row))),
        field("cwd", column(row, "cwd").map(escape)),
        field("모델", column(row, "model").map(escape)),
        field("권한 모드", column(row, "permission_mode").map(escape)),
        field("마지막 도구", column(row, "last_tool").map(escape)),
        field("마지막 프롬프트", prompt(row, DETAIL_PROMPT_CHARS)),
        field(
            "시작 시각",
            column(row, "started_at").map(|value| clock(value, zone)),
        ),
        field("상태 지속", duration(row, now)),
        format!(
            "- 서브에이전트: {}",
            row["subagents_active"].as_u64().unwrap_or(0)
        ),
        field("진행 중인 조작", Some(pending)),
        field("최근 원격 조작", Some(recent)),
    ]
    .join("\n")
}

/// 원격 조작 요청을 받았을 때의 글입니다 (§3.3). `id8`은 일치한 세션 id의 앞 8자이고
/// `host`는 그 세션의 기기 이름입니다.
pub(crate) fn action_sent(kind: ActionKind, id8: &str, host: &str) -> String {
    format!(
        "{kind} 요청을 보냈습니다: `{}` ({}). 결과는 채널 알림이나 `/ccw show {}`로 확인하세요.",
        escape(id8),
        escape(host),
        escape(id8)
    )
}

// ---- `map` (docs/tasks/m6.md §4) ----

/// `/ccw map`의 응답입니다 (docs/tasks/m6.md §4): 기기별 한 줄 요약과 웹 UI 링크.
///
/// ```text
/// **세션 4개** (끝난 세션과 24시간 넘게 죽은 세션 제외)
/// - mac-b: ⏳ 승인 대기 1 · 💀 죽음 1 · 🔵 작업 중 1
/// - mac-c (오프라인): ❔ 모름 1
///
/// 웹 화면: [구조 맵](http://100.64.0.10:7878/#/map) · [타임라인](http://100.64.0.10:7878/#/timeline)
/// ```
///
/// - `snapshot`은 지금의 구조(`GET /api/v1/map`)입니다. 어느 세션을 넣을지와 기기의
///   차례(이름순)는 모델이 정했고 여기서는 글로 옮기기만 합니다. 기기마다 한 줄이고
///   세션이 하나도 없는 기기도 `세션 없음`으로 한 줄입니다. 프로젝트는 묶어 세지
///   않습니다. 그림(`/api/v1/map.svg`)은 넣지 않습니다. Mattermost 서버가 tailnet
///   주소의 그림을 가져오지 못할 수 있어서입니다.
/// - 기기 줄의 상태별 개수는 0인 상태를 빼고 [`STATE_LABELS`] 차례로 적습니다.
///   표기는 `/ccw ls`의 상태 칸과 같습니다. 끊긴 기기는 이름 뒤에 `(오프라인)`이고,
///   그 기기의 살아 있는 세션은 모델이 이미 `unknown`으로 두었습니다.
/// - `base_url`은 웹 UI의 기본 주소입니다. 있으면 `#/map`·`#/timeline`으로 건 링크
///   한 줄을 붙이고, 없으면 링크를 빼고 그 사실을 한 줄로 적습니다. 주소는 설정에서
///   온 것([`list`]의 `ui_base_url`과 같습니다)이라 마크다운 이스케이프를 하지 않습니다.
///   다만 괄호는 링크의 끝으로 읽히므로 percent 표기로 바꿉니다([`link_target`]).
/// - 임시 실행은 접습니다(M9 2단계, [`fold`]). `rows`는 끝난 세션을 뺀 목록
///   (`sessions_json(now, false)`)으로, 어느 세션이 누구를 띄웠는지가 거기에만 있습니다.
///   구조(`snapshot`)와 같은 시각의 목록이어야 합니다. 부모 세션이 있는 기기의 줄은
///   그 기기에 접힌 살아 있는 하위 실행의 수를 ` · +N`으로 덧붙이고, 그 임시 실행은
///   상태별 개수에서 뺍니다. 붙을 부모 줄이 없는 임시 실행은 기기 줄 다음 한 줄
///   `- 백그라운드 실행 N개`로 셉니다. 임시 실행이 없으면 글은 접기 전과 같습니다.
pub(crate) fn map(snapshot: &Snapshot, base_url: Option<&str>, rows: &[Value]) -> String {
    let total: usize = snapshot
        .hosts
        .iter()
        .map(|host| sessions_of(host).count())
        .sum();
    // 구조와 같은 모임으로 접습니다. 죽은 지 24시간이 지나 구조에 없는 세션도 목록에는
    // 있어서 분류에는 들어가지만, 아래에서는 구조의 카드만 돌므로 글에 나오지 않습니다.
    let folded = fold(&rows.iter().collect::<Vec<_>>());
    let mut background = 0;
    let mut out = String::new();
    if snapshot.hosts.is_empty() {
        out.push_str(MAP_EMPTY);
    } else {
        out.push_str(&format!("**세션 {total}개** ({MAP_SCOPE})"));
        for host in &snapshot.hosts {
            out.push_str("\n- ");
            out.push_str(&host_line(host, &folded, &mut background));
        }
        if background > 0 {
            out.push_str(&format!("\n- {BACKGROUND_LINE} {background}개"));
        }
    }
    out.push_str("\n\n");
    out.push_str(&map_links(base_url));
    out
}

/// 기기의 세션들입니다(프로젝트를 펼친 것).
fn sessions_of(host: &HostGroup) -> impl Iterator<Item = &SessionCard> {
    host.projects
        .iter()
        .flat_map(|project| project.sessions.iter())
}

/// `/ccw map`의 기기 한 줄입니다(앞의 `- `는 빼고): `mac-b: ⏳ 승인 대기 1 · 🔵 작업 중 1`.
/// 끊긴 기기는 이름 뒤에 `(오프라인)`이고, 세션이 없으면 `세션 없음`입니다. 기기 이름은
/// 목록의 기기 칸과 같이 이스케이프합니다.
///
/// `folded`로 접힌 임시 실행은 상태별 개수에서 뺍니다(M9 2단계). 부모 줄에 붙은 것은
/// 그 수를 `plus`로 돌려주고(살아 있는 것만), 붙을 줄이 없는 것은 `background`에
/// 더합니다. 기기의 살아 있는 줄이 하나도 없고 접힌 것만 있으면 `+N`만 적습니다.
fn host_line(host: &HostGroup, folded: &Folded<'_>, background: &mut usize) -> String {
    let mut name = escape(&host.host);
    if host.status == HostStatus::Offline {
        name.push(' ');
        name.push_str(MAP_OFFLINE);
    }
    let mut plus = 0;
    let mut counts = non_zero(&state_counts(
        sessions_of(host)
            .filter(|card| match folded.targets.get(card.session_id.as_str()) {
                Some(Target::Plus(_)) => {
                    plus += usize::from(live_state(card.display_state.as_str()));
                    false
                }
                Some(Target::Background) => {
                    *background += 1;
                    false
                }
                _ => true,
            })
            .map(|card| card.display_state.as_str()),
    ));
    if plus > 0 {
        counts.push(format!("+{plus}"));
    }
    let summary = if counts.is_empty() {
        MAP_NO_SESSIONS.to_owned()
    } else {
        counts.join(" · ")
    };
    format!("{name}: {summary}")
}

/// `/ccw map`의 마지막 줄입니다. 기본 주소가 있으면 웹 UI로 건 링크이고, 없으면 링크를
/// 걸지 않는 이유를 적은 한 줄입니다.
fn map_links(base_url: Option<&str>) -> String {
    let Some(base) = base_url else {
        return MAP_NO_LINKS.to_owned();
    };
    let base = link_target(base);
    let links: Vec<String> = MAP_SCREENS
        .iter()
        .map(|(label, path)| format!("[{label}]({base}/#/{path})"))
        .collect();
    format!("{MAP_LINKS_HEAD}{}", links.join(" · "))
}

/// 마크다운 링크의 대상에 쓸 주소입니다. 괄호는 `[글](주소)`의 끝으로 읽히므로 percent
/// 표기로 바꿉니다. 그 밖의 글자는 이미 주소로 쓸 수 있는 모양입니다.
fn link_target(url: &str) -> String {
    url.replace('(', "%28").replace(')', "%29")
}

// ---- 버튼·대화상자 (docs/tasks/m5-3.md §3·§4) ----

/// 모든 세션 가운데 `session_id`가 `id`와 글자까지 같은 행입니다. 서명된 값에 든
/// 세션 id로 지금의 행을 찾는 데 씁니다 (M5 3단계 §4.1-5).
pub(crate) fn find_by_id<'a>(rows: &'a [Value], id: &str) -> Option<&'a Value> {
    rows.iter().find(|row| session_id(row) == id)
}

/// 대화상자의 소개 글입니다 (M5 3단계 §4.1-5). 첫 줄은 `기기 · 프로젝트 · `id8``이고
/// 둘째 줄은 안내 문장입니다. 기기·프로젝트는 세션에서 온 글이라 이스케이프합니다.
pub(crate) fn dialog_introduction(kind: ActionKind, row: &Value) -> String {
    format!(
        "{} · {} · {}\n이 세션을 {kind}합니다. 세션 id 앞 8자를 적으세요.",
        column(row, "host").map_or_else(|| NONE.to_owned(), escape),
        project(row),
        id_code(session_id(row)),
    )
}

/// 대화상자로 원격 조작을 받았을 때 채널에 올리는 글입니다 (M5 3단계 §4.2):
/// `{kind} 요청: `{id8}` · {host} · {user}`. `user`는 보낸 곳에 적은 사용자 이름입니다.
pub(crate) fn action_requested(kind: ActionKind, id8: &str, host: &str, user: &str) -> String {
    format!(
        "{kind} 요청: `{}` · {} · {}",
        escape(id8),
        escape(host),
        escape(user)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccwatch_core::wire::ActionStatus;
    use serde_json::json;

    use crate::map::snapshot::live_with;

    /// 2026-12-09T00:00:00Z입니다. 시험의 "지금"입니다.
    const NOW_SECS: i64 = 1_796_774_400;
    const SESSION: &str = "0b1d96c1-2222-4333-8444-555566667777";

    fn now() -> Timestamp {
        Timestamp::from_unix_secs(NOW_SECS).expect("a fixed time")
    }

    /// 지금부터 `secs`초 전의 시각입니다. 저장소가 열에 쓰는 것과 같은 꼴입니다.
    fn before(secs: i64) -> String {
        Timestamp::from_unix_secs(NOW_SECS - secs)
            .expect("a time")
            .to_string()
    }

    /// 지금부터 `secs`초 뒤의 시각입니다.
    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(NOW_SECS + secs).expect("a time")
    }

    /// 세션 행입니다. `sessions_json`이 돌려주는 열 가운데 쓰는 것만 넣습니다.
    fn row(session_id: &str, state: &str, extra: Value) -> Value {
        let mut row = json!({
            "session_id": session_id,
            "host": "mac-b",
            "project": "ccwatch",
            "cwd": "/Users/alice/working/ccwatch",
            "model": null,
            "permission_mode": null,
            "last_tool": null,
            "display_state": state,
            "last_prompt_excerpt": "슬라이드에 Mattermost 지원을 추가해 줘",
            "state_since": before(12 * MINUTE),
            "started_at": "2026-12-09T00:00:00.000Z",
            "acked": false,
            "subagents_active": 0,
            "pending_action": null,
        });
        for (key, value) in extra.as_object().expect("an object") {
            row[key] = value.clone();
        }
        row
    }

    /// 표 한 행을 셀로 나눕니다. 이스케이프된 `\|`는 글자 `|`이고 구분자가
    /// 아닙니다. (앞의 `\`가 `\\`로 이스케이프된 백슬래시인 경우는 보지 않습니다.
    /// 시험의 행에는 그런 글이 없습니다.)
    fn cells(line: &str) -> Vec<String> {
        let line = line.trim_start_matches('|').trim_end_matches('|');
        let mut cells = Vec::new();
        let mut current = String::new();
        let mut rest = line;
        while let Some(at) = rest.find('|') {
            if rest[..at].ends_with('\\') {
                current.push_str(&rest[..at - 1]);
                current.push('|');
                rest = &rest[at + 1..];
                continue;
            }
            current.push_str(&rest[..at]);
            cells.push(std::mem::take(&mut current));
            rest = &rest[at + 1..];
        }
        current.push_str(rest);
        cells.push(current);
        cells
            .into_iter()
            .map(|cell| cell.trim().to_owned())
            .collect()
    }

    /// 행 하나만 든 표의 데이터 행(셀)입니다.
    fn one_row(state: &str, extra: Value) -> Vec<String> {
        let rows = [row(SESSION, state, extra)];
        cells(
            list(&rows, true, now(), None)
                .lines()
                .nth(3)
                .expect("a row"),
        )
    }

    // ---- §4 이스케이프 ----

    #[test]
    fn everything_that_could_break_a_table_or_trigger_a_mention_is_escaped() {
        // `|`·개행·멘션·링크·서식 글자입니다.
        assert_eq!(
            escape("a|b\nc\r\td"),
            "a\\|b c  d",
            "the CR and the tab become spaces"
        );
        assert_eq!(escape("@channel @here @all"), "\\@channel \\@here \\@all");
        assert_eq!(
            escape("[x](http://evil.example)"),
            "\\[x\\](http://evil.example)",
            "without the brackets the parentheses are plain text"
        );
        assert_eq!(
            escape("*기울임* _밑줄_ ~취소~"),
            "\\*기울임\\* \\_밑줄\\_ \\~취소\\~"
        );
        assert_eq!(
            escape("<http://evil.example|#general"),
            "\\<http://evil.example\\|\\#general"
        );
        assert_eq!(escape("```\necho hi\n```"), "''' echo hi '''");
        assert_eq!(
            escape("a\u{0001}b\u{007f}c"),
            "abc",
            "control characters are removed"
        );
        assert_eq!(
            escape("a\u{0085}b\u{2028}c\u{2029}d\u{00a0}e"),
            "a b c d e",
            "unicode line breaks and spaces become one space"
        );
        // 있는 그대로 남는 글자입니다.
        assert_eq!(
            escape("한글 English 123 !?%&(){}+=,.;:'\"/\\:^$"),
            "한글 English 123 !?%&(){}+=,.;:'\"/\\\\:^$"
        );
        assert_eq!(escape(""), "");
    }

    #[test]
    fn a_backslash_is_escaped_first_so_it_cannot_undo_the_other_escapes() {
        // 그대로 두면 `\\@channel`이 되고, 앞의 `\\`는 글자 `\`로 풀려 멘션이 남습니다.
        assert_eq!(escape("\\@channel"), "\\\\\\@channel");
        assert_eq!(escape("\\|"), "\\\\\\|");
        assert_eq!(escape("\\"), "\\\\");
        assert_eq!(escape("\\\\"), "\\\\\\\\");
    }

    #[test]
    fn every_backslash_starts_a_pair() {
        // 이스케이프한 글에서 `\`는 늘 바로 뒤의 글자와 쌍을 이루고, 글의 끝에
        // 홀수로 남지 않습니다.
        for text in [
            "\\",
            "\\\\",
            "\\\\\\",
            "\\@x",
            "a\\",
            "|\\|",
            "\\\\\\|@",
            "x\\ y\\|",
            "\\#\\_\\[",
            "\\ ",
        ] {
            let escaped = escape(text);
            assert_eq!(
                trailing_backslashes(&escaped) % 2,
                0,
                "{text:?} -> {escaped:?}"
            );
            let mut chars = escaped.chars();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    assert!(chars.next().is_some(), "{text:?} -> {escaped:?}");
                }
            }
        }
    }

    #[test]
    fn clipping_counts_characters_and_never_ends_on_an_escape_character() {
        assert_eq!(clip("short", 30), "short");
        assert_eq!(
            clip("abcdefghijklmnopqrstuvwxyz1234", 30),
            "abcdefghijklmnopqrstuvwxyz1234"
        );
        // 31글자는 30글자에서 자르고 `…`를 붙입니다. 글자 단위입니다.
        assert_eq!(
            clip("abcdefghijklmnopqrstuvwxyz12345", 30),
            "abcdefghijklmnopqrstuvwxyz1234…"
        );
        assert_eq!(clip(&"한".repeat(31), 30), format!("{}…", "한".repeat(30)));
        // 자르는 지점이 이스케이프 쌍의 첫 글자면 한 글자 덜 자릅니다. 그 `\`가 뒤의
        // 표 구분자를 이스케이프하면 셀이 하나 사라집니다.
        for tail in ["|tail", "@tail", "\\tail"] {
            let text = format!("{}{tail}", "a".repeat(29));
            assert_eq!(clip(&text, 30), format!("{}…", "a".repeat(29)), "{tail:?}");
        }
        // 쌍이 온전하면 그대로 자릅니다.
        assert_eq!(
            clip(&format!("{}@b", "a".repeat(28)), 30),
            format!("{}\\@…", "a".repeat(28))
        );
        assert_eq!(
            clip(&format!("{}\\\\\\z", "a".repeat(26)), 30),
            format!("{}\\\\\\\\…", "a".repeat(26))
        );
        // 개행은 공백이고 길이에 들어갑니다.
        assert_eq!(clip("a\nb|c", 30), "a b\\|c");
        assert_eq!(PROMPT_CHARS, 30);
        assert_eq!(DETAIL_PROMPT_CHARS, 100);
    }

    #[test]
    fn a_returned_word_is_escaped_and_cut_at_40_characters() {
        assert_eq!(echo("lst"), "lst");
        assert_eq!(echo(&"x".repeat(50)), "x".repeat(40));
        assert_eq!(echo(&"@".repeat(45)), "\\@".repeat(20));
        assert_eq!(echo(&"@".repeat(41)), "\\@".repeat(20));
        assert_eq!(WORD_CHARS, 40);
    }

    // ---- 지속 시간 (§3.1, §6-9) ----

    #[test]
    fn elapsed_time_is_written_at_the_unit_boundaries() {
        let cases = [
            (0, "0초"),
            (1, "1초"),
            (59, "59초"),
            (60, "1분"),
            (61, "1분"),
            (719, "11분"),
            (720, "12분"),
            (3_599, "59분"),
            (3_600, "1시간"),
            (3_601, "1시간"),
            (3_660, "1시간 1분"),
            (7_200, "2시간"),
            (11_100, "3시간 5분"),
            (86_399, "23시간 59분"),
            (86_400, "1일"),
            (86_400 + HOUR, "1일 1시간"),
            (2 * DAY + 4 * HOUR + 13 * MINUTE, "2일 4시간"),
            (400 * DAY, "400일"),
        ];
        for (secs, want) in cases {
            assert_eq!(elapsed(at(-secs), now()), want, "{secs} seconds ago");
        }
        // `since`가 `now`보다 뒤면 0초입니다.
        assert_eq!(elapsed(at(5), now()), "0초");
        assert_eq!(MINUTE, 60);
        assert_eq!(HOUR, 3_600);
        assert_eq!(DAY, 86_400);
    }

    // ---- 시각 (docs/tasks/m5-4.md §2, §5-3) ----

    /// 시험용 시간대들입니다. POSIX 규칙과 고정 오프셋으로 만들어 시스템 tzdb가 없어도
    /// 같은 결과가 나옵니다.
    fn utc() -> TimeZone {
        TimeZone::UTC
    }

    /// `KST`(연중 +09:00)입니다.
    fn kst() -> TimeZone {
        TimeZone::posix("KST-9").expect("a POSIX time zone")
    }

    /// 여름 시간을 쓰는 시간대입니다. 3월 둘째 주 일요일에 EDT, 11월 첫째 주 일요일에 EST입니다.
    fn new_york() -> TimeZone {
        TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").expect("a POSIX time zone")
    }

    /// 약어가 숫자뿐인 시간대입니다. tzdb의 여러 시간대가 이런 약어를 씁니다.
    fn numeric_ist() -> TimeZone {
        TimeZone::posix("<+0530>-5:30").expect("a POSIX time zone")
    }

    /// `-03:30`의 고정 오프셋입니다. 약어가 오프셋 그 자체입니다.
    fn minus_3_30() -> TimeZone {
        TimeZone::fixed(Offset::from_seconds(-3 * 3_600 - 30 * 60).expect("an offset"))
    }

    /// 시스템 tzdb가 있으면 참입니다. 없는 환경에서는 tzdb가 필요한 시험을 건너뜁니다.
    fn has_tzdb() -> bool {
        std::path::Path::new("/usr/share/zoneinfo/Asia/Seoul").is_file()
    }

    #[test]
    fn times_are_written_in_the_zone_of_whoever_reads_them() {
        // UTC는 약어로 적습니다. 밀리초는 적지 않습니다.
        assert_eq!(
            clock("2026-12-09T05:12:33.120Z", &utc()),
            "2026-12-09 05:12:33 UTC"
        );
        // 같은 순간을 다른 시간대로 씁니다. 받은 시각에 붙은 오프셋이 아니라 `zone`이
        // 글의 시간대를 정합니다.
        assert_eq!(
            clock("2026-12-09T05:12:33.120Z", &kst()),
            "2026-12-09 14:12:33 KST"
        );
        assert_eq!(
            clock("2026-12-09T14:12:33+09:00", &utc()),
            "2026-12-09 05:12:33 UTC"
        );
        assert_eq!(
            clock("2026-12-09T14:12:33+09:00", &kst()),
            "2026-12-09 14:12:33 KST"
        );
        // 여름 시간을 쓰는 시간대입니다. 7월은 EDT, 1월은 EST입니다.
        assert_eq!(
            clock("2026-07-08T22:46:44Z", &new_york()),
            "2026-07-08 18:46:44 EDT"
        );
        assert_eq!(
            clock("2026-01-10T21:46:44Z", &new_york()),
            "2026-01-10 16:46:44 EST"
        );
        // 여름 시간이 바뀌는 순간입니다. 순간에서 벽시계로 가는 길은 모호하지 않아서
        // 계절이 바뀌기 직전과 직후의 약어·오프셋이 각각 나옵니다.
        assert_eq!(
            clock("2026-03-08T06:59:59Z", &new_york()),
            "2026-03-08 01:59:59 EST"
        );
        assert_eq!(
            clock("2026-03-08T07:00:00Z", &new_york()),
            "2026-03-08 03:00:00 EDT"
        );
        assert_eq!(
            clock("2026-11-01T05:59:59Z", &new_york()),
            "2026-11-01 01:59:59 EDT"
        );
        assert_eq!(
            clock("2026-11-01T06:00:00Z", &new_york()),
            "2026-11-01 01:00:00 EST"
        );
        // 약어가 숫자뿐인 시간대와 약어가 없는 고정 오프셋은 `(+hh:mm)`으로 적습니다.
        assert_eq!(
            clock("2026-12-09T05:12:33Z", &numeric_ist()),
            "2026-12-09 10:42:33 (+05:30)"
        );
        assert_eq!(
            clock("2026-12-09T05:12:33Z", &minus_3_30()),
            "2026-12-09 01:42:33 (-03:30)"
        );
        let east_14 = TimeZone::fixed(Offset::from_seconds(14 * 3_600).expect("an offset"));
        assert_eq!(
            clock("2026-12-09T15:12:33Z", &east_14),
            "2026-12-10 05:12:33 (+14:00)"
        );
        // 읽을 수 없는 시각은 어느 시간대에서도 `-`입니다.
        for value in ["", "not a time", "2026-13-40T25:99:99Z"] {
            assert_eq!(clock(value, &kst()), "-", "{value:?}");
        }
        // 시험의 "지금"은 주석 그대로 2026-12-09T00:00:00Z입니다.
        assert_eq!(clock(&now().to_string(), &utc()), "2026-12-09 00:00:00 UTC");
        assert_eq!(clock_at(now(), &kst()), "2026-12-09 09:00:00 KST");
        assert_eq!(NOW_SECS, 1_796_774_400);
    }

    #[test]
    fn only_abbreviations_that_read_as_words_are_written_as_is() {
        for word in [
            "KST", "UTC", "EDT", "EST", "CET", "IST", "ChST", "AEST", "LMT", "WITA", "IRST",
        ] {
            assert!(is_word(word), "{word}");
        }
        for not in [
            "", "+09", "+0530", "-00", "+00", "+05:30", "K ST", "KST*", "@KST", "KST\n", "KST_",
            "서울", "KST(x)",
        ] {
            assert!(!is_word(not), "{not:?}");
        }
    }

    #[test]
    fn zones_from_the_system_tzdb_are_written_the_same_way() {
        if !has_tzdb() {
            eprintln!("skipping: this system has no /usr/share/zoneinfo");
            return;
        }
        use crate::mattermost::timezone::named_zone;
        let seoul = named_zone("Asia/Seoul").expect("Asia/Seoul is in the tzdb");
        assert_eq!(
            clock("2026-12-09T05:12:33Z", &seoul),
            "2026-12-09 14:12:33 KST"
        );
        let new_york = named_zone("America/New_York").expect("America/New_York");
        assert_eq!(
            clock("2026-07-08T22:46:44Z", &new_york),
            "2026-07-08 18:46:44 EDT"
        );
        assert_eq!(
            clock("2026-01-10T21:46:44Z", &new_york),
            "2026-01-10 16:46:44 EST"
        );
        // tzdb에도 약어가 숫자뿐인 시간대가 있습니다.
        let numeric = named_zone("Etc/GMT-9").expect("Etc/GMT-9");
        assert_eq!(
            clock("2026-12-09T05:12:33Z", &numeric),
            "2026-12-09 14:12:33 (+09:00)"
        );
    }

    // ---- §3.1 `ls` ----

    #[test]
    fn an_empty_list_says_so() {
        assert_eq!(list(&[], false, now(), None), "진행 중인 세션이 없습니다.");
        assert_eq!(list(&[], true, now(), None), "세션이 없습니다.");
        assert_eq!(
            list(&[], false, now(), Some("http://hub.test")),
            "진행 중인 세션이 없습니다."
        );
    }

    #[test]
    fn the_list_is_a_six_column_table() {
        // 저장소 순서대로 승인 대기, 작업 중입니다. 표에서도 승인 대기가 먼저입니다.
        let rows = [
            row(SESSION, "needs_approval", json!({})),
            row(
                "aaaaaaaa-2222-4333-8444-555566667777",
                "working",
                json!({"project": null, "cwd": "/opt/repos/alpha/"}),
            ),
        ];
        assert_eq!(
            list(&rows, false, now(), None),
            "**세션 2개** (끝난 세션 제외)\n\
             | 상태 | 기기 | 프로젝트 | id | 마지막 프롬프트 | 지속 |\n\
             |---|---|---|---|---|---|\n\
             | ⏳ 승인 대기 | mac-b | ccwatch | `0b1d96c1` | 슬라이드에 Mattermost 지원을 추가해 줘 | 12분 |\n\
             | 🔵 작업 중 | mac-b | alpha | `aaaaaaaa` | 슬라이드에 Mattermost 지원을 추가해 줘 | 12분 |"
        );
        // `ls all`은 머리글만 달라집니다.
        assert!(
            list(&rows, true, now(), None).starts_with("**세션 2개** (끝난 세션 포함)\n| 상태 |"),
        );
        assert_eq!(TABLE_ROWS, 30);
    }

    #[test]
    fn every_state_has_its_icon_and_an_acknowledged_death_says_so() {
        for (state, label) in [
            ("needs_approval", "⏳ 승인 대기"),
            ("errored", "❗ 오류"),
            ("dead", "💀 죽음"),
            ("working", "🔵 작업 중"),
            ("waiting_input", "💬 입력 대기"),
            ("idle", "💤 유휴"),
            ("starting", "🟢 시작"),
            ("unknown", "❔ 모름"),
            ("ended", "⚪ 종료"),
            ("something-new", "❔ 모름"),
        ] {
            assert_eq!(one_row(state, json!({}))[0], label, "{state}");
        }
        // 확인한 죽음·오류에만 `(확인함)`이 붙습니다. 다른 상태는 `acked`여도 그대로입니다.
        assert_eq!(
            one_row("dead", json!({"acked": true}))[0],
            "💀 죽음 (확인함)"
        );
        assert_eq!(
            one_row("errored", json!({"acked": true}))[0],
            "❗ 오류 (확인함)"
        );
        assert_eq!(one_row("working", json!({"acked": true}))[0], "🔵 작업 중");
        // 진행 중인 원격 조작은 상태 칸 끝에 적습니다.
        assert_eq!(
            one_row(
                "working",
                json!({"pending_action": {"action_id": "a", "kind": "kill", "status": "pending"}})
            )[0],
            "🔵 작업 중 · kill 중"
        );
        assert_eq!(
            one_row(
                "dead",
                json!({"pending_action": {"action_id": "a", "kind": "resume", "status": "delivered"}})
            )[0],
            "💀 죽음 · resume 중"
        );
    }

    #[test]
    fn the_project_falls_back_to_the_last_path_component() {
        let project_of = |extra: Value| {
            let rows = [row(SESSION, "working", extra)];
            cells(
                list(&rows, true, now(), None)
                    .lines()
                    .nth(3)
                    .expect("a row"),
            )[2]
            .clone()
        };
        assert_eq!(project_of(json!({})), "ccwatch");
        assert_eq!(
            project_of(json!({"project": "  ", "cwd": "/opt/repos/Nexus Ops"})),
            "Nexus Ops"
        );
        assert_eq!(
            project_of(json!({"project": null, "cwd": "/opt/repos/alpha/"})),
            "alpha"
        );
        assert_eq!(
            project_of(json!({"project": null, "cwd": "relative/dir"})),
            "dir"
        );
        assert_eq!(project_of(json!({"project": null, "cwd": "dir"})), "dir");
        assert_eq!(project_of(json!({"project": null, "cwd": "/"})), "-");
        assert_eq!(project_of(json!({"project": null, "cwd": "///"})), "-");
        assert_eq!(project_of(json!({"project": null, "cwd": ""})), "-");
        assert_eq!(project_of(json!({"project": null, "cwd": null})), "-");
        // 프로젝트 이름에 표 글자가 있어도 표에서 이스케이프됩니다.
        let rows = [row(SESSION, "working", json!({"project": "a|b"}))];
        assert!(
            list(&rows, true, now(), None).contains("| mac-b | a\\|b |"),
            "{}",
            list(&rows, true, now(), None)
        );
    }

    #[test]
    fn the_table_stops_at_30_rows_and_counts_the_rest() {
        let rows: Vec<Value> = (0..35)
            .map(|n| {
                row(
                    &format!("{n:08x}-2222-4333-8444-555566667777"),
                    "working",
                    json!({}),
                )
            })
            .collect();
        let table = list(&rows, false, now(), None);
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(lines.len(), 3 + 30 + 1, "{table}");
        assert_eq!(lines[0], "**세션 35개** (끝난 세션 제외)");
        assert!(lines[3].contains("`00000000`"));
        assert!(
            lines[32].contains("`0000001d`"),
            "the 30th row is kept: {}",
            lines[32]
        );
        assert_eq!(lines[33], "…외 5개");
        // 화면 주소가 있으면 함께 적입니다.
        let with_url = list(&rows, false, now(), Some("http://100.64.0.10:7878"));
        assert!(
            with_url.ends_with("…외 5개 (웹 화면: http://100.64.0.10:7878)"),
            "{with_url}"
        );
        // 정확히 30행이면 남는 것이 없습니다.
        let exact = list(&rows[..30], false, now(), Some("http://100.64.0.10:7878"));
        assert_eq!(exact.lines().count(), 33);
        assert!(exact.starts_with("**세션 30개**"));
        assert!(!exact.contains("…외"), "{exact}");
    }

    #[test]
    fn a_hostile_prompt_neither_breaks_the_table_nor_mentions_nor_links() {
        // §6-5: `|`, 개행, `@channel`, `[x](http://…)`가 프롬프트에 있어도 표는
        // 그대로이고 멘션·링크가 되지 않습니다.
        const LINK: &str = "@channel |[x](http://evil.example)";
        let rows = [
            row(
                SESSION,
                "working",
                json!({
                    "last_prompt_excerpt": LINK,
                    "host": "my|mac",
                    "project": "@team",
                }),
            ),
            row(
                "bbbb1111-2222-4333-8444-555566667777",
                "needs_approval",
                json!({"last_prompt_excerpt": "@channel |[x](y)\n둘째 줄"}),
            ),
        ];
        let table = list(&rows, false, now(), None);
        let lines: Vec<&str> = table.lines().collect();
        // 머리글 세 줄(제목·열 이름·구분)과 데이터 행 두 개입니다.
        assert_eq!(lines.len(), 5, "{table}");
        for line in &lines[3..] {
            assert_eq!(cells(line).len(), 6, "{line}");
        }
        // 기기 이름과 프로젝트에 든 표·멘션 글자도 표에서 이스케이프됩니다.
        assert!(table.contains("| my\\|mac | \\@team |"), "{table}");
        // 긴 프롬프트는 30글자에서 자립니다. 멘션·표·링크는 이스케이프된 채입니다.
        assert!(
            table.contains("| `0b1d96c1` | \\@channel \\|\\[x\\](http://evil.… | 12분 |"),
            "{table}"
        );
        assert!(!table.contains("@channel |"), "{table}");
        assert!(!table.contains("| [x]"), "{table}");
        // 프롬프트에 개행이 있어도 한 칸 공백이 되어 행이 셀 여섯 개로 남습니다.
        assert!(
            table.contains("| `bbbb1111` | \\@channel \\|\\[x\\](y) 둘째 줄 | 12분 |"),
            "{table}"
        );
        // 길고 이스케이프 글자가 많은 프롬프트도 칸을 넘지 않습니다. 자른 끝이 `\`로
        // 남으면 뒤의 표 구분자를 이스케이프하므로 그렇게 끝나지 않습니다.
        let long = [row(
            SESSION,
            "working",
            json!({"last_prompt_excerpt": "@".repeat(60)}),
        )];
        let table = list(&long, false, now(), None);
        let line = table.lines().nth(3).expect("a row");
        let cells = cells(line);
        assert_eq!(cells.len(), 6, "{line}");
        assert_eq!(cells[4], "\\@".repeat(15) + "…");
        assert!(!cells[4].ends_with("\\…"), "{}", cells[4]);
    }

    // ---- §3.2·§3.3 찾기 ----

    #[test]
    fn a_prefix_needs_4_to_36_lower_hex_characters() {
        for good in [
            "abcd",
            "0b1d",
            "0b1d96c1-2222-4333-8444-555566667777",
            "----",
            &"a".repeat(36),
        ] {
            assert!(check_prefix(good), "{good:?}");
        }
        for bad in [
            "",
            "abc",
            "ABC",
            "0B1D",
            "abcg",
            "abc def",
            "0b1d_",
            "한글한글",
            "0b1d\n",
            &"a".repeat(37),
        ] {
            assert!(!check_prefix(bad), "{bad:?}");
        }
        assert_eq!(PREFIX_MIN, 4);
        assert_eq!(PREFIX_MAX, 36);
    }

    #[test]
    fn sessions_are_found_by_prefix_or_by_the_first_eight_characters() {
        const A1: &str = "aaaa1111-2222-4333-8444-555566667777";
        const B2: &str = "bbbb2222-2222-4333-8444-555566667777";
        const A3: &str = "aaaa3333-2222-4333-8444-555566667777";
        let rows = [
            row(A1, "working", json!({})),
            row(B2, "idle", json!({})),
            row(A3, "ended", json!({})),
        ];
        assert_eq!(find_by_prefix(&rows, "bbbb2222"), Match::One(&rows[1]));
        assert_eq!(
            find_by_prefix(&rows, "aaaa3333-2222"),
            Match::One(&rows[2]),
            "ended sessions are included"
        );
        assert_eq!(find_by_prefix(&rows, "aaaa"), Match::Many(vec![A1, A3]));
        assert_eq!(find_by_prefix(&rows, "cccc"), Match::None);
        assert_eq!(find_by_prefix(&[], "aaaa"), Match::None);
        assert_eq!(find_by_id8(&rows, "bbbb2222"), Match::One(&rows[1]));
        assert_eq!(
            find_by_id8(&rows, "bbbb222"),
            Match::None,
            "the id must be exactly eight characters"
        );
        assert_eq!(find_by_id8(&rows, "bbbb2222-"), Match::None);
        // id 앞 8자가 같은 세션이 둘입니다.
        const T1: &str = "aaaa1111-0000-4000-8000-000000000001";
        const T2: &str = "aaaa1111-0000-4000-8000-000000000002";
        let twins = [row(T1, "working", json!({})), row(T2, "working", json!({}))];
        assert_eq!(find_by_id8(&twins, "aaaa1111"), Match::Many(vec![T1, T2]));
        assert_eq!(
            find_by_prefix(&twins, "aaaa1111-0000-4000-8000-000000000002"),
            Match::One(&twins[1])
        );
    }

    #[test]
    fn only_the_first_five_matches_are_listed() {
        let ids: Vec<String> = (0..8)
            .map(|n| format!("aaaa{n:04x}-0000-4000-8000-000000000001"))
            .collect();
        let rows: Vec<Value> = ids.iter().map(|id| row(id, "working", json!({}))).collect();
        let expected: Vec<&str> = ids[..CANDIDATES].iter().map(String::as_str).collect();
        assert_eq!(find_by_prefix(&rows, "aaaa"), Match::Many(expected.clone()));
        assert_eq!(
            ambiguous_prefix(&expected),
            "여러 세션이 맞습니다: `aaaa0000`, `aaaa0001`, `aaaa0002`, `aaaa0003`, `aaaa0004` … 더 길게 적어 주세요."
        );
        assert_eq!(CANDIDATES, 5);
    }

    #[test]
    fn the_fixed_messages_are_the_ones_in_the_spec() {
        let ids = [
            "aaaa1111-0000-4000-8000-000000000001",
            "aaaa2222-0000-4000-8000-000000000001",
        ];
        assert_eq!(
            ambiguous_prefix(&ids),
            "여러 세션이 맞습니다: `aaaa1111`, `aaaa2222` … 더 길게 적어 주세요."
        );
        assert_eq!(prefix_hint(), "세션 id 앞부분(4자 이상)을 적어 주세요.");
        assert_eq!(no_session(), "그런 세션이 없습니다.");
        assert_eq!(
            ambiguous_id8(),
            "id 앞 8자가 같은 세션이 여러 개입니다. 웹 화면에서 해 주세요."
        );
        assert_eq!(not_allowed(), "이 명령을 쓸 권한이 없습니다.");
    }

    // ---- §3.2 `show` ----

    /// 원격 조작 하나입니다. 화면·API에 실리는 열만 씁니다.
    fn action(kind: ActionKind, status: ActionStatus, requested_at: i64) -> OperatorAction {
        OperatorAction {
            action_id: ccwatch_core::wire::uuid_v4_from([7; 16]),
            session_id: SESSION.to_owned(),
            host: "mac-b".to_owned(),
            kind,
            status,
            requested_at: Timestamp::from_unix_secs(requested_at).expect("a time"),
            requested_by: "mattermost@ops".to_owned(),
            expires_at: Timestamp::from_unix_secs(requested_at + 60).expect("a time"),
            completed_at: None,
            result_detail: None,
            tmux_session: None,
        }
    }

    #[test]
    fn the_detail_is_a_key_value_list_of_everything_the_spec_lists() {
        let session = row(
            SESSION,
            "needs_approval",
            json!({
                "model": "claude-sonnet-5",
                "permission_mode": "default",
                "last_tool": "Bash",
                "subagents_active": 2,
                "started_at": "2026-12-08T22:00:00.000Z",
                "state_since": before(3 * HOUR + 5 * MINUTE),
                "pending_action": {"action_id": "a", "kind": "kill", "status": "delivered"},
            }),
        );
        let actions = [
            action(ActionKind::Kill, ActionStatus::Delivered, NOW_SECS - 30),
            action(ActionKind::Resume, ActionStatus::Succeeded, NOW_SECS - 600),
            action(ActionKind::Kill, ActionStatus::Rejected, NOW_SECS - 7_200),
            action(ActionKind::Kill, ActionStatus::Expired, NOW_SECS - 9_000),
        ];
        assert_eq!(
            detail(&session, &actions, now(), &utc()),
            "- 상태: ⏳ 승인 대기 · kill 중\n\
             - 기기: mac-b\n\
             - 프로젝트: ccwatch\n\
             - cwd: /Users/alice/working/ccwatch\n\
             - 모델: claude-sonnet-5\n\
             - 권한 모드: default\n\
             - 마지막 도구: Bash\n\
             - 마지막 프롬프트: 슬라이드에 Mattermost 지원을 추가해 줘\n\
             - 시작 시각: 2026-12-08 22:00:00 UTC\n\
             - 상태 지속: 3시간 5분\n\
             - 서브에이전트: 2\n\
             - 진행 중인 조작: kill (전달됨)\n\
             - 최근 원격 조작: kill · 전달됨 · 2026-12-08 23:59:30 UTC / resume · 성공 · 2026-12-08 23:50:00 UTC / kill · 거절됨 · 2026-12-08 22:00:00 UTC"
        );
        assert_eq!(DETAIL_ACTIONS, 3);
    }

    #[test]
    fn the_detail_writes_only_its_times_in_the_readers_time_zone() {
        let session = row(
            SESSION,
            "working",
            json!({
                "started_at": "2026-12-08T22:00:00.000Z",
                "state_since": before(3 * HOUR + 5 * MINUTE),
            }),
        );
        let actions = [
            action(ActionKind::Kill, ActionStatus::Delivered, NOW_SECS - 30),
            action(ActionKind::Resume, ActionStatus::Succeeded, NOW_SECS - 600),
        ];
        // 시작 시각과 원격 조작 시각만 시간대로 바뀝니다. 지속 시간은 상대값이라
        // 그대로입니다.
        for (zone, started, first, second) in [
            (
                kst(),
                "2026-12-09 07:00:00 KST",
                "2026-12-09 08:59:30 KST",
                "2026-12-09 08:50:00 KST",
            ),
            (
                new_york(),
                "2026-12-08 17:00:00 EST",
                "2026-12-08 18:59:30 EST",
                "2026-12-08 18:50:00 EST",
            ),
            (
                numeric_ist(),
                "2026-12-09 03:30:00 (+05:30)",
                "2026-12-09 05:29:30 (+05:30)",
                "2026-12-09 05:20:00 (+05:30)",
            ),
        ] {
            let text = detail(&session, &actions, now(), &zone);
            assert_eq!(
                detail_line(&text, "- 시작 시각: "),
                format!("- 시작 시각: {started}"),
                "{zone:?}"
            );
            assert_eq!(
                detail_line(&text, "- 상태 지속: "),
                "- 상태 지속: 3시간 5분",
                "{zone:?}"
            );
            assert_eq!(
                detail_line(&text, "- 최근 원격 조작: "),
                format!("- 최근 원격 조작: kill · 전달됨 · {first} / resume · 성공 · {second}"),
                "{zone:?}"
            );
            // 그 밖의 줄은 어느 시간대에서도 같습니다.
            assert!(
                text.contains("\n- cwd: /Users/alice/working/ccwatch\n"),
                "{text}"
            );
            assert_eq!(text.lines().count(), 13, "{text}");
        }
        // 시작 시각을 읽을 수 없는 세션은 어느 시간대에서도 `-`입니다.
        let unreadable = row(SESSION, "working", json!({"started_at": "yesterday"}));
        let text = detail(&unreadable, &[], now(), &kst());
        assert_eq!(
            detail_line(&text, "- 시작 시각: "),
            "- 시작 시각: -",
            "{text}"
        );
    }

    /// 목록에서 `key`로 시작하는 줄입니다.
    fn detail_line<'a>(detail: &'a str, key: &str) -> &'a str {
        detail
            .lines()
            .find(|line| line.starts_with(key))
            .unwrap_or_else(|| panic!("{key} is missing: {detail}"))
    }

    #[test]
    fn a_detail_with_nothing_optional_still_lists_every_key() {
        let empty = json!({
            "host": null,
            "project": null,
            "cwd": null,
            "last_prompt_excerpt": null,
            "started_at": null,
            "state_since": null,
            "acked": true,
        });
        assert_eq!(
            detail(&row("s-1", "dead", empty), &[], now(), &utc()),
            "- 상태: 💀 죽음 (확인함)\n\
             - 기기: -\n\
             - 프로젝트: -\n\
             - cwd: -\n\
             - 모델: -\n\
             - 권한 모드: -\n\
             - 마지막 도구: -\n\
             - 마지막 프롬프트: -\n\
             - 시작 시각: -\n\
             - 상태 지속: -\n\
             - 서브에이전트: 0\n\
             - 진행 중인 조작: 없음\n\
             - 최근 원격 조작: 없음"
        );
    }

    #[test]
    fn the_detail_cuts_the_prompt_at_100_characters_and_escapes_the_rest() {
        let session = row(
            SESSION,
            "working",
            json!({
                "last_prompt_excerpt": format!("@channel {}\n|x|", "가".repeat(101)),
                "cwd": "/work/a_b*c",
                "host": "mac-b`x`",
            }),
        );
        let text = detail(&session, &[], now(), &utc());
        let prompt = text
            .lines()
            .find(|line| line.starts_with("- 마지막 프롬프트: "))
            .expect("the prompt line")
            .trim_start_matches("- 마지막 프롬프트: ");
        // 이스케이프한 글을 100글자로 자르고 `…`를 붙였습니다. 멘션은 이스케이프된
        // 채이고 표 글자(`|`)와 개행은 끝까지 오지 않습니다.
        assert_eq!(prompt.chars().count(), 101, "{prompt}");
        assert!(prompt.starts_with("\\@channel "), "{prompt}");
        assert!(prompt.ends_with('…'), "{prompt}");
        assert!(!prompt.contains('|'), "{prompt}");
        assert!(!prompt.contains('\n'));
        assert!(text.contains("\n- cwd: /work/a\\_b\\*c\n"), "{text}");
        assert!(text.contains("\n- 기기: mac-b'x'\n"), "{text}");
    }

    // ---- §3.3 ----

    #[test]
    fn a_sent_action_names_the_kind_the_id_and_the_host() {
        assert_eq!(
            action_sent(ActionKind::Kill, "0b1d96c1", "mac-b"),
            "kill 요청을 보냈습니다: `0b1d96c1` (mac-b). 결과는 채널 알림이나 `/ccw show 0b1d96c1`로 확인하세요."
        );
        assert_eq!(
            action_sent(ActionKind::Resume, "0b1d96c1", "my|mac"),
            "resume 요청을 보냈습니다: `0b1d96c1` (my\\|mac). 결과는 채널 알림이나 `/ccw show 0b1d96c1`로 확인하세요."
        );
    }

    // ---- `map` (docs/tasks/m6.md §4) ----

    /// 링크의 기본 주소입니다. 설정을 읽을 때 끝의 `/`를 뗀 모양입니다.
    const BASE: &str = "http://100.64.0.10:7878";

    /// 기본 주소 `base`로 건 `/ccw map`의 링크 줄입니다.
    fn links(base: &str) -> String {
        format!("웹 화면: [구조 맵]({base}/#/map) · [타임라인]({base}/#/timeline)")
    }

    /// 지금의 구조입니다. `hosts`는 (기기 id, 이름, 연결됨)이고 `sessions`는 세션 행에
    /// 기기 id를 더한 것입니다([`placed`]). 들어온 차례와 상관없이 모델이 기기를
    /// 이름순으로 놓습니다.
    fn structure(hosts: &[(i64, &str, bool)], sessions: &[Value]) -> Snapshot {
        let host_rows: Vec<Value> = hosts
            .iter()
            .map(|(id, name, online)| {
                json!({
                    "host_id": id,
                    "name": name,
                    "status": if *online { "online" } else { "offline" },
                })
            })
            .collect();
        // `/ccw map`은 `http::mattermost`와 같이 접기 전 전체 구조로 받아 자체 접기를 합니다.
        live_with(sessions, &host_rows, now(), None, false, true)
    }

    /// 기기 `host_id`의 세션 행입니다.
    fn placed(host_id: i64, session_id: &str, state: &str, extra: Value) -> Value {
        let mut row = row(session_id, state, extra);
        row["host_id"] = json!(host_id);
        row
    }

    #[test]
    fn the_map_is_one_line_per_host_with_the_non_zero_counts() {
        let sessions = [
            placed(
                2,
                "bbbb1111-2222-4333-8444-555566667777",
                "unknown",
                json!({}),
            ),
            placed(1, SESSION, "working", json!({})),
            // 같은 기기의 다른 프로젝트입니다. 프로젝트는 묶어 세지 않습니다.
            placed(
                1,
                "aaaaaaaa-2222-4333-8444-555566667777",
                "working",
                json!({"project": "~/x/other", "cwd": "/opt/other"}),
            ),
            placed(
                1,
                "aaaa1111-2222-4333-8444-555566667777",
                "needs_approval",
                json!({}),
            ),
            placed(
                1,
                "aaaa2222-2222-4333-8444-555566667777",
                "errored",
                json!({}),
            ),
            placed(1, "aaaa3333-2222-4333-8444-555566667777", "dead", json!({})),
            placed(
                1,
                "aaaa4444-2222-4333-8444-555566667777",
                "dead",
                json!({"state_since": before(23 * HOUR)}),
            ),
            placed(
                1,
                "aaaa5555-2222-4333-8444-555566667777",
                "waiting_input",
                json!({}),
            ),
            placed(1, "aaaa6666-2222-4333-8444-555566667777", "idle", json!({})),
            placed(
                1,
                "aaaa7777-2222-4333-8444-555566667777",
                "starting",
                json!({}),
            ),
            // 모델의 포함 규칙(`GET /api/v1/map`)입니다. 끝난 세션과 24시간 넘게 죽은
            // 세션은 구조에 들어오지 않으므로 세지 않습니다.
            placed(
                1,
                "aaaa8888-2222-4333-8444-555566667777",
                "ended",
                json!({}),
            ),
            placed(
                1,
                "aaaa9999-2222-4333-8444-555566667777",
                "dead",
                json!({"state_since": before(2 * DAY)}),
            ),
        ];
        let snapshot = structure(
            &[
                (2, "mac-c", false),
                (3, "linux-a", true),
                (1, "mac-b", true),
            ],
            &sessions,
        );
        // 기기는 들어온 차례(mac-c, linux-a, mac-b)가 아니라 모델이 놓은 이름순입니다.
        assert_eq!(
            map(&snapshot, Some(BASE), &[]),
            format!(
                "**세션 10개** ({MAP_SCOPE})\n\
                 - linux-a: 세션 없음\n\
                 - mac-b: ⏳ 승인 대기 1 · ❗ 오류 1 · 💀 죽음 2 · 🔵 작업 중 2 · 💬 입력 대기 1 · 💤 유휴 1 · 🟢 시작 1\n\
                 - mac-c (오프라인): ❔ 모름 1\n\
                 \n\
                 {}",
                links(BASE)
            )
        );
        assert_eq!(MAP_SCOPE, "끝난 세션과 24시간 넘게 죽은 세션 제외");
        assert_eq!(MAP_OFFLINE, "(오프라인)");
        assert_eq!(MAP_NO_SESSIONS, "세션 없음");
    }

    #[test]
    fn the_map_counts_every_state_with_the_labels_of_the_ls_table() {
        for state in [
            "needs_approval",
            "errored",
            "dead",
            "working",
            "waiting_input",
            "idle",
            "starting",
            "unknown",
        ] {
            let sessions = [
                placed(1, SESSION, state, json!({})),
                placed(1, "aaaa1111-2222-4333-8444-555566667777", state, json!({})),
            ];
            let snapshot = structure(&[(1, "mac-b", true)], &sessions);
            // `/ccw ls`의 상태 칸과 같은 표기에 개수만 붙습니다.
            let ls_label = one_row(state, json!({}))[0].clone();
            assert_eq!(
                map(&snapshot, None, &[]).lines().nth(1),
                Some(format!("- mac-b: {ls_label} 2").as_str()),
                "{state}"
            );
        }
        // 확인한 죽음도 개수에 들어가고 `ls`와 달리 `(확인함)`을 적지 않습니다.
        let snapshot = structure(
            &[(1, "mac-b", true)],
            &[placed(1, SESSION, "dead", json!({ "acked": true }))],
        );
        assert_eq!(
            map(&snapshot, None, &[]).lines().nth(1),
            Some("- mac-b: 💀 죽음 1")
        );
        // 끝난 세션은 구조에 들어오지 않으므로 `⚪ 종료`는 `/ccw map`에 나오지
        // 않습니다. 세션이 없으면 그렇게 적습니다.
        let snapshot = structure(
            &[(1, "mac-b", true)],
            &[placed(1, SESSION, "ended", json!({}))],
        );
        assert_eq!(
            map(&snapshot, None, &[])
                .lines()
                .take(2)
                .collect::<Vec<_>>(),
            [
                format!("**세션 0개** ({MAP_SCOPE})").as_str(),
                "- mac-b: 세션 없음"
            ],
            "ended sessions are left out"
        );
    }

    #[test]
    fn the_map_links_to_the_web_ui_only_when_a_base_url_is_configured() {
        let snapshot = structure(
            &[(1, "mac-b", true)],
            &[placed(1, SESSION, "working", json!({}))],
        );
        let with_links = map(&snapshot, Some(BASE), &[]);
        let lines: Vec<&str> = with_links.lines().collect();
        assert_eq!(lines.len(), 4, "{with_links}");
        assert_eq!(lines[3], links(BASE));
        // 역방향 프록시의 경로 접두사 아래도 둘 수 있습니다.
        let prefixed = map(&snapshot, Some("https://hub.example/ts/ccwatch"), &[]);
        assert_eq!(
            prefixed.lines().last(),
            Some(
                "웹 화면: [구조 맵](https://hub.example/ts/ccwatch/#/map) · [타임라인](https://hub.example/ts/ccwatch/#/timeline)"
            )
        );
        // 주소가 없으면 링크를 빼고 그 사실을 한 줄로 적습니다. 앞의 줄은 그대로입니다.
        let without = map(&snapshot, None, &[]);
        let bare: Vec<&str> = without.lines().collect();
        assert_eq!(bare.len(), 4, "{without}");
        assert_eq!(bare[..3], lines[..3], "{without}");
        assert_eq!(bare[3], MAP_NO_LINKS);
        assert_eq!(
            MAP_NO_LINKS,
            "웹 화면 주소(`[mattermost.actions] hub_url` 또는 `[dist] public_url`)가 설정되지 않아 링크를 걸지 않습니다."
        );
        assert!(!without.contains("]("), "{without}");
        assert!(!without.contains("http"), "{without}");
    }

    #[test]
    fn a_hostile_host_name_stays_one_line_and_cannot_link_or_mention() {
        let sessions = [placed(7, SESSION, "working", json!({}))];
        let snapshot = structure(
            &[(7, "my|mac @ops [x](http://evil.example)\nline", false)],
            &sessions,
        );
        let text = map(&snapshot, Some(BASE), &[]);
        let lines: Vec<&str> = text.lines().collect();
        // 기기 이름에 든 개행은 공백이 되어 기기 하나는 한 줄로 남습니다.
        assert_eq!(lines.len(), 4, "{text}");
        assert_eq!(
            lines[1],
            "- my\\|mac \\@ops \\[x\\](http://evil.example) line (오프라인): 🔵 작업 중 1"
        );
        assert_eq!(lines[3], links(BASE));
        // 기기 이름의 표·멘션 글자와 대괄호는 이스케이프되어 있어 표가 깨지거나
        // 멘션·링크가 되지 않습니다. (`](`라는 글자는 이스케이프한 뒤에도 남으므로
        // 링크 수로 세지 않습니다. 마크다운이 보는 것은 이스케이프된 대괄호입니다.)
        for (never, escaped) in [
            ("my|mac", "my\\|mac"),
            (" @ops", " \\@ops"),
            ("[x]", "\\[x\\]"),
        ] {
            assert!(!text.contains(never), "{never:?} was not escaped: {text}");
            assert!(lines[1].contains(escaped), "{escaped:?} is missing: {text}");
        }

        // 주소 안의 괄호는 `[글](주소)`의 끝으로 읽히므로 percent 표기로 바꿉니다.
        let text = map(&snapshot, Some("http://hub.example/cc(watch)"), &[]);
        assert!(
            text.ends_with(
                "웹 화면: [구조 맵](http://hub.example/cc%28watch%29/#/map) · [타임라인](http://hub.example/cc%28watch%29/#/timeline)"
            ),
            "{text}"
        );
    }

    #[test]
    fn an_empty_map_says_so_and_still_links() {
        let empty = structure(&[], &[]);
        // 접을 목록(셋째 인자)이 비어 있으면 접기 전의 글입니다.
        assert_eq!(
            map(&empty, Some(BASE), &[]),
            format!("{MAP_EMPTY}\n\n{}", links(BASE))
        );
        assert_eq!(
            map(&empty, None, &[]),
            format!("{MAP_EMPTY}\n\n{MAP_NO_LINKS}")
        );
        // 구조 맵 SVG의 빈 상태와 같은 낱말에 마침표를 붙인 것입니다.
        assert_eq!(MAP_EMPTY, format!("{}.", crate::map::svg::EMPTY_TEXT));
    }

    #[test]
    fn the_usage_text_lists_every_command() {
        let usage = help();
        for command in [
            "`ls`",
            "`ls all`",
            "`show <접두사>`",
            "`map`",
            "`kill <id8>`",
            "`resume <id8>`",
        ] {
            assert!(usage.contains(command), "{command} is missing: {usage}");
        }
        // 모르는 명령에는 적은 낱말을 되돌려 쓰고 사용법을 따릅니다.
        assert_eq!(unknown("lst"), format!("모르는 명령입니다: lst\n\n{usage}"));
        // 되돌려 쓴 낱말은 이스케이프되고 40글자로 잘립니다.
        assert_eq!(
            unknown("@channel"),
            format!("모르는 명령입니다: \\@channel\n\n{usage}")
        );
        assert_eq!(
            unknown(&"x".repeat(50)),
            format!("모르는 명령입니다: {}\n\n{usage}", "x".repeat(40))
        );
    }

    // ---- 고정 상태 글 (docs/tasks/m5-2.md §4, §6-2) ----

    /// 글의 첫 줄(갱신 시각)입니다.
    fn head(post: &str) -> &str {
        post.lines().next().unwrap_or_default()
    }

    /// 고정 상태 글을 만들고, 전체 글이 "첫 줄 + 본문"인지 확인합니다. 본문은 첫 줄을
    /// 뺀 나머지로, 지난번 보낸 글과 비교하는 데 씁니다.
    fn status(rows: &[Value], zone: &TimeZone) -> StatusPost {
        let post = status_post(rows, now(), zone);
        assert_eq!(
            post.post,
            format!("{}\n{}", head(&post.post), post.body),
            "the post is its time line and the body"
        );
        assert!(post.post.ends_with(STATUS_FOOTER), "{}", post.post);
        post
    }

    /// 세션 id의 앞 여덟 글자가 `n`인 `working` 세션 행입니다. 표의 id 칸으로 행을
    /// 서로 구별할 수 있습니다.
    fn working(n: u32) -> Value {
        session(n, "working")
    }

    /// 글의 데이터 행 수와 `…외 N개`의 N입니다. 넘친 행이 없으면 `None`입니다.
    fn shown_and_hidden(post: &str) -> (usize, Option<usize>) {
        let shown = data_rows(post).lines().count();
        let hidden = post
            .lines()
            .find_map(|line| line.strip_prefix("…외 ")?.strip_suffix("개")?.parse().ok());
        (shown, hidden)
    }

    /// `list`의 표 데이터 행만 모은 글입니다(제목·머리글·남은 개수는 뺍니다).
    fn data_rows(markdown: &str) -> String {
        let mut out = String::new();
        for line in markdown
            .lines()
            .filter(|line| line.starts_with("| ") && line.contains("`"))
        {
            out.push_str(line);
            out.push('\n');
        }
        out
    }

    #[test]
    fn the_status_post_has_the_shape_of_the_spec() {
        let mut rows = vec![row(SESSION, "needs_approval", json!({}))];
        rows.extend((1..=11).map(working));
        let post = status(&rows, &kst()).post;

        // 시험의 "지금"은 2026-12-09T00:00Z이고, 그 시간대의 벽시계로 적습니다.
        let lines: Vec<&str> = post.lines().collect();
        assert_eq!(lines[0], "#### 📋 현재 세션 — 갱신 2026-12-09 09:00 KST");
        assert_eq!(
            lines[1], "**진행 중 12개** · ⏳ 승인 대기 1 · 🔵 작업 중 11",
            "{}",
            lines[1]
        );
        // 표는 `ls`와 같은 머리글과 같은 행입니다.
        assert_eq!(
            (lines[2], lines[3]),
            (
                "| 상태 | 기기 | 프로젝트 | id | 마지막 프롬프트 | 지속 |",
                "|---|---|---|---|---|---|"
            )
        );
        assert_eq!(lines.len(), 1 + 1 + 2 + rows.len() + 1, "{post}");
        assert_eq!(
            data_rows(&post),
            data_rows(&list(&rows, false, now(), None)),
            "the pinned post and `/ccw ls` draw the same rows in the same order"
        );
        // 승인 대기가 먼저이고, 그 뒤로 작업 중인 세션이 저장소 순서대로 옵니다.
        assert_eq!(
            lines[4],
            "| ⏳ 승인 대기 | mac-b | ccwatch | `0b1d96c1` | 슬라이드에 Mattermost 지원을 추가해 줘 | 12분 |"
        );
        assert_eq!(
            lines[lines.len() - 2],
            "| 🔵 작업 중 | mac-b | ccwatch | `0000000b` | 슬라이드에 Mattermost 지원을 추가해 줘 | 12분 |"
        );
        assert_eq!(lines[lines.len() - 1], STATUS_FOOTER);
        assert_eq!(
            STATUS_FOOTER,
            "_`/ccw ls`·`/ccw show <id>`로 자세히 볼 수 있습니다._"
        );
        assert!(!post.ends_with('\n'), "{post}");
        assert_eq!(shown_and_hidden(&post), (12, None));
    }

    #[test]
    fn the_summary_lists_every_non_zero_state_in_order_and_omits_the_zeroes() {
        let rows = [
            row(SESSION, "needs_approval", json!({})),
            row("aaaa1111-2222-4333-8444-555566667777", "errored", json!({})),
            row("aaaa2222-2222-4333-8444-555566667777", "dead", json!({})),
            working(1),
            row(
                "aaaa3333-2222-4333-8444-555566667777",
                "waiting_input",
                json!({}),
            ),
            row("aaaa4444-2222-4333-8444-555566667777", "idle", json!({})),
            row(
                "aaaa5555-2222-4333-8444-555566667777",
                "starting",
                json!({}),
            ),
            row("aaaa6666-2222-4333-8444-555566667777", "unknown", json!({})),
        ];
        let post = status(&rows, &utc()).post;
        assert_eq!(
            post.lines().nth(1),
            Some(
                "**진행 중 8개** · ⏳ 승인 대기 1 · ❗ 오류 1 · 💀 죽음 1 · 🔵 작업 중 1 · 💬 입력 대기 1 · 💤 유휴 1 · 🟢 시작 1 · ❔ 모름 1"
            ),
            "{post}"
        );
        assert_eq!(
            shown_and_hidden(&post),
            (8, None),
            "unacknowledged deaths stay in the table"
        );

        // 모르는 상태 이름은 `unknown`으로 셉니다. 끝난 세션도 넘어오면 표기대로 셉니다.
        let rows = [
            row(
                "aaaa7777-2222-4333-8444-555566667777",
                "something-new",
                json!({}),
            ),
            row("aaaa8888-2222-4333-8444-555566667777", "ended", json!({})),
            working(1),
            working(2),
        ];
        let post = status(&rows, &utc()).post;
        assert_eq!(
            post.lines().nth(1),
            Some("**진행 중 4개** · 🔵 작업 중 2 · ❔ 모름 1 · ⚪ 종료 1"),
            "{post}"
        );
    }

    #[test]
    fn acknowledged_deaths_leave_the_table_but_stay_in_the_count() {
        let acknowledged = [
            row(
                "aaaa1111-2222-4333-8444-555566667777",
                "dead",
                json!({"acked": true}),
            ),
            row(
                "aaaa2222-2222-4333-8444-555566667777",
                "errored",
                json!({"acked": true}),
            ),
        ];
        let rows = [
            acknowledged[0].clone(),
            row("aaaa3333-2222-4333-8444-555566667777", "dead", json!({})),
            working(1),
            acknowledged[1].clone(),
            row("aaaa4444-2222-4333-8444-555566667777", "errored", json!({})),
            working(2),
        ];
        let post = status(&rows, &utc()).post;

        // 개수에는 들어가고(모두 6개) 표에서는 빠집니다.
        assert_eq!(
            post.lines().nth(1),
            Some("**진행 중 6개** · ❗ 오류 2 · 💀 죽음 2 · 🔵 작업 중 2"),
            "{post}"
        );
        for id in ["aaaa1111", "aaaa2222"] {
            assert!(
                !post.contains(&format!("`{id}`")),
                "{id} is acknowledged and must not take a row: {post}"
            );
        }
        for id in ["aaaa3333", "aaaa4444", "00000001", "00000002"] {
            assert!(
                post.contains(&format!("`{id}`")),
                "an unacknowledged session keeps its row: {post}"
            );
        }
        assert_eq!(shown_and_hidden(&post), (4, None));

        // 확인한 죽음은 "…외 N개"에도 세지 않습니다. 확인하지 않은 45개만 넘칩니다.
        let mut many: Vec<Value> = (0..45).map(working).collect();
        many.extend(acknowledged.iter().cloned());
        let post = status(&many, &utc()).post;
        assert_eq!(shown_and_hidden(&post), (40, Some(5)), "{post}");
        assert!(post.contains("**진행 중 47개**"), "{post}");

        // 확인한 죽음·오류만 있으면 표 대신 "없습니다"이지만 개수는 그대로입니다.
        let post = status(&acknowledged, &utc()).post;
        assert_eq!(
            post,
            "#### 📋 현재 세션 — 갱신 2026-12-09 00:00 UTC\n\
             **진행 중 2개** · ❗ 오류 1 · 💀 죽음 1\n\
             진행 중인 세션이 없습니다.\n\
             _`/ccw ls`·`/ccw show <id>`로 자세히 볼 수 있습니다._"
        );
    }

    #[test]
    fn an_empty_status_post_has_no_table() {
        assert_eq!(
            status_post(&[], now(), &utc()).post,
            "#### 📋 현재 세션 — 갱신 2026-12-09 00:00 UTC\n\
             **진행 중 0개**\n\
             진행 중인 세션이 없습니다.\n\
             _`/ccw ls`·`/ccw show <id>`로 자세히 볼 수 있습니다._"
        );
        assert_eq!(
            status_post(&[], now(), &utc()).body,
            "**진행 중 0개**\n진행 중인 세션이 없습니다.\n\
             _`/ccw ls`·`/ccw show <id>`로 자세히 볼 수 있습니다._"
        );
        assert_eq!(STATUS_EMPTY, "진행 중인 세션이 없습니다.");
    }

    #[test]
    fn the_table_stops_at_40_rows_and_counts_the_rest() {
        let rows: Vec<Value> = (0..45).map(working).collect();
        let post = status(&rows, &utc()).post;
        let lines: Vec<&str> = post.lines().collect();
        // 첫 줄, 요약 줄, 표 머리글 두 줄, 40행, 남은 개수, 안내 줄.
        assert_eq!(lines.len(), 1 + 1 + 2 + STATUS_ROWS + 1 + 1, "{post}");
        assert_eq!(shown_and_hidden(&post), (40, Some(5)));
        assert_eq!(lines[lines.len() - 2], "…외 5개");
        let id_of = |row: &Value| format!("`{}`", short_id(session_id(row)));
        assert!(post.contains(&id_of(&rows[0])), "{post}");
        assert!(
            post.contains(&id_of(&rows[39])),
            "the 40th row is kept: {post}"
        );
        assert!(!post.contains(&id_of(&rows[40])), "{post}");
        assert_eq!(STATUS_ROWS, 40);

        // 정확히 40행이면 남는 것이 없습니다.
        let exact = status(&rows[..40], &utc()).post;
        assert_eq!(shown_and_hidden(&exact), (40, None));
        assert!(!exact.contains("…외"), "{exact}");
    }

    #[test]
    fn the_time_zone_is_written_in_the_time_line_and_only_there() {
        let rows = [row(SESSION, "needs_approval", json!({})), working(1)];
        // 시험의 "지금"(2026-12-09T00:00Z)을 각 시간대로 적은 첫 줄입니다.
        let cases = [
            (utc(), "2026-12-09 00:00 UTC"),
            (kst(), "2026-12-09 09:00 KST"),
            (new_york(), "2026-12-08 19:00 EST"),
            (numeric_ist(), "2026-12-09 05:30 (+05:30)"),
            (minus_3_30(), "2026-12-08 20:30 (-03:30)"),
        ];
        let mut bodies = Vec::new();
        for (zone, clock) in cases {
            let post = status(&rows, &zone);
            assert_eq!(
                head(&post.post),
                format!("#### 📋 현재 세션 — 갱신 {clock}"),
                "{zone:?}"
            );
            assert!(
                !post.body.contains("갱신 "),
                "the time is in the first line only: {}",
                post.body
            );
            assert_eq!(post.body.lines().count(), 1 + 2 + 2 + 1);
            bodies.push(post.body);
        }
        // 시간대는 첫 줄만 바꿉니다. 본문은 어느 시간대에서도 같습니다.
        assert!(bodies.iter().all(|body| *body == bodies[0]));

        // 분 단위로 쓰고, 하루를 넘어가면 날짜도 바뀝니다.
        let later = status_post(&rows, at(15 * MINUTE + 10), &kst());
        assert_eq!(
            head(&later.post),
            "#### 📋 현재 세션 — 갱신 2026-12-09 09:15 KST"
        );
        let across_days = status_post(&rows, at(-MINUTE), &new_york());
        assert_eq!(
            head(&across_days.post),
            "#### 📋 현재 세션 — 갱신 2026-12-08 18:59 EST"
        );
        // 여름에는 같은 시간대라도 약어와 오프셋이 다릅니다. 2027-06-27T00:00Z입니다.
        let summer = status_post(&rows, at(200 * DAY), &new_york());
        assert_eq!(
            head(&summer.post),
            "#### 📋 현재 세션 — 갱신 2027-06-26 20:00 EDT"
        );
    }

    #[test]
    fn a_hostile_prompt_stays_inside_its_cell_in_the_pinned_post() {
        const LINK: &str = "@channel |[x](http://evil.example)\n둘째 줄 ~취소~";
        let rows = [
            row(
                SESSION,
                "working",
                json!({
                    "last_prompt_excerpt": LINK,
                    "host": "my|mac",
                    "project": "@team",
                }),
            ),
            row(
                "bbbb1111-2222-4333-8444-555566667777",
                "needs_approval",
                json!({"last_prompt_excerpt": "@here everyone".repeat(4)}),
            ),
        ];
        let post = status(&rows, &utc()).post;
        let lines: Vec<&str> = post.lines().collect();
        assert_eq!(lines.len(), 1 + 1 + 2 + 2 + 1, "{post}");
        for line in &lines[4..6] {
            assert_eq!(cells(line).len(), 6, "{line}");
        }
        // 표는 `/ccw ls`와 글자까지 같습니다. 이스케이프는 한 곳에서 합니다.
        assert_eq!(
            data_rows(&post),
            data_rows(&list(&rows, false, now(), None))
        );
        assert!(post.contains("| my\\|mac | \\@team |"), "{post}");
        assert!(
            post.contains("| \\@channel \\|\\[x\\](http://evil.… | 12분 |"),
            "{post}"
        );
        for (never, escaped) in [
            (" @channel", " \\@channel"),
            ("my|mac", "my\\|mac"),
            (" @team", " \\@team"),
            ("[x](", "\\[x\\]("),
        ] {
            assert!(!post.contains(never), "{never:?} was not escaped: {post}");
            assert!(post.contains(escaped), "{escaped:?} is missing: {post}");
        }
        // 데이터 행 안에 개행이 없습니다.
        assert!(lines[4..6].iter().all(|line| !line.contains('\n')));
    }

    #[test]
    fn the_post_never_exceeds_16000_characters() {
        // 프로젝트 이름은 표에서 이스케이프되므로(`_`는 `\_`가 됩니다) 번호는 `-`로
        // 붙입니다.
        let long_project = |n: u32| {
            let mut row = working(n);
            row["project"] = Value::String(format!("{}-{n}", "p".repeat(700)));
            row
        };
        let rows: Vec<Value> = (0..40).map(long_project).collect();
        let post = status(&rows, &utc()).post;
        let (shown, hidden) = shown_and_hidden(&post);
        assert!(
            post.chars().count() <= STATUS_MAX_CHARS,
            "{} chars",
            post.chars().count()
        );
        // 뒤의 행부터 뺍니다. 앞의 행만 남고 뺀 수가 적힙니다.
        assert!(shown > 0 && shown < STATUS_ROWS, "{shown} rows are kept");
        assert_eq!(hidden, Some(40 - shown), "{post}");
        // 칸 뒤의 ` | `까지 맞춰 `p-2`가 `p-20`에 들리지 않게 합니다.
        assert!(
            post.contains(&format!("p-{} | `", shown - 1)),
            "the last kept row is #{shown}: the first {shown} rows are kept"
        );
        assert!(!post.contains(&format!("p-{shown} | `")), "{post}");
        // 한 행을 더 넣으면 넘습니다. 즉 넣을 수 있는 만큼은 다 넣었습니다.
        let one_more = table([(&rows[shown], 0)], now()).chars().count();
        assert!(
            post.chars().count() + one_more > STATUS_MAX_CHARS,
            "{} + {one_more}",
            post.chars().count()
        );
        assert_eq!(STATUS_MAX_CHARS, 16_000);

        // 이스케이프로 길어진 글도 같은 상한 안에 듭니다.
        let hostile: Vec<Value> = (0..40)
            .map(|n| {
                let mut row = working(n);
                row["project"] = Value::String("@".repeat(500));
                row
            })
            .collect();
        let post = status(&hostile, &utc()).post;
        assert!(post.chars().count() <= STATUS_MAX_CHARS);
        assert!(shown_and_hidden(&post).0 < 40);

        // 한 행이 상한보다 크면 표는 머리글만 남고 모두 "외"가 됩니다. 글은 넘지 않습니다.
        let mut giant = working(1);
        giant["project"] = Value::String("g".repeat(20_000));
        let post = status(&[giant], &utc()).post;
        assert!(post.chars().count() <= STATUS_MAX_CHARS);
        assert_eq!(shown_and_hidden(&post), (0, Some(1)));
        assert_eq!(
            post.lines().skip(2).collect::<Vec<_>>(),
            [
                "| 상태 | 기기 | 프로젝트 | id | 마지막 프롬프트 | 지속 |",
                "|---|---|---|---|---|---|",
                "…외 1개",
                STATUS_FOOTER,
            ]
        );
    }

    // ---- 행 순서: `needs_approval` → `working` → `starting` → 나머지 (§3.1, M5 2단계 §4) ----

    /// 세션 id의 앞 여덟 글자가 `n`이고 상태가 `state`인 세션 행입니다. 표의 id 칸으로
    /// 행을 서로 구별할 수 있습니다.
    fn session(n: u32, state: &str) -> Value {
        row(
            &format!("{n:08x}-2222-4333-8444-555566667777"),
            state,
            json!({}),
        )
    }

    /// 행들의 id 앞 여덟 글자입니다. 순서를 비교하는 데 씁니다.
    fn ids<'a>(rows: impl IntoIterator<Item = &'a Value>) -> Vec<&'a str> {
        rows.into_iter()
            .map(|row| short_id(session_id(row)))
            .collect()
    }

    /// `session`이 만드는 행의 id 앞 여덟 글자입니다.
    fn hex_ids(range: impl Iterator<Item = u32>) -> Vec<String> {
        range.map(|n| format!("{n:08x}")).collect()
    }

    /// 표의 데이터 행에서 id 칸(인라인 코드 안의 앞 8자)을 모은 것입니다.
    fn table_ids(markdown: &str) -> Vec<String> {
        data_rows(markdown)
            .lines()
            .map(|line| cells(line)[3].trim_matches('`').to_owned())
            .collect()
    }

    #[test]
    fn mattermost_rows_put_needs_approval_working_starting_first_in_store_order_inside_each_group()
    {
        // 상태가 섞인 순서로 넣습니다(승인 대기, 죽음, 작업 중, 입력 대기, 시작, 유휴,
        // 작업 중, 모름, 시작, 종료, 승인 대기). 작업 중과 시작은 서로 떨어져 있고,
        // 승인 대기 하나는 맨 뒤에 있습니다.
        let rows = [
            session(1, "needs_approval"),
            session(2, "dead"),
            session(3, "working"),
            session(4, "waiting_input"),
            session(5, "starting"),
            session(6, "idle"),
            session(7, "working"),
            session(8, "something-new"),
            session(9, "starting"),
            session(10, "ended"),
            session(11, "needs_approval"),
        ];
        let ordered = ids(mattermost_order(&rows));
        // 앞은 승인 대기(1, 11), 작업 중(3, 7), 시작(5, 9)입니다. 모두 들어온
        // 순서입니다.
        assert_eq!(
            &ordered[..6],
            [
                "00000001", "0000000b", "00000003", "00000007", "00000005", "00000009"
            ]
        );
        // 나머지는 저장소가 준 순서 그대로입니다(안정 정렬). 모르는 상태도 여기에
        // 속합니다.
        assert_eq!(
            &ordered[6..],
            ["00000002", "00000004", "00000006", "00000008", "0000000a"]
        );
        // 입력은 바뀌지 않고, 행이 없으면 없습니다.
        assert_eq!(ids(&rows)[0], "00000001");
        assert!(mattermost_order(&[]).is_empty());
        // 상태 열이 없거나 글이 아닌 행은 나머지 묶음에 들어가고 글은 그대로입니다.
        let mut null_state = session(12, "idle");
        null_state["display_state"] = Value::Null;
        let mut no_state = session(13, "idle");
        no_state
            .as_object_mut()
            .expect("an object")
            .remove("display_state");
        assert_eq!(
            ids(mattermost_order(&[
                null_state,
                session(14, "working"),
                no_state
            ])),
            ["0000000e", "0000000c", "0000000d"]
        );
    }

    #[test]
    fn the_30_row_limit_is_counted_after_needs_approval_working_starting_are_moved_to_the_front() {
        // 저장소 순서: 유휴 31개, 그 뒤에 승인 대기 2개, 작업 중 2개, 시작 1개. 순서를
        // 바꾸기 전에 자르면 승인 대기·작업 중·시작 행이 모두 잘립니다.
        let mut rows = (0..31).map(|n| session(n, "idle")).collect::<Vec<_>>();
        rows.extend((31..33).map(|n| session(n, "needs_approval")));
        rows.extend((33..35).map(|n| session(n, "working")));
        rows.push(session(35, "starting"));
        let table = list(&rows, false, now(), None);
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(lines.len(), 3 + TABLE_ROWS + 1, "{table}");
        // 개수는 순서와 상관없이 그대로입니다.
        assert_eq!(lines[0], "**세션 36개** (끝난 세션 제외)");
        assert_eq!(lines[3 + TABLE_ROWS], "…외 6개");
        // 승인 대기 2개, 작업 중 2개, 시작 1개가 앞에 있고, 남은 25행은 저장소 순서입니다.
        let mut expected = hex_ids(31..36);
        expected.extend(hex_ids(0..25));
        assert_eq!(table_ids(&table), expected, "{table}");
        assert!(
            table.contains("| ⏳ 승인 대기 | mac-b | ccwatch | `0000001f` |"),
            "{table}"
        );
        assert!(
            table.contains("| 🟢 시작 | mac-b | ccwatch | `00000023` |"),
            "{table}"
        );
        // `ls all`도 같은 순서입니다.
        assert_eq!(table_ids(&list(&rows, true, now(), None)), expected);
    }

    #[test]
    fn the_40_row_limit_is_counted_after_needs_approval_working_starting_are_moved_to_the_front() {
        // 저장소 순서: 유휴 42개, 그 뒤에 승인 대기 3개, 작업 중 3개, 시작 2개. 순서를
        // 바꾸기 전에 자르면 승인 대기·작업 중·시작 행이 모두 잘립니다.
        let mut rows = (0..42).map(|n| session(n, "idle")).collect::<Vec<_>>();
        rows.extend((42..45).map(|n| session(n, "needs_approval")));
        rows.extend((45..48).map(|n| session(n, "working")));
        rows.extend((48..50).map(|n| session(n, "starting")));
        let post = status(&rows, &utc()).post;
        assert_eq!(shown_and_hidden(&post), (STATUS_ROWS, Some(10)), "{post}");
        // 앞의 여덟 행은 승인 대기 3개·작업 중 3개·시작 2개이고, 남은 32행은 저장소
        // 순서입니다.
        let mut expected = hex_ids(42..50);
        expected.extend(hex_ids(0..32));
        assert_eq!(table_ids(&post), expected, "{post}");
        // 요약 줄의 개수와 순서는 표의 순서와 상관없습니다.
        assert!(
            post.contains(
                "**진행 중 50개** · ⏳ 승인 대기 3 · 🔵 작업 중 3 · 💤 유휴 42 · 🟢 시작 2"
            ),
            "{post}"
        );
    }

    #[test]
    fn the_pinned_post_and_ls_agree_on_the_order_of_the_rows_both_show() {
        let acknowledged = |n: u32, state: &str| {
            let mut row = session(n, state);
            row["acked"] = Value::Bool(true);
            row
        };
        let rows = [
            acknowledged(1, "dead"),
            session(2, "needs_approval"),
            acknowledged(3, "errored"),
            session(4, "starting"),
            session(5, "working"),
            session(6, "idle"),
        ];
        // 고정 상태 글은 확인한 죽음·오류(1, 3)를 빼고 `ls`와 같은 순서로 적습니다.
        let post = status(&rows, &utc()).post;
        assert_eq!(
            table_ids(&post),
            ["00000002", "00000005", "00000004", "00000006"],
            "{post}"
        );
        assert_eq!(
            table_ids(&list(&rows, false, now(), None)),
            [
                "00000002", "00000005", "00000004", "00000001", "00000003", "00000006"
            ]
        );
    }

    // ---- 버튼·대화상자 (docs/tasks/m5-3.md §4) ----

    #[test]
    fn a_session_row_is_found_by_its_whole_id() {
        let rows = [
            row(SESSION, "working", json!({})),
            row("aaaa1111-0000-4000-8000-000000000001", "dead", json!({})),
        ];
        assert_eq!(find_by_id(&rows, SESSION), Some(&rows[0]));
        assert_eq!(
            find_by_id(&rows, "aaaa1111-0000-4000-8000-000000000001"),
            Some(&rows[1])
        );
        // 앞 8자만으로는 찾지 않습니다. 글자까지 같아야 합니다.
        assert_eq!(find_by_id(&rows, "0b1d96c1"), None);
        assert_eq!(find_by_id(&rows, "0b1d96c1-2222"), None);
        assert_eq!(find_by_id(&rows, &format!("{SESSION} ")), None);
        assert_eq!(find_by_id(&rows, ""), None);
        assert_eq!(find_by_id(&[], SESSION), None);
    }

    #[test]
    fn the_dialog_introduction_names_the_host_the_project_and_the_short_id() {
        assert_eq!(
            dialog_introduction(ActionKind::Kill, &row(SESSION, "working", json!({}))),
            "mac-b · ccwatch · `0b1d96c1`\n이 세션을 kill합니다. 세션 id 앞 8자를 적으세요."
        );
        assert_eq!(
            dialog_introduction(ActionKind::Resume, &row(SESSION, "dead", json!({}))),
            "mac-b · ccwatch · `0b1d96c1`\n이 세션을 resume합니다. 세션 id 앞 8자를 적으세요."
        );
        // 기기·프로젝트는 세션에서 온 글이라 이스케이프합니다. 멘션·표 글자·링크가
        // 멘션·링크로 보이지 않습니다.
        let hostile = row(
            SESSION,
            "working",
            json!({
                "host": "my|mac @ops",
                "project": "[x](http://evil.example)",
                "cwd": "/opt/repos/ccwatch",
            }),
        );
        assert_eq!(
            dialog_introduction(ActionKind::Kill, &hostile),
            "my\\|mac \\@ops · \\[x\\](http://evil.example) · `0b1d96c1`\n\
             이 세션을 kill합니다. 세션 id 앞 8자를 적으세요."
        );
        // 프로젝트가 없으면 cwd의 마지막 조각, 둘 다 없으면 `-`입니다.
        let mut bare = row(SESSION, "dead", json!({}));
        bare["project"] = Value::Null;
        bare["cwd"] = Value::Null;
        bare["host"] = Value::Null;
        assert_eq!(
            dialog_introduction(ActionKind::Resume, &bare),
            "- · - · `0b1d96c1`\n이 세션을 resume합니다. 세션 id 앞 8자를 적으세요."
        );
    }

    #[test]
    fn a_remote_action_requested_from_a_dialog_is_announced_to_the_channel() {
        // 사용자 이름의 `_`는 이스케이프되지만(`\_`) Mattermost 화면에는 `_`로 보입니다.
        assert_eq!(
            action_requested(ActionKind::Kill, "0b1d96c1", "mac-b", "ops.user_1"),
            "kill 요청: `0b1d96c1` · mac-b · ops.user\\_1"
        );
        assert_eq!(
            action_requested(ActionKind::Resume, "aaaa1111", "mac-c", "unknown"),
            "resume 요청: `aaaa1111` · mac-c · unknown"
        );
        // 기기 이름과 사용자 이름도 세션에서 온 글과 같이 이스케이프합니다.
        assert_eq!(
            action_requested(ActionKind::Kill, "0b1d96c1", "my|mac", "a_b"),
            "kill 요청: `0b1d96c1` · my\\|mac · a\\_b"
        );
    }

    // ---- 하위 실행 접기 (M9 2단계) ----

    /// 임시 실행 행입니다(`kind = "headless"`). 상태는 `state`이고 부모는 `parent`
    /// 세션의 id 앞 여덟 글자입니다(`None`이면 부모를 모릅니다).
    fn headless(n: u32, state: &str, parent: Option<u32>) -> Value {
        let mut row = session(n, state);
        row["kind"] = json!("headless");
        row["parent_session_id"] = match parent {
            Some(parent) => json!(format!("{parent:08x}-2222-4333-8444-555566667777")),
            None => Value::Null,
        };
        row
    }

    /// 표의 데이터 행에서 (id 앞 8자, 상태 칸)입니다. 표의 차례대로입니다.
    fn state_cells(markdown: &str) -> Vec<(String, String)> {
        data_rows(markdown)
            .lines()
            .map(|line| {
                let cells = cells(line);
                (cells[3].trim_matches('`').to_owned(), cells[0].clone())
            })
            .collect()
    }

    #[test]
    fn ls_folds_headless_runs_into_their_parents_lines() {
        let rows = vec![
            session(1, "working"),
            headless(2, "working", Some(1)),
            headless(3, "working", None),
            session(4, "waiting_input"),
            headless(5, "working", Some(4)),
            headless(6, "dead", Some(1)),
            headless(7, "ended", Some(1)),
        ];
        let text = list(&rows, true, now(), None);
        let lines: Vec<&str> = text.lines().collect();
        // 머리줄은 접기 전과 같습니다. 세션을 세는 것이지 줄을 세는 것이 아닙니다.
        assert_eq!(lines[0], "**세션 7개** (끝난 세션 포함)");
        assert_eq!(
            lines[1],
            "| 상태 | 기기 | 프로젝트 | id | 마지막 프롬프트 | 지속 |"
        );
        // 살아 있는 하위 실행만 부모 줄의 ` +N`에 셉니다. 죽었거나 끝난 하위 실행은
        // 줄에서 빠지고 ` +N`에도 세지 않습니다.
        assert_eq!(
            state_cells(&text),
            [
                ("00000001".to_owned(), "🔵 작업 중 +1".to_owned()),
                ("00000004".to_owned(), "💬 입력 대기 +1".to_owned()),
            ]
        );
        // 부모를 모르는 임시 실행은 맨 뒤 한 줄로 셉니다.
        assert_eq!(lines.last(), Some(&"백그라운드 실행 1개"));
        for hidden in ["00000002", "00000003", "00000005", "00000006", "00000007"] {
            assert!(!text.contains(hidden), "{hidden} has its own line: {text}");
        }
    }

    #[test]
    fn a_headless_run_whose_parent_is_not_listed_is_counted_as_background() {
        // `ls`(끝난 세션 제외): 부모 세션 `1`은 이미 끝나서 목록에 없습니다. 살아 있는
        // 세션이 글에서 빠지면 안 되므로 백그라운드로 셉니다.
        let rows = vec![headless(2, "working", Some(1)), session(4, "working")];
        let text = list(&rows, false, now(), None);
        assert_eq!(
            state_cells(&text),
            [("00000004".to_owned(), "🔵 작업 중".to_owned())]
        );
        assert!(text.ends_with("백그라운드 실행 1개"), "{text}");

        // 표에 넣을 줄이 하나도 없으면 표 머리글 없이 머리줄과 그 줄만입니다.
        let text = list(&[headless(2, "working", Some(1))], false, now(), None);
        assert_eq!(text, "**세션 1개** (끝난 세션 제외)\n백그라운드 실행 1개");
    }

    #[test]
    fn folding_is_the_identity_without_headless_runs() {
        let rows = vec![
            session(1, "working"),
            session(2, "needs_approval"),
            session(3, "dead"),
        ];
        let folded = fold(&mattermost_order(&rows));
        assert_eq!(folded.background, 0);
        assert_eq!(
            folded
                .lines
                .iter()
                .map(|(row, plus)| (short_id(session_id(row)), *plus))
                .collect::<Vec<_>>(),
            [("00000002", 0), ("00000001", 0), ("00000003", 0)]
        );
        // `kind`가 없는 행(접기 이전 저장소의 행)도 자기 줄을 갖습니다.
        let mut legacy = session(4, "working");
        legacy["parent_session_id"] = json!(SESSION);
        let text = list(&[session(1, "working"), legacy], false, now(), None);
        assert_eq!(
            state_cells(&text),
            [
                ("00000001".to_owned(), "🔵 작업 중".to_owned()),
                ("00000004".to_owned(), "🔵 작업 중".to_owned()),
            ]
        );
        // 대화형 세션은 부모가 있어도(`/clear` 계보) 자기 줄을 갖고 부모의 ` +N`에
        // 세지 않습니다.
        let mut interactive_child = headless(4, "working", Some(1));
        interactive_child["kind"] = json!("interactive");
        let text = list(
            &[session(1, "working"), interactive_child],
            false,
            now(),
            None,
        );
        assert_eq!(
            state_cells(&text),
            [
                ("00000001".to_owned(), "🔵 작업 중".to_owned()),
                ("00000004".to_owned(), "🔵 작업 중".to_owned()),
            ]
        );
        for text in [text, list(&rows, true, now(), None)] {
            assert!(!text.contains(" +"), "{text}");
            assert!(!text.contains(BACKGROUND_LINE), "{text}");
        }
    }

    #[test]
    fn nested_headless_runs_fold_under_the_nearest_line_of_their_ancestors() {
        let rows = vec![
            session(1, "working"),
            headless(2, "working", Some(1)),
            headless(3, "working", Some(2)),
        ];
        assert_eq!(
            state_cells(&list(&rows, false, now(), None)),
            [("00000001".to_owned(), "🔵 작업 중 +2".to_owned())]
        );
        // 가운데 임시 실행이 죽었어도 살아 있는 손자는 자기 줄을 가진 가장 가까운
        // 조상의 줄에 셉니다.
        let rows = vec![
            session(1, "working"),
            headless(2, "dead", Some(1)),
            headless(3, "working", Some(2)),
        ];
        assert_eq!(
            state_cells(&list(&rows, false, now(), None)),
            [("00000001".to_owned(), "🔵 작업 중 +1".to_owned())]
        );
        // 자기 줄을 가진 조상이 없으면 둘 다 백그라운드입니다.
        let rows = vec![
            headless(2, "working", None),
            headless(3, "working", Some(2)),
        ];
        assert_eq!(
            list(&rows, false, now(), None),
            "**세션 2개** (끝난 세션 제외)\n백그라운드 실행 2개"
        );
    }

    #[test]
    fn a_cycle_among_headless_runs_terminates_and_is_counted_as_background() {
        // 저장소가 순환을 막지만, 글을 만드는 쪽도 어느 입력에서나 끝나야 합니다.
        let rows = vec![
            headless(2, "working", Some(3)),
            headless(3, "working", Some(2)),
        ];
        assert_eq!(
            list(&rows, false, now(), None),
            "**세션 2개** (끝난 세션 제외)\n백그라운드 실행 2개"
        );
        let text = list(&[headless(2, "working", Some(2))], false, now(), None);
        assert!(text.ends_with("백그라운드 실행 1개"), "{text}");
    }

    #[test]
    fn the_ls_row_limit_is_counted_after_folding() {
        let mut rows: Vec<Value> = (1..=30).map(|n| session(n, "working")).collect();
        rows.extend((31..=40).map(|n| headless(n, "working", Some(1))));
        let text = list(&rows, false, now(), Some(BASE));
        assert_eq!(table_ids(&text).len(), 30);
        // 접기 전이라면 40행이라 넘쳤습니다. 접힌 줄은 상한에 세지 않습니다.
        assert!(!text.contains("…외"), "{text}");
        assert_eq!(
            state_cells(&text)[0],
            ("00000001".to_owned(), "🔵 작업 중 +10".to_owned())
        );
    }

    #[test]
    fn the_status_post_folds_headless_runs() {
        let mut acked = headless(6, "dead", Some(1));
        acked["acked"] = json!(true);
        let rows = vec![
            working(1),
            headless(2, "working", Some(1)),
            headless(3, "working", None),
            session(4, "needs_approval"),
            headless(5, "working", Some(4)),
            // 확인한 죽은 임시 실행은 표에서 빠지고, 그 뒤에 접지 않으므로 어디에도
            // 세지 않습니다.
            acked,
        ];
        let post = status(&rows, &utc()).post;
        let lines: Vec<&str> = post.lines().collect();
        // 요약 줄은 접기 전과 같습니다(확인한 죽음도 개수에 들어갑니다).
        assert_eq!(
            lines[1],
            "**진행 중 6개** · ⏳ 승인 대기 1 · 💀 죽음 1 · 🔵 작업 중 4"
        );
        assert_eq!(
            state_cells(&post),
            [
                ("00000004".to_owned(), "⏳ 승인 대기 +1".to_owned()),
                ("00000001".to_owned(), "🔵 작업 중 +1".to_owned()),
            ]
        );
        assert!(lines.contains(&"백그라운드 실행 1개"), "{post}");
        assert!(post.ends_with(STATUS_FOOTER), "{post}");
    }

    #[test]
    fn a_status_post_with_only_background_runs_has_no_table() {
        let post = status(&[headless(2, "working", None)], &utc());
        assert_eq!(
            post.body,
            format!("**진행 중 1개** · 🔵 작업 중 1\n{BACKGROUND_LINE} 1개\n{STATUS_FOOTER}")
        );
        // 확인한 죽은 부모에 딸린 살아 있는 하위 실행은 글에서 빠지면 안 되므로
        // 백그라운드로 셉니다.
        let mut parent = session(1, "dead");
        parent["acked"] = json!(true);
        let post = status(&[parent, headless(2, "working", Some(1))], &utc());
        assert_eq!(
            post.body,
            format!(
                "**진행 중 2개** · 💀 죽음 1 · 🔵 작업 중 1\n{BACKGROUND_LINE} 1개\n{STATUS_FOOTER}"
            )
        );
    }

    #[test]
    fn the_status_row_limit_is_counted_after_folding() {
        let mut rows: Vec<Value> = (1..=40).map(working).collect();
        rows.extend((41..=45).map(|n| headless(n, "working", Some(1))));
        let post = status(&rows, &utc()).post;
        // 접기 전이라면 45행이라 다섯 줄이 넘쳤습니다.
        assert_eq!(shown_and_hidden(&post), (40, None));
        assert!(post.contains("🔵 작업 중 +5"), "{post}");
        assert!(!post.contains(BACKGROUND_LINE), "{post}");
    }

    /// 기기 `host_id`의 임시 실행 행입니다. 부모는 `parent` 세션 id입니다.
    fn placed_headless(host_id: i64, n: u32, state: &str, parent: Option<&str>) -> Value {
        let mut row = placed(
            host_id,
            &format!("{n:08x}-2222-4333-8444-555566667777"),
            state,
            json!({}),
        );
        row["kind"] = json!("headless");
        row["parent_session_id"] = match parent {
            Some(parent) => json!(parent),
            None => Value::Null,
        };
        row
    }

    #[test]
    fn the_map_folds_headless_runs_into_host_lines() {
        let sessions = vec![
            placed(1, SESSION, "working", json!({})),
            placed_headless(1, 2, "working", Some(SESSION)),
            placed_headless(1, 3, "working", None),
            // 죽은 임시 실행은 ` +N`에도 상태별 개수에도 세지 않습니다.
            placed_headless(1, 6, "dead", Some(SESSION)),
            placed(
                1,
                "aaaa1111-2222-4333-8444-555566667777",
                "needs_approval",
                json!({}),
            ),
            placed_headless(2, 7, "working", None),
        ];
        let snapshot = structure(&[(1, "mac-b", true), (2, "mac-c", true)], &sessions);
        // 머리줄의 세션 수는 구조의 모든 세션입니다. 임시 실행은 띄운 세션이 있는 기기
        // 줄의 ` · +N`로만 세고, 붙을 줄이 없는 것은 기기 줄 다음 한 줄로 셉니다.
        assert_eq!(
            map(&snapshot, Some(BASE), &sessions),
            format!(
                "**세션 6개** ({MAP_SCOPE})\n\
                 - mac-b: ⏳ 승인 대기 1 · 🔵 작업 중 1 · +1\n\
                 - mac-c: 세션 없음\n\
                 - {BACKGROUND_LINE} 2개\n\
                 \n\
                 {}",
                links(BASE)
            )
        );
        // `kind`가 없는 목록(접기 이전의 행)이면 접기 전의 글입니다.
        let plain: Vec<Value> = sessions
            .iter()
            .map(|row| {
                let mut row = row.clone();
                row["kind"] = json!("interactive");
                row
            })
            .collect();
        assert_eq!(
            map(&snapshot, None, &plain),
            format!(
                "**세션 6개** ({MAP_SCOPE})\n\
                 - mac-b: ⏳ 승인 대기 1 · 💀 죽음 1 · 🔵 작업 중 3\n\
                 - mac-c: 🔵 작업 중 1\n\
                 \n\
                 {MAP_NO_LINKS}"
            )
        );
    }

    #[test]
    fn a_map_host_with_only_folded_runs_still_shows_the_plus_count() {
        // 부모 세션은 24시간 넘게 죽어 구조에 없지만 목록에는 있습니다. 그 기기의 살아
        // 있는 줄은 하위 실행뿐이라 줄에는 ` +N`만 적습니다.
        let sessions = vec![placed_headless(1, 2, "working", Some(SESSION))];
        let snapshot = structure(&[(1, "mac-b", true)], &sessions);
        let mut rows = sessions.clone();
        rows.push(placed(
            1,
            SESSION,
            "dead",
            json!({"state_since": before(2 * DAY)}),
        ));
        assert_eq!(
            map(&snapshot, None, &rows),
            format!("**세션 1개** ({MAP_SCOPE})\n- mac-b: +1\n\n{MAP_NO_LINKS}")
        );
        // 목록에서 부모가 빠지면(끝난 세션) 그 하위 실행은 백그라운드입니다.
        assert_eq!(
            map(&snapshot, None, &sessions),
            format!(
                "**세션 1개** ({MAP_SCOPE})\n- mac-b: 세션 없음\n- {BACKGROUND_LINE} 1개\n\n{MAP_NO_LINKS}"
            )
        );
    }
}
