//! 타임라인 SVG 렌더러 (docs/tasks/m6.md §3): 기간의 상태 구간 → SVG 문자열.
//!
//! [`render`]는 [`Timeline`]과 지금을 받아 SVG 문서 하나를 만듭니다. 구조 맵
//! 렌더러([`super::svg`])와 같은 방식입니다. 외부 크레이트 없이 문자열로 쓰고
//! 시계·난수·반복 순서가 기울지 않는 모음을 쓰지 않아 **같은 모델과 같은 지금에서는
//! 언제나 같은 글**이 나옵니다(골든 파일 시험 참고). 이스케이프·글 자르기·percent
//! 표기·지속 시간 표기는 그 모듈의 도구를 그대로 씁니다. 색과 한국어 이름은
//! [`super::palette`]에서 옵니다.
//!
//! # 배치
//!
//! 세션이 한 줄씩 아래로 늘어섭니다. 왼쪽(`LABEL` 너비)에 `기기 · 제목`을 적고,
//! 오른쪽 트랙에 시간을 가로로 놓습니다. 시각 → 가로 자리는 [`Span`]이 정수로
//! 정합니다. 이웃한 구간은 같은 가장자리를 같은 자리로 옮기므로 막대가 겹치거나
//! 틈이 생기지 않습니다.
//!
//! # 눈금
//!
//! 축의 눈금은 기간에 맞춰 자동으로 고릅니다([`tick_step`]). 10분·30분·1시간·
//! 6시간·1일 가운데 눈금이 가장 촘촘하면서 10칸을 넘지 않는 것입니다. 눈금은 UTC의
//! 정각·정분·자정에 맞춥니다. 자정은 날짜(`MM-DD`)로, 그 밖은 시각(`HH:MM`)으로
//! 적습니다. 그림 속 시각은 모두 UTC입니다("공통" 규칙. 웹 UI가 자기 시간대로 따로
//! 보여 줍니다).
//!
//! # 줄과 막대
//!
//! 줄은 [`Timeline::lanes`]의 차례(최근 `working` 구간이 있는 줄 먼저, 그다음 기기 →
//! 프로젝트 → 첫 구간 시작, 2026-12-14 설계 §3)대로이고 기기가 바뀌는 곳에 구분선이
//! 있습니다. [`MAX_ROWS`]줄이 넘으면 그만큼만 그리고
//! "N개 더 — 필터를 좁히세요"를 적습니다. 막대는 상태 색이고 `working` 막대는 너비가
//! 되면 안에 도구 이름을 적습니다. 막대마다 `<title>`에 상태·시작·끝·지속·도구
//! 전부가 있습니다. 줄은 세부 화면(`#/s/<id>`)으로 가는 링크입니다.
//!
//! 줄 이름은 **제목**([`Lane::title`]: 세션 이름, 없으면 마지막 프롬프트의 첫 줄,
//! 그것도 없으면 `프로젝트 · id8`)이 주인입니다. 겉면 글은 `기기 · 제목`이고(여러
//! 기기의 줄이 섞여 있어 기기는 남기고, 프로젝트와 id8은 빼며) 열에 맞게 자릅니다.
//! 링크의 `<title>`은 두 줄입니다: 첫 줄에 잘리기 전의 제목 전체, 다음 줄에
//! `기기 · 프로젝트 경로 · id8`입니다.
//!
//! `ended` 구간은 모델이 돌려주지 않으므로 그림에도 없습니다. 줄은 세션이 끝난
//! 시각에서 멈춥니다. 그래서 범례에도 종료가 없습니다.
//!
//! # 메시지 표시 ("M6 후속")
//!
//! 줄마다 대화의 흐름을 작은 표시로 그립니다([`Lane::messages`]). 사용자 메시지는
//! 막대 **위의 세모**, Claude 응답 완료는 막대 **아래의 원**, 알림은 막대 위의
//! **마름모**이고 색은 [`super::palette::MARKS`]에서 옵니다. 막대를 가리지 않습니다.
//!
//! 이웃한 표시가 [`CLUSTER_GAP`]px보다 가까우면(모양이 겹치면) 하나로 묶어 **고리**로
//! 그립니다. 묶음의 `<title>`은 `메시지 N개 (HH:MM–HH:MM)`에 앞의 몇 개를 적고
//! 남은 수를 알립니다. 자세한 규칙은 [`markers`]·[`marker_tip`]에 있습니다. 표시마다
//! 누르기를 받을 자리(`ct-hit`)가 있어 작은 모양도 올려 보기 쉽습니다. 묶는 일은
//! 가로 자리(정수)만으로 정해지므로 같은 모델에서는 늘 같은 그림입니다.
//!
//! # 지금
//!
//! `to`가 지금이면 트랙의 오른쪽 끝에 "지금" 세로선을 그립니다. 지금인지는
//! [`NOW_SLACK`] 안으로 봅니다. 그림을 요청한 뒤에 지금이 조금 흘렀을 수 있어서
//! 입니다.

use std::fmt::Write as _;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::filter::truncate_chars;
use time::Duration;

use super::Lane;
use super::Message;
use super::MessageKind;
use super::Segment;
use super::Timeline;
use super::palette::DARK;
use super::palette::LIGHT;
use super::palette::MARKS;
use super::palette::Neutral;
use super::palette::STATES;
use super::palette::StateStyle;
use super::palette::mark_style;
use super::palette::style;
use super::svg::NO_PROJECT;
use super::svg::duration_text;
use super::svg::encode_component;
use super::svg::escape_into;
use super::svg::fit;
use super::svg::put;
use super::svg::text_width;
use super::svg::write_neutrals;

/// 구간이 하나도 없을 때의 안내 글입니다.
pub const EMPTY_TEXT: &str = "표시할 구간이 없습니다";

/// 한 번에 그리는 줄의 수입니다. 넘는 줄은 그리지 않고 그 수만 적습니다.
pub const MAX_ROWS: usize = 60;

/// `unknown` 구간을 그리는 사선 무늬의 식별자입니다(2026-12-14 설계 §2). 배경은
/// 투명하고 선만 그립니다.
const HATCH_ID: &str = "ccwtl-hatch";

/// 뿌리 `<svg>`의 클래스입니다. 스타일 규칙은 모두 이 아래에만 적용됩니다.
const CLASS: &str = "ccwtl";
/// 글꼴입니다(웹 UI와 같습니다).
const FONT: &str = "-apple-system,\"Apple SD Gothic Neo\",\"Pretendard\",\"Noto Sans KR\",\"Malgun Gothic\",system-ui,sans-serif";

// ---- 배치(사용자 단위, 모두 정수) ----

/// 그림의 너비입니다(고정). 웹 UI 본문의 가장 넓은 너비(68rem)와 같습니다. 그보다
/// 좁은 화면에서는 웹 UI가 가로로 스크롤합니다.
const WIDTH: i64 = 1088;
/// 틀과 `viewBox` 가장자리 사이입니다.
const MARGIN: i64 = 12;
/// 틀 안쪽 여백입니다.
const PAD: i64 = 14;
/// 왼쪽 제목 열의 너비입니다. 기기와 제목을 적습니다. 제목이 조금 길어도 들어가도록
/// 넉넉히 잡았습니다(여러 기기의 줄이 섞여 있어 기기는 앞에 둡니다). 넘는 제목은
/// 말줄임표로 자르고 전체는 링크의 설명에 있습니다. 그만큼 트랙이 좁아지므로 막대가
/// 읽히는 정도(6시간에 1시간이 약 116px)까지 넓혔습니다.
const LABEL: i64 = 340;
/// 이름 열과 트랙 사이입니다.
const LABEL_GAP: i64 = 12;
/// 트랙(시간이 놓이는 곳)의 왼쪽·오른쪽 끝과 너비입니다.
const TRACK_LEFT: i64 = MARGIN + PAD + LABEL;
const TRACK_RIGHT: i64 = WIDTH - MARGIN - PAD;
const TRACK: i64 = TRACK_RIGHT - TRACK_LEFT;
/// 축(눈금 글자와 축선)의 높이입니다.
const AXIS: i64 = 34;
/// 한 줄의 높이와 막대의 높이입니다. 막대 위아래에 메시지 표시가 놓일 자리가 있습니다.
const ROW: i64 = 32;
const BAR: i64 = 16;
/// 줄의 윗면에서 막대 윗면까지입니다. 그 사이에 막대 위의 표시(세모·마름모·고리)가
/// 놓입니다.
const BAR_TOP: i64 = (ROW - BAR) / 2;
/// 줄의 윗면에서 글 기준선까지의 거리입니다(글이 막대의 가운데에 옵니다).
const ROW_TEXT: i64 = BAR_TOP + 13;
/// 접힌 하위 실행 갈래(부모 줄 아래)의 막대 높이와 층 간격입니다(M9 3단계).
const CHILD_BAR: i64 = 5;
const CHILD_STEP: i64 = 8;
const CHILD_GAP: i64 = 4;
const CHILD_BOTTOM: i64 = 4;
const CHILD_LEVELS_MAX: usize = 6;
/// 줄 아래의 한 줄("지금" 글자와 "N개 더")의 높이입니다.
const TAIL: i64 = 22;
/// 줄과 범례 사이입니다.
const FOOT_GAP: i64 = 12;
const LEGEND: i64 = 18;
const STAMP: i64 = 20;
/// 범례의 색 조각 크기와 항목 사이입니다.
const SWATCH: i64 = 10;
const LEGEND_GAP: i64 = 22;
/// 범례에서 상태와 메시지 표시 사이에 더 두는 간격입니다.
const MARK_GROUP_GAP: i64 = LEGEND_GAP;
/// 빈 상태 SVG의 너비와, 안내 한 줄의 높이입니다(기간 줄이 그 아래에 붙습니다).
const EMPTY_WIDTH: i64 = 560;
const EMPTY_TOP: i64 = 44;

// ---- 글자 크기 ----

const LABEL_FONT: i64 = 12;
const SMALL_FONT: i64 = 11;
/// 막대 안의 도구 이름 글자 크기와, 적기 시작하는 막대의 너비입니다.
const TOOL_FONT: i64 = 10;
const TOOL_MIN_WIDTH: i64 = 40;
/// 막대 안 글자의 좌우 여백입니다.
const TOOL_PAD: i64 = 5;

// ---- 메시지 표시 ----

/// 이웃한 메시지의 가로 자리가 이보다 가까우면 하나로 묶습니다. 모양의 너비가
/// 8px라 이보다 가까우면 겹칩니다.
const CLUSTER_GAP: i64 = 6;
/// 표시의 반너비(세모의 밑변)와 원·마름모·고리의 반지름입니다.
const MARK_HALF: i64 = 4;
const MARK_R: i64 = 3;
/// 묶음의 설명에 적는 메시지의 수입니다. 넘으면 "… 외 N개"입니다.
const CLUSTER_SHOWN: usize = 5;
/// 설명에 적는 글의 길이입니다(글자 수). 표시 하나에는 넉넉히, 묶음의 한 줄에는
/// 짧게입니다.
const MESSAGE_TEXT: usize = 200;
const CLUSTER_TEXT: usize = 60;

// ---- 눈금 ----

/// `to`가 지금인지를 보는 여유입니다.
const NOW_SLACK: Duration = Duration::seconds(60);
/// 눈금 간격의 후보입니다. 작은 것부터입니다.
const STEPS: [Duration; 5] = [
    Duration::minutes(10),
    Duration::minutes(30),
    Duration::hours(1),
    Duration::hours(6),
    Duration::days(1),
];
/// 눈금이 나누는 칸의 수입니다. 트랙 너비에서 눈금 글자(`HH:MM`)가 서로
/// 닿지 않는 정도입니다.
const MAX_SPACES: i64 = 10;

/// 눈금 하나입니다.
struct Tick {
    at: Timestamp,
    label: String,
}

/// 시각을 트랙의 가로 자리로 옮깁니다.
///
/// 기간 `[from, to]`가 트랙 `TRACK_LEFT`~`TRACK_RIGHT`에 일 대 일로 대응합니다.
/// 계산은 모두 정수(밀리초)라 같은 시각은 늘 같은 자리이고, 이웃한 구간이 공유하는
/// 가장자리도 같은 자리가 됩니다.
struct Span {
    /// 기간의 시작(밀리초)입니다.
    from: i128,
    /// 기간의 길이(밀리초)입니다. 양수입니다.
    len: i128,
}

impl Span {
    /// 기간의 눈금자입니다. 길이가 0 이하인 기간(구간이 있을 수 없습니다)은
    /// `None`입니다.
    fn new(from: Timestamp, to: Timestamp) -> Option<Self> {
        let (from, to) = (millis(from), millis(to));
        (to > from).then_some(Self {
            from,
            len: to - from,
        })
    }

    /// 시각의 가로 자리입니다. 기간 밖의 시각은 트랙의 끝으로 묶습니다.
    fn x(&self, at: Timestamp) -> i64 {
        let offset = (millis(at) - self.from).clamp(0, self.len);
        i64::try_from(i128::from(TRACK_LEFT) + offset * i128::from(TRACK) / self.len)
            .unwrap_or(i64::MAX)
    }

    /// 구간 `[from, to)`의 막대 자리(왼쪽, 너비)입니다. 트랙 안으로 묶고, 길이가
    /// 1px에 못 미치는 구간도 보이도록 너비를 1로 둡니다.
    fn bar(&self, from: Timestamp, to: Timestamp) -> (i64, i64) {
        let x = self.x(from);
        (x, (self.x(to) - x).max(1))
    }
}

/// 시각의 유닉스 시각(밀리초)입니다.
fn millis(at: Timestamp) -> i128 {
    at.as_offset_datetime().unix_timestamp_nanos() / 1_000_000
}

/// 개수를 자리 계산에 쓰는 정수로 옮깁니다. 넘치지 않게 막습니다.
fn units(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

/// 기간의 상태 구간을 SVG로 그립니다. `now`는 지금입니다.
///
/// 구간이 하나도 없으면 안내와 기간만 적은 SVG입니다([`EMPTY_TEXT`]). 길이가 0인
/// 기간도 구간이 있을 수 없으므로 같습니다.
pub fn render(timeline: &Timeline, now: Timestamp) -> String {
    if timeline.lanes.is_empty() {
        return render_empty(timeline);
    }
    let Some(span) = Span::new(timeline.from, timeline.to) else {
        return render_empty(timeline);
    };
    let shown = timeline.lanes.len().min(MAX_ROWS);
    let more = timeline.lanes.len() - shown;
    let live = is_now(timeline.to, now);
    // 줄마다(하위 실행 갈래 포함) 세로 자리를 미리 계산합니다.
    let mut row_tops: Vec<i64> = Vec::with_capacity(shown);
    let mut row_heights: Vec<i64> = Vec::with_capacity(shown);
    let mut cursor = MARGIN + PAD + AXIS;
    for lane in &timeline.lanes[..shown] {
        row_tops.push(cursor);
        let h = lane_height(lane, &span);
        row_heights.push(h);
        cursor += h;
    }
    let rows_bottom = cursor;
    // 줄 아래에는 "지금" 글자와 "N개 더"가 한 줄을 씁니다. 둘 다 없으면 줄이 없습니다.
    let tail = if live || more > 0 { TAIL } else { 0 };
    let height = rows_bottom
        + tail
        + FOOT_GAP
        + LEGEND
        + units(stamp_lines(timeline).len()) * STAMP
        + PAD
        + MARGIN;

    let mut out = String::with_capacity(16 * 1024);
    put!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" class=\"{CLASS}\" width=\"{WIDTH}\" height=\"{height}\" viewBox=\"0 0 {WIDTH} {height}\">"
    );
    out.push_str("<title>ccwatch 타임라인</title>");
    write_style(&mut out);
    write_hatch(&mut out);
    rect(
        &mut out,
        "ct-frame",
        MARGIN,
        MARGIN,
        WIDTH - 2 * MARGIN,
        height - 2 * MARGIN,
        10,
    );
    let axis_y = MARGIN + PAD + AXIS - 16;
    write_axis(&mut out, timeline, &span, axis_y, rows_bottom);
    for (index, lane) in timeline.lanes[..shown].iter().enumerate() {
        write_lane(&mut out, lane, &span, row_tops[index], index, timeline);
    }
    if live {
        put!(
            out,
            "<line class=\"ct-now\" x1=\"{TRACK_RIGHT}\" y1=\"{axis_y}\" x2=\"{TRACK_RIGHT}\" y2=\"{rows_bottom}\"/>"
        );
        text(
            &mut out,
            "ct-now-label",
            TRACK_RIGHT,
            rows_bottom + 15,
            Some("end"),
            "지금",
            None,
        );
    }
    if more > 0 {
        text(
            &mut out,
            "ct-more",
            MARGIN + PAD,
            rows_bottom + 15,
            None,
            &format!("{more}개 더 — 필터를 좁히세요"),
            None,
        );
    }
    write_footer(&mut out, timeline, rows_bottom + tail);
    out.push_str("</svg>");
    out
}

/// 하위 실행 줄들을 겹치지 않는 층(`0..CHILD_LEVELS_MAX`)에 배정합니다.
/// 결과는 `(층 번호, 줄)` 목록과 사용한 층 수입니다.
fn pack_child_lanes<'a>(children: &'a [Lane], span: &Span) -> (Vec<(usize, &'a Lane)>, usize) {
    if children.is_empty() {
        return (Vec::new(), 0);
    }
    let mut items: Vec<(i64, i64, usize, &'a Lane)> = children
        .iter()
        .enumerate()
        .filter_map(|(index, child)| {
            let first = child.segments.first()?;
            let last = child.segments.last()?;
            let x1 = span.x(first.from);
            let x2 = span.x(last.to).max(x1 + 1);
            Some((x1, x2, index, child))
        })
        .collect();
    items.sort_by_key(|&(x1, x2, index, _)| (x1, x2, index));
    let mut busy: Vec<i64> = Vec::new();
    let mut placed: Vec<(usize, &'a Lane)> = Vec::with_capacity(items.len());
    for (x1, x2, _, child) in items {
        let mut level = 0;
        while level < CHILD_LEVELS_MAX - 1 && busy.get(level).is_some_and(|&right| right + 2 > x1) {
            level += 1;
        }
        if level >= busy.len() {
            busy.push(x2);
        } else {
            busy[level] = busy[level].max(x2);
        }
        placed.push((level, child));
    }
    let tiers = busy.len();
    (placed, tiers)
}

/// 줄 하나의 세로 높이입니다(접힌 하위 실행 갈래가 있으면 그 층만큼 늘어납니다).
fn lane_height(lane: &Lane, span: &Span) -> i64 {
    let (_, tiers) = pack_child_lanes(&lane.children, span);
    if tiers == 0 {
        ROW
    } else {
        ROW + CHILD_GAP + units(tiers) * CHILD_STEP + CHILD_BOTTOM
    }
}

/// 구간이 하나도 없을 때의 그림입니다. 축과 범례 대신 안내 한 줄과 기간 줄이
/// 있습니다. 기록이 기간의 한가운데서 시작했다면 그 줄도 있어서 빈 이유를 알 수
/// 있습니다.
fn render_empty(timeline: &Timeline) -> String {
    let stamps = stamp_lines(timeline);
    let height = EMPTY_TOP + units(stamps.len()) * STAMP;
    let mut out = String::with_capacity(2 * 1024);
    put!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" class=\"{CLASS}\" width=\"{EMPTY_WIDTH}\" height=\"{height}\" viewBox=\"0 0 {EMPTY_WIDTH} {height}\">"
    );
    out.push_str("<title>ccwatch 타임라인</title>");
    write_style(&mut out);
    write_hatch(&mut out);
    rect(&mut out, "ct-frame", 6, 6, EMPTY_WIDTH - 12, height - 12, 8);
    text(
        &mut out,
        "ct-empty",
        6 + PAD,
        6 + 23,
        None,
        EMPTY_TEXT,
        None,
    );
    for (index, line) in stamps.iter().enumerate() {
        text(
            &mut out,
            "ct-stamp",
            6 + PAD,
            6 + 23 + STAMP + units(index) * STAMP,
            None,
            line,
            None,
        );
    }
    out.push_str("</svg>");
    out
}

/// `to`가 지금인지입니다([`NOW_SLACK`] 안이거나 그 뒤입니다).
fn is_now(to: Timestamp, now: Timestamp) -> bool {
    now.checked_sub(NOW_SLACK).is_none_or(|since| to >= since)
}

/// 축입니다. 격자선(막대 뒤로 가는 가는 세로선), 축선, 눈금과 눈금 글자를 그립니다.
fn write_axis(out: &mut String, timeline: &Timeline, span: &Span, axis_y: i64, bottom: i64) {
    let ticks = ticks(timeline.from, timeline.to);
    for tick in &ticks {
        let x = span.x(tick.at);
        put!(
            out,
            "<line class=\"ct-grid\" x1=\"{x}\" y1=\"{axis_y}\" x2=\"{x}\" y2=\"{bottom}\"/>"
        );
    }
    put!(
        out,
        "<line class=\"ct-axis\" x1=\"{TRACK_LEFT}\" y1=\"{axis_y}\" x2=\"{TRACK_RIGHT}\" y2=\"{axis_y}\"/>"
    );
    for tick in &ticks {
        let x = span.x(tick.at);
        put!(
            out,
            "<line class=\"ct-tick\" x1=\"{x}\" y1=\"{}\" x2=\"{x}\" y2=\"{axis_y}\"/>",
            axis_y - 4
        );
        // 글자는 눈금 가운데에 두되, 트랙 밖으로 나가면 트랙의 끝으로 밀어 붙입니다.
        let half = text_width(&tick.label, SMALL_FONT) / 2;
        let anchor = if x - half < TRACK_LEFT {
            Some("start")
        } else if x + half > TRACK_RIGHT {
            Some("end")
        } else {
            Some("middle")
        };
        text(
            out,
            "ct-tick-label",
            x,
            axis_y - 8,
            anchor,
            &tick.label,
            None,
        );
    }
}

/// 기간의 눈금들입니다([`tick_step`]). 첫 눈금은 `from` 또는 그 뒤의 첫 정각이고
/// 마지막은 `to` 또는 그 전의 마지막 정각입니다. 유닉스 시각의 원점이 자정이라
/// 나누기만으로 정각에 맞습니다.
fn ticks(from: Timestamp, to: Timestamp) -> Vec<Tick> {
    let step = tick_step(to.unix_timestamp() - from.unix_timestamp()).whole_seconds();
    let (from, to) = (from.unix_timestamp(), to.unix_timestamp());
    let mut at = from.div_euclid(step) * step;
    if at < from {
        at += step;
    }
    let mut out = Vec::new();
    while at <= to {
        if let Some(time) = Timestamp::from_unix_secs(at) {
            out.push(Tick {
                at: time,
                label: tick_label(time),
            });
        }
        at += step;
    }
    out
}

/// 기간에 맞는 눈금 간격입니다([`STEPS`]·[`MAX_SPACES`]). 어느 것도 답이 없으면
/// (7일을 넘는 기간) 하루입니다.
fn tick_step(secs: i64) -> Duration {
    STEPS
        .iter()
        .copied()
        .find(|step| secs / step.whole_seconds() <= MAX_SPACES)
        .unwrap_or(Duration::days(1))
}

/// 눈금 글자입니다. 자정은 날짜(`MM-DD`)이고 그 밖은 시각(`HH:MM`)입니다.
fn tick_label(at: Timestamp) -> String {
    let date = at.as_offset_datetime();
    if date.hour() == 0 && date.minute() == 0 && date.second() == 0 && date.millisecond() == 0 {
        format!("{:02}-{:02}", u8::from(date.month()), date.day())
    } else {
        format!("{:02}:{:02}", date.hour(), date.minute())
    }
}

/// 줄 하나입니다. 링크로 감싸고 왼쪽에 이름, 트랙에 구간 막대와 메시지 표시를
/// 놓습니다. 기기가 바뀌는 첫 줄에는 그 위에 구분선이 있습니다.
fn write_lane(
    out: &mut String,
    lane: &Lane,
    span: &Span,
    row_top: i64,
    index: usize,
    timeline: &Timeline,
) {
    if index > 0 && lane.host != timeline.lanes[index - 1].host {
        put!(
            out,
            "<line class=\"ct-sep\" x1=\"{}\" y1=\"{row_top}\" x2=\"{TRACK_RIGHT}\" y2=\"{row_top}\"/>",
            MARGIN + PAD
        );
    }
    let host = lane.host.trim();
    let title = lane.title.trim();
    // 설명은 두 줄입니다. 프로젝트는 겉면 글에 없어도 설명에는 경로 전체로 남습니다.
    let path = lane
        .project
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .unwrap_or(NO_PROJECT);
    let tip = format!("{title}\n{host} · {path} · {}", lane.id8);
    // 제목이 줄의 이름입니다. 넘치는 글은 말줄임표로 자르고 전체는 설명에 있습니다.
    let label = format!("{host} · {title}");
    let shown = fit(&label, LABEL - LABEL_GAP, LABEL_FONT);
    let ghost_class = if lane.ghost { " ct-ghost" } else { "" };
    put!(
        out,
        "<a class=\"ct-link{ghost_class}\" href=\"#/s/{}\"><title>",
        encode_component(&lane.session_id)
    );
    escape_into(out, &tip);
    out.push_str("</title>");
    text(
        out,
        "ct-label",
        MARGIN + PAD,
        row_top + ROW_TEXT,
        None,
        &shown,
        None,
    );
    for segment in &lane.segments {
        write_segment(out, segment, span, row_top + BAR_TOP);
    }
    for marker in markers(&lane.messages, span) {
        write_marker(out, &marker, row_top);
    }
    out.push_str("</a>");
    if !lane.children.is_empty() {
        write_child_branches(out, &lane.children, span, row_top);
    }
}

/// 부모 줄 아래에 그리는 접힌 하위 실행 갈래들입니다(M9 3단계).
///
/// `<a>` 중첩을 피하려고 부모 `<a class="ct-link">`를 닫은 뒤 형제 `<g class="ct-children">`로
/// 그립니다. 각 갈래는 자기 세션 상세(`#/s/<id>`)로 가는 링크이고, 시작 지점에서
/// 부모 막대 아랫면과 가는 선(`ct-fork`)으로 이어집니다.
fn write_child_branches(out: &mut String, children: &[Lane], span: &Span, row_top: i64) {
    let (placed, tiers) = pack_child_lanes(children, span);
    if tiers == 0 {
        return;
    }
    out.push_str("<g class=\"ct-children\">");
    let raw_count = format!("↳ 하위 실행 {}개", children.len());
    let count_label = fit(&raw_count, LABEL - LABEL_GAP - 10, SMALL_FONT);
    text(
        out,
        "ct-child-label",
        MARGIN + PAD + 10,
        row_top + ROW + CHILD_GAP + CHILD_BAR + 3,
        None,
        &count_label,
        None,
    );
    let parent_bottom = row_top + BAR_TOP + BAR;
    for (level, child) in placed {
        let bar_y = row_top + ROW + CHILD_GAP + units(level) * CHILD_STEP;
        write_child_lane(out, child, span, bar_y, Some(parent_bottom));
    }
    out.push_str("</g>");
}

/// 접힌 하위 실행 한 개의 얇은 막대(들)입니다.
fn write_child_lane(
    out: &mut String,
    child: &Lane,
    span: &Span,
    bar_y: i64,
    fork_from_y: Option<i64>,
) {
    let Some(first) = child.segments.first() else {
        return;
    };
    let last = child.segments.last().unwrap_or(first);
    let host = child.host.trim();
    let title = child.title.trim();
    let tip = format!(
        "{title}\n{host} · {} · {}\n{} ~ {} UTC · {}",
        child.id8,
        style(last.state).label,
        stamp_text(first.from),
        stamp_text(last.to),
        duration_text(last.to, first.from)
    );
    let ghost_class = if child.ghost { " ct-ghost" } else { "" };
    put!(
        out,
        "<a class=\"ct-child-link{ghost_class}\" href=\"#/s/{}\"><title>",
        encode_component(&child.session_id)
    );
    escape_into(out, &tip);
    out.push_str("</title>");
    if let Some(parent_y) = fork_from_y {
        let x1 = span.x(first.from);
        let mid_y = bar_y + CHILD_BAR / 2;
        put!(
            out,
            "<polyline class=\"ct-fork\" points=\"{x1},{parent_y} {x1},{mid_y}\"/>"
        );
    }
    for segment in &child.segments {
        let (x, width) = span.bar(segment.from, segment.to);
        let look = style(segment.state);
        put!(
            out,
            "<g class=\"ct-child-seg ct-s-{}\"><rect class=\"ct-child-bar\" x=\"{x}\" y=\"{bar_y}\" width=\"{width}\" height=\"{CHILD_BAR}\" rx=\"1.5\"/></g>",
            look.key
        );
    }
    out.push_str("</a>");
}

/// 구간 하나입니다. 막대와 설명, 너비가 되면 막대 안의 도구 이름입니다.
fn write_segment(out: &mut String, segment: &Segment, span: &Span, bar_y: i64) {
    let (x, width) = span.bar(segment.from, segment.to);
    let look = style(segment.state);
    let mut tip = format!(
        "{}\n{} ~ {} UTC · {}",
        look.label,
        stamp_text(segment.from),
        stamp_text(segment.to),
        duration_text(segment.to, segment.from)
    );
    if !segment.tools.is_empty() {
        tip.push_str("\n도구: ");
        tip.push_str(&segment.tools.join(", "));
    }
    put!(out, "<g class=\"ct-seg ct-s-{}\"><title>", look.key);
    escape_into(out, &tip);
    put!(
        out,
        "</title><rect class=\"ct-bar\" x=\"{x}\" y=\"{bar_y}\" width=\"{width}\" height=\"{BAR}\"/>"
    );
    if !segment.tools.is_empty() && width >= TOOL_MIN_WIDTH {
        let names = segment.tools.join(", ");
        text(
            out,
            "ct-tool",
            x + TOOL_PAD,
            bar_y + 11,
            None,
            &fit(&names, width - 2 * TOOL_PAD, TOOL_FONT),
            None,
        );
    }
    out.push_str("</g>");
}

/// 줄에 그릴 표시 하나입니다. 메시지 하나이거나 가까워서 묶은, 차례로 이어난
/// 여럿입니다.
struct Marker<'a> {
    /// 가운데의 가로 자리입니다. 묶음은 첫 메시지의 자리에 그립니다.
    x: i64,
    /// 표시가 담은 메시지입니다. 비어 있지 않습니다.
    messages: &'a [Message],
}

/// 메시지 표시의 모양입니다. 종류마다 하나씩, 가까워서 묶은 것을 위한 고리가 있습니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// 막대 위의 세모입니다(사용자 메시지).
    Triangle,
    /// 막대 아래의 원입니다(Claude 응답 완료).
    Dot,
    /// 막대 위의 마름모입니다(알림).
    Diamond,
    /// 막대 위의 왼쪽 화살촉입니다(다른 세션에서 받은 메시지).
    ArrowLeft,
    /// 막대 위의 고리입니다(가까워서 묶은 메시지).
    Ring,
}

impl Shape {
    /// 메시지 종류의 모양입니다.
    fn of(kind: MessageKind) -> Self {
        match kind {
            MessageKind::User => Self::Triangle,
            MessageKind::Assistant => Self::Dot,
            MessageKind::Notice => Self::Diamond,
            MessageKind::SessionMessage => Self::ArrowLeft,
        }
    }

    /// 막대 위에 그리는 모양인지입니다(누르기를 받는 자리가 막대의 어느 쪽인지).
    fn above(self) -> bool {
        self != Self::Dot
    }

    /// 색을 정하는 종류의 이름입니다([`super::palette::MarkStyle::key`]). 고리는 여러
    /// 종류가 섞였을 수 있어 한 종류의 색이 아니라 `None`입니다.
    fn kind(self) -> Option<MessageKind> {
        match self {
            Self::Triangle => Some(MessageKind::User),
            Self::Dot => Some(MessageKind::Assistant),
            Self::Diamond => Some(MessageKind::Notice),
            Self::ArrowLeft => Some(MessageKind::SessionMessage),
            Self::Ring => None,
        }
    }

    /// 줄 안에서 모양의 기준 자리(세로)입니다. `bar_top`·`bar_bottom`은 막대의 윗면과
    /// 아랫면입니다. 세모는 밑변, 나머지는 가운데가 기준입니다.
    fn anchor(self, bar_top: i64, bar_bottom: i64) -> i64 {
        match self {
            Self::Triangle => bar_top - 1,
            Self::Dot => bar_bottom + MARK_R + 1,
            Self::Diamond | Self::ArrowLeft | Self::Ring => bar_top - MARK_R - 1,
        }
    }
}

/// 줄의 메시지를 표시 단위로 묶습니다.
///
/// `messages`는 시각순입니다. 이웃한 두 메시지의 가로 자리가 [`CLUSTER_GAP`]보다
/// 가까우면(모양이 겹치면) 한 묶음으로 잇습니다. 자리가 같으면 늘 한 묶음입니다.
/// 묶음은 차례대로이고 각각 `messages`의 이어난 구간이라 글을 베끼지 않습니다.
fn markers<'a>(messages: &'a [Message], span: &Span) -> Vec<Marker<'a>> {
    let mut out: Vec<Marker<'_>> = Vec::new();
    let mut start = 0;
    for (index, pair) in messages.windows(2).enumerate() {
        // `pair[0]`와 `pair[1]`이 멀면 `pair[0]`까지가 한 묶음입니다.
        if span.x(pair[1].at) - span.x(pair[0].at) >= CLUSTER_GAP {
            out.push(Marker {
                x: span.x(messages[start].at),
                messages: &messages[start..=index],
            });
            start = index + 1;
        }
    }
    if let Some(last) = messages.len().checked_sub(1) {
        out.push(Marker {
            x: span.x(messages[start].at),
            messages: &messages[start..=last],
        });
    }
    out
}

/// 표시의 설명입니다.
///
/// 메시지 하나이면 `종류 · 시각 UTC`이고 글이 있으면 그 아래 줄에 있습니다. 여럿이면
/// `메시지 N개 (HH:MM–HH:MM)`의 머리 줄에 앞의 [`CLUSTER_SHOWN`]개를 종류와 글의
/// 앞부분으로 한 줄씩 적고, 더 있으면 `… 외 N개`로 마칩니다. 시각은 그림의 다른
/// 곳과 같이 UTC입니다.
fn marker_tip(messages: &[Message]) -> String {
    if let [one] = messages {
        if one.kind == MessageKind::SessionMessage {
            let sender = one.text.as_deref().unwrap_or("보낸 세션을 모름");
            return format!("← {sender} · {}", hms_text(one.at));
        }
        let mut tip = format!(
            "{} · {} UTC",
            mark_style(one.kind).label,
            stamp_text(one.at)
        );
        if let Some(text) = message_text(one, MESSAGE_TEXT) {
            tip.push('\n');
            tip.push_str(&text);
        }
        return tip;
    }
    // 비어 있지 않은 묶음만 그립니다([`markers`]).
    let Some(first) = messages.first() else {
        return String::new();
    };
    let last = messages.last().unwrap_or(first);
    let mut tip = format!(
        "메시지 {}개 ({}–{})",
        messages.len(),
        clock_text(first.at),
        clock_text(last.at)
    );
    let shown = messages.len().min(CLUSTER_SHOWN);
    for message in &messages[..shown] {
        tip.push('\n');
        if message.kind == MessageKind::SessionMessage {
            let sender = message.text.as_deref().unwrap_or("보낸 세션을 모름");
            put!(tip, "← {sender}");
        } else {
            tip.push_str(mark_style(message.kind).label);
            if let Some(text) = message_text(message, CLUSTER_TEXT) {
                tip.push_str(": ");
                tip.push_str(&text);
            }
        }
    }
    let rest = messages.len() - shown;
    if rest > 0 {
        put!(tip, "\n… 외 {rest}개");
    }
    tip
}

/// 설명에 적는 글입니다. 줄바꿈과 잇따른 공백을 하나의 공백으로 모으고(설명에서
/// 메시지는 한 줄입니다) [`max`]글자까지입니다. 넘으면 말줄임표를 붙입니다. 글이
/// 없거나 공백뿐이면 `None`입니다.
fn message_text(message: &Message, max: usize) -> Option<String> {
    let flat = message
        .text
        .as_deref()?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut shown = truncate_chars(&flat, max).to_owned();
    if flat.chars().count() > max {
        shown.push('…');
    }
    (!shown.is_empty()).then_some(shown)
}

/// 묶음의 머리 줄에 적는 시각입니다(`HH:MM`, UTC).
fn clock_text(at: Timestamp) -> String {
    let date = at.as_offset_datetime();
    format!("{:02}:{:02}", date.hour(), date.minute())
}

/// 세션 메시지 설명에 적는 시각입니다(`HH:MM:SS`, UTC).
fn hms_text(at: Timestamp) -> String {
    let date = at.as_offset_datetime();
    format!(
        "{:02}:{:02}:{:02}",
        date.hour(),
        date.minute(),
        date.second()
    )
}

/// 표시 하나입니다. 설명과 누르기를 받을 자리, 모양이 있습니다.
fn write_marker(out: &mut String, marker: &Marker<'_>, row_top: i64) {
    let bar_top = row_top + BAR_TOP;
    let bar_bottom = bar_top + BAR;
    // 하나면 그 종류의 모양으로, 여럿이면 고리로 그립니다.
    let shape = match marker.messages {
        [one] => Shape::of(one.kind),
        _ => Shape::Ring,
    };
    put!(out, "<g class=\"ct-msg\"><title>");
    escape_into(out, &marker_tip(marker.messages));
    // 모양은 작습니다. 막대에는 닿지 않는 쪽의 여백을 누르기를 받는 자리로 둡니다.
    let (hit_y, hit_height) = match shape.above() {
        true => (row_top + 1, bar_top - row_top - 1),
        false => (bar_bottom, row_top + ROW - bar_bottom),
    };
    put!(
        out,
        "</title><rect class=\"ct-hit\" x=\"{}\" y=\"{hit_y}\" width=\"{}\" height=\"{hit_height}\"/>",
        marker.x - MARK_HALF,
        2 * MARK_HALF
    );
    write_shape(out, shape, marker.x, shape.anchor(bar_top, bar_bottom));
    out.push_str("</g>");
}

/// 표시의 모양을 그립니다. `x`는 가운데의 가로 자리이고 `y`는 모양의 기준입니다(세모는
/// 밑변, 나머지는 가운데). 색은 종류의 클래스(`ct-k-…`)가 정하고 고리는 테마의
/// 글자 색 테두리입니다. 범례가 같은 함수로 같은 모양을 그립니다.
fn write_shape(out: &mut String, shape: Shape, x: i64, y: i64) {
    let class = match shape.kind() {
        Some(kind) => format!("ct-mark ct-k-{}", mark_style(kind).key),
        None => "ct-mark ct-cluster".to_owned(),
    };
    match shape {
        Shape::Triangle => put!(
            out,
            "<polygon class=\"{class}\" points=\"{},{} {},{} {},{}\"/>",
            x - MARK_HALF,
            y,
            x + MARK_HALF,
            y,
            x,
            y - MARK_HALF
        ),
        Shape::Diamond => put!(
            out,
            "<polygon class=\"{class}\" points=\"{},{} {},{} {},{} {},{}\"/>",
            x,
            y - MARK_R,
            x + MARK_R,
            y,
            x,
            y + MARK_R,
            x - MARK_R,
            y
        ),
        Shape::ArrowLeft => put!(
            out,
            "<polygon class=\"{class}\" points=\"{},{} {},{} {},{}\"/>",
            x - MARK_HALF,
            y,
            x + MARK_HALF,
            y - MARK_R,
            x + MARK_HALF,
            y + MARK_R
        ),
        Shape::Dot | Shape::Ring => {
            put!(
                out,
                "<circle class=\"{class}\" cx=\"{x}\" cy=\"{y}\" r=\"{MARK_R}\"/>"
            )
        }
    }
}

/// 막대의 설명에 적는 시각입니다(`YYYY-MM-DD HH:MM:SS`, UTC).
fn stamp_text(at: Timestamp) -> String {
    let date = at.as_offset_datetime();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        date.year(),
        u8::from(date.month()),
        date.day(),
        date.hour(),
        date.minute(),
        date.second()
    )
}

/// 아래에 적는 기간 줄들입니다. 기록이 기간의 시작 뒤에 시작했다면(기간의 앞쪽에는
/// 기록이 없다면) 그 사실도 적습니다.
fn stamp_lines(timeline: &Timeline) -> Vec<String> {
    let mut lines = vec![format!("기간: {} ~ {} (UTC)", timeline.from, timeline.to)];
    if let Some(since) = timeline.recorded_since
        && since > timeline.from
    {
        lines.push(format!("기록 시작: {since} (UTC)"));
    }
    lines
}

/// 범례와 기간 줄입니다. `top`은 줄(과 "지금"·"N개 더" 줄)의 아래쪽입니다.
///
/// 범례는 한 줄에 상태 여덟(종료 제외)과 메시지 표시 세 종류입니다. 표시는 줄 안에서와
/// 같은 모양·색([`write_shape`])으로 그려 서로 짝을 이룹니다.
fn write_footer(out: &mut String, timeline: &Timeline, top: i64) {
    let legend_top = top + FOOT_GAP;
    out.push_str("<g class=\"ct-legend\">");
    let mut x = MARGIN + PAD;
    for state in states() {
        put!(
            out,
            "<rect class=\"ct-swatch ct-s-{}\" x=\"{x}\" y=\"{}\" width=\"{SWATCH}\" height=\"{SWATCH}\" rx=\"2\"/>",
            state.key,
            legend_top + 1
        );
        text(
            out,
            "ct-legend-label",
            x + SWATCH + 6,
            legend_top + 10,
            None,
            state.label,
            None,
        );
        x += SWATCH + 6 + text_width(state.label, SMALL_FONT) + LEGEND_GAP;
    }
    // 메시지 표시의 세 종류입니다. 상태와 떨어져 모양과 색을 같이 보여 줍니다.
    x += MARK_GROUP_GAP;
    for mark in MARKS {
        let shape = Shape::of(mark.kind);
        // 모양의 가운데가 색 조각의 가운데(줄 안에서 막대의 가운데쯤)에 옵니다.
        // 세모는 밑변이 기준이라 그보다 조금 아래입니다.
        let anchor = match shape {
            Shape::Triangle => legend_top + 9,
            _ => legend_top + 6,
        };
        write_shape(out, shape, x + MARK_HALF, anchor);
        text(
            out,
            "ct-legend-label",
            x + 2 * MARK_HALF + 6,
            legend_top + 10,
            None,
            mark.label,
            None,
        );
        x += 2 * MARK_HALF + 6 + text_width(mark.label, SMALL_FONT) + LEGEND_GAP;
    }
    out.push_str("</g>");
    let mut stamp_y = legend_top + LEGEND + 14;
    for line in stamp_lines(timeline) {
        text(out, "ct-stamp", MARGIN + PAD, stamp_y, None, &line, None);
        stamp_y += STAMP;
    }
}

/// 범례와 막대에 쓰는 상태들입니다. `ended`는 구간으로 돌아오지 않으므로 뺍니다.
fn states() -> impl Iterator<Item = &'static StateStyle> {
    STATES.iter().filter(|state| state.key != "ended")
}

/// `<rect>` 하나입니다. `class`는 이 모듈의 상수 글자라 이스케이프하지 않습니다.
fn rect(out: &mut String, class: &str, x: i64, y: i64, width: i64, height: i64, rx: i64) {
    put!(
        out,
        "<rect class=\"{class}\" x=\"{x}\" y=\"{y}\" width=\"{width}\" height=\"{height}\" rx=\"{rx}\"/>"
    );
}

/// 한 줄 글입니다. `x`·`y`는 글의 시작점(왼쪽, 기준선)이고 `anchor`는
/// `text-anchor`입니다. `tip`이 있으면 글 위에 올려 두면 보이는 설명(`<title>`)을
/// 답니다. `body`와 `tip`은 이스케이프하기 전의 글입니다. `class`·`anchor`는 이
/// 모듈의 상수 글자입니다.
fn text(
    out: &mut String,
    class: &str,
    x: i64,
    y: i64,
    anchor: Option<&str>,
    body: &str,
    tip: Option<&str>,
) {
    put!(out, "<text class=\"{class}\" x=\"{x}\" y=\"{y}\"");
    if let Some(anchor) = anchor {
        put!(out, " text-anchor=\"{anchor}\"");
    }
    out.push('>');
    if let Some(tip) = tip.filter(|tip| !tip.is_empty()) {
        out.push_str("<title>");
        escape_into(out, tip);
        out.push_str("</title>");
    }
    escape_into(out, body);
    out.push_str("</text>");
}

/// 스타일 규칙입니다. 색은 모두 [`super::palette`]에서 옵니다.
///
/// 글꼴은 웹 UI와 같습니다. CSS에 `<`·`&`를 쓰지 않아 `<style>` 안을 XML 글로
/// 그대로 둘 수 있습니다. 격자선과 "지금" 선은 누르기를 받지 않아 링크를 가리지
/// 않습니다.
fn write_style(out: &mut String) {
    out.push_str("<style>");
    put!(out, ".{CLASS}{{color-scheme:light dark;");
    write_theme(out, &LIGHT, false);
    put!(out, "font-family:{FONT};}}");
    put!(out, "@media (prefers-color-scheme:dark){{.{CLASS}{{");
    write_theme(out, &DARK, true);
    out.push_str("}}");
    // 상태의 색은 `--c` 한 이름으로 쓰고 상태 클래스가 그 값을 정합니다. 메시지 표시도
    // 같은 이름을 쓰고 종류의 클래스(`ct-k-…`)가 그 값을 정합니다.
    for state in states() {
        put!(out, ".{CLASS} .ct-s-{0}{{--c:var(--m-{0});}}", state.key);
    }
    // `unknown`은 채우기 색을 쓰지 않습니다(2026-12-14 설계 §2). 투명한 바탕의 사선
    // 무늬에 얇은 테두리만 둡니다. 색 조각(범례)도 같은 무늬입니다.
    put!(
        out,
        ".{CLASS} .ct-s-unknown .ct-bar,         .{CLASS} .ct-s-unknown .ct-child-bar,         .{CLASS} rect.ct-s-unknown{{fill:url(#{HATCH_ID});stroke:var(--m-unknown);stroke-width:.5;         }}.{CLASS} .ct-hatch{{stroke:var(--m-unknown);}}"
    );
    // 유령 세션의 줄입니다(2026-12-14 설계 §1·§2): 점선 테두리에 40% 투명도로
    // 물러나게 그립니다. `show=ghosts`로 볼 때만 있습니다.
    put!(
        out,
        ".{CLASS} .ct-ghost{{opacity:.4;         }}.{CLASS} .ct-ghost .ct-bar{{stroke:var(--m-text);stroke-width:1;stroke-dasharray:3 2;         }}.{CLASS} .ct-ghost .ct-child-bar{{stroke:var(--m-text);stroke-width:.8;stroke-dasharray:2 2;}}"
    );
    for mark in MARKS {
        put!(out, ".{CLASS} .ct-k-{0}{{--c:var(--m-{0});}}", mark.key);
    }
    put!(
        out,
        ".{CLASS} text{{fill:var(--m-text);\
         }}.{CLASS} .ct-frame{{fill:var(--m-frame);stroke:var(--m-line);\
         }}.{CLASS} .ct-axis,\
         .{CLASS} .ct-tick{{stroke:var(--m-dim);\
         }}.{CLASS} .ct-grid{{stroke:var(--m-line);pointer-events:none;\
         }}.{CLASS} .ct-sep{{stroke:var(--m-line);\
         }}.{CLASS} .ct-bar,\
         .{CLASS} .ct-swatch,\
         .{CLASS} .ct-mark{{fill:var(--c);\
         }}.{CLASS} .ct-child-bar{{fill:var(--c);\
         }}.{CLASS} .ct-fork{{fill:none;stroke:var(--m-dim);stroke-width:1;opacity:.75;\
         }}.{CLASS} .ct-child-link{{cursor:pointer;\
         }}.{CLASS} .ct-child-label{{font-size:{SMALL_FONT}px;fill:var(--m-dim);\
         }}.{CLASS} .ct-bg-label{{font-size:{LABEL_FONT}px;font-weight:600;fill:var(--m-dim);\
         }}.{CLASS} .ct-cluster{{fill:var(--m-frame);stroke:var(--m-text);stroke-width:1.5;\
         }}.{CLASS} .ct-hit{{fill:none;pointer-events:all;\
         }}.{CLASS} .ct-link{{cursor:pointer;\
         }}.{CLASS} .ct-link:hover .ct-label,\
         .{CLASS} .ct-link:focus-visible .ct-label{{text-decoration:underline;\
         }}.{CLASS} .ct-tick-label,\
         .{CLASS} .ct-legend-label,\
         .{CLASS} .ct-stamp,\
         .{CLASS} .ct-more{{fill:var(--m-dim);\
         }}.{CLASS} .ct-label{{font-size:{LABEL_FONT}px;\
         }}.{CLASS} .ct-tick-label,\
         .{CLASS} .ct-legend-label,\
         .{CLASS} .ct-stamp,\
         .{CLASS} .ct-more,\
         .{CLASS} .ct-now-label{{font-size:{SMALL_FONT}px;\
         }}.{CLASS} .ct-tool{{fill:var(--m-on-state);font-size:{TOOL_FONT}px;font-weight:600;\
         }}.{CLASS} .ct-now{{stroke:var(--m-text);stroke-width:1.5;stroke-dasharray:4 3;pointer-events:none;\
         }}.{CLASS} .ct-now-label{{font-weight:650;\
         }}.{CLASS} .ct-empty{{font-size:{LABEL_FONT}px;fill:var(--m-dim);}}"
    );
    out.push_str("</style>");
}

/// `unknown`의 사선 무늬입니다([`HATCH_ID`]). 선 색은 스타일의 `--m-unknown`에서
/// 정합니다.
fn write_hatch(out: &mut String) {
    put!(
        out,
        "<defs><pattern id=\"{HATCH_ID}\" width=\"6\" height=\"6\" patternUnits=\"userSpaceOnUse\" patternTransform=\"rotate(45)\">         <line class=\"ct-hatch\" x1=\"0\" y1=\"0\" x2=\"0\" y2=\"6\" stroke-width=\"2\"/></pattern></defs>"
    );
}

/// 한 테마의 변수들입니다: 바탕색 여섯, 막대 위 글자 색, 상태 색 아홉, 메시지 표시
/// 색 셋. `dark`이면 어두운 테마의 값입니다.
fn write_theme(out: &mut String, neutral: &Neutral, dark: bool) {
    write_neutrals(out, neutral);
    put!(out, "--m-on-state:{};", neutral.bar_text);
    for state in STATES {
        put!(
            out,
            "--m-{}:{};",
            state.key,
            if dark { state.dark } else { state.light }
        );
    }
    for mark in MARKS {
        put!(
            out,
            "--m-{}:{};",
            mark.key,
            if dark { mark.dark } else { mark.light }
        );
    }
}

#[cfg(test)]
mod tests {
    use ccwatch_core::state::DisplayState;

    use super::*;
    use crate::map::session_title;
    use crate::map::svg_test::Rect;
    use crate::map::svg_test::Tag;
    use crate::map::svg_test::assert_well_formed;
    use crate::map::svg_test::bodies;
    use crate::map::svg_test::decode;
    use crate::map::svg_test::rects;
    use crate::map::svg_test::tags;
    use crate::map::svg_test::texts;
    use crate::map::svg_test::viewbox;
    use crate::store::SessionKind;

    /// 기간의 시작(초)입니다: 2023-11-14T22:00:00Z. 시각은 모두 `T0 + n초`입니다.
    const T0: i64 = 1_699_999_200;
    const MINUTE: i64 = 60;
    const HOUR: i64 = 3_600;
    /// 골든 파일의 경로입니다.
    const GOLDEN_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/timeline.svg");

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid")
    }

    /// `from = T0`, `to = T0 + to`인 타임라인입니다.
    fn model(to: i64, lanes: Vec<Lane>) -> Timeline {
        Timeline {
            from: at(T0),
            to: at(T0 + to),
            recorded_since: None,
            lanes,
        }
    }

    /// 구간 하나입니다. 시각은 `T0`부터의 초입니다.
    fn seg(from: i64, to: i64, state: DisplayState, tools: &[&str]) -> Segment {
        Segment {
            from: at(T0 + from),
            to: at(T0 + to),
            state,
            tools: tools.iter().map(|tool| (*tool).to_owned()).collect(),
        }
    }

    /// 메시지 하나입니다. 시각은 `T0`부터의 초입니다.
    fn msg(secs: i64, kind: MessageKind, text: Option<&str>) -> Message {
        Message {
            at: at(T0 + secs),
            kind,
            text: text.map(str::to_owned),
        }
    }

    /// 한 줄(기기·프로젝트·id8, 이름, 구간들)을 빠르게 만듭니다. 제목은 모델과 같은
    /// 규칙으로 정하고([`session_title`]) 메시지는 없습니다.
    fn lane(
        host: &str,
        project: Option<&str>,
        id: &str,
        name: Option<&str>,
        segments: Vec<Segment>,
    ) -> Lane {
        let id8 = super::super::id8(id);
        Lane {
            title: session_title(name, None, project, &id8),
            session_id: id.to_owned(),
            id8,
            host: host.to_owned(),
            project: project.map(str::to_owned),
            name: name.map(str::to_owned),
            segments,
            messages: Vec::new(),
            messages_capped: false,
            kind: SessionKind::Interactive,
            parent_session_id: None,
            children: Vec::new(),
            ghost: false,
        }
    }

    /// 메시지를 넣은 줄입니다([`one`]에 메시지를 더한 것).
    fn lane_with(id: &str, segments: Vec<Segment>, messages: Vec<Message>) -> Lane {
        Lane {
            messages,
            ..one(id, segments)
        }
    }

    /// 골든 파일의 모델입니다. 기기 셋(구분선 둘), 프로젝트 넷, 여덟 상태 모두, 잘린
    /// 구간(창의 시작·끝에서), 창보다 일찍 멈추는 줄, 특수 문자가 든 이름, 긴 도구
    /// 목록을 모두 담습니다.
    ///
    /// 제목은 세 곳에서 옵니다. 이름(첫·둘·넷째 줄), 이름이 없는 세션의 마지막
    /// 프롬프트 첫 줄(셋째 줄), `프로젝트 · id8`(다섯째 줄). 메시지는 홀로 선 세
    /// 종류의 표시, 가까워서 묶은 묶음(둘씩과 일곱씩), 글이 없는 표시, 여러 줄·특수
    /// 문자·긴 글입니다. 기록은 기간의 한가운데서 시작했고(기록 시작 줄) `to`는
    /// 지금입니다("지금" 선).
    fn golden_model() -> Timeline {
        // 6시간을 696px에 놓으므로 6px는 약 186초입니다. 이보다 가까운 메시지는
        // 묶입니다.
        let mut mac_c = lane(
            "mac-c",
            Some("~/working/sandbox/play"),
            "11111111-aaaa-4bbb-8ccc-000000000001",
            Some("mac-c에서 돌던 세션"),
            vec![
                seg(0, 40 * MINUTE, DisplayState::Working, &["Bash", "Edit"]),
                seg(40 * MINUTE, 2 * HOUR, DisplayState::Unknown, &[]),
                seg(2 * HOUR, 5 * HOUR, DisplayState::WaitingInput, &[]),
                seg(5 * HOUR, 6 * HOUR, DisplayState::Idle, &[]),
            ],
        );
        mac_c.messages = vec![
            msg(
                5 * MINUTE,
                MessageKind::User,
                Some("mac-c에서 빌드를 돌려 줘"),
            ),
            msg(20 * MINUTE, MessageKind::Assistant, None),
            msg(
                21 * MINUTE,
                MessageKind::Notice,
                Some("Claude is waiting for your input"),
            ),
            msg(38 * MINUTE, MessageKind::User, Some("이어서 해 줘")),
        ];
        let mut mac_b = lane(
            "mac-b",
            Some("~/working/apps/project-a"),
            "caafa479-2eb5-46ea-a355-7cb7625fe2e2",
            Some("빌드 <실패> & \"수정\""),
            vec![
                seg(10 * MINUTE, 11 * MINUTE, DisplayState::Starting, &[]),
                seg(
                    11 * MINUTE,
                    90 * MINUTE,
                    DisplayState::Working,
                    &[
                        "Bash", "Edit", "Read", "Write", "Grep", "Glob", "WebFetch", "Task", "+5",
                    ],
                ),
                seg(90 * MINUTE, 3 * HOUR, DisplayState::NeedsApproval, &[]),
                seg(
                    3 * HOUR,
                    3 * HOUR + 30 * MINUTE,
                    DisplayState::Working,
                    &["Bash"],
                ),
                seg(
                    3 * HOUR + 30 * MINUTE,
                    5 * HOUR,
                    DisplayState::WaitingInput,
                    &[],
                ),
            ],
        );
        mac_b.messages = vec![
            msg(
                15 * MINUTE,
                MessageKind::User,
                Some("빌드가 실패해서 고치고 있어"),
            ),
            // 30분부터 33분 20초까지는 서로 6px 안이라 한 묶음입니다(일곱 개).
            msg(
                30 * MINUTE,
                MessageKind::User,
                Some("타임라인에 메시지 표시를 더해 줘"),
            ),
            msg(
                31 * MINUTE,
                MessageKind::Notice,
                Some("Claude needs your permission to use Bash"),
            ),
            msg(31 * MINUTE + 30, MessageKind::Assistant, None),
            msg(
                32 * MINUTE,
                MessageKind::User,
                Some("응답 완료 표시도 부탁해"),
            ),
            msg(32 * MINUTE + 30, MessageKind::Assistant, None),
            msg(
                33 * MINUTE,
                MessageKind::Notice,
                Some("Claude is waiting for your input"),
            ),
            msg(33 * MINUTE + 20, MessageKind::Assistant, None),
            // 글이 없는 알림(제목·내용이 모두 없음)도 표시입니다.
            msg(95 * MINUTE, MessageKind::Notice, None),
            msg(
                3 * HOUR + 10 * MINUTE,
                MessageKind::User,
                Some("승인하고 계속"),
            ),
        ];
        let mut untitled = lane(
            "mac-b",
            Some("~/working/apps/project-a"),
            "deadbeef-0000-0000-0000-000000000001",
            None,
            vec![
                seg(20 * MINUTE, 2 * HOUR, DisplayState::Working, &[]),
                seg(2 * HOUR, 6 * HOUR, DisplayState::Dead, &[]),
            ],
        );
        // 이름이 없는 세션입니다. 제목은 마지막 프롬프트의 첫 줄입니다(앞의 빈 줄과
        // 들여쓰기는 떼고).
        untitled.title = session_title(
            None,
            Some("\n\n  마지막 프롬프트의 첫 줄입니다  \n둘째 줄"),
            untitled.project.as_deref(),
            &untitled.id8,
        );
        // 프롬프트를 수집하지 않은 사용자 메시지(글 없음)입니다.
        untitled.messages = vec![msg(25 * MINUTE, MessageKind::User, None)];
        let mut hostile = lane(
            "mac-b",
            Some("~/working/tools/ccwatch/"),
            "b0000000-0000-0000-0000-000000000003",
            Some("<script>alert('x')</script>"),
            vec![
                seg(HOUR, HOUR + MINUTE, DisplayState::Starting, &[]),
                seg(HOUR + MINUTE, 4 * HOUR, DisplayState::Errored, &[]),
            ],
        );
        hostile.messages = vec![
            msg(HOUR + MINUTE, MessageKind::User, Some(&long_prompt())),
            msg(
                2 * HOUR,
                MessageKind::Notice,
                Some("<b>굵게</b> & \"따옴표\" '홑따옴표'\n다음 줄"),
            ),
        ];
        let mut bare = lane(
            "linux-a",
            Some("~/working/sandbox/tmp"),
            "e0000000-0000-0000-0000-000000000005",
            None,
            vec![
                seg(0, 20 * MINUTE, DisplayState::Starting, &[]),
                seg(20 * MINUTE, 6 * HOUR, DisplayState::Errored, &[]),
            ],
        );
        bare.messages = vec![
            msg(
                10 * MINUTE,
                MessageKind::User,
                Some("임시 파일을 정리해 줘"),
            ),
            msg(
                19 * MINUTE,
                MessageKind::Notice,
                Some("Elicitation required"),
            ),
        ];
        let mut child1 = lane(
            "mac-b",
            Some("~/working/apps/project-a"),
            "h0000001-0000-0000-0000-000000000001",
            Some("하위 빌드 확인"),
            vec![seg(20 * MINUTE, 50 * MINUTE, DisplayState::Working, &[])],
        );
        child1.kind = SessionKind::Headless;
        child1.parent_session_id = Some(mac_b.session_id.clone());
        let mut child2 = lane(
            "mac-b",
            Some("~/working/apps/project-a"),
            "h0000002-0000-0000-0000-000000000002",
            Some("단위 시험 실행"),
            vec![seg(40 * MINUTE, 70 * MINUTE, DisplayState::Working, &[])],
        );
        child2.kind = SessionKind::Headless;
        child2.parent_session_id = Some(mac_b.session_id.clone());
        mac_b.children = vec![child1, child2];
        let mut bg1 = lane(
            "mac-b",
            Some("~/working/apps/project-a"),
            "bg000001-0000-0000-0000-000000000001",
            Some("임시 정리 작업"),
            vec![seg(15 * MINUTE, 45 * MINUTE, DisplayState::Working, &[])],
        );
        bg1.kind = SessionKind::Headless;
        let mut bg2 = lane(
            "mac-c",
            Some("~/working/sandbox/play"),
            "bg000002-0000-0000-0000-000000000002",
            None,
            vec![seg(2 * HOUR, 3 * HOUR, DisplayState::Working, &[])],
        );
        bg2.kind = SessionKind::Headless;
        // 조상 없는 임시 실행(bg1·bg2)도 제 줄을 갖고(2026-12-14 설계 §3), 줄은 최근
        // `working` 구간이 끝난 순서입니다: mac-b(3시간 반) → bg2(3시간) → untitled(2시간)
        // → bg1(45분) → mac-c(40분) → 작업 없는 hostile·bare.
        let mut timeline = model(
            6 * HOUR,
            vec![mac_b, bg2, untitled, bg1, mac_c, hostile, bare],
        );
        timeline.recorded_since = Some(at(T0 + 30 * MINUTE));
        timeline
    }

    /// 여러 줄이고 200글자를 넘는 프롬프트입니다(설명에서는 한 줄로 모아 잘립니다).
    fn long_prompt() -> String {
        let mut text =
            String::from("여러 줄로 쓴 프롬프트입니다.\n\n  · 첫째 항목\n  · 둘째 항목\n");
        text.push_str(&"그리고 아주 긴 설명이 이어집니다. ".repeat(12));
        text
    }

    #[test]
    fn the_same_model_gives_the_same_text_and_matches_the_golden_file() {
        let model = golden_model();
        let svg = render(&model, model.to);
        assert_eq!(
            svg,
            render(&model, model.to),
            "the renderer is deterministic"
        );
        assert_well_formed(&svg);
        // 그림을 일부러 바꿨다면 `CCWATCH_UPDATE_GOLDEN=1`로 다시 쓰고 차이를 읽습니다.
        if std::env::var_os("CCWATCH_UPDATE_GOLDEN").is_some() {
            std::fs::write(GOLDEN_PATH, format!("{svg}\n")).expect("write the golden file");
            return;
        }
        let golden = include_str!("../../tests/golden/timeline.svg");
        assert_eq!(
            svg,
            golden.trim_end(),
            "the golden file is stale; render it again with \
             `CCWATCH_UPDATE_GOLDEN=1 cargo test -p ccwatch-hub map::svg_timeline` and read the difference"
        );
    }

    /// 줄 링크들의 (줄 윗면, 줄 이름, 막대들의 자리, 표시의 누르기 자리들)입니다.
    fn rows(svg: &str) -> Vec<(i64, String, Vec<Rect>, Vec<Rect>)> {
        tags(svg, "a", "ct-link")
            .into_iter()
            .map(|link| {
                let label = texts(link.inner, "ct-label").remove(0);
                (
                    label.y - ROW_TEXT,
                    label.body,
                    rects(link.inner, "ct-bar"),
                    rects(link.inner, "ct-hit"),
                )
            })
            .collect()
    }

    /// 배치의 규칙을 봅니다(모델을 모르고 그림만 봅니다): 틀은 `viewBox` 안에 있고,
    /// 막대는 제 트랙과 제 줄 안에 있으며 이름 열을 넘지 않고, 표시의 누르기 자리는
    /// 제 줄 안에서 막대를 덮지 않으며, 범례와 기간 줄은 줄들의 아래 틀 안에 있습니다.
    fn assert_laid_out(svg: &str) {
        let (width, height) = viewbox(svg);
        assert!(
            svg.contains(&format!(
                "width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\">"
            )),
            "the root carries its size"
        );
        let frame = rects(svg, "ct-frame")[0];
        assert_eq!(
            (frame.x, frame.y, frame.right(), frame.bottom()),
            (MARGIN, MARGIN, width - MARGIN, height - MARGIN)
        );
        let mut last_bottom = MARGIN + PAD + AXIS;
        for (row_top, label, bars, hits) in rows(svg) {
            assert!(
                row_top >= last_bottom,
                "rows do not overlap (row_top {row_top} < last_bottom {last_bottom})"
            );
            last_bottom = row_top + ROW;
            assert!(
                text_width(&label, LABEL_FONT) + MARGIN + PAD <= TRACK_LEFT - LABEL_GAP,
                "the label leaves its column: {label:?}"
            );
            assert!(!bars.is_empty(), "a row has at least one bar: {label:?}");
            let mut right = TRACK_LEFT;
            for bar in bars {
                assert!(
                    bar.x >= TRACK_LEFT && bar.x + bar.width <= TRACK_RIGHT,
                    "bar {bar:?} leaves the track in {label:?}"
                );
                assert!(bar.x >= right, "bars overlap in {label:?}: {bar:?}");
                assert_eq!((bar.y - row_top, bar.height), (BAR_TOP, BAR));
                assert!(bar.width >= 1);
                right = bar.x + bar.width;
            }
            let bar_top = row_top + BAR_TOP;
            let bar_bottom = bar_top + BAR;
            for hit in hits {
                assert_eq!(hit.width, 2 * MARK_HALF, "{label:?}");
                assert!(
                    hit.x >= TRACK_LEFT - MARK_HALF && hit.right() <= TRACK_RIGHT + MARK_HALF,
                    "a mark leaves the track in {label:?}: {hit:?}"
                );
                // 누르기 자리는 제 줄 안에 있고 막대를 덮지 않습니다(막대의 설명을
                // 가리지 않습니다).
                assert!(
                    hit.y >= row_top && hit.bottom() <= row_top + ROW,
                    "a mark leaves its row in {label:?}: {hit:?}"
                );
                assert!(
                    hit.bottom() <= bar_top || hit.y >= bar_bottom,
                    "a mark covers the bar in {label:?}: {hit:?}"
                );
            }
        }
        // 접힌 하위 실행 갈래와 백그라운드 실행 막대는 모두 트랙과 틀 안에 있습니다.
        for child_bar in rects(svg, "ct-child-bar") {
            assert!(
                frame.contains(&child_bar),
                "child bar {child_bar:?} leaves the frame"
            );
            assert!(
                child_bar.x >= TRACK_LEFT && child_bar.right() <= TRACK_RIGHT,
                "child bar {child_bar:?} leaves the track"
            );
            assert_eq!(child_bar.height, CHILD_BAR);
            last_bottom = last_bottom.max(child_bar.bottom());
        }
        for label in texts(svg, "ct-child-label") {
            assert!(
                label.x + text_width(&label.body, SMALL_FONT) <= TRACK_LEFT - LABEL_GAP,
                "child label leaves its column: {:?}",
                label.body
            );
            assert!(label.y > frame.y && label.y < frame.bottom());
        }
        for label in texts(svg, "ct-bg-label") {
            assert!(
                label.x + text_width(&label.body, LABEL_FONT) <= TRACK_LEFT - LABEL_GAP,
                "bg label leaves its column: {:?}",
                label.body
            );
            assert!(label.y > frame.y && label.y < frame.bottom());
            last_bottom = last_bottom.max(label.y);
        }
        // 범례와 기간 줄은 줄들 아래, 틀 안에 있습니다. 범례는 한 줄에 다 듩니다.
        for swatch in rects(svg, "ct-swatch") {
            assert!(
                frame.contains(&swatch),
                "swatch {swatch:?} leaves the frame"
            );
            assert!(swatch.y >= last_bottom, "the legend is below the rows");
        }
        for label in texts(svg, "ct-legend-label") {
            assert!(label.y > last_bottom && label.y < frame.bottom());
            assert!(
                label.x + text_width(&label.body, SMALL_FONT) <= TRACK_RIGHT,
                "the legend leaves the frame: {:?}",
                label.body
            );
        }
        for stamp in texts(svg, "ct-stamp") {
            assert!(stamp.y > last_bottom && stamp.y < frame.bottom());
        }
        for tick in texts(svg, "ct-tick-label") {
            let room = text_width(&tick.body, SMALL_FONT);
            let (left, right) = match tick.anchor {
                Some("end") => (tick.x - room, tick.x),
                // 트랙의 끝으로 밀어 붙인 첫 눈금은 `start`입니다.
                Some("start") => (tick.x, tick.x + room),
                _ => (tick.x - room / 2, tick.x + room / 2),
            };
            assert!(
                left >= TRACK_LEFT && right <= TRACK_RIGHT,
                "{:?}",
                tick.body
            );
        }
    }

    #[test]
    fn the_golden_picture_is_laid_out_inside_its_viewbox() {
        let model = golden_model();
        let svg = render(&model, model.to);
        assert_laid_out(&svg);
        assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\" class=\"ccwtl\" "));
        assert!(svg.ends_with("</svg>"));
        assert!(svg.contains("<title>ccwatch 타임라인</title><style>"));
        // 축, 줄 일곱(그중 mac-b 줄에 2층 하위 실행 갈래), "지금" 줄, 범례 한 줄,
        // 기간·기록 시작 두 줄입니다.
        let expected_rows_h = 7 * ROW + CHILD_GAP + 2 * CHILD_STEP + CHILD_BOTTOM;
        assert_eq!(
            viewbox(&svg),
            (
                WIDTH,
                2 * (MARGIN + PAD) + AXIS + expected_rows_h + TAIL + FOOT_GAP + LEGEND + 2 * STAMP
            )
        );
        assert_eq!(rows(&svg).len(), 7);
        assert_eq!(bodies(&svg, "ct-child-label"), ["↳ 하위 실행 2개"]);
        // 겉면 글은 `기기 · 제목`이고 프로젝트·id8은 없습니다. 제목은 세 곳에서 옵니다.
        // 줄은 최근 `working` 구간이 끝난 차례입니다(golden_model 참고).
        assert_eq!(
            bodies(&svg, "ct-label"),
            [
                "mac-b · 빌드 <실패> & \"수정\"",
                "mac-c · play · bg000002",
                "mac-b · 마지막 프롬프트의 첫 줄입니다",
                "mac-b · 임시 정리 작업",
                "mac-c · mac-c에서 돌던 세션",
                "mac-b · <script>alert('x')</script>",
                "linux-a · tmp · e0000000",
            ]
        );
        // 과거 기간이면 "지금" 줄이 없어 그림이 그만큼 짧습니다.
        let past = render(
            &Timeline {
                to: at(T0 + 6 * HOUR),
                ..model.clone()
            },
            at(T0 + 7 * HOUR),
        );
        assert_laid_out(&past);
        assert_eq!(viewbox(&past).1, viewbox(&svg).1 - TAIL);
    }

    #[test]
    fn bars_sit_where_their_times_are() {
        // 6시간을 696px에 놓습니다. 1시간은 116px, 3시간은 348px입니다.
        let svg = render(
            &model(
                6 * HOUR,
                vec![lane(
                    "h",
                    Some("p"),
                    "s-000000",
                    Some("세션"),
                    vec![
                        // 창보다 앞에서 시작한 구간은 창의 시작에서 잘립니다.
                        seg(-HOUR, HOUR, DisplayState::Working, &["Bash"]),
                        seg(HOUR, 3 * HOUR, DisplayState::NeedsApproval, &[]),
                        // 창보다 뒤까지 이어지는 구간은 창의 끝에서 잘립니다.
                        seg(3 * HOUR, 9 * HOUR, DisplayState::Idle, &[]),
                    ],
                )],
            ),
            at(T0 + 9 * HOUR),
        );
        assert_laid_out(&svg);
        let bars = rects(&svg, "ct-bar");
        assert_eq!(
            bars.iter()
                .map(|bar| (bar.x, bar.width))
                .collect::<Vec<_>>(),
            [
                (TRACK_LEFT, 116),
                (TRACK_LEFT + 116, 232),
                (TRACK_LEFT + 348, TRACK - 348)
            ]
        );
        // 이웃한 구간은 같은 자리에서 맞닿습니다(틈도 겹침도 없습니다).
        for pair in bars.windows(2) {
            assert_eq!(pair[0].right(), pair[1].x);
        }
        // 1초도 안 되는 구간은 1px로라도 보입니다(이웃과 살짝 겹치더라도).
        let svg = render(
            &model(
                7 * 86_400,
                vec![lane(
                    "h",
                    Some("p"),
                    "s-000000",
                    None,
                    vec![
                        seg(0, 1, DisplayState::Starting, &[]),
                        seg(1, 2, DisplayState::Working, &[]),
                    ],
                )],
            ),
            at(T0 + 8 * 86_400),
        );
        let bars = rects(&svg, "ct-bar");
        assert_eq!(
            bars.iter()
                .map(|bar| (bar.x, bar.width))
                .collect::<Vec<_>>(),
            [(TRACK_LEFT, 1), (TRACK_LEFT, 1)]
        );
    }

    #[test]
    fn ticks_follow_the_span() {
        assert_eq!(tick_step(MINUTE), Duration::minutes(10));
        assert_eq!(tick_step(HOUR), Duration::minutes(10));
        assert_eq!(tick_step(2 * HOUR), Duration::minutes(30));
        assert_eq!(tick_step(6 * HOUR), Duration::hours(1));
        assert_eq!(tick_step(24 * HOUR), Duration::hours(6));
        assert_eq!(tick_step(7 * 86_400), Duration::days(1));
        // 칸의 수는 10을 넘지 않습니다.
        for secs in [1, 59, 3_599, 3_600, 21_600, 86_400, 604_800] {
            assert!(secs / tick_step(secs).whole_seconds() <= MAX_SPACES);
        }
        let labels = |from: i64, to: i64| {
            ticks(at(from), at(to))
                .into_iter()
                .map(|tick| tick.label)
                .collect::<Vec<_>>()
        };
        // `T0`는 22:00:00Z입니다. 자정은 날짜로, 그 밖은 시각으로 적습니다.
        assert_eq!(
            labels(T0, T0 + 6 * HOUR),
            [
                "22:00", "23:00", "11-15", "01:00", "02:00", "03:00", "04:00"
            ]
        );
        assert_eq!(
            labels(T0, T0 + HOUR),
            [
                "22:00", "22:10", "22:20", "22:30", "22:40", "22:50", "23:00"
            ]
        );
        // 정각이 아닌 곳에서 시작하면 그 뒤의 첫 정각부터입니다.
        assert_eq!(
            labels(T0 + 3 * MINUTE, T0 + 33 * MINUTE),
            ["22:10", "22:20", "22:30"]
        );
        assert_eq!(
            labels(T0, T0 + 24 * HOUR),
            ["11-15", "06:00", "12:00", "18:00"]
        );
        assert_eq!(
            labels(T0, T0 + 7 * 86_400),
            [
                "11-15", "11-16", "11-17", "11-18", "11-19", "11-20", "11-21"
            ]
        );
        // 그림에서는 첫 눈금 글자가 트랙의 왼쪽 끝에서, 마지막이 오른쪽 끝에서
        // 시작합니다.
        let svg = render(
            &model(
                HOUR,
                vec![lane(
                    "h",
                    Some("p"),
                    "s-000000",
                    None,
                    vec![seg(0, HOUR, DisplayState::Working, &[])],
                )],
            ),
            at(T0 + 2 * HOUR),
        );
        assert_laid_out(&svg);
        let shown = texts(&svg, "ct-tick-label");
        assert_eq!(
            shown
                .iter()
                .map(|tick| tick.body.as_str())
                .collect::<Vec<_>>(),
            [
                "22:00", "22:10", "22:20", "22:30", "22:40", "22:50", "23:00"
            ]
        );
        assert_eq!((shown[0].x, shown[0].end_anchored), (TRACK_LEFT, false));
        assert!(
            shown[1..6]
                .iter()
                .all(|tick| !tick.end_anchored && tick.x > TRACK_LEFT && tick.x < TRACK_RIGHT)
        );
        assert_eq!((shown[6].x, shown[6].end_anchored), (TRACK_RIGHT, true));
        // 격자선과 눈금 표시는 눈금마다 하나씩입니다.
        assert_eq!(tags(&svg, "line", "ct-grid").len(), 7);
        assert_eq!(tags(&svg, "line", "ct-tick").len(), 7);
    }

    /// 링크의 설명(`<title>`)을 되돌린 글입니다.
    fn link_tip(link: &Tag<'_>) -> String {
        let rest = link.inner.trim_start_matches("<title>");
        decode(rest.split_once("</title>").expect("a tooltip").0)
    }

    /// 막대 그룹의 설명(`<title>`)들을 그림 차례로 돌려줍니다.
    fn bar_tips(svg: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = svg;
        while let Some(at) = rest.find("<g class=\"ct-seg ct-s-") {
            let after = &rest[at..];
            let open = after.find("<title>").expect("a tooltip") + "<title>".len();
            let close = after[open..].find("</title>").expect("the tooltip ends") + open;
            out.push(decode(&after[open..close]));
            rest = &after[close..];
        }
        out
    }

    /// 한 줄(기기·프로젝트·id8, 이름, 구간들)을 빠르게 만듭니다.
    fn one(id: &str, segments: Vec<Segment>) -> Lane {
        lane("mac-b", Some("~/working/tools/ccwatch"), id, None, segments)
    }

    #[test]
    fn every_segment_has_its_colour_and_a_tooltip_with_times_and_tools() {
        let states = [
            (DisplayState::NeedsApproval, "승인 대기"),
            (DisplayState::Errored, "오류"),
            (DisplayState::Dead, "죽음"),
            (DisplayState::Working, "작업 중"),
            (DisplayState::WaitingInput, "입력 대기"),
            (DisplayState::Idle, "유휴"),
            (DisplayState::Starting, "시작"),
            (DisplayState::Unknown, "모름"),
        ];
        let tools: &[&str] = &["Bash", "Read", "Edit"];
        let segments = states
            .iter()
            .enumerate()
            .map(|(index, (state, _))| {
                let from = index as i64 * HOUR;
                let called = if *state == DisplayState::Working {
                    tools
                } else {
                    &[]
                };
                seg(from, from + HOUR, *state, called)
            })
            .collect();
        let svg = render(
            &model(
                8 * HOUR,
                vec![one("caafa479-2eb5-46ea-a355-7cb7625fe2e2", segments)],
            ),
            at(T0 + 8 * HOUR),
        );
        assert_laid_out(&svg);
        let tips = bar_tips(&svg);
        assert_eq!(tips.len(), states.len(), "a tooltip per segment");
        for (index, ((state, label), tip)) in states.iter().zip(&tips).enumerate() {
            let index = index as i64;
            assert_eq!(tip.lines().next(), Some(*label), "{state:?}");
            assert!(
                tip.contains(&format!(
                    "\n{} ~ {} UTC · 1시간",
                    stamp_text(at(T0 + index * HOUR)),
                    stamp_text(at(T0 + (index + 1) * HOUR))
                )),
                "{tip:?}"
            );
            let key = state.as_str();
            assert_eq!(
                svg.matches(&format!("<g class=\"ct-seg ct-s-{key}\"><title>"))
                    .count(),
                1,
                "{key} has its state class"
            );
        }
        // `working` 구간에만 도구가 있습니다. 설명에는 모두가 있습니다.
        let tips = bar_tips(&svg);
        assert_eq!(
            tips[3],
            format!(
                "작업 중\n{} ~ {} UTC · 1시간\n도구: Bash, Read, Edit",
                stamp_text(at(T0 + 3 * HOUR)),
                stamp_text(at(T0 + 4 * HOUR))
            )
        );
        assert!(
            tips.iter()
                .enumerate()
                .all(|(index, tip)| index == 3 || !tip.contains("도구")),
            "{tips:?}"
        );
        // 범례는 종료를 뺀 여덟 상태와 메시지 표시 세 종류이고 같은 낱말을 씁니다.
        assert_eq!(
            bodies(&svg, "ct-legend-label"),
            [
                "승인 대기",
                "오류",
                "죽음",
                "작업 중",
                "입력 대기",
                "유휴",
                "시작",
                "모름",
                "사용자 메시지",
                "Claude 응답 완료",
                "알림",
                "세션 메시지",
            ]
        );
        assert_eq!(
            rects(&svg, "ct-swatch").len(),
            0,
            "swatches carry their state class too"
        );
        assert_eq!(svg.matches("<rect class=\"ct-swatch ct-s-").count(), 8);
        assert!(!svg.contains("ct-s-ended"), "ended never has a segment");
        // `unknown`은 색을 빼고 투명한 바탕의 사선 무늬로 그립니다(2026-12-14 설계 §2).
        // 무늬는 `<defs>`에 한 번 정의되고 막대·색 조각은 채우기로 가리킵니다.
        assert_eq!(svg.matches("<defs><pattern id=\"ccwtl-hatch\"").count(), 1);
        assert!(svg.contains(".ccwtl .ct-s-unknown .ct-bar,"));
        assert!(svg.contains("rect.ct-s-unknown"));
        assert!(svg.contains("fill:url(#ccwtl-hatch);stroke:var(--m-unknown);stroke-width:.5;"));
        assert!(svg.contains(".ccwtl .ct-hatch{stroke:var(--m-unknown);}"));
        // 두 테마의 색이 그림 안의 스타일에 있습니다. 상태 다음에 메시지 표시 셋입니다.
        assert!(svg.contains("@media (prefers-color-scheme:dark){.ccwtl{"));
        assert!(svg.contains("--m-working:#0d7a66;"));
        assert!(svg.contains("--m-working:#5fd0b0;"));
        assert!(svg.contains("--m-user:#534AB7;--m-assistant:#0F6E56;--m-notice:#BA7517;"));
        assert!(svg.contains("--m-user:#AFA9EC;--m-assistant:#5DCAA5;--m-notice:#EF9F27;"));
        assert!(svg.contains(".ccwtl .ct-s-working{--c:var(--m-working);}"));
        assert!(svg.contains(
            ".ccwtl .ct-k-user{--c:var(--m-user);}.ccwtl .ct-k-assistant{--c:var(--m-assistant);}.ccwtl .ct-k-notice{--c:var(--m-notice);}"
        ));
        assert!(!svg.contains(".ccwtl .ct-s-ended"));
        assert!(svg.contains(".ccwtl .ct-bar,.ccwtl .ct-swatch,.ccwtl .ct-mark{fill:var(--c);}"));
        assert!(svg.contains(
            ".ccwtl .ct-cluster{fill:var(--m-frame);stroke:var(--m-text);stroke-width:1.5;}"
        ));
        assert!(svg.contains(".ccwtl .ct-hit{fill:none;pointer-events:all;}"));
        assert!(svg.contains(
            ".ccwtl .ct-now{stroke:var(--m-text);stroke-width:1.5;stroke-dasharray:4 3;pointer-events:none;}"
        ));
        assert!(svg.contains(".ccwtl .ct-grid{stroke:var(--m-line);pointer-events:none;}"));
        assert!(
            svg.contains(".ccwtl .ct-tool{fill:var(--m-on-state);font-size:10px;font-weight:600;}")
        );
        let style = svg
            .split_once("<style>")
            .expect("a style")
            .1
            .split_once("</style>")
            .expect("the style ends")
            .0;
        assert!(
            !style.contains('<') && !style.contains('>') && !style.contains('&'),
            "the CSS is plain XML text"
        );
    }

    #[test]
    fn tool_names_go_inside_a_wide_bar_only() {
        let wide = seg(0, HOUR, DisplayState::Working, &["Bash", "Edit", "Read"]);
        // 6시간에 10분은 19px라 이름을 적지 않습니다. 25분(48px)부터 적습니다.
        let narrow = seg(HOUR, HOUR + 10 * MINUTE, DisplayState::Working, &["Grep"]);
        let edge = seg(
            HOUR + 10 * MINUTE,
            HOUR + 35 * MINUTE,
            DisplayState::Working,
            &["Glob"],
        );
        let quiet = seg(2 * HOUR, 3 * HOUR, DisplayState::WaitingInput, &[]);
        let svg = render(
            &model(
                6 * HOUR,
                vec![one("s-000000", vec![wide, narrow, edge, quiet])],
            ),
            at(T0 + 6 * HOUR),
        );
        assert_laid_out(&svg);
        let shown = bodies(&svg, "ct-tool");
        assert_eq!(shown.len(), 2, "the wide and the edge bar: {shown:?}");
        assert_eq!(shown[0], "Bash, Edit, Read");
        assert_eq!(shown[1], "Glob");
        // 막대 안의 글은 자기 막대 안에만 있습니다(글의 왼쪽 여백으로 짝을 찾습니다).
        for tool in texts(&svg, "ct-tool") {
            let bar = rects(&svg, "ct-bar")
                .into_iter()
                .find(|bar| bar.x + TOOL_PAD == tool.x)
                .unwrap_or_else(|| panic!("no bar under {tool:?}"));
            assert!(
                tool.x + text_width(&tool.body, TOOL_FONT) <= bar.right(),
                "{tool:?} leaves {bar:?}"
            );
        }
        // 도구 여럿이 좁은 막대에 들어가면 잘립니다. 설명에는 전부 있습니다.
        let many = [
            "Bash", "Edit", "Read", "Write", "Grep", "Glob", "WebFetch", "Task", "+5",
        ];
        let svg = render(
            &model(
                6 * HOUR,
                vec![one(
                    "s-000000",
                    vec![seg(0, HOUR, DisplayState::Working, &many)],
                )],
            ),
            at(T0 + 6 * HOUR),
        );
        assert_laid_out(&svg);
        let shown = bodies(&svg, "ct-tool");
        assert!(
            shown[0].ends_with('…') && shown[0].starts_with("Bash, Edit"),
            "{shown:?}"
        );
        assert_eq!(
            bar_tips(&svg)[0].lines().nth(2),
            Some("도구: Bash, Edit, Read, Write, Grep, Glob, WebFetch, Task, +5")
        );
    }

    #[test]
    fn the_now_line_is_drawn_only_when_to_is_now() {
        let picture = |now: i64| {
            render(
                &model(
                    6 * HOUR,
                    vec![one(
                        "s-000000",
                        vec![seg(0, 6 * HOUR, DisplayState::Working, &[])],
                    )],
                ),
                at(T0 + now),
            )
        };
        let now_line = |svg: &str| tags(svg, "line", "ct-now").len();
        // `to`가 지금이거나 지금보다 뒤입니다.
        assert_eq!(now_line(&picture(6 * HOUR)), 1);
        assert_eq!(now_line(&picture(6 * HOUR + 59)), 1, "within the slack");
        assert_eq!(
            now_line(&picture(6 * HOUR + 30 * MINUTE)),
            0,
            "a past range"
        );
        assert_eq!(now_line(&picture(3 * HOUR)), 1, "`to` in the future");
        // 선은 트랙의 오른쪽 끝에 서고 글자는 그 아래 오른쪽에 붙습니다.
        let svg = picture(6 * HOUR);
        assert_laid_out(&svg);
        let line = &tags(&svg, "line", "ct-now")[0];
        assert_eq!(
            (line.number("x1"), line.number("x2")),
            (TRACK_RIGHT, TRACK_RIGHT)
        );
        let label = &texts(&svg, "ct-now-label")[0];
        assert_eq!(
            (label.body.as_str(), label.x, label.end_anchored),
            ("지금", TRACK_RIGHT, true)
        );
        // 과거 기간에는 둘 다 없습니다.
        assert!(
            now_line(&picture(7 * HOUR)) == 0
                && bodies(&picture(7 * HOUR), "ct-now-label").is_empty()
        );
    }

    #[test]
    fn a_separator_marks_where_the_host_changes() {
        let on = |host: &str, id: &str| {
            let mut lane = one(id, vec![seg(0, HOUR, DisplayState::Working, &[])]);
            lane.host = host.to_owned();
            lane
        };
        let svg = render(
            &model(
                HOUR,
                vec![
                    on("mac-c", "a-000000"),
                    on("mac-c", "b-000000"),
                    on("mac-b", "c-000000"),
                    on("mac-b", "d-000000"),
                    on("linux-a", "e-000000"),
                ],
            ),
            at(T0 + 2 * HOUR),
        );
        assert_laid_out(&svg);
        // 첫 줄에는 선이 없고 기기가 바뀌는 줄(셋째·다섯째) 위에만 있습니다.
        let seps = tags(&svg, "line", "ct-sep");
        assert_eq!(
            seps.iter().map(|sep| sep.number("y1")).collect::<Vec<_>>(),
            [MARGIN + PAD + AXIS + 2 * ROW, MARGIN + PAD + AXIS + 4 * ROW]
        );
        assert_eq!(
            seps.iter().map(|sep| sep.number("y1")).collect::<Vec<_>>(),
            [124, 188]
        );
        for sep in &seps {
            assert_eq!(
                (sep.number("x1"), sep.number("x2")),
                (MARGIN + PAD, TRACK_RIGHT)
            );
        }
        // 기기가 하나뿐이면 선이 없습니다.
        let one_host = render(
            &model(HOUR, vec![on("mac-b", "a-000000"), on("mac-b", "b-000000")]),
            at(T0 + 2 * HOUR),
        );
        assert!(tags(&one_host, "line", "ct-sep").is_empty());
    }

    #[test]
    fn only_the_first_sixty_rows_are_drawn_and_the_rest_are_counted() {
        let lanes = |count: usize| {
            (0..count)
                .map(|index| {
                    one(
                        &format!("s{index:04}-0000-0000-0000-000000000000"),
                        vec![seg(0, HOUR, DisplayState::Working, &[])],
                    )
                })
                .collect()
        };
        let sixty = render(&model(HOUR, lanes(60)), at(T0 + 2 * HOUR));
        assert_laid_out(&sixty);
        assert_eq!(rows(&sixty).len(), 60);
        assert!(
            bodies(&sixty, "ct-more").is_empty(),
            "exactly sixty: nothing is left out"
        );
        assert_eq!(
            viewbox(&sixty).1,
            2 * (MARGIN + PAD) + AXIS + 60 * ROW + FOOT_GAP + LEGEND + STAMP
        );

        let more = render(&model(HOUR, lanes(63)), at(T0 + 2 * HOUR));
        assert_laid_out(&more);
        assert_eq!(rows(&more).len(), 60, "still sixty rows");
        assert_eq!(bodies(&more, "ct-more"), ["3개 더 — 필터를 좁히세요"]);
        // 남긴 줄의 수만큼 그림이 길어지고(한 줄) 목록의 차례대로 앞의 줄만 그립니다.
        assert_eq!(viewbox(&more).1, viewbox(&sixty).1 + TAIL);
        let hrefs: Vec<&str> = tags(&more, "a", "ct-link")
            .iter()
            .map(|link| link.attrs["href"])
            .collect();
        assert!(hrefs[0].ends_with("s0000-0000-0000-0000-000000000000"));
        assert!(hrefs[59].ends_with("s0059-0000-0000-0000-000000000000"));
    }

    /// 표시 그룹(`ct-msg`)들의 설명을 그림 차례로 돌려줍니다.
    fn mark_tips(svg: &str) -> Vec<String> {
        tags(svg, "g", "ct-msg")
            .iter()
            .map(|group| {
                let inner = group.inner.strip_prefix("<title>").expect("a tooltip");
                decode(inner.split_once("</title>").expect("the tooltip ends").0)
            })
            .collect()
    }

    /// 줄 안의 표시들입니다. 차례로 (모양의 종류, 가운데 가로 자리, 막대 위인지)입니다.
    /// 종류는 클래스 이름의 뒷부분(`k-user`·`k-assistant`·`k-notice`·`cluster`)이고
    /// 자리는 누르기 자리(`ct-hit`)에서 읽습니다. 범례의 모양은 표시 그룹 밖이라 세지
    /// 않습니다.
    fn marks(svg: &str) -> Vec<(&str, i64, bool)> {
        tags(svg, "g", "ct-msg")
            .iter()
            .filter_map(|group| {
                let kind = group
                    .inner
                    .split("class=\"ct-mark ct-")
                    .nth(1)?
                    .split('"')
                    .next()?;
                let hit = rects(group.inner, "ct-hit").remove(0);
                Some((kind, hit.x + hit.width / 2, hit.height < BAR_TOP))
            })
            .collect()
    }

    #[test]
    fn user_text_is_escaped_everywhere() {
        let svg = render(
            &model(
                HOUR,
                vec![lane(
                    " a<b&c\"d'e>\t ",
                    Some("x/y<z&w>"),
                    "id-000000",
                    Some("<script>alert('x')</script> & \"이름\""),
                    vec![seg(0, HOUR, DisplayState::Working, &["<tool>&\"'\n"])],
                )],
            ),
            at(T0 + 2 * HOUR),
        );
        assert_well_formed(&svg);
        assert!(!svg.contains("<script"));
        // 설명은 두 줄입니다. 첫 줄에 제목 전체, 다음 줄에 기기(앞뒤 공백은 뗀 것)·
        // 프로젝트 경로·id8이 이스케이프되어 들어갑니다.
        assert_eq!(
            link_tip(&tags(&svg, "a", "ct-link")[0]),
            "<script>alert('x')</script> & \"이름\"\na<b&c\"d'e> · x/y<z&w> · id-00000"
        );
        assert!(svg.contains(
            "&lt;script&gt;alert(&apos;x&apos;)&lt;/script&gt; &amp; &quot;이름&quot;&#10;a&lt;b&amp;c&quot;d&apos;e&gt; · x/y&lt;z&amp;w&gt; · id-00000</title>"
        ));
        // 겉면 글은 `기기 · 제목`입니다(열보다 길면 말줄임표). 프로젝트·id8은 없습니다.
        assert_eq!(
            bodies(&svg, "ct-label"),
            ["a<b&c\"d'e> · <script>alert('x')</script> & \"…"]
        );
        // 도구 이름도 사용자와 모델이 쓴 글입니다. 막대 안의 글과 설명 모두
        // 이스케이프되어 있습니다.
        assert!(svg.contains("도구: &lt;tool&gt;&amp;&quot;&apos;&#10;"));
        assert!(bodies(&svg, "ct-tool")[0].contains("<tool>&\"'\n"));
    }

    #[test]
    fn characters_xml_cannot_hold_are_dropped() {
        let dirty = "a\u{0}b\u{8}c\u{b}\u{c}\u{1f}d\u{fffe}e\tf\ng\rh";
        let mut lane = one(
            "id-000000",
            vec![seg(0, HOUR, DisplayState::Working, &[dirty])],
        );
        lane.host = dirty.to_owned();
        lane.name = Some("가나다".to_owned());
        // 제목은 모델이 이름에서 정한 값입니다.
        lane.title = "가나다".to_owned();
        // 메시지의 글도 같은 글입니다. 설명에서는 줄바꿈·탭이 공백으로 모입니다.
        lane.messages = vec![msg(10 * MINUTE, MessageKind::User, Some(dirty))];
        let svg = render(&model(HOUR, vec![lane]), at(T0 + 2 * HOUR));
        assert_well_formed(&svg);
        assert!(!svg.contains('\u{fffe}'));
        // 제어 문자는 빠지고 탭·줄바꿈·쉼표 자리 바꿈은 글자 참조로 살아 있습니다. 기기
        // 이름은 앞뒤 공백(탭 포함)을 다듬어 적습니다.
        assert_eq!(bodies(&svg, "ct-label"), ["abcde\tf\ng\rh · 가나다"]);
        assert_eq!(bodies(&svg, "ct-tool"), ["abcde\tf\ng\rh"]);
        assert_eq!(
            link_tip(&tags(&svg, "a", "ct-link")[0]),
            "가나다\nabcde\tf\ng\rh · ~/working/tools/ccwatch · id-00000"
        );
        assert_eq!(
            bar_tips(&svg),
            [format!(
                "작업 중\n{} ~ {} UTC · 1시간\n도구: abcde\tf\ng\rh",
                stamp_text(at(T0)),
                stamp_text(at(T0 + HOUR))
            )]
        );
        assert_eq!(
            mark_tips(&svg),
            [format!(
                "사용자 메시지 · {} UTC\nabc de f g h",
                stamp_text(at(T0 + 10 * MINUTE))
            )]
        );
    }

    #[test]
    fn a_long_title_is_cut_but_the_tooltip_keeps_it_all() {
        let long = "긴 이름입니다 열 글자씩 ".repeat(8);
        let svg = render(
            &model(
                HOUR,
                vec![lane(
                    "h",
                    Some("p"),
                    "s-long-000-0000-0000-000000000000",
                    Some(&long),
                    vec![seg(0, HOUR, DisplayState::Working, &[])],
                )],
            ),
            at(T0 + 2 * HOUR),
        );
        assert_laid_out(&svg);
        let label = &bodies(&svg, "ct-label")[0];
        assert!(label.ends_with('…') && label.starts_with("h · "), "{label}");
        assert!(long.starts_with(label.trim_start_matches("h · ").trim_end_matches('…')));
        // 겉면 글은 자랐어도 설명의 첫 줄에 제목 전체가 있습니다.
        assert_eq!(
            link_tip(&tags(&svg, "a", "ct-link")[0]),
            format!("{}\nh · p · s-long-0", long.trim_end())
        );
        // 기기가 길면 그만큼 제목이 잘립니다. 설명은 그대로입니다.
        let long_head = "very-long-device-name-".repeat(5);
        let svg = render(
            &model(
                HOUR,
                vec![lane(
                    &long_head,
                    Some("p"),
                    "s-000000",
                    Some("이름"),
                    vec![seg(0, HOUR, DisplayState::Idle, &[])],
                )],
            ),
            at(T0 + 2 * HOUR),
        );
        assert_laid_out(&svg);
        let label = &bodies(&svg, "ct-label")[0];
        assert!(
            label.ends_with('…') && long_head.starts_with(label.trim_end_matches('…')),
            "{label}"
        );
        assert_eq!(
            link_tip(&tags(&svg, "a", "ct-link")[0]),
            format!("이름\n{long_head} · p · s-000000")
        );
    }

    #[test]
    fn a_lane_without_a_name_is_titled_by_its_prompt_or_its_project() {
        // 이름이 비어 있고(공백뿐) 마지막 프롬프트가 있으면 제목은 그 첫 줄입니다.
        let prompted = Lane {
            title: session_title(
                None,
                Some("\n  첫 줄입니다  \n둘째 줄"),
                Some("~/working/tools/ccwatch/"),
                "s-000000",
            ),
            ..lane(
                " h ",
                Some("~/working/tools/ccwatch/"),
                "s-000000",
                Some("  "),
                vec![seg(0, HOUR, DisplayState::Idle, &[])],
            )
        };
        let svg = render(&model(HOUR, vec![prompted]), at(T0 + 2 * HOUR));
        assert_eq!(bodies(&svg, "ct-label"), ["h · 첫 줄입니다"]);
        assert_eq!(
            link_tip(&tags(&svg, "a", "ct-link")[0]),
            "첫 줄입니다\nh · ~/working/tools/ccwatch/ · s-000000"
        );
        // 이름과 프롬프트가 모두 없으면 `프로젝트 · id8`입니다. 설명 둘째 줄에는 경로
        // 전체가 있습니다.
        let svg = render(
            &model(
                HOUR,
                vec![lane(
                    " h ",
                    Some("~/working/tools/ccwatch/"),
                    "s-000000",
                    None,
                    vec![seg(0, HOUR, DisplayState::Idle, &[])],
                )],
            ),
            at(T0 + 2 * HOUR),
        );
        assert_eq!(bodies(&svg, "ct-label"), ["h · ccwatch · s-000000"]);
        assert_eq!(
            link_tip(&tags(&svg, "a", "ct-link")[0]),
            "ccwatch · s-000000\nh · ~/working/tools/ccwatch/ · s-000000"
        );
        // 프로젝트마저 없으면 id8뿐이고 설명에는 프로젝트 없음 글이 있습니다.
        let bare = render(
            &model(
                HOUR,
                vec![lane(
                    "h",
                    None,
                    "s-000000",
                    None,
                    vec![seg(0, HOUR, DisplayState::Idle, &[])],
                )],
            ),
            at(T0 + 2 * HOUR),
        );
        assert_laid_out(&bare);
        assert_eq!(bodies(&bare, "ct-label"), ["h · s-000000"]);
        assert_eq!(
            link_tip(&tags(&bare, "a", "ct-link")[0]),
            "s-000000\nh · (프로젝트 없음) · s-000000"
        );
    }

    #[test]
    fn every_row_is_a_link_to_its_session_detail() {
        let svg = render(&golden_model(), at(T0 + 6 * HOUR));
        let links = tags(&svg, "a", "ct-link");
        let ids = [
            "caafa479-2eb5-46ea-a355-7cb7625fe2e2",
            "bg000002-0000-0000-0000-000000000002",
            "deadbeef-0000-0000-0000-000000000001",
            "bg000001-0000-0000-0000-000000000001",
            "11111111-aaaa-4bbb-8ccc-000000000001",
            "b0000000-0000-0000-0000-000000000003",
            "e0000000-0000-0000-0000-000000000005",
        ];
        assert_eq!(
            links
                .iter()
                .map(|link| link.attrs["href"])
                .collect::<Vec<_>>(),
            ids.iter().map(|id| format!("#/s/{id}")).collect::<Vec<_>>()
        );
        // 링크 안에는 이름 글 하나와 그 줄의 막대·표시가 모두 있습니다.
        for ((link, count), shown) in links
            .iter()
            .zip([5, 1, 2, 1, 4, 2, 2])
            .zip([4, 0, 1, 0, 3, 2, 2])
        {
            assert!(link.inner.starts_with("<title>"), "{}", link.inner);
            assert_eq!(texts(link.inner, "ct-label").len(), 1);
            assert_eq!(rects(link.inner, "ct-bar").len(), count);
            assert_eq!(
                tags(link.inner, "g", "ct-msg").len(),
                shown,
                "{}",
                link.inner
            );
            assert!(link.inner.ends_with("</g>"), "{}", link.inner);
        }
        // 세부 화면 주소는 웹 UI와 같은 규칙으로 percent 표기합니다.
        let id = "a/b?c#d%e&f g'h\"i 가";
        let svg = render(
            &model(
                HOUR,
                vec![one(id, vec![seg(0, HOUR, DisplayState::Idle, &[])])],
            ),
            at(T0 + 2 * HOUR),
        );
        assert_well_formed(&svg);
        assert_eq!(
            tags(&svg, "a", "ct-link")[0].attrs["href"],
            "#/s/a%2Fb%3Fc%23d%25e%26f%20g'h%22i%20%EA%B0%80"
        );
        // 메시지가 없는 줄에는 표시가 없습니다.
        assert!(tags(&svg, "g", "ct-msg").is_empty());
    }

    #[test]
    fn each_message_is_a_mark_at_its_time_with_its_kind_and_text() {
        // 1시간을 696px에 놓으므로 1분은 11.6px입니다. 표시들은 서로 6px보다 멉니다.
        let svg = render(
            &model(
                HOUR,
                vec![lane_with(
                    "s-000000",
                    vec![seg(0, HOUR, DisplayState::Working, &[])],
                    vec![
                        msg(5 * MINUTE, MessageKind::User, Some("  빌드해 줘 \n  부탁 ")),
                        msg(20 * MINUTE, MessageKind::Assistant, None),
                        msg(
                            35 * MINUTE,
                            MessageKind::Notice,
                            Some("Claude needs your permission"),
                        ),
                        // 글이 없는 사용자 메시지(수집 꺼짐)도 표시입니다.
                        msg(50 * MINUTE, MessageKind::User, None),
                    ],
                )],
            ),
            at(T0 + 2 * HOUR),
        );
        assert_laid_out(&svg);
        // 자리는 시각의 가로 자리입니다. 사용자 메시지와 알림은 막대 위, 응답 완료는
        // 막대 아래입니다.
        assert_eq!(
            marks(&svg),
            [
                ("k-user", TRACK_LEFT + 58, true),
                ("k-assistant", TRACK_LEFT + 232, false),
                ("k-notice", TRACK_LEFT + 406, true),
                ("k-user", TRACK_LEFT + 580, true),
            ]
        );
        // 설명은 종류 · 시각(UTC)이고 글은 다음 줄에 있습니다. 줄바꿈과 잇따른 공백은
        // 하나의 공백이 되고 글이 없으면 줄이 없습니다.
        assert_eq!(
            mark_tips(&svg),
            [
                format!(
                    "사용자 메시지 · {} UTC\n빌드해 줘 부탁",
                    stamp_text(at(T0 + 5 * MINUTE))
                ),
                format!(
                    "Claude 응답 완료 · {} UTC",
                    stamp_text(at(T0 + 20 * MINUTE))
                ),
                format!(
                    "알림 · {} UTC\nClaude needs your permission",
                    stamp_text(at(T0 + 35 * MINUTE))
                ),
                format!("사용자 메시지 · {} UTC", stamp_text(at(T0 + 50 * MINUTE))),
            ]
        );
        // 모양은 종류의 클래스를 지니고 같은 종류끼리 같은 모양입니다(세모·원·마름모).
        // 각각 줄 안에 하나, 범례에 하나씩입니다.
        assert_eq!(
            svg.matches("<polygon class=\"ct-mark ct-k-user\"").count(),
            3
        );
        assert_eq!(
            svg.matches("<circle class=\"ct-mark ct-k-assistant\"")
                .count(),
            2
        );
        assert_eq!(
            svg.matches("<polygon class=\"ct-mark ct-k-notice\"")
                .count(),
            2
        );
        assert!(!svg.contains("class=\"ct-mark ct-cluster\""));
        // 표시마다 누르기 자리가 있습니다(`assert_laid_out`: 막대를 덮지 않습니다).
        assert_eq!(rects(&svg, "ct-hit").len(), 4);
        // 범례에는 네 종류가 줄 안과 같은 모양·클래스로 한 번씩 있습니다.
        let legend = tags(&svg, "g", "ct-legend").remove(0).inner;
        for kind in [
            "ct-k-user",
            "ct-k-assistant",
            "ct-k-notice",
            "ct-k-session_message",
        ] {
            assert_eq!(
                legend.matches(&format!("class=\"ct-mark {kind}\"")).count(),
                1,
                "{kind} is in the legend once"
            );
        }
        assert_eq!(legend.matches("class=\"ct-mark ct-").count(), 4);
    }

    #[test]
    fn marks_closer_than_six_pixels_are_one_cluster() {
        // 1초가 1px인 눈금자입니다. 자리 차이가 6 미만이면 한 묶음입니다.
        let span = Span::new(at(T0), at(T0 + TRACK)).expect("a span");
        let groups = |secs: &[i64]| -> Vec<(usize, Vec<i64>)> {
            let messages: Vec<Message> = secs
                .iter()
                .map(|secs| msg(*secs, MessageKind::User, None))
                .collect();
            markers(&messages, &span)
                .into_iter()
                .map(|marker| {
                    (
                        marker.messages.len(),
                        marker
                            .messages
                            .iter()
                            .map(|message| message.at.unix_timestamp() - T0)
                            .collect(),
                    )
                })
                .collect()
        };
        assert!(groups(&[]).is_empty());
        assert_eq!(groups(&[4]), [(1, vec![4])]);
        // 5px 차이는 묶이고 6px 차이는 묶이지 않습니다(정확히 6은 겹치지 않습니다).
        assert_eq!(groups(&[0, 5, 11]), [(2, vec![0, 5]), (1, vec![11])]);
        assert_eq!(
            groups(&[0, 6, 12]),
            [(1, vec![0]), (1, vec![6]), (1, vec![12])]
        );
        // 이웃끼리만 봅니다. 5px씩 이어지면 끝이 15px 떨어져도 한 묶음입니다.
        assert_eq!(groups(&[0, 5, 10, 15]), [(4, vec![0, 5, 10, 15])]);
        // 같은 시각(자리)의 메시지는 늘 한 묶음입니다.
        assert_eq!(groups(&[3, 3, 9, 9]), [(2, vec![3, 3]), (2, vec![9, 9])]);
        // 묶음은 첫 메시지의 자리에 그립니다.
        let messages = vec![
            msg(10, MessageKind::User, None),
            msg(14, MessageKind::Assistant, None),
        ];
        assert_eq!(markers(&messages, &span).remove(0).x, TRACK_LEFT + 10);
    }

    #[test]
    fn a_cluster_is_a_ring_listing_its_first_messages_and_counting_the_rest() {
        // 6시간을 696px에 놓으므로 30초 간격(약 1px)은 모두 한 묶음입니다.
        let burst = |count: i64| -> Vec<Message> {
            (0..count)
                .map(|index| {
                    let secs = 30 * MINUTE + 30 * index;
                    match index % 3 {
                        // 넷째는 글이 없는 사용자 메시지(수집 꺼짐)입니다.
                        0 if index == 3 => msg(secs, MessageKind::User, None),
                        0 => {
                            let text = format!("프롬프트 {index} {}", "긴 글".repeat(30));
                            msg(secs, MessageKind::User, Some(&text))
                        }
                        1 => msg(secs, MessageKind::Assistant, None),
                        _ => msg(
                            secs,
                            MessageKind::Notice,
                            Some("Claude needs your permission to use Bash"),
                        ),
                    }
                })
                .collect()
        };
        let picture = |count: i64| -> String {
            let svg = render(
                &model(
                    6 * HOUR,
                    vec![lane_with(
                        "s-000000",
                        vec![seg(0, 6 * HOUR, DisplayState::Working, &[])],
                        burst(count),
                    )],
                ),
                at(T0 + 6 * HOUR),
            );
            assert_laid_out(&svg);
            svg
        };
        let svg = picture(7);
        // 하나의 고리이고(30분의 자리) 누르기 자리는 막대 위입니다.
        assert_eq!(marks(&svg), [("cluster", TRACK_LEFT + 58, true)]);
        assert_eq!(
            svg.matches("<circle class=\"ct-mark ct-cluster\"").count(),
            1
        );
        let tips = mark_tips(&svg);
        assert_eq!(tips.len(), 1);
        // 머리 줄은 개수와 시각 범위(UTC)이고, 앞의 다섯 개를 한 줄씩 적고 남은 수를
        // 알립니다. 글은 60글자에서 잘립니다.
        let lines: Vec<&str> = tips[0].lines().collect();
        assert_eq!(lines.len(), 7);
        assert_eq!(lines[0], "메시지 7개 (22:30–22:33)");
        let long = format!("프롬프트 0 {}", "긴 글".repeat(30));
        let clipped: String = long.chars().take(CLUSTER_TEXT).collect();
        assert_eq!(lines[1], format!("사용자 메시지: {clipped}…"));
        assert_eq!(lines[2], "Claude 응답 완료");
        assert_eq!(lines[3], "알림: Claude needs your permission to use Bash");
        // 글이 없는 사용자 메시지는 종류만 적습니다.
        assert_eq!(lines[4], "사용자 메시지");
        assert_eq!(lines[5], "Claude 응답 완료");
        assert_eq!(lines[6], "… 외 2개");
        assert_eq!(CLUSTER_SHOWN, 5);
        assert_eq!(CLUSTER_TEXT, 60);
        // 묶음 전체가 다섯 개 이하이면 남은 수를 적지 않습니다.
        assert_eq!(mark_tips(&picture(5))[0].lines().count(), 1 + CLUSTER_SHOWN);
        assert_eq!(mark_tips(&picture(6))[0].lines().last(), Some("… 외 1개"));
        // 두 개여도 묶음입니다.
        assert_eq!(
            mark_tips(&picture(2))[0],
            format!("메시지 2개 (22:30–22:30)\n사용자 메시지: {clipped}…\nClaude 응답 완료")
        );
    }

    #[test]
    fn message_text_is_folded_clipped_and_escaped_in_tooltips() {
        let long = "가".repeat(250);
        let lane = lane_with(
            "s-000000",
            vec![seg(0, HOUR, DisplayState::Working, &[])],
            vec![
                msg(
                    10 * MINUTE,
                    MessageKind::User,
                    Some("<b> & \"q\" 'a'\n\n  다음\t줄  "),
                ),
                msg(40 * MINUTE, MessageKind::User, Some(&long)),
                // 공백뿐인 글은 없는 것입니다.
                msg(55 * MINUTE, MessageKind::Notice, Some(" \n\t ")),
            ],
        );
        let svg = render(&model(HOUR, vec![lane.clone()]), at(T0 + 2 * HOUR));
        assert_laid_out(&svg);
        assert_well_formed(&svg);
        // 프롬프트 글의 `<`·`&`·따옴표는 설명 안에서 글자 참조입니다.
        assert!(!svg.contains("<b>"));
        assert!(
            svg.contains("UTC&#10;&lt;b&gt; &amp; &quot;q&quot; &apos;a&apos; 다음 줄</title>")
        );
        let tips = mark_tips(&svg);
        assert_eq!(
            tips[0],
            format!(
                "사용자 메시지 · {} UTC\n<b> & \"q\" 'a' 다음 줄",
                stamp_text(at(T0 + 10 * MINUTE))
            )
        );
        // 글은 200글자까지이고 넘으면 말줄임표입니다.
        assert_eq!(MESSAGE_TEXT, 200);
        assert_eq!(
            tips[1].lines().nth(1),
            Some(format!("{}…", "가".repeat(MESSAGE_TEXT)).as_str())
        );
        assert_eq!(
            tips[2],
            format!("알림 · {} UTC", stamp_text(at(T0 + 55 * MINUTE)))
        );
        // 같은 모델에서 늘 같은 그림입니다.
        assert_eq!(svg, render(&model(HOUR, vec![lane]), at(T0 + 2 * HOUR)));
    }

    #[test]
    fn session_message_marks_have_distinct_shape_and_sender_tooltip() {
        let lane = lane_with(
            "s-000000",
            vec![seg(0, HOUR, DisplayState::Working, &[])],
            vec![
                msg(10 * MINUTE, MessageKind::SessionMessage, Some("베타 워커")),
                msg(30 * MINUTE, MessageKind::SessionMessage, None),
                // 묶음 안에서도 세션 메시지는 `← 보낸 세션`으로 적힙니다.
                msg(45 * MINUTE, MessageKind::SessionMessage, Some("감마")),
                msg(45 * MINUTE + 5, MessageKind::SessionMessage, None),
            ],
        );
        let svg = render(&model(HOUR, vec![lane]), at(T0 + 2 * HOUR));
        assert_laid_out(&svg);
        assert_well_formed(&svg);
        assert!(svg.contains("ct-mark ct-k-session_message"));
        let tips = mark_tips(&svg);
        assert_eq!(tips.len(), 3);
        assert_eq!(
            tips[0],
            format!("← 베타 워커 · {}", hms_text(at(T0 + 10 * MINUTE)))
        );
        assert_eq!(
            tips[1],
            format!("← 보낸 세션을 모름 · {}", hms_text(at(T0 + 30 * MINUTE)))
        );
        assert_eq!(
            tips[2],
            "메시지 2개 (22:45–22:45)\n← 감마\n← 보낸 세션을 모름"
        );
    }

    #[test]
    fn without_segments_the_timeline_is_a_short_notice() {
        let empty = model(6 * HOUR, Vec::new());
        let svg = render(&empty, at(T0 + 6 * HOUR));
        assert_well_formed(&svg);
        assert_eq!(viewbox(&svg), (EMPTY_WIDTH, EMPTY_TOP + STAMP));
        assert_eq!(bodies(&svg, "ct-empty"), [EMPTY_TEXT.to_owned()]);
        assert_eq!(
            bodies(&svg, "ct-stamp"),
            [format!("기간: {} ~ {} (UTC)", at(T0), at(T0 + 6 * HOUR))]
        );
        for (tag, class) in [
            ("a", "ct-link"),
            ("g", "ct-legend"),
            ("line", "ct-now"),
            ("line", "ct-axis"),
            ("text", "ct-tick-label"),
        ] {
            assert!(tags(&svg, tag, class).is_empty(), "{tag}.{class}");
        }
        // 기록이 기간의 한가운데서 시작했다면 빈 이유를 적습니다.
        let late = Timeline {
            recorded_since: Some(at(T0 + HOUR)),
            ..empty.clone()
        };
        let svg = render(&late, at(T0 + 6 * HOUR));
        assert_eq!(viewbox(&svg).1, EMPTY_TOP + 2 * STAMP);
        assert_eq!(
            bodies(&svg, "ct-stamp"),
            [
                format!("기간: {} ~ {} (UTC)", at(T0), at(T0 + 6 * HOUR)),
                format!("기록 시작: {} (UTC)", at(T0 + HOUR))
            ]
        );
        // 길이가 0인 기간에는 구간이 있을 수 없으므로 줄이 있어도 빈 그림입니다.
        let point = render(
            &model(
                0,
                vec![one("s-000000", vec![seg(0, 0, DisplayState::Idle, &[])])],
            ),
            at(T0),
        );
        assert_eq!(bodies(&point, "ct-empty"), [EMPTY_TEXT.to_owned()]);
    }

    #[test]
    fn the_footer_has_the_range_and_the_moment_recording_started() {
        let stamps = |recorded_since: Option<Timestamp>| -> Vec<String> {
            let timeline = Timeline {
                recorded_since,
                ..model(
                    6 * HOUR,
                    vec![one("s-000000", vec![seg(0, HOUR, DisplayState::Idle, &[])])],
                )
            };
            let svg = render(&timeline, at(T0 + 7 * HOUR));
            assert_laid_out(&svg);
            bodies(&svg, "ct-stamp")
        };
        let range = format!("기간: {} ~ {} (UTC)", at(T0), at(T0 + 6 * HOUR));
        assert_eq!(stamps(None), std::slice::from_ref(&range));
        assert_eq!(
            stamps(Some(at(T0))),
            std::slice::from_ref(&range),
            "recording started with the range"
        );
        assert_eq!(stamps(Some(at(T0 - 86_400))), std::slice::from_ref(&range));
        // 기록이 기간의 시작 뒤에 시작했다면(앞쪽에는 기록이 없다면) 적습니다.
        assert_eq!(
            stamps(Some(at(T0 + 1))),
            [range, format!("기록 시작: {} (UTC)", at(T0 + 1))]
        );
    }

    #[test]
    fn folded_children_draw_as_branches_and_do_not_consume_max_rows() {
        // 50개 대화형 줄마다 하위 실행 2개씩(= 총 150 세션) 있어도 접혀 있으므로
        // `MAX_ROWS`(60)를 넘지 않고 모두 그려집니다. 조상 없는 임시 실행 2개는 제 줄로
        // 늘어나 52줄입니다(2026-12-14 설계 §3).
        let mut lanes = Vec::new();
        for i in 0..50 {
            let pid = format!("p-{i:04}-0000");
            let mut parent = one(&pid, vec![seg(0, 2 * HOUR, DisplayState::Working, &[])]);
            let mut c1 = one(
                &format!("c-{i:04}-a"),
                vec![seg(10 * MINUTE, 40 * MINUTE, DisplayState::Working, &[])],
            );
            c1.kind = SessionKind::Headless;
            c1.parent_session_id = Some(pid.clone());
            let mut c2 = one(
                &format!("c-{i:04}-b"),
                vec![seg(30 * MINUTE, 70 * MINUTE, DisplayState::Working, &[])],
            );
            c2.kind = SessionKind::Headless;
            c2.parent_session_id = Some(pid);
            parent.children = vec![c1, c2];
            lanes.push(parent);
        }
        let mut bg1 = one(
            "bg-0001-0000",
            vec![seg(15 * MINUTE, 45 * MINUTE, DisplayState::Working, &[])],
        );
        bg1.kind = SessionKind::Headless;
        let mut bg2 = one(
            "bg-0002-0000",
            vec![seg(HOUR, 2 * HOUR, DisplayState::Working, &[])],
        );
        bg2.kind = SessionKind::Headless;
        lanes.push(bg1);
        lanes.push(bg2);
        let tl = model(3 * HOUR, lanes);
        let svg = render(&tl, at(T0 + 4 * HOUR));
        assert_well_formed(&svg);
        assert_laid_out(&svg);
        assert_eq!(rows(&svg).len(), 52);
        assert!(
            bodies(&svg, "ct-more").is_empty(),
            "folded children do not consume MAX_ROWS"
        );
        assert_eq!(tags(&svg, "a", "ct-child-link").len(), 100);

        // 조상 없는 임시 실행만 있어도 빈 안내 대신 제 줄을 그립니다.
        let bg_only = model(3 * HOUR, tl.lanes[50..].to_vec());
        let bg_svg = render(&bg_only, at(T0 + 4 * HOUR));
        assert_well_formed(&bg_svg);
        assert_laid_out(&bg_svg);
        assert!(!bg_svg.contains(EMPTY_TEXT));
        assert_eq!(rows(&bg_svg).len(), 2);
    }
}
