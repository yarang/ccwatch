//! 토큰 사용량 SVG 렌더러 (docs/tasks/m8.md §2): 기간의 1시간 묶음 → SVG 문자열.
//!
//! [`render`]는 [`Chart`]를 받아 SVG 문서 하나를 만듭니다. 구조 맵·타임라인 렌더러
//! (`svg`·`svg_timeline`)와 같은 방식입니다. 외부 크레이트 없이 문자열로 쓰고, 시계·
//! 난수·반복 순서가 기울지 않는 모음을 쓰지 않아 **같은 그림 모형에서는 언제나 같은
//! 글**이 나옵니다(골든 파일 시험 참고). "그림을 만든 시각"처럼 요청마다 달라지는
//! 것은 그림에 넣지 않습니다. 이스케이프·글 자르기·바탕색은 `svg`의 도구를 그대로
//! 쓰고 색은 [`super::palette::PARTS`]에서 옵니다.
//!
//! # 무엇을 그리는가
//!
//! 기간을 날짜(`hourly`가 거짓, 기본) 또는 1시간(`hourly`)마다 한 막대로 세고, 막대마다
//! 네 부분을 **아래에서 위로** 입력 → 캐시 생성 → 캐시 읽기 → 출력 차례로 쌓습니다.
//! 날짜로 접는 규칙은 `GET /api/v1/usage?group=day`와 같습니다
//! ([`crate::usage::day_of`], hub의 날짜 시간대). 묶음이 없는 날짜·시간도 빈 자리로
//! 그려서 시간 축이 이어집니다(API는 묶음이 있는 날짜만 돌려줍니다).
//!
//! `hide_cache_read`이면 캐시 읽기를 그리지 않습니다. 캐시 읽기는 양이 커서 다른
//! 부분을 가리기 쉬워서입니다. 막대의 설명(`<title>`)에는 네 부분이 모두 있고 숨긴
//! 것은 그렇게 적습니다.
//!
//! # 배치
//!
//! 너비는 고정(타임라인과 같습니다)이고 왼쪽에 세로 축의 눈금 글자, 오른쪽 트랙에
//! 기간을 가로로 놓습니다. 막대는 트랙을 기간의 칸 수로 나눈 자리의 가운데에 서고
//! 두께는 24px까지라 이웃한 막대 사이에 공간이 남습니다(촘촘하면 1px까지
//! 좁아집니다). 자리는 모두 정수로 계산하므로 같은 모형에서는 늘 같은 그림입니다.
//!
//! 세로 축의 눈금은 1·2·5×10ⁿ 가운데 가장 촘촘하면서 네 개를 넘지 않는
//! 간격입니다([`nice_step`]). 눈금 글자는 줄임 표기입니다([`compact`], `1.2M`).
//!
//! 막대마다 누르기 자리(`cu-hit`)가 트랙의 한 칸을 통째로 덮어 마우스를 올리면
//! 그 날(그 시간)의 설명이 뜹니다. 막대 자체는 좁아도 칸은 넓습니다.
//!
//! 걸러내기 값(기기·제공자·모델 이름)은 사용자와 모델이 쓴 글이라 모두
//! [`escape_into`]로 이스케이프합니다.

use std::fmt::Write as _;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::UsageCounters;
use jiff::tz::TimeZone;

use super::palette::DARK;
use super::palette::LIGHT;
use super::palette::PARTS;
use super::palette::PartStyle;
use super::svg::escape_into;
use super::svg::fit;
use super::svg::put;
use super::svg::text_width;
use super::svg::write_neutrals;
use crate::usage::MAX_RANGE;
use crate::usage::day_of;

/// 그림에 그릴 사용량이 없을 때의 안내 글입니다.
pub const EMPTY_TEXT: &str = "표시할 사용량이 없습니다";

/// 한 시간의 초입니다. 묶음은 UTC 정시(1시간)입니다.
const HOUR: i64 = 3_600;

/// 막대 하나입니다: 축에 적는 짧은 글, 설명의 첫 줄, 합계입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bar {
    /// 축에 적는 글입니다. 날짜는 `MM-DD`, 시간은 hub 시간대의 `HH`(정각이 아니면
    /// `HH:MM`)이고 하루가 바뀌는 자정은 날짜입니다.
    pub label: String,
    /// 설명의 첫 줄입니다. 날짜는 `YYYY-MM-DD`, 시간은 `YYYY-MM-DD HH:MM ~ HH:MM`입니다.
    pub tip: String,
    /// 그 날(그 시간)의 합계입니다.
    pub counters: UsageCounters,
}

/// 걸러내기 한 가지입니다. 머리줄과 기간 줄에 `이름: 값`으로 적습니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// 이름입니다(예: `기기`).
    pub key: &'static str,
    /// 값입니다. 사용자와 모델이 쓴 글일 수 있습니다.
    pub value: String,
}

/// 그림 하나분의 모형입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chart {
    /// 기간의 시작입니다. 이 시각의 묶음부터 듭니다.
    pub from: Timestamp,
    /// 기간의 끝입니다. 이 시각의 묶음은 빠집니다.
    pub to: Timestamp,
    /// 막대들입니다. 시각순이고 [`day_bars`]·[`hour_bars`]가 만듭니다.
    pub bars: Vec<Bar>,
    /// 막대가 1시간인가요? 거짓이면 하루입니다.
    pub hourly: bool,
    /// 캐시 읽기를 그리지 않는가입니다.
    pub hide_cache_read: bool,
    /// 날짜와 시각을 세는 시간대의 이름입니다(`Asia/Seoul`, `UTC`).
    pub timezone: String,
    /// 걸러내기들입니다. 적은 차례로 머리줄에 적습니다.
    pub scope: Vec<Scope>,
}

impl Chart {
    /// 그릴 것이 있는가입니다. 막대가 없거나 보이는 부분의 합이 모두 0이면
    /// 없습니다(빈 그림은 안내만 있습니다).
    pub fn is_empty(&self) -> bool {
        self.bars
            .iter()
            .all(|bar| visible(bar, self.hide_cache_read).total() == 0)
    }
}

// ---- 배치(사용자 단위, 모두 정수) ----

/// 뿌리 `<svg>`의 클래스입니다. 스타일 규칙은 모두 이 아래에만 적용됩니다.
const CLASS: &str = "ccwus";
/// 글꼴입니다(웹 UI와 같습니다).
const FONT: &str = "-apple-system,\"Apple SD Gothic Neo\",\"Pretendard\",\"Noto Sans KR\",\"Malgun Gothic\",system-ui,sans-serif";

/// 그림의 너비입니다(고정). 웹 UI 본문의 가장 넓은 너비(68rem)와 같습니다.
const WIDTH: i64 = 1088;
/// 틀과 `viewBox` 가장자리 사이입니다.
const MARGIN: i64 = 12;
/// 틀 안쪽 여백입니다.
const PAD: i64 = 14;
/// 왼쪽 눈금 글자 열의 너비입니다(`1,234.5M`까지 듭니다).
const LABEL: i64 = 76;
/// 트랙(막대가 놓이는 곳)의 왼쪽·오른쪽 끝과 너비입니다.
const TRACK_LEFT: i64 = MARGIN + PAD + LABEL;
const TRACK_RIGHT: i64 = WIDTH - MARGIN - PAD;
const TRACK: i64 = TRACK_RIGHT - TRACK_LEFT;
/// 머리줄(제목·기간·걸러내기)의 높이입니다. 축의 윗 눈금 글자가 머리줄에 닿지
/// 않도록 여유를 뒀습니다.
const HEAD: i64 = 34;
/// 세로 축의 윗면에서 막대 바닥까지입니다.
const PLOT: i64 = 200;
/// 가로 축(눈금 글자)의 높이입니다.
const AXIS: i64 = 24;
/// 축과 범례 사이, 범례 한 줄, 기간 줄 하나의 높이입니다.
const FOOT_GAP: i64 = 10;
const LEGEND: i64 = 18;
const STAMP: i64 = 20;
/// 빈 상태 SVG의 너비입니다.
const EMPTY_WIDTH: i64 = 560;

// ---- 글자 크기 ----

const HEAD_FONT: i64 = 12;
const SMALL_FONT: i64 = 11;

/// 막대의 두께 상한입니다. 칸이 넓어도 이보다 두껍지 않아 이웃과 사이가 벌어집니다.
const BAR_MAX: i64 = 24;
/// 맞닿은 두 부분 사이의 틀 색 간격입니다. 둘 다 이 높이 이상일 때만 둡니다.
const SEGMENT_GAP: i64 = 2;
const SEGMENT_MIN: i64 = 3;
/// 막대 윗변을 둥글게 그리는 최소 두께와 높이, 반지름 상한입니다.
const ROUND_MIN_BAR: i64 = 8;
const ROUND_MIN_HEIGHT: i64 = 5;
const ROUND_MAX: i64 = 4;

/// `n`번째 막대의 칸입니다 (왼쪽, 너비). 트랙을 `count`칸으로 나눕니다.
fn slot(index: usize, count: usize) -> (i64, i64) {
    let index = i64::try_from(index).unwrap_or(i64::MAX);
    let count = i64::try_from(count).unwrap_or(1).max(1);
    let left = TRACK_LEFT + index * TRACK / count;
    let right = TRACK_LEFT + (index + 1) * TRACK / count;
    (left, right - left)
}

/// 칸 `cell`에 놓일 막대의 두께입니다. 칸이 넉넉하면 2px 이상을 남기고 최대
/// [`BAR_MAX`], 좁으면 1px까지 따라갑니다.
fn bar_width(cell: i64) -> i64 {
    if cell >= BAR_MAX + 2 {
        BAR_MAX
    } else if cell >= 4 {
        cell - 2
    } else {
        cell.max(1)
    }
}

// ---- 숫자 표기 ----

/// 천 단위 구분입니다(`1234567` → `1,234,567`).
pub fn group(n: u64) -> String {
    group_u128(u128::from(n))
}

/// [`group`]의 본체입니다. 축의 눈금처럼 한누계를 넘는 값에 씁니다.
fn group_u128(n: u128) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// 줄임 표기입니다(`1234567` → `1.2M`). 웹 UI의 `UsageModel.compact`와 같은 규칙으로
/// 둘의 시험이 같은 값을 봅니다.
///
/// 1,000 미만은 그대로이고, 그 위는 K(천)·M(백만)·B(십억) 단위에 소수 첫째 자리까지
/// (`.0`은 떼기)입니다. 반올림해 단위가 넘치면 올립니다(`999,950` → `1M`). B 위는
/// 단위가 없어 B에 천 단위 구분을 붙입니다. 정수로만 셈해 부동 소수점 오차가 없습니다.
pub fn compact(n: u64) -> String {
    compact_u128(u128::from(n))
}

/// [`compact`]의 본체입니다.
fn compact_u128(n: u128) -> String {
    /// `n`을 `unit`으로 나눠 소수 첫째 자리까지 반올림한 값의 열 배입니다. 넉넉한
    /// 정수로만 셈합니다(반올림은 `.5`부터 올림). 그래서 아주 큰 값도 정확합니다.
    fn tenths(n: u128, unit: u128) -> u128 {
        let scaled = n.saturating_mul(10);
        (scaled + unit / 2) / unit
    }
    if n < 1_000 {
        return n.to_string();
    }
    // 단위는 큰 것부터(십억·백만·천) 셉니다. 값이 단위에 못 미치면(999,950을 K로
    // 세면 1000.0K) 더 큰 단위로 올립니다.
    const UNITS: [(u128, &str); 3] = [(1_000_000_000, "B"), (1_000_000, "M"), (1_000, "K")];
    // 가장 큰 단위는 값이 그 단위에 닿는 것입니다(닿지 않으면 `0.2B`처럼 됩니다).
    let mut at = if n >= 1_000_000_000 {
        0
    } else if n >= 1_000_000 {
        1
    } else {
        2
    };
    loop {
        let (unit, suffix) = UNITS[at];
        let value = tenths(n, unit);
        if value >= 10_000 && at > 0 {
            at -= 1;
            continue;
        }
        let whole = value / 10;
        let fraction = value % 10;
        let whole = if whole >= 1_000 {
            group_u128(whole)
        } else {
            whole.to_string()
        };
        return if fraction == 0 {
            format!("{whole}{suffix}")
        } else {
            format!("{whole}.{fraction}{suffix}")
        };
    }
}

/// 세로 축의 눈금 간격입니다. 1·2·5×10ⁿ 가운데 가장 작으면서 `max`의 네 분의 일을
/// 넘는 것이라 눈금이 네 개를 넘지 않습니다.
fn nice_step(max: u128) -> u128 {
    let target = max.div_ceil(4).max(1);
    for power in 0..=38_u32 {
        let base = 10_u128.pow(power);
        for mantissa in [1_u128, 2, 5] {
            if let Some(step) = mantissa.checked_mul(base)
                && step >= target
            {
                return step;
            }
        }
    }
    u128::MAX
}

// ---- 막대 만들기 ----

/// 기간 안의 1시간 묶음들의 시작 시각입니다(UTC 정시, 시각순). `from`이 속한 묶음
/// 부터 `to` 전의 마지막 묶음까지입니다. 상한([`MAX_RANGE`])을 넘는 기간은 그만큼만
/// 세어 멈추지 않고 돌아가는 일이 없게 합니다.
fn buckets(from: Timestamp, to: Timestamp) -> impl Iterator<Item = Timestamp> {
    let start = from.unix_timestamp().div_euclid(HOUR) * HOUR;
    let limit = MAX_RANGE.whole_seconds();
    let end = to.unix_timestamp().min(start.saturating_add(limit));
    (start..end)
        .step_by(usize::try_from(HOUR).unwrap_or(1))
        .filter_map(Timestamp::from_unix_secs)
}

/// 묶음 시각의 현지 날짜·시각입니다(그림의 시간대 기준). 시각이 표현할 수 없는
/// 범위면 `None`입니다.
fn local(at: Timestamp, zone: &TimeZone) -> Option<jiff::civil::DateTime> {
    let instant = jiff::Timestamp::from_second(at.unix_timestamp()).ok()?;
    Some(zone.to_offset_info(instant).offset().to_datetime(instant))
}

/// 기간의 1시간 묶음(시각순)을 하루마다 한 막대로 접습니다. 묶음이 없는 날도 빈
/// 막대로 들어가 시각순으로 이어집니다. 날짜는 `zone`으로 셉니다(`group=day`와
/// 같은 규칙, [`day_of`]입니다).
pub fn day_bars(
    hours: Vec<(Timestamp, UsageCounters)>,
    from: Timestamp,
    to: Timestamp,
    zone: &TimeZone,
) -> Vec<Bar> {
    let mut bars: Vec<Bar> = Vec::new();
    let mut next = 0;
    for at in buckets(from, to) {
        let Some(day) = day_of(at, zone) else {
            continue;
        };
        if bars.last().is_none_or(|bar| bar.tip != day) {
            let label = day.split_once('-').map_or(day.as_str(), |(_, rest)| rest);
            bars.push(Bar {
                label: label.to_owned(),
                tip: day,
                counters: UsageCounters::default(),
            });
        }
        // 행은 시각순이라 지금 묶음보다 이른 행은 없습니다. 창 밖에서 온 행은
        // 건너뜁니다.
        while let Some((bucket, counters)) = hours.get(next) {
            if *bucket < at {
                next += 1;
            } else if *bucket == at {
                if let Some(bar) = bars.last_mut() {
                    bar.counters = bar.counters.saturating_add(*counters);
                }
                next += 1;
            } else {
                break;
            }
        }
    }
    bars
}

/// 기간의 1시간 묶음(시각순)을 1시간마다 한 막대로 옮깁니다. 묶음이 없는 시간도 빈
/// 막대로 들어갑니다. 축의 글은 `zone`의 시각입니다.
pub fn hour_bars(
    hours: Vec<(Timestamp, UsageCounters)>,
    from: Timestamp,
    to: Timestamp,
    zone: &TimeZone,
) -> Vec<Bar> {
    let mut bars: Vec<Bar> = Vec::new();
    let mut next = 0;
    for at in buckets(from, to) {
        let Some(date) = local(at, zone) else {
            continue;
        };
        let (hour, minute) = (date.hour(), date.minute());
        // 자정은 하루가 바뀌는 자리라 시각 대신 날짜를 적습니다.
        let label = if hour == 0 && minute == 0 {
            format!("{:02}-{:02}", date.month(), date.day())
        } else if minute == 0 {
            format!("{hour:02}")
        } else {
            format!("{hour:02}:{minute:02}")
        };
        // 묶음은 한 시간 폭입니다. 끝 시각은 설명에만 씁니다.
        let end = date.checked_add(jiff::Span::new().hours(1)).ok();
        let mut counters = UsageCounters::default();
        if let Some((bucket, found)) = hours.get(next)
            && *bucket == at
        {
            counters = *found;
            next += 1;
        }
        bars.push(Bar {
            label,
            tip: match end {
                Some(end) => format!(
                    "{} ~ {:02}:{:02}",
                    local_stamp(date),
                    end.hour(),
                    end.minute()
                ),
                None => local_stamp(date),
            },
            counters,
        });
    }
    bars
}

/// 현지 날짜·시각입니다(`YYYY-MM-DD HH:MM`).
fn local_stamp(date: jiff::civil::DateTime) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        date.year(),
        date.month(),
        date.day(),
        date.hour(),
        date.minute()
    )
}

/// 보이는 부분만 더한 합계입니다. 숨긴 캐시 읽기는 `total`에서 뗍니다.
pub fn visible(bar: &Bar, hide_cache_read: bool) -> UsageCounters {
    let mut counters = bar.counters;
    if hide_cache_read {
        counters.cache_read = 0;
    }
    counters
}

/// 보이는 부분의 합을 넉넉한 정수로 셉니다([`visible`]의 `total`과 같지만 넘치지
/// 않습니다). 축의 끝을 정하는 데 씁니다.
fn visible_sum(bar: &Bar, hide_cache_read: bool) -> u128 {
    PARTS
        .iter()
        .filter(|part| !(part.key == "cache_read" && hide_cache_read))
        .map(|part| u128::from(counter(&bar.counters, part)))
        .sum()
}

/// 부분의 누계입니다([`PARTS`]의 `key`가 누계의 열쇠입니다).
fn counter(counters: &UsageCounters, part: &PartStyle) -> u64 {
    match part.key {
        "input" => counters.input,
        "cache_creation" => counters.cache_creation,
        "cache_read" => counters.cache_read,
        "output" => counters.output,
        _ => 0,
    }
}

// ---- 그리기 ----

/// 그림 모형을 SVG로 그립니다.
///
/// 그릴 것이 없으면([`Chart::is_empty`]) 기간·걸러내기와 안내만 적은 SVG입니다.
pub fn render(chart: &Chart) -> String {
    if chart.is_empty() {
        return render_empty(chart);
    }
    // 축의 끝은 가장 큰 막대를 넘는 가장 가까운 눈금입니다. 누계의 합은 한누계를
    // 넘을 수 있어 넉넉한 정수로 셉니다(그래야 막대가 플롯을 넘지 않습니다).
    let highest = chart
        .bars
        .iter()
        .map(|bar| visible_sum(bar, chart.hide_cache_read))
        .max()
        .unwrap_or(0);
    let step = nice_step(highest);
    let top = step.saturating_mul(highest.div_ceil(step.max(1)));
    let height = MARGIN
        + PAD
        + HEAD
        + PLOT
        + AXIS
        + FOOT_GAP
        + LEGEND
        + units(stamp_lines(chart).len()) * STAMP
        + PAD
        + MARGIN;
    let top_y = MARGIN + PAD + HEAD;
    let base = top_y + PLOT;

    let mut out = String::with_capacity(16 * 1024);
    put!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" class=\"{CLASS}\" width=\"{WIDTH}\" height=\"{height}\" viewBox=\"0 0 {WIDTH} {height}\">"
    );
    out.push_str("<title>ccwatch 토큰 사용량</title>");
    write_style(&mut out);
    rect(
        &mut out,
        "cu-frame",
        MARGIN,
        MARGIN,
        WIDTH - 2 * MARGIN,
        height - 2 * MARGIN,
        10,
    );
    write_head(&mut out, chart);
    // 축과 격자선은 막대 뒤로 가는 가는 선입니다.
    for tick in ticks(top, step) {
        let y = y_of(tick, top, base);
        put!(
            out,
            "<line class=\"cu-grid\" x1=\"{TRACK_LEFT}\" y1=\"{y}\" x2=\"{TRACK_RIGHT}\" y2=\"{y}\"/>"
        );
    }
    write_bars(&mut out, chart, top, base);
    write_axis(&mut out, chart, top, step, base);
    write_footer(&mut out, chart, base + AXIS + FOOT_GAP);
    out.push_str("</svg>");
    out
}

/// 축의 눈금 값들입니다(0부터 `top`까지 `step` 간격). 눈금은 네 개를 넘지 않습니다.
fn ticks(top: u128, step: u128) -> Vec<u128> {
    let mut out = vec![0];
    if step == 0 {
        return out;
    }
    let mut tick = step;
    while tick <= top {
        out.push(tick);
        let Some(next) = tick.checked_add(step) else {
            break;
        };
        tick = next;
    }
    out
}

/// 값 `value`의 세로 자리입니다. 축의 윗끝(`top`)이 `base - PLOT`이고 0이 `base`입니다.
fn y_of(value: u128, top: u128, base: i64) -> i64 {
    let up = value.saturating_mul(PLOT as u128) / top.max(1);
    i64::try_from(up).map_or(base, |up| base - up)
}

/// 개수를 자리 계산에 쓰는 정수로 옮깁니다. 넘치지 않게 막습니다.
fn units(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

/// 그릴 것이 없을 때의 그림입니다. 머리줄(기간·걸러내기)과 기간 줄은 있어 무엇을
/// 물었는지 알 수 있습니다.
fn render_empty(chart: &Chart) -> String {
    let height = MARGIN + PAD + HEAD + 34 + units(stamp_lines(chart).len()) * STAMP + PAD + MARGIN;
    let mut out = String::with_capacity(4 * 1024);
    put!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" class=\"{CLASS}\" width=\"{EMPTY_WIDTH}\" height=\"{height}\" viewBox=\"0 0 {EMPTY_WIDTH} {height}\">"
    );
    out.push_str("<title>ccwatch 토큰 사용량</title>");
    write_style(&mut out);
    rect(
        &mut out,
        "cu-frame",
        MARGIN,
        MARGIN,
        EMPTY_WIDTH - 2 * MARGIN,
        height - 2 * MARGIN,
        10,
    );
    write_head(&mut out, chart);
    text(
        &mut out,
        "cu-empty",
        MARGIN + PAD,
        MARGIN + PAD + HEAD + 22,
        None,
        EMPTY_TEXT,
        None,
    );
    let mut y = MARGIN + PAD + HEAD + 34 + 14;
    for line in stamp_lines(chart) {
        text(&mut out, "cu-stamp", MARGIN + PAD, y, None, &line, None);
        y += STAMP;
    }
    out.push_str("</svg>");
    out
}

/// 머리줄입니다: 무엇을 묶었는지, 기간, 걸러내기. 넘치는 글은 자르고 전체는 설명에
/// 있습니다.
fn write_head(out: &mut String, chart: &Chart) {
    let mut head = String::from(if chart.hourly {
        "시간별 사용량"
    } else {
        "날짜별 사용량"
    });
    head.push_str(" · 기간 ");
    head.push_str(&utc_text(chart.from));
    head.push_str(" ~ ");
    head.push_str(&utc_text(chart.to));
    head.push_str(" UTC");
    for scope in &chart.scope {
        head.push_str(" · ");
        head.push_str(scope.key);
        head.push_str(": ");
        head.push_str(&scope.value);
    }
    if chart.hide_cache_read {
        head.push_str(" · 캐시 읽기 숨김");
    }
    let room = if chart.is_empty() {
        EMPTY_WIDTH - 2 * (MARGIN + PAD)
    } else {
        WIDTH - 2 * (MARGIN + PAD)
    };
    text(
        out,
        "cu-head",
        MARGIN + PAD,
        MARGIN + PAD + 16,
        None,
        &fit(&head, room, HEAD_FONT),
        Some(&head),
    );
}

/// 시각을 UTC로 적습니다(`YYYY-MM-DD HH:MM`). 그림 속 시각은 UTC가 공통 규칙입니다.
fn utc_text(at: Timestamp) -> String {
    let date = at.as_offset_datetime();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        date.year(),
        u8::from(date.month()),
        date.day(),
        date.hour(),
        date.minute()
    )
}

/// 아래에 적는 기간 줄들입니다. 날짜·시각의 기준 시간대와 기간입니다.
fn stamp_lines(chart: &Chart) -> Vec<String> {
    let mut lines = Vec::new();
    if !chart.timezone.is_empty() {
        lines.push(format!(
            "날짜·시각 기준: {} (허브의 시간대)",
            chart.timezone
        ));
    }
    lines.push(format!(
        "기간: {} ~ {} UTC · 묶음이 없는 {}도 빈 자리로 그렸습니다",
        utc_text(chart.from),
        utc_text(chart.to),
        if chart.hourly { "시간" } else { "날짜" }
    ));
    lines
}

/// 막대들입니다. 막대마다 누르기 자리(칸 전체)와 설명, 쌓은 부분들이 있습니다.
fn write_bars(out: &mut String, chart: &Chart, top: u128, base: i64) {
    let count = chart.bars.len();
    for (index, bar) in chart.bars.iter().enumerate() {
        let (left, cell) = slot(index, count);
        let width = bar_width(cell);
        let x = left + (cell - width) / 2;
        // 아래에서 위로 쌓습니다. 자리는 누계로 정해 부분 사이에 반올림 틈이 없습니다.
        let plot_top = base - PLOT;
        let mut drawn: Vec<(i64, i64, &'static PartStyle)> = Vec::new();
        let mut y = base;
        let mut stacked: u128 = 0;
        for part in PARTS {
            if part.key == "cache_read" && chart.hide_cache_read {
                continue;
            }
            let value = counter(&bar.counters, part);
            stacked += u128::from(value);
            let mut upper = y_of(stacked, top, base);
            // 토큰이 있는 부분은 아주 작아도 1px로라도 보입니다(반올림으로 0이
            // 되면 위로 1px만큼 늘립니다. 축의 끝에 닿은 경우는 어쩔 수 없습니다).
            if value > 0 && upper >= y && y > plot_top {
                upper = y - 1;
            }
            if upper < y {
                drawn.push((upper, y, part));
            }
            y = upper;
        }
        // 맞닿은 두 부분이 둘 다 충분히 높으면 틀 색 간격을 둡니다(테두리 대신).
        // 낀 부분이 1·2px이면 간격이 그 부분을 지워 버리니 두지 않습니다. 어느
        // 자리에 둘지는 원래 높이로 먼저 정하고 그 다음에 옮깁니다.
        let gaps: Vec<bool> = drawn
            .windows(2)
            .map(|pair| {
                pair[0].1 - pair[0].0 >= SEGMENT_MIN && pair[1].1 - pair[1].0 >= SEGMENT_MIN
            })
            .collect();
        for (at, gap) in gaps.into_iter().enumerate() {
            if !gap {
                continue;
            }
            // 아래 부분의 윗변은 내려오고(1px) 위 부분의 아랫변은 올라갑니다(1px).
            drawn[at].0 += SEGMENT_GAP / 2;
            drawn[at + 1].1 -= SEGMENT_GAP - SEGMENT_GAP / 2;
        }
        put!(out, "<g class=\"cu-bar\"><title>");
        escape_into(out, &bar_tip(bar, chart.hide_cache_read));
        put!(
            out,
            "</title><rect class=\"cu-hit\" x=\"{left}\" y=\"{}\" width=\"{cell}\" height=\"{PLOT}\"/>",
            base - PLOT
        );
        for (at, (upper, lower, part)) in drawn.iter().enumerate() {
            let height = lower - upper;
            let is_top = at + 1 == drawn.len();
            if is_top && width >= ROUND_MIN_BAR && height >= ROUND_MIN_HEIGHT {
                // 윗변만 둥근 막대입니다(바닥은 축에 붙어 각집니다). 좌표 사이는 쉼표
                // 만으로 적습니다(속성 값에 빈칸이 없게).
                let r = ROUND_MAX.min((width - 2) / 2).min(height - 1);
                let d = format!(
                    "M{x},{y}V{bend}Q{x},{t},{x1},{t}H{x2}Q{x3},{t},{x3},{top}V{y}Z",
                    x = x,
                    y = lower,
                    bend = lower - r,
                    t = upper,
                    x1 = x + r,
                    x2 = x + width - r,
                    x3 = x + width,
                    top = upper + r,
                );
                put!(out, "<path class=\"cu-seg cu-k-{}\" d=\"{d}\"/>", part.key);
            } else {
                put!(
                    out,
                    "<rect class=\"cu-seg cu-k-{}\" x=\"{x}\" y=\"{upper}\" width=\"{width}\" height=\"{height}\"/>",
                    part.key
                );
            }
        }
        out.push_str("</g>");
    }
}

/// 막대의 설명입니다: 날짜(시간), 합계, 네 부분, 사고와 응답 수. 숨긴 캐시 읽기도
/// 적고 그렇다고 표시합니다.
fn bar_tip(bar: &Bar, hide_cache_read: bool) -> String {
    let total = visible(bar, hide_cache_read).total();
    let counters = bar.counters;
    let mut tip = format!("{}\n합계 {}", bar.tip, group(total));
    if hide_cache_read && counters.cache_read > 0 {
        tip.push_str(" (캐시 읽기 제외)");
    }
    for part in PARTS {
        tip.push('\n');
        tip.push_str(part.label);
        tip.push(' ');
        tip.push_str(&group(counter(&counters, part)));
        if part.key == "cache_read" && hide_cache_read && counters.cache_read > 0 {
            tip.push_str(" (숨김)");
        }
    }
    put!(
        tip,
        "\n사고 {} (출력에 포함)\n응답 {}건",
        group(counters.thinking),
        group(counters.messages)
    );
    tip
}

/// 축입니다. 세로 축의 눈금 글자, 축선, 가로 축의 날짜(시간) 글자를 그립니다.
/// `top`은 축의 윗끝 값이고 `step`은 눈금 간격입니다.
fn write_axis(out: &mut String, chart: &Chart, top: u128, step: u128, base: i64) {
    for tick in ticks(top, step) {
        text(
            out,
            "cu-label",
            TRACK_LEFT - 8,
            y_of(tick, top, base) + 4,
            Some("end"),
            &compact_u128(tick),
            None,
        );
    }
    put!(
        out,
        "<line class=\"cu-axis\" x1=\"{TRACK_LEFT}\" y1=\"{base}\" x2=\"{TRACK_RIGHT}\" y2=\"{base}\"/>"
    );
    let count = chart.bars.len();
    let Some(cell) = count.checked_sub(1).map(|last| slot(last, count).1) else {
        return;
    };
    // 글자가 서로 닿지 않도록 몇 칸마다 한 번씩 적습니다.
    let room = text_width("12-31", SMALL_FONT) + 16;
    let width = cell.max(1);
    let every = usize::try_from((room + width - 1) / width)
        .unwrap_or(usize::MAX)
        .max(1);
    for (index, bar) in chart.bars.iter().enumerate() {
        if index % every != 0 {
            continue;
        }
        let (left, width) = slot(index, count);
        let middle = left + width / 2;
        let half = text_width(&bar.label, SMALL_FONT) / 2;
        // 글자의 가운데를 막대에 두되 트랙 밖으로 나가면 끝으로 밀어 붙입니다.
        let anchor = if middle - half < TRACK_LEFT {
            Some("start")
        } else if middle + half > TRACK_RIGHT {
            Some("end")
        } else {
            Some("middle")
        };
        text(
            out,
            "cu-label",
            middle,
            base + 16,
            anchor,
            &bar.label,
            Some(&bar.tip),
        );
    }
}

/// 범례와 기간 줄입니다. `top`은 가로 축 글자 아래쪽입니다.
///
/// 범례는 보이는 부분만 한 줄에 그립니다(숨긴 캐시 읽기는 머리줄에 적혀 있습니다).
/// 색 조각과 글이 짝을 이루고 글은 글자 색입니다(부분의 색으로 적지 않습니다).
fn write_footer(out: &mut String, chart: &Chart, top: i64) {
    out.push_str("<g class=\"cu-legend\">");
    let mut x = MARGIN + PAD;
    for part in PARTS {
        if part.key == "cache_read" && chart.hide_cache_read {
            continue;
        }
        put!(
            out,
            "<rect class=\"cu-swatch cu-k-{}\" x=\"{x}\" y=\"{}\" width=\"10\" height=\"10\" rx=\"2\"/>",
            part.key,
            top + 1
        );
        text(
            out,
            "cu-legend-label",
            x + 16,
            top + 10,
            None,
            part.label,
            None,
        );
        x += 16 + text_width(part.label, SMALL_FONT) + 22;
    }
    out.push_str("</g>");
    let mut y = top + LEGEND + 14;
    for line in stamp_lines(chart) {
        text(out, "cu-stamp", MARGIN + PAD, y, None, &line, None);
        y += STAMP;
    }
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
/// 그대로 둘 수 있습니다. 클래스 이름과 변수 이름에는 `cu-`·`--u-` 접두사가 있어,
/// 웹 UI가 이 SVG를 문서 안에 넣을 때 페이지의 CSS와 서로 어긋나지 않습니다.
///
/// 부분의 색은 `--c` 한 이름으로 쓰고 부분의 클래스(`cu-k-…`)가 그 값을 정합니다.
/// 어두운 테마는 `@media (prefers-color-scheme: dark)` 칸에 따로 두어(자동으로
/// 뒤집지 않습니다) 두 테마에서 맞닿은 부분이 구별됩니다.
fn write_style(out: &mut String) {
    out.push_str("<style>");
    put!(out, ".{CLASS}{{color-scheme:light dark;");
    write_theme(out, &LIGHT, false);
    put!(out, "font-family:{FONT};}}");
    put!(out, "@media (prefers-color-scheme:dark){{.{CLASS}{{");
    write_theme(out, &DARK, true);
    out.push_str("}}");
    for part in PARTS {
        put!(out, ".{CLASS} .cu-k-{0}{{--c:var(--u-{0});}}", part.key);
    }
    put!(
        out,
        ".{CLASS} text{{fill:var(--m-text);\
         }}.{CLASS} .cu-frame{{fill:var(--m-frame);stroke:var(--m-line);\
         }}.{CLASS} .cu-axis,\
         .{CLASS} .cu-tick{{stroke:var(--m-dim);\
         }}.{CLASS} .cu-grid{{stroke:var(--m-line);pointer-events:none;\
         }}.{CLASS} .cu-seg,\
         .{CLASS} .cu-swatch{{fill:var(--c);\
         }}.{CLASS} .cu-hit{{fill:none;pointer-events:all;\
         }}.{CLASS} .cu-bar:hover .cu-seg{{opacity:.8;\
         }}.{CLASS} .cu-head{{font-size:{HEAD_FONT}px;font-weight:600;\
         }}.{CLASS} .cu-label,\
         .{CLASS} .cu-legend-label,\
         .{CLASS} .cu-stamp{{fill:var(--m-dim);font-size:{SMALL_FONT}px;\
         }}.{CLASS} .cu-empty{{font-size:{HEAD_FONT}px;fill:var(--m-dim);}}"
    );
    out.push_str("</style>");
}

/// 한 테마의 변수들입니다: 바탕색 여섯(`--m-*`)과 부분 색 넷(`--u-*`). `dark`이면
/// 어두운 테마의 값입니다.
fn write_theme(out: &mut String, neutral: &super::palette::Neutral, dark: bool) {
    write_neutrals(out, neutral);
    for part in PARTS {
        put!(
            out,
            "--u-{}:{};",
            part.key,
            if dark { part.dark } else { part.light }
        );
    }
}

#[cfg(test)]
mod tests {
    use ccwatch_core::envelope::Timestamp;
    use ccwatch_core::wire::UsageCounters;

    use super::*;
    use crate::map::svg_test::Rect;
    use crate::map::svg_test::assert_well_formed;
    use crate::map::svg_test::bodies;
    use crate::map::svg_test::decode;
    use crate::map::svg_test::rects;
    use crate::map::svg_test::tags;
    use crate::map::svg_test::texts;
    use crate::map::svg_test::viewbox;

    /// 기간의 시작(초)입니다: 2026-12-01T00:00:00Z. 시각은 모두 `T0 + n초`입니다.
    const T0: i64 = 1_796_083_200;
    const HOUR: i64 = 3_600;
    const DAY: i64 = 24 * HOUR;
    /// 골든 파일의 경로입니다.
    const GOLDEN_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/usage.svg");

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid")
    }

    fn utc() -> TimeZone {
        TimeZone::UTC
    }

    fn zone(name: &str) -> Option<TimeZone> {
        crate::mattermost::named_zone(name)
    }

    /// 누계입니다. 사고는 1, 응답은 1로 늘 같습니다.
    fn parts(input: u64, output: u64, cache_creation: u64, cache_read: u64) -> UsageCounters {
        UsageCounters {
            input,
            output,
            cache_creation,
            cache_read,
            thinking: 1,
            messages: 1,
        }
    }

    /// 입력만 있는 누계입니다(나머지는 0). 막대가 한 부분뿐이어야 하는 시험에 씁니다.
    fn input_only(input: u64) -> UsageCounters {
        parts(input, 0, 0, 0)
    }

    fn scope(key: &'static str, value: &str) -> Scope {
        Scope {
            key,
            value: value.to_owned(),
        }
    }

    /// 골든 파일의 모델입니다. 열흘(12-01 ~ 12-11, UTC)에 여섯 날의 묶음이 있고 하루
    /// 는 비어 있으며, 하루는 토큰이 거의 없고, 하루는 다른 날의 서른 배가 넘습니다.
    /// 걸러내기에는 기기와 제공자가 있습니다.
    fn golden_model() -> Chart {
        let rows = vec![
            (at(T0), parts(1_200_000, 8_000, 210_000, 6_100_000)),
            (at(T0 + 6 * HOUR), parts(300_000, 2_000, 45_000, 1_500_000)),
            (
                at(T0 + DAY + 3 * HOUR),
                parts(2_400_000, 31_000, 380_000, 12_900_000),
            ),
            (at(T0 + 3 * DAY + 9 * HOUR), parts(1, 0, 0, 0)),
            (at(T0 + 5 * DAY), parts(500_000, 4_000, 80_000, 2_000_000)),
            (
                at(T0 + 5 * DAY + HOUR),
                parts(500_000, 4_000, 80_000, 2_000_000),
            ),
            (
                at(T0 + 5 * DAY + 2 * HOUR),
                parts(500_000, 4_000, 80_000, 2_000_000),
            ),
            (
                at(T0 + 7 * DAY + 15 * HOUR),
                parts(9_000_000, 120_000, 1_100_000, 400_000_000),
            ),
            (
                at(T0 + 9 * DAY + 23 * HOUR),
                parts(100_000, 900, 12_000, 300_000),
            ),
        ];
        Chart {
            from: at(T0),
            to: at(T0 + 10 * DAY),
            bars: day_bars(rows, at(T0), at(T0 + 10 * DAY), &utc()),
            hourly: false,
            hide_cache_read: false,
            timezone: "UTC".to_owned(),
            scope: vec![scope("기기", "mac-b"), scope("제공자", "Anthropic")],
        }
    }

    /// 막대 그룹들의 설명을 그림 차례로 돌려줍니다.
    fn bar_tips(svg: &str) -> Vec<String> {
        tags(svg, "g", "cu-bar")
            .iter()
            .map(|group| {
                let inner = group.inner.strip_prefix("<title>").expect("a tooltip");
                decode(inner.split_once("</title>").expect("the tooltip ends").0)
            })
            .collect()
    }

    /// 막대 그룹 안의 부분들입니다 (막대 차례, 부분의 키, 자리).
    fn segments(svg: &str, key: &str) -> Vec<Rect> {
        rects(svg, &format!("cu-seg cu-k-{key}"))
    }

    #[test]
    fn numbers_are_grouped_and_abbreviated() {
        // 웹 UI의 `UsageModel.group`·`UsageModel.compact`와 같은 값들입니다. 둘의
        // 시험이 이 표를 같이 봅니다.
        for (n, grouped, short) in [
            (0_u64, "0", "0"),
            (7, "7", "7"),
            (999, "999", "999"),
            (1_000, "1,000", "1K"),
            (1_024, "1,024", "1K"),
            (1_234, "1,234", "1.2K"),
            (12_345, "12,345", "12.3K"),
            (123_456, "123,456", "123.5K"),
            (999_949, "999,949", "999.9K"),
            (999_950, "999,950", "1M"),
            (1_000_000, "1,000,000", "1M"),
            (1_234_567, "1,234,567", "1.2M"),
            (12_345_678, "12,345,678", "12.3M"),
            (123_456_789, "123,456,789", "123.5M"),
            (999_999_999, "999,999,999", "1B"),
            (1_234_567_890, "1,234,567,890", "1.2B"),
            (999_949_999_999, "999,949,999,999", "999.9B"),
            (1_234_567_890_123, "1,234,567,890,123", "1,234.6B"),
            (u64::MAX, "18,446,744,073,709,551,615", "18,446,744,073.7B"),
        ] {
            assert_eq!(group(n), grouped, "group {n}");
            assert_eq!(compact(n), short, "compact {n}");
        }
    }

    #[test]
    fn the_axis_step_keeps_four_ticks_and_clean_numbers() {
        for (max, step) in [
            (0_u64, 1_u64),
            (1, 1),
            (3, 1),
            (4, 1),
            (5, 2),
            (7, 2),
            (8, 2),
            (9, 5),
            (40, 10),
            (41, 20),
            (99, 50),
            (100, 50),
            (101, 50),
            (201, 100),
            (1_000_000, 500_000),
        ] {
            let step_found = nice_step(u128::from(max));
            assert_eq!(step_found, u128::from(step), "max {max}");
            assert!(
                u128::from(max) / step_found <= 4,
                "max {max}: at most four ticks"
            );
        }
        assert_eq!(ticks(0, 1), [0]);
        assert_eq!(ticks(8, 2), [0, 2, 4, 6, 8]);
        assert_eq!(ticks(1, u128::MAX), [0], "no overflow");
        assert_eq!(nice_step(u128::MAX), 10_u128.pow(38), "no overflow");
    }

    #[test]
    fn the_same_model_gives_the_same_text_and_matches_the_golden_file() {
        let model = golden_model();
        let svg = render(&model);
        assert_eq!(svg, render(&model), "the renderer is deterministic");
        assert_well_formed(&svg);
        assert_eq!(model.bars.len(), 10, "ten days, gaps included");
        // 열흘은 칸이 넓어(96px) 매일 날짜를 적습니다.
        let days: Vec<String> = (1..=10).map(|day| format!("12-{day:02}")).collect();
        assert_eq!(
            bodies(&svg, "cu-label")[4..],
            days,
            "눈금 글자 넷 다음에 날짜들"
        );
        assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\" class=\"ccwus\" "));
        assert!(svg.ends_with("</svg>"));
        assert!(svg.contains("<title>ccwatch 토큰 사용량</title><style>"));
        // 그림을 일부러 바꿨다면 `CCWATCH_UPDATE_GOLDEN=1`로 다시 쓰고 차이를 읽습니다.
        if std::env::var_os("CCWATCH_UPDATE_GOLDEN").is_some() {
            std::fs::write(GOLDEN_PATH, format!("{svg}\n")).expect("write the golden file");
            return;
        }
        let golden = include_str!("../../tests/golden/usage.svg");
        assert_eq!(
            svg,
            golden.trim_end(),
            "the golden file is stale; render it again with \
             `CCWATCH_UPDATE_GOLDEN=1 cargo test -p ccwatch-hub map::svg_usage` and read the difference"
        );
    }

    /// 배치의 규칙을 봅니다(모델을 모르고 그림만 봅니다): 틀은 `viewBox` 안에 있고,
    /// 막대는 트랙 안에 서로 겹치지 않으며 플롯을 넘지 않고, 누르기 자리들이 트랙을
    /// 빈틈없이 덮고, 축 글자는 트랙 안에, 범례와 기간 줄은 축 아래 틀 안에 있습니다.
    fn assert_laid_out(svg: &str) {
        let (width, height) = viewbox(svg);
        assert!(
            svg.contains(&format!(
                "width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\">"
            )),
            "the root carries its size"
        );
        let frame = rects(svg, "cu-frame")[0];
        assert_eq!(
            (frame.x, frame.y, frame.right(), frame.bottom()),
            (MARGIN, MARGIN, width - MARGIN, height - MARGIN)
        );
        let hits = rects(svg, "cu-hit");
        assert!(!hits.is_empty(), "a hit area per bar");
        let plot_top = MARGIN + PAD + HEAD;
        let base = plot_top + PLOT;
        let mut right = TRACK_LEFT;
        for hit in hits {
            assert_eq!((hit.y, hit.height), (plot_top, PLOT), "{hit:?}");
            assert!(
                hit.x >= right && hit.right() <= TRACK_RIGHT,
                "hit areas tile the track without overlap: {hit:?}"
            );
            right = hit.right();
        }
        assert_eq!(right, TRACK_RIGHT, "the bars fill the track");
        for key in ["input", "cache_creation", "cache_read", "output"] {
            for segment in segments(svg, key) {
                assert!(
                    segment.width >= 1 && segment.height >= 1,
                    "{key}: {segment:?}"
                );
                assert!(
                    segment.x >= TRACK_LEFT && segment.right() <= TRACK_RIGHT,
                    "{key} leaves the track: {segment:?}"
                );
                assert!(
                    segment.y >= plot_top && segment.bottom() <= base,
                    "{key} leaves the plot: {segment:?}"
                );
            }
        }
        for label in texts(svg, "cu-label") {
            if label.x < TRACK_LEFT {
                // 세로 축의 눈금 글자입니다. 트랙 왼쪽 열에서 오른쪽 정렬입니다.
                assert!(
                    label.anchor == Some("end") && label.x > frame.x,
                    "{label:?}"
                );
                assert!(label.y >= plot_top && label.y <= base + 4, "{label:?}");
                continue;
            }
            // 가로 축의 날짜(시간) 글자입니다.
            let room = text_width(&label.body, SMALL_FONT);
            let (left, right) = match label.anchor {
                Some("end") => (label.x - room, label.x),
                Some("start") => (label.x, label.x + room),
                _ => (label.x - room / 2, label.x + room / 2),
            };
            assert!(left >= TRACK_LEFT && right <= TRACK_RIGHT, "{label:?}");
        }
        for label in texts(svg, "cu-legend-label") {
            assert!(
                label.y > base + AXIS && label.y < frame.bottom(),
                "{label:?}"
            );
            assert!(label.x + text_width(&label.body, SMALL_FONT) <= TRACK_RIGHT);
        }
        for stamp in texts(svg, "cu-stamp") {
            assert!(
                stamp.y > base + AXIS && stamp.y < frame.bottom(),
                "{stamp:?}"
            );
        }
        let head = &texts(svg, "cu-head")[0];
        assert!(head.y > frame.y && head.y < plot_top, "{head:?}");
        assert!(head.x >= frame.x + PAD, "{head:?}");
    }

    #[test]
    fn the_golden_picture_is_laid_out_inside_its_viewbox() {
        let svg = render(&golden_model());
        assert_laid_out(&svg);
        // 머리줄(24) + 플롯(200) + 축(24) + 간격(10) + 범례(18) + 기간 줄 둘(40) + 안쪽과
        // 바깥 여백.
        assert_eq!(viewbox(&svg).0, WIDTH);
        assert_eq!(
            viewbox(&svg).1,
            2 * (MARGIN + PAD) + HEAD + PLOT + AXIS + FOOT_GAP + LEGEND + 2 * STAMP
        );
        // 가장 큰 날(12-08)의 합계는 410,220,000입니다. 눈금 간격이 2억이라 축의 끝은
        // 6억이고 그 날은 136.74px만큼 올라갑니다. 맨 위의 출력(120,000)은 반올림하면
        // 0px라 1px로 늘려 그리므로 꼭대기는 그만큼 더 위입니다.
        let base = MARGIN + PAD + HEAD + PLOT;
        let hits = rects(&svg, "cu-hit");
        let tallest = segments(&svg, "input")
            .iter()
            .chain(segments(&svg, "cache_creation").iter())
            .chain(segments(&svg, "cache_read").iter())
            .chain(segments(&svg, "output").iter())
            .map(|segment| segment.y)
            .min()
            .unwrap_or(0);
        assert_eq!(
            tallest,
            base - 137,
            "410,220,000 × 200 / 600,000,000 = 136.74"
        );
        assert_eq!(hits.len(), 10);
        assert_eq!(
            bodies(&svg, "cu-label")[..4],
            ["0", "200M", "400M", "600M"],
            "눈금 글자는 줄임 표기입니다"
        );
        // 범례는 쌓은 차례입니다.
        assert_eq!(
            bodies(&svg, "cu-legend-label"),
            ["입력", "캐시 생성", "캐시 읽기", "출력"]
        );
        assert_eq!(
            bodies(&svg, "cu-stamp"),
            [
                "날짜·시각 기준: UTC (허브의 시간대)",
                "기간: 2026-12-01 00:00 ~ 2026-12-11 00:00 UTC · 묶음이 없는 날짜도 빈 자리로 그렸습니다",
            ]
        );
        // 머리줄에는 무엇을 묶었는지와 걸러내기가 있습니다.
        let head = &texts(&svg, "cu-head")[0];
        assert_eq!(
            head.body,
            "날짜별 사용량 · 기간 2026-12-01 00:00 ~ 2026-12-11 00:00 UTC · 기기: mac-b · 제공자: Anthropic"
        );
    }

    #[test]
    fn every_bar_has_a_tooltip_with_all_four_parts() {
        let svg = render(&golden_model());
        let tips = bar_tips(&svg);
        assert_eq!(tips.len(), 10, "a tooltip per day, empty days too");
        assert_eq!(
            tips[1],
            "2026-12-02\n합계 15,711,000\n입력 2,400,000\n캐시 생성 380,000\n캐시 읽기 12,900,000\n출력 31,000\n사고 1 (출력에 포함)\n응답 1건"
        );
        assert_eq!(
            tips[3],
            "2026-12-04\n합계 1\n입력 1\n캐시 생성 0\n캐시 읽기 0\n출력 0\n사고 1 (출력에 포함)\n응답 1건",
            "토큰이 거의 없는 날도 있습니다"
        );
        assert!(tips[2].contains("합계 0"), "빈 날: {}", tips[2]);
        // 첫날은 묶음 둘(00시·06시)을 합칩니다(7,518,000 + 1,847,000).
        assert!(tips[0].contains("\n합계 9,365,000\n"), "{}", tips[0]);
        // 12-06은 세 묶음이 같은 값입니다(2,584,000 × 3).
        assert!(tips[5].contains("\n합계 7,752,000\n"), "{}", tips[5]);
    }

    #[test]
    fn hiding_cache_read_drops_it_from_the_bars_and_keeps_it_in_the_tips() {
        let mut model = golden_model();
        model.hide_cache_read = true;
        let svg = render(&model);
        assert_laid_out(&svg);
        assert!(segments(&svg, "cache_read").is_empty(), "not drawn");
        // 행이 있는 날은 여섯입니다. 0인 부분은 그리지 않으므로 12-04(입력 1토큰)의
        // 캐시 생성·출력은 없습니다.
        for (key, days) in [("input", 6), ("cache_creation", 5), ("output", 5)] {
            assert_eq!(segments(&svg, key).len(), days, "{key}");
        }
        // 가장 큰 날은 이제 12-08(10,220,000)이고 12-02(2,811,000)가 그 뒤입니다. 둘 다
        // 캐시 읽기를 빼면 훨씬 작아져 축도 낮아집니다.
        assert_eq!(
            bodies(&svg, "cu-label")[..4],
            ["0", "5M", "10M", "15M"],
            "숨긴 뒤의 가장 큰 값(10,220,000)에 눈금 간격 5백만"
        );
        assert_eq!(
            bodies(&svg, "cu-legend-label"),
            ["입력", "캐시 생성", "출력"],
            "숨긴 부분은 범례에도 없습니다"
        );
        assert!(texts(&svg, "cu-head")[0].body.ends_with("캐시 읽기 숨김"));
        let tips = bar_tips(&svg);
        assert!(
            tips[7].starts_with("2026-12-08\n합계 10,220,000 (캐시 읽기 제외)\n"),
            "{}",
            tips[7]
        );
        assert!(
            tips[7].contains("\n캐시 읽기 400,000,000 (숨김)\n"),
            "{}",
            tips[7]
        );
        assert!(!tips[2].contains("제외"), "빈 날: {}", tips[2]);
        // 캐시 읽기만 있는 날은 그림에서 빈 날과 같습니다.
        let only = Chart {
            bars: day_bars(
                vec![(at(T0), parts(0, 0, 0, 5_000))],
                at(T0),
                at(T0 + DAY),
                &utc(),
            ),
            hide_cache_read: true,
            ..model.clone()
        };
        assert!(only.is_empty());
        assert_eq!(
            only.bars[0].counters.cache_read, 5_000,
            "the model keeps it"
        );
    }

    #[test]
    fn stacked_parts_share_edges_and_leave_a_gap_when_they_are_tall() {
        let svg = render(&Chart {
            from: at(T0),
            to: at(T0 + DAY),
            bars: vec![Bar {
                label: "12-01".to_owned(),
                tip: "2026-12-01".to_owned(),
                counters: parts(3, 3, 3, 0),
            }],
            hourly: false,
            hide_cache_read: false,
            timezone: "UTC".to_owned(),
            scope: Vec::new(),
        });
        assert_laid_out(&svg);
        let base = MARGIN + PAD + HEAD + PLOT;
        // 가장 큰 값 9에 눈금 간격 5라 축의 끝은 10입니다. 부분 하나는 3이라 60px입니다.
        assert_eq!(
            bodies(&svg, "cu-label"),
            ["0", "5", "10", "12-01"],
            "눈금은 줄임 표기, 아래는 날짜"
        );
        // 아래에서 위로 입력 → 캐시 생성 → 출력. 맞닿은 둘은 둘 다 높아 2px 벌어집니다.
        let input = segments(&svg, "input")[0];
        let creation = segments(&svg, "cache_creation")[0];
        assert!(
            segments(&svg, "cache_read").is_empty(),
            "0인 부분은 그리지 않습니다"
        );
        assert_eq!((input.y, input.bottom()), (base - 59, base));
        assert_eq!(input.height, 59, "the top edge yields 1px to the gap");
        // 가운데 부분은 아래·위 둘 다 맞닿아 양쪽으로 1px씩 물러납니다(58px).
        assert_eq!(
            (creation.y, creation.bottom()),
            (base - 119, base - 61),
            "cumulative positions: no rounding seam"
        );
        assert_eq!(creation.height, 58, "yields 1px on both sides");
        // 막대는 넓으니(24px) 맨 위 부분(출력)만 윗변이 둥근 `path`입니다. 바닥은
        // 축에 붙어 각집니다. 출력은 120px 위(base − 180)까지 올라가고 아랫변은
        // 간격만큼 내려옵니다(base − 121).
        assert!(
            segments(&svg, "output").is_empty(),
            "the top segment is a path, not a rect"
        );
        let paths = tags(&svg, "path", "cu-seg cu-k-output");
        assert_eq!(paths.len(), 1, "only the top segment is a path");
        assert_eq!(tags(&svg, "rect", "cu-seg cu-k-input").len(), 1);
        // 바닥에서 위로 → 왼쪽 위 모서리가 반지름 4로 둥글고 → 윗변 → 오른쪽 위 모서리 →
        // 바닥. 좌표 사이에 빈칸이 없습니다.
        let lower = base - 121;
        let upper = base - 180;
        assert_eq!(
            paths[0].attrs["d"],
            format!(
                "M570,{lower}V{}Q570,{upper},574,{upper}H590Q594,{upper},594,{}V{lower}Z",
                lower - 4,
                upper + 4
            )
        );
    }

    #[test]
    fn tiny_parts_are_never_erased_by_the_gap_and_tiny_bars_stay_visible() {
        // 1px짜리 부분이 큰 부분 사이에 낀 막대와, 아주 촘촘한 기간(400일)입니다.
        let bars = vec![Bar {
            label: "12-01".to_owned(),
            tip: "2026-12-01".to_owned(),
            counters: parts(1_000, 1, 0, 1_000),
        }];
        let svg = render(&Chart {
            from: at(T0),
            to: at(T0 + DAY),
            bars,
            hourly: false,
            hide_cache_read: false,
            timezone: "UTC".to_owned(),
            scope: Vec::new(),
        });
        assert_laid_out(&svg);
        let base = MARGIN + PAD + HEAD + PLOT;
        // 합계 2,001에 눈금 간격이 1,000이라 축의 끝은 3,000입니다. 쌓는 차례는
        // 입력 → 캐시 읽기 → 출력입니다. 입력은 66px, 캐시 읽기는 67px이고 둘 사이에
        // 간격 2px가 있습니다. 출력(1토큰)은 반올림하면 0px라 1px로 늘려 그립니다.
        // 1px짜리 옆에서는 간격을 두지 않습니다(두면 그 부분이 사라집니다).
        let input = segments(&svg, "input")[0];
        let read = segments(&svg, "cache_read")[0];
        let output = segments(&svg, "output")[0];
        assert_eq!((input.y, input.bottom()), (base - 65, base));
        assert_eq!((read.y, read.bottom()), (base - 133, base - 67));
        assert_eq!((output.y, output.bottom()), (base - 134, base - 133));
        assert_eq!(output.height, 1, "a 1px part stays 1px");
        assert!(output.y > base - PLOT, "the stack never leaves the plot");

        let mut hours = Vec::new();
        for day in 0..400 {
            hours.push((at(T0 + day * DAY), input_only(day as u64 + 1)));
        }
        let dense = render(&Chart {
            from: at(T0),
            to: at(T0 + 400 * DAY),
            bars: day_bars(hours, at(T0), at(T0 + 400 * DAY), &utc()),
            hourly: false,
            hide_cache_read: false,
            timezone: "UTC".to_owned(),
            scope: Vec::new(),
        });
        assert_laid_out(&dense);
        assert_eq!(rects(&dense, "cu-hit").len(), 400);
        // 칸은 2.4px라 막대는 2px 아니면 3px입니다(이웃과 붙지만 1px 이상은 보입니다).
        let widths: Vec<i64> = segments(&dense, "input")
            .iter()
            .map(|rect| rect.width)
            .collect();
        assert!(
            widths.iter().all(|width| (2..=3).contains(width)),
            "{widths:?}"
        );
        // 넘칠 수 없는 큰 값도 자리가 틀리지 않습니다.
        let huge = render(&Chart {
            from: at(T0),
            to: at(T0 + DAY),
            bars: vec![Bar {
                label: "12-01".to_owned(),
                tip: "2026-12-01".to_owned(),
                counters: parts(u64::MAX, u64::MAX, u64::MAX, u64::MAX),
            }],
            hourly: false,
            hide_cache_read: false,
            timezone: "UTC".to_owned(),
            scope: Vec::new(),
        });
        assert_laid_out(&huge);
    }

    #[test]
    fn day_bars_follow_the_hub_zone_and_fill_the_gaps() {
        let rows = vec![
            (at(T0 + DAY + 5 * HOUR), input_only(7)),
            (at(T0 + 3 * DAY), input_only(1)),
        ];
        let bars = day_bars(rows, at(T0), at(T0 + 3 * DAY), &utc());
        assert_eq!(
            bars.iter()
                .map(|bar| bar.label.as_str())
                .collect::<Vec<_>>(),
            ["12-01", "12-02", "12-03"],
            "빈 날도 들어가고 그 다음 날 묶음은 기간 밖입니다"
        );
        assert_eq!(bars[0].counters.input, 0);
        assert_eq!(
            (bars[1].tip.as_str(), bars[1].counters.input),
            ("2026-12-02", 7)
        );
        assert_eq!(bars[2].counters.input, 0);
        // 시작이 정시가 아니어도 그 묶음부터 셉니다. 기간 전의 묶음은 세지 않고
        // 하루 미만이면 한 막대입니다.
        let partial = day_bars(
            vec![
                (at(T0), input_only(100)),
                (at(T0 + 2 * HOUR), input_only(3)),
            ],
            at(T0 + HOUR + 60),
            at(T0 + 5 * HOUR),
            &utc(),
        );
        assert_eq!(partial.len(), 1);
        assert_eq!(partial[0].counters.input, 3, "T0 묶음은 기간 전입니다");
        // 여러 날에 같은 시각의 묶음이 있어도 날짜로 합쳐집니다.
        let summed = day_bars(
            vec![(at(T0), input_only(1)), (at(T0 + HOUR), input_only(2))],
            at(T0),
            at(T0 + DAY),
            &utc(),
        );
        assert_eq!(summed.len(), 1);
        assert_eq!(summed[0].counters.input, 3);
        // 범위가 끝을 넘는 행은 무시합니다(저장소는 창 안만 돌려줍니다).
        let stray = day_bars(
            vec![(at(T0 - HOUR), input_only(100)), (at(T0), input_only(1))],
            at(T0),
            at(T0 + DAY),
            &utc(),
        );
        assert_eq!(stray[0].counters.input, 1);

        let Some(seoul) = zone("Asia/Seoul") else {
            return;
        };
        // 서울(`+09:00`)에서는 15:00Z가 다음 날 자정입니다. UTC의 12-01 16시 묶음은
        // 서울의 12-02입니다(`group=day`와 같은 규칙). 이틀의 기간은 서울에서는
        // 12-01 09시부터 12-03 08시까지라 섞인 날 셋입니다.
        let rows = vec![(at(T0 + 16 * HOUR), input_only(5))];
        let bars = day_bars(rows.clone(), at(T0), at(T0 + 2 * DAY), &seoul);
        assert_eq!(
            bars.iter()
                .map(|bar| bar.label.as_str())
                .collect::<Vec<_>>(),
            ["12-01", "12-02", "12-03"]
        );
        assert_eq!(bars[0].counters.input, 0);
        assert_eq!(
            (bars[1].tip.as_str(), bars[1].counters.input),
            ("2026-12-02", 5)
        );
        assert_eq!(bars[2].counters.input, 0);
    }

    #[test]
    fn hour_bars_label_the_hub_zone_and_mark_midnight() {
        let rows = vec![(at(T0 + HOUR), input_only(4))];
        let bars = hour_bars(rows, at(T0), at(T0 + 3 * HOUR), &utc());
        assert_eq!(bars.len(), 3);
        assert_eq!(
            bars.iter()
                .map(|bar| bar.label.as_str())
                .collect::<Vec<_>>(),
            ["12-01", "01", "02"],
            "자정은 날짜(하루가 바뀌는 자리), 그 뒤는 시각"
        );
        assert_eq!(bars[1].tip, "2026-12-01 01:00 ~ 02:00");
        assert_eq!(bars[1].counters.input, 4);
        assert_eq!(bars[2].counters.input, 0);
        // 하루를 넘는 기간에서 자정마다 날짜가 적힙니다.
        let bars = hour_bars(Vec::new(), at(T0 + 22 * HOUR), at(T0 + 26 * HOUR), &utc());
        assert_eq!(
            bars.iter()
                .map(|bar| bar.label.as_str())
                .collect::<Vec<_>>(),
            ["22", "23", "12-02", "01"]
        );
        assert_eq!(bars[2].tip, "2026-12-02 00:00 ~ 01:00");
        // 시간별 그림도 같은 렌더러로 그립니다.
        let svg = render(&Chart {
            from: at(T0),
            to: at(T0 + 24 * HOUR),
            bars: hour_bars(
                vec![(at(T0 + 9 * HOUR), parts(120_000, 2_000, 10_000, 900_000))],
                at(T0),
                at(T0 + 24 * HOUR),
                &utc(),
            ),
            hourly: true,
            hide_cache_read: false,
            timezone: "UTC".to_owned(),
            scope: vec![scope("세션", "caafa479")],
        });
        assert_laid_out(&svg);
        assert_eq!(rects(&svg, "cu-hit").len(), 24);
        assert!(
            texts(&svg, "cu-head")[0]
                .body
                .starts_with("시간별 사용량 · ")
        );
        assert_eq!(
            bar_tips(&svg)[9].lines().next(),
            Some("2026-12-01 09:00 ~ 10:00")
        );

        let Some(kolkata) = zone("Asia/Kolkata") else {
            return;
        };
        // `+05:30`: UTC 정시 묶음은 현지 30분부터 시작합니다.
        let bars = hour_bars(Vec::new(), at(T0), at(T0 + 2 * HOUR), &kolkata);
        assert_eq!(
            bars.iter()
                .map(|bar| bar.label.as_str())
                .collect::<Vec<_>>(),
            ["05:30", "06:30"]
        );
        assert_eq!(bars[0].tip, "2026-12-01 05:30 ~ 06:30");
    }

    #[test]
    fn scope_values_are_escaped_everywhere_they_are_written() {
        let hostile = "<script>alert('x')</script> <&\">`";
        let mut model = golden_model();
        model.scope = vec![
            scope("기기", hostile),
            scope("제공자", "a<b&c\"d'e>"),
            scope("모델", "<&\">"),
        ];
        let svg = render(&model);
        assert_well_formed(&svg);
        assert!(!svg.contains("<script"));
        assert!(!svg.contains("<&\">"), "the raw model name is nowhere");
        // 머리줄: 자른 글과 그 설명 둘 다 글자 참조입니다. 글이 길지 않아 잘리지
        // 않았습니다.
        let head = &tags(&svg, "text", "cu-head")[0];
        let (tip, body) = head.inner.split_once("</title>").expect("a tooltip");
        assert!(tip.contains("모델: &lt;&amp;&quot;&gt;"), "{tip}");
        assert!(
            body.contains("&lt;script&gt;alert(&apos;x&apos;)&lt;/script&gt;"),
            "{body}"
        );
        assert!(!body.contains('<'), "{body}");
        let shown = texts(&svg, "cu-head")[0].body.clone();
        assert!(shown.contains("<&\">"), "decoded back: {shown}");
        // 빈 그림에도 머리줄이 있습니다.
        model.bars.clear();
        let empty = render(&model);
        assert_well_formed(&empty);
        assert!(!empty.contains("<script"));
        assert_eq!(bodies(&empty, "cu-empty"), [EMPTY_TEXT.to_owned()]);
        assert!(
            !empty.contains("<g class=\"cu-legend\">"),
            "no legend when empty"
        );
    }

    #[test]
    fn without_anything_to_draw_the_picture_is_a_few_lines() {
        let model = Chart {
            from: at(T0),
            to: at(T0 + 3 * DAY),
            bars: day_bars(Vec::new(), at(T0), at(T0 + 3 * DAY), &utc()),
            hourly: false,
            hide_cache_read: false,
            timezone: "Asia/Seoul".to_owned(),
            scope: vec![scope("제공자", "nobody")],
        };
        assert!(model.is_empty());
        let svg = render(&model);
        assert_eq!(svg, render(&model), "deterministic");
        assert_well_formed(&svg);
        assert_eq!(viewbox(&svg).0, EMPTY_WIDTH);
        assert_eq!(
            bodies(&svg, "cu-stamp"),
            [
                "날짜·시각 기준: Asia/Seoul (허브의 시간대)",
                "기간: 2026-12-01 00:00 ~ 2026-12-04 00:00 UTC · 묶음이 없는 날짜도 빈 자리로 그렸습니다",
            ]
        );
        assert!(rects(&svg, "cu-hit").is_empty(), "no bars");
        // 좁은 그림이라 머리줄은 말줄임표로 자르고 전체는 설명에 있습니다.
        let head = &tags(&svg, "text", "cu-head")[0];
        assert!(
            head.inner.starts_with(
                "<title>날짜별 사용량 · 기간 2026-12-01 00:00 ~ 2026-12-04 00:00 UTC · 제공자: nobody</title>"
            ),
            "{}",
            head.inner
        );
        let shown = texts(&svg, "cu-head")[0].body.clone();
        assert!(shown.ends_with('…'), "{shown}");
        assert!(shown.starts_with(
            "날짜별 사용량 · 기간 2026-12-01 00:00 ~ 2026-12-04 00:00 UTC · 제공자: nob"
        ));
    }

    #[test]
    fn bar_widths_and_slots_stay_integers() {
        assert_eq!(bar_width(1), 1);
        assert_eq!(bar_width(2), 2);
        assert_eq!(bar_width(3), 3);
        assert_eq!(bar_width(4), 2);
        assert_eq!(bar_width(5), 3);
        assert_eq!(bar_width(26), 24);
        assert_eq!(bar_width(1_000), 24);
        // 칸을 나눈 조각들이 트랙을 정확히 채웁니다.
        for count in [1_usize, 2, 7, 48, 400] {
            let mut right = TRACK_LEFT;
            for index in 0..count {
                let (left, width) = slot(index, count);
                assert_eq!(left, right, "{count} bars, {index}");
                right = left + width;
            }
            assert_eq!(right, TRACK_RIGHT, "{count} bars");
        }
    }

    #[test]
    fn the_style_holds_both_themes_and_the_part_colours() {
        let svg = render(&golden_model());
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
        assert!(style.contains("@media (prefers-color-scheme:dark){.ccwus{"));
        // 부분의 색은 팔레트의 표에서 옵니다(두 테마).
        for part in PARTS {
            assert!(
                style.contains(&format!("--u-{}:{};", part.key, part.light)),
                "{}",
                part.key
            );
            assert!(
                style.contains(&format!("--u-{}:{};", part.key, part.dark)),
                "{}",
                part.key
            );
            assert!(
                style.contains(&format!(".ccwus .cu-k-{0}{{--c:var(--u-{0});}}", part.key)),
                "{}",
                part.key
            );
        }
        assert!(style.contains(".ccwus .cu-seg,.ccwus .cu-swatch{fill:var(--c);}"));
        assert!(style.contains(".ccwus .cu-hit{fill:none;pointer-events:all;}"));
        assert!(style.contains(".ccwus .cu-grid{stroke:var(--m-line);pointer-events:none;}"));
        // 글은 글자 색입니다(부분의 색으로 적지 않습니다).
        assert!(style.contains(
            ".ccwus .cu-label,.ccwus .cu-legend-label,.ccwus .cu-stamp{fill:var(--m-dim);"
        ));
        assert!(style.contains("font-family:-apple-system,\"Apple SD Gothic Neo\""));
    }
}
