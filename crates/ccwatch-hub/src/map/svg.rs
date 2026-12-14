//! 구조 맵 SVG 렌더러 (docs/tasks/m6.md §2.1): 모델 → SVG 문자열.
//!
//! [`render`]는 [`Snapshot`]을 받아 SVG 문서 하나를 만듭니다. 외부 크레이트 없이
//! 문자열로 쓰고, 시계·난수·반복 순서가 기울지 않는 모음(`HashMap` 따위)을 쓰지
//! 않아 **같은 모델에서는 언제나 같은 글**이 나옵니다(골든 파일 시험 참고).
//!
//! # 배치
//!
//! 기기마다 가로 열 하나(너비 고정)를 왼쪽부터 차례로 놓고, 열 안에 프로젝트 상자를
//! 위에서 아래로, 상자 안에 세션 카드를 줄 지어 놓습니다. 자리는 모두 정수로
//! 계산하므로 상자와 카드가 겹치지 않고 `viewBox`가 내용을 덮습니다. 높이는 가장
//! 긴 열과 범례·기준 시각 줄에 맞춥니다.
//!
//! # 글은 모두 이스케이프
//!
//! 세션 이름·프로젝트·기기 이름은 사용자와 모델이 쓴 글입니다. 글과 속성 값은
//! 모두 [`escape_into`]로 XML 이스케이프합니다. XML 1.0에 넣을 수 없는 제어 문자는
//! 브라우저가 문서 전체를 버리지 않게 빼고, 탭·줄바꿈은 글자 참조로 적습니다
//! (속성 값에서 공백으로 바뀌지 않게). 카드의 링크는 세션 id를 percent 표기로
//! 적습니다(웹 UI의 `detailHash`와 같은 규칙).
//!
//! # 색과 이름표
//!
//! 상태의 색과 한국어 이름은 [`super::palette`] 한 곳에서 옵니다. 색은 요소의 속성에
//! 직접 쓰지 않고 CSS 변수(`--m-*`)로 두어 `<style>` 안의
//! `@media (prefers-color-scheme: dark)`로 어두운 테마를 만듭니다. 클래스 이름과
//! 변수 이름에는 `cm-`·`--m-` 접두사가 있어, 웹 UI가 이 SVG를 문서 안에 넣을 때
//! 페이지의 CSS와 서로 어긋나지 않습니다.
//!
//! # 시각
//!
//! SVG 안의 시각은 UTC 고정입니다("공통" 규칙). 웹 UI가 자기 시간대로 따로
//! 보여 줍니다. 지속 시간은 `state_since`부터 기준 시각 `at`까지입니다.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fmt::Write as _;

use ccwatch_core::envelope::Timestamp;
use serde_json::Value;

use super::EdgeEndpoint;
use super::FoldedChildren;
use super::HostGroup;
use super::MapEdge;
use super::ProjectGroup;
use super::SessionCard;
use super::Snapshot;
use super::palette::DARK;
use super::palette::LIGHT;
use super::palette::Neutral;
use super::palette::STATES;
use super::palette::style;
use super::snapshot::HostStatus;
use crate::links::MatchedBy;

/// 세션이 하나도 없을 때의 안내 글입니다.
pub const EMPTY_TEXT: &str = "표시할 세션이 없습니다";

/// 뿌리 `<svg>`의 클래스입니다. 스타일 규칙은 모두 이 아래에만 적용됩니다.
const CLASS: &str = "ccwmap";

/// `unknown` 상태를 그리는 사선 무늬의 식별자입니다(2026-12-14 설계 §2).
const HATCH_ID: &str = "ccwmap-hatch";

// ---- 배치(사용자 단위, 모두 정수) ----

/// 틀과 `viewBox` 가장자리 사이입니다.
const MARGIN: i64 = 12;
/// 틀 안쪽 여백입니다.
const PAD: i64 = 14;
/// 기기 열의 너비입니다(고정).
const COLUMN: i64 = 320;
/// 기기 열 사이입니다.
const COLUMN_GAP: i64 = 18;
/// 기기 머리글의 높이입니다.
const HEADER: i64 = 30;
/// 프로젝트 상자의 안쪽 여백입니다.
const BOX_PAD: i64 = 8;
/// 프로젝트 상자 제목 줄의 높이입니다.
const BOX_TITLE: i64 = 20;
/// 프로젝트 상자 사이입니다.
const BOX_GAP: i64 = 10;
/// 세션 카드의 높이입니다.
const CARD: i64 = 52;
/// 세션 카드 사이입니다.
const CARD_GAP: i64 = 6;
/// 부모 없는 임시 실행을 묶는 작은 카드의 높이입니다(M9 3단계).
const BG_CARD: i64 = 32;
/// 맵에 없는 보낸 쪽을 묶는 글로벌 "외부" 상자의 크기입니다(M9 3단계 B).
/// 열 아래 가장자리에 놓이므로 세션 카드의 좌표는 변하지 않습니다.
const EXT_WIDTH: i64 = 180;
const EXT_HEIGHT: i64 = 28;
/// 엣지 선 굵기의 최솟값·단계·상한입니다(1건 1.5px, 건당 +0.5px, 8건 이상 5px).
const EDGE_STROKE_MIN: f64 = 1.5;
const EDGE_STROKE_STEP: f64 = 0.5;
const EDGE_STROKE_MAX_STEPS: usize = 7;
/// 엣지 화살촉의 길이와 반폭입니다.
const EDGE_HEAD_LEN: f64 = 8.0;
const EDGE_HEAD_HALF: f64 = 4.0;
/// 부모 카드 오른쪽 위 `+N` 배지의 높이와 좌우 여백입니다(M9 3단계).
const BADGE_H: i64 = 16;
const BADGE_PAD: i64 = 5;
const BADGE_GAP: i64 = 6;
/// `+N` 배지와 백그라운드 카드의 설명(`<title>`)에 적는 하위 실행 제목의 상한입니다.
const CHILD_TITLES_SHOWN: usize = 10;
/// 세션이 없는 기기의 안내 줄 높이입니다.
const NO_SESSIONS: i64 = 22;
/// 열과 범례 사이입니다.
const FOOT_GAP: i64 = 16;
/// 범례 한 줄의 높이입니다.
const LEGEND: i64 = 18;
/// 기준 시각 한 줄의 높이입니다.
const STAMP: i64 = 20;
/// 빈 상태 SVG의 크기입니다(안내 한 줄과 기준 시각).
const EMPTY_WIDTH: i64 = 480;
const EMPTY_HEIGHT: i64 = 44;

// ---- 글자 크기와 고정 자리 ----

/// 세션 이름의 글자 크기입니다.
const NAME_FONT: i64 = 13;
/// 작은 글(아이디·상태·지속·도구·범례·기준 시각)의 크기입니다.
const SMALL_FONT: i64 = 11;
/// 프로젝트 제목의 글자 크기입니다.
const PROJECT_FONT: i64 = 12;
/// 기기 이름의 글자 크기입니다.
const HOST_FONT: i64 = 14;

/// 상태 색 띠의 너비입니다.
const STRIPE: i64 = 4;
/// 카드와 틀의 글 오른쪽 여백입니다.
const CARD_PAD: i64 = 10;
/// 아이디가 쓰는 자리입니다. 아이디는 8글자까지라 넉넉히 잡았고 이름은 그
/// 오른쪽에서 시작합니다(카드마다 이름이 한 줄로 늘어섭니다).
const ID8_COL: i64 = 68;
/// 상태 이름이 쓰는 자리입니다. 가장 긴 "승인 대기"가 4em이라 넉넉히 잡았고
/// 지속·도구는 그 오른쪽에서 시작합니다.
const STATE_COL: i64 = 62;
/// 진행 중인 원격 조작 표시가 쓰는 자리입니다. 가장 긴 `resume 요청 중`(약 88px)이
/// 들어갑니다.
const PENDING_COL: i64 = 96;
/// 기기 접속 상태가 쓰는 자리입니다(`online`·`offline`, 11px 약 37px). 점은 그
/// 왼쪽에 늘 같은 자리에 옵니다.
const STATUS_COL: i64 = 52;
/// 범례의 색 조각 크기와 항목 사이입니다.
const SWATCH: i64 = 10;
const LEGEND_GAP: i64 = 22;

/// [`String`]에 적는 `write!`입니다. 문자열에 쓰는 것은 실패할 수 없어 결과를
/// 버립니다(`unwrap`을 쓰지 않습니다).
macro_rules! put {
    ($out:expr, $($arg:tt)*) => {{
        let _ = write!($out, $($arg)*);
    }};
}
// 타임라인 렌더러(`svg_timeline`)도 같은 매크로를 씁니다.
pub(super) use put;

/// 시점의 구조를 SVG로 그립니다.
///
/// 세션이 하나도 없으면 안내 한 줄짜리 SVG입니다([`EMPTY_TEXT`]). 세션이 있는
/// 기기가 하나라도 있으면 기기마다 열이 하나씩 있고, 세션이 없는 기기는 머리글과
/// "세션이 없습니다"만 그립니다.
pub fn render(snapshot: &Snapshot) -> String {
    let mut out = String::with_capacity(8 * 1024);
    let (width, height) = measure(snapshot);
    let with_edges = session_count(snapshot) > 0 && !snapshot.edges.is_empty();
    put!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" class=\"{CLASS}\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\">"
    );
    out.push_str("<title>ccwatch 세션 맵</title>");
    write_style(&mut out, with_edges);
    if session_count(snapshot) == 0 {
        write_empty(&mut out, snapshot);
    } else {
        // 사선 무늬는 상태가 있는 그림에서만 쓰므로 여기서 정의합니다.
        write_hatch(&mut out);
        write_map(&mut out, snapshot, width, height);
    }
    out.push_str("</svg>");
    out
}

/// 외부 보낸 쪽 상자를 그려야 하는지입니다.
fn has_external_edge(snapshot: &Snapshot) -> bool {
    snapshot
        .edges
        .iter()
        .any(|edge| edge.from == EdgeEndpoint::External)
}

/// 구조에 놓인 세션의 수입니다(접힌 백그라운드 묶음의 세션 포함).
fn session_count(snapshot: &Snapshot) -> usize {
    snapshot
        .hosts
        .iter()
        .map(|host| {
            let cards: usize = host
                .projects
                .iter()
                .map(|project| project.sessions.len())
                .sum();
            let background = host.background.as_ref().map_or(0, |bg| bg.total);
            cards + background
        })
        .sum()
}

/// 개수를 자리 계산에 쓰는 정수로 옮깁니다. 넘치지 않게 막습니다(자리가 어긋나는
/// 것보다 그림이 아주 커지는 쪽이 낫습니다).
fn units(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

/// 기기 열들을 담은 틀의 너비입니다.
fn frame_width(hosts: usize) -> i64 {
    let hosts = units(hosts);
    2 * (MARGIN + PAD) + hosts.saturating_mul(COLUMN) + (hosts - 1).saturating_mul(COLUMN_GAP)
}

/// 세션 `count`개가 든 프로젝트 상자의 높이입니다.
fn box_height(count: usize) -> i64 {
    let count = units(count);
    2 * BOX_PAD + BOX_TITLE + count.saturating_mul(CARD) + (count - 1).saturating_mul(CARD_GAP)
}

/// 기기 열의 내용 높이입니다(머리글 제외).
fn column_height(host: &HostGroup) -> i64 {
    let has_projects = !host.projects.is_empty();
    let has_bg = host.background.is_some();
    if !has_projects && !has_bg {
        return NO_SESSIONS;
    }
    let mut height = 0;
    if has_projects {
        height += host
            .projects
            .iter()
            .map(|project| box_height(project.sessions.len()) + BOX_GAP)
            .sum::<i64>()
            - BOX_GAP;
    }
    if has_bg {
        if has_projects {
            height += BOX_GAP;
        }
        height += BG_CARD;
    }
    height
}

/// 범례 항목들의 자리입니다: 상태 차례로 (왼쪽, 줄)과 모두 몇 줄인지.
///
/// 항목이 틀 안쪽 너비를 넘기면 다음 줄로 내려갑니다. 기기가 하나뿐인 좁은 맵에서도
/// 범례가 틀 밖으로 나가지 않게 합니다.
fn legend_layout(inner_width: i64) -> (Vec<(i64, i64)>, i64) {
    let mut places = Vec::with_capacity(STATES.len());
    let (mut x, mut row) = (0, 0);
    for state in STATES {
        let item = SWATCH + 6 + text_width(state.label, SMALL_FONT);
        if x > 0 && x + item > inner_width {
            x = 0;
            row += 1;
        }
        places.push((x, row));
        x += item + LEGEND_GAP;
    }
    let rows = row + 1;
    (places, rows)
}

/// SVG의 너비와 높이입니다. 높이는 가장 긴 열, 범례, 기준 시각 줄을 모두 담습니다.
fn measure(snapshot: &Snapshot) -> (i64, i64) {
    if session_count(snapshot) == 0 {
        return (EMPTY_WIDTH, EMPTY_HEIGHT);
    }
    let width = frame_width(snapshot.hosts.len());
    // 세션이 있으므로 기기도 있습니다.
    let tallest = snapshot.hosts.iter().map(column_height).max().unwrap_or(0);
    let (_, legend_rows) = legend_layout(width - 2 * (MARGIN + PAD));
    let stamp_lines = if !snapshot.live && snapshot.recorded_since.is_some() {
        2
    } else {
        1
    };
    let external_extra = if has_external_edge(snapshot) {
        BOX_GAP + EXT_HEIGHT
    } else {
        0
    };
    let height = MARGIN
        + PAD
        + HEADER
        + tallest
        + external_extra
        + FOOT_GAP
        + legend_rows * LEGEND
        + stamp_lines * STAMP
        + PAD
        + MARGIN;
    (width, height)
}

/// 빈 상태입니다: 안내 한 줄과 기준 시각.
fn write_empty(out: &mut String, snapshot: &Snapshot) {
    rect(
        out,
        "cm-frame",
        6,
        6,
        EMPTY_WIDTH - 12,
        EMPTY_HEIGHT - 12,
        8,
    );
    text(out, "cm-empty", 6 + PAD, 27, None, EMPTY_TEXT, None);
    text(
        out,
        "cm-stamp",
        EMPTY_WIDTH - 6 - PAD,
        27,
        Some("end"),
        &stamp_line(snapshot),
        None,
    );
}

/// 엣지를 붙일 카드·외부 상자의 바운딩 박스입니다.
#[derive(Debug, Clone, Copy)]
struct BoxRect {
    x: i64,
    y: i64,
    w: i64,
    h: i64,
}

impl BoxRect {
    const fn right(self) -> i64 {
        self.x + self.w
    }

    const fn mid_y(self) -> i64 {
        self.y + self.h / 2
    }
}

/// 틀과 기기 열들, (있으면 외부 상자와 메시지 경로 엣지), 범례, 기준 시각을 그립니다.
/// `width`·`height`은 [`measure`]의 결과입니다.
fn write_map(out: &mut String, snapshot: &Snapshot, width: i64, height: i64) {
    let left = MARGIN + PAD;
    let top = MARGIN + PAD;
    rect(
        out,
        "cm-frame",
        MARGIN,
        MARGIN,
        width - 2 * MARGIN,
        height - 2 * MARGIN,
        10,
    );
    let columns_top = top + HEADER;
    let columns_bottom = columns_top + snapshot.hosts.iter().map(column_height).max().unwrap_or(0);
    let mut anchors: BTreeMap<EdgeEndpoint, BoxRect> = BTreeMap::new();
    let collect_anchors = !snapshot.edges.is_empty();

    for (index, host) in snapshot.hosts.iter().enumerate() {
        let x = left + units(index) * (COLUMN + COLUMN_GAP);
        let dimmed = if host.status == HostStatus::Offline {
            " is-offline"
        } else {
            ""
        };
        put!(out, "<g class=\"cm-host{dimmed}\">");
        if index > 0 {
            // 열과 열 사이의 구분선입니다.
            let rule = x - COLUMN_GAP / 2;
            put!(
                out,
                "<line class=\"cm-rule\" x1=\"{rule}\" y1=\"{}\" x2=\"{rule}\" y2=\"{columns_bottom}\"/>",
                columns_top - 6,
            );
        }
        write_host_header(out, host, x, top);
        if host.projects.is_empty() && host.background.is_none() {
            text(
                out,
                "cm-empty",
                x,
                columns_top + 16,
                None,
                "세션이 없습니다",
                None,
            );
        }
        let mut y = columns_top;
        for project in &host.projects {
            write_project(
                out,
                project,
                snapshot,
                x,
                y,
                collect_anchors.then_some(&mut anchors),
            );
            y += box_height(project.sessions.len()) + BOX_GAP;
        }
        if let Some(background) = &host.background {
            write_background_card(out, background, x, y);
            if collect_anchors {
                anchors.insert(
                    EdgeEndpoint::Background {
                        host: host.host.clone(),
                    },
                    BoxRect {
                        x,
                        y,
                        w: COLUMN,
                        h: BG_CARD,
                    },
                );
            }
        }
        out.push_str("</g>");
    }

    let mut content_bottom = columns_bottom;
    if has_external_edge(snapshot) {
        let ext_y = columns_bottom + BOX_GAP;
        write_external_box(out, snapshot, left, ext_y);
        anchors.insert(
            EdgeEndpoint::External,
            BoxRect {
                x: left,
                y: ext_y,
                w: EXT_WIDTH,
                h: EXT_HEIGHT,
            },
        );
        content_bottom = ext_y + EXT_HEIGHT;
    }

    if !snapshot.edges.is_empty() {
        write_edges(out, &snapshot.edges, &anchors, width, height);
    }

    let (places, legend_rows) = legend_layout(width - 2 * (MARGIN + PAD));
    let legend_top = content_bottom + FOOT_GAP;
    out.push_str("<g class=\"cm-legend\">");
    for ((offset, row), state) in places.into_iter().zip(STATES) {
        let x = left + offset;
        let y = legend_top + row * LEGEND;
        put!(
            out,
            "<rect class=\"cm-swatch cm-s-{}\" x=\"{x}\" y=\"{}\" width=\"{SWATCH}\" height=\"{SWATCH}\" rx=\"2\"/>",
            state.key,
            y + 1,
        );
        text(
            out,
            "cm-legend-label",
            x + SWATCH + 6,
            y + 10,
            None,
            state.label,
            None,
        );
    }
    out.push_str("</g>");

    let mut stamp_y = legend_top + legend_rows * LEGEND + 14;
    text(
        out,
        "cm-stamp",
        left,
        stamp_y,
        None,
        &stamp_line(snapshot),
        None,
    );
    // 과거 시점에는 기록이 시작된 때도 적습니다. 그 전에는 세션이 아예 그려지지
    // 않으므로 그림을 읽는 데 꼭 필요합니다(§1.2).
    if !snapshot.live
        && let Some(since) = snapshot.recorded_since
    {
        stamp_y += STAMP;
        text(
            out,
            "cm-stamp",
            left,
            stamp_y,
            None,
            &format!("기록 시작: {since} (UTC)"),
            None,
        );
    }
}

/// 기기 머리글입니다: 이름과 접속 상태(점과 글). 이름이 길면 상태 자리를 비워 두고
/// 자릅니다.
fn write_host_header(out: &mut String, host: &HostGroup, x: i64, top: i64) {
    let right = x + COLUMN;
    let name = host.host.trim();
    let dot = if host.status == HostStatus::Online {
        ""
    } else {
        " is-offline"
    };
    text(
        out,
        "cm-hostname",
        x,
        top + 19,
        None,
        &fit(name, COLUMN - STATUS_COL - SWATCH - CARD_PAD, HOST_FONT),
        Some(name),
    );
    put!(
        out,
        "<circle class=\"cm-dot{dot}\" cx=\"{}\" cy=\"{}\" r=\"3.5\"/>",
        right - STATUS_COL,
        top + 14,
    );
    text(
        out,
        "cm-hostmeta",
        right,
        top + 18,
        Some("end"),
        host.status.as_str(),
        None,
    );
}

/// 프로젝트 상자와 그 안의 세션 카드들입니다.
fn write_project(
    out: &mut String,
    project: &ProjectGroup,
    snapshot: &Snapshot,
    x: i64,
    y: i64,
    mut anchors: Option<&mut BTreeMap<EdgeEndpoint, BoxRect>>,
) {
    let height = box_height(project.sessions.len());
    out.push_str("<g class=\"cm-project\">");
    // 설명에는 전체 경로와 대표 작업 디렉터리를 적습니다. 제목은 마지막 조각뿐입니다.
    let tip = match (project.project.as_deref(), project.cwd.as_deref()) {
        (Some(path), Some(cwd)) => Some(format!("{path}\n{cwd}")),
        (Some(path), None) => Some(path.to_owned()),
        (None, Some(cwd)) => Some(cwd.to_owned()),
        (None, None) => None,
    };
    if let Some(tip) = tip {
        out.push_str("<title>");
        escape_into(out, &tip);
        out.push_str("</title>");
    }
    rect(out, "cm-box", x, y, COLUMN, height, 8);
    text(
        out,
        "cm-proj",
        x + BOX_PAD + 6,
        y + BOX_PAD + 14,
        None,
        &fit(
            project_title(project.project.as_deref()),
            COLUMN - 2 * BOX_PAD - CARD_PAD,
            PROJECT_FONT,
        ),
        None,
    );
    let mut card_y = y + BOX_PAD + BOX_TITLE;
    let card_w = COLUMN - 2 * BOX_PAD;
    for session in &project.sessions {
        write_card(out, session, snapshot, x + BOX_PAD, card_y);
        if let Some(map) = anchors.as_deref_mut() {
            map.insert(
                EdgeEndpoint::Session {
                    session_id: session.session_id.clone(),
                },
                BoxRect {
                    x: x + BOX_PAD,
                    y: card_y,
                    w: card_w,
                    h: CARD,
                },
            );
        }
        card_y += CARD + CARD_GAP;
    }
    out.push_str("</g>");
}

/// 프로젝트를 모를 때 적는 글입니다(상자의 제목, 타임라인 줄 설명의 프로젝트 자리).
pub(super) const NO_PROJECT: &str = "(프로젝트 없음)";

/// 프로젝트 상자의 제목입니다: 경로의 마지막 조각. 프로젝트를 모르면 그렇게
/// 적습니다.
pub(super) fn project_title(project: Option<&str>) -> &str {
    super::project_piece(project).unwrap_or(NO_PROJECT)
}

/// 세션 카드 하나입니다.
///
/// 상태 색 띠, 아이디, 이름, 상태 이름·지속·도구를 그리고 진행 중인 원격 조작이
/// 있으면 오른쪽에 적습니다. 카드 전체는 세부 화면(`#/s/<id>`)으로 가는 링크이고
/// 설명(`<title>`)에 잘리기 전의 이름을 둡니다.
fn write_card(out: &mut String, card: &SessionCard, snapshot: &Snapshot, x: i64, y: i64) {
    let state = card.display_state;
    let style = style(state);
    let pending = pending_text(card.pending_action.as_ref());
    let name = display_name(card.name.as_deref());
    let duration = duration_text(snapshot.at, card.state_since);
    let tool = card.tool.as_deref();
    let width = COLUMN - 2 * BOX_PAD;
    let right = x + width;
    let text_x = x + STRIPE + 6;
    // 오른쪽 여백입니다. 진행 중인 조작이 있으면 둘째 줄 오른쪽 자리를 비우고,
    // 접힌 하위 실행 배지(`+N`)가 있으면 첫째 줄 오른쪽 자리를 비웁니다.
    let tail = if pending.is_some() { PENDING_COL } else { 0 };
    let badge = card.folded_children.as_ref().map(|folded| {
        let count = if folded.live > 0 {
            folded.live
        } else {
            folded.total
        };
        let label = format!("+{count}");
        let width = text_width(&label, SMALL_FONT) + 2 * BADGE_PAD;
        (folded, label, width)
    });
    let name_tail = badge
        .as_ref()
        .map_or(tail, |(_, _, width)| tail.max(*width + BADGE_GAP));
    let name_room = right - CARD_PAD - name_tail - (text_x + ID8_COL);
    let meta_room = right - CARD_PAD - tail - (text_x + STATE_COL);

    put!(
        out,
        "<a class=\"cm-link\" href=\"#/s/{}\">",
        encode_component(&card.session_id)
    );
    let mut tip = format!("{name}\n{} · {duration}{}", style.label, tool_part(tool));
    if let Some(pending) = &pending {
        tip.push('\n');
        tip.push_str(pending);
    }
    out.push_str("<title>");
    escape_into(out, &tip);
    out.push_str("</title>");
    put!(out, "<g class=\"cm-session cm-s-{}\">", style.key);
    rect(out, "cm-card", x, y, width, CARD, 6);
    rect(out, "cm-stripe", x + 1, y + 1, STRIPE, CARD - 2, 2);
    text(out, "cm-id8", text_x, y + 20, None, card.id8.as_str(), None);
    text(
        out,
        "cm-name",
        text_x + ID8_COL,
        y + 20,
        None,
        &fit(name, name_room, NAME_FONT),
        None,
    );
    if let Some((folded, label, badge_w)) = badge {
        let bx = right - CARD_PAD - badge_w;
        let by = y + 7;
        let live_cls = if folded.live > 0 { " is-live" } else { "" };
        put!(out, "<g class=\"cm-badge{live_cls}\"><title>");
        escape_into(out, &folded_tip(folded));
        out.push_str("</title>");
        rect(out, "cm-badge-box", bx, by, badge_w, BADGE_H, 8);
        text(
            out,
            "cm-badge-text",
            bx + badge_w / 2,
            by + 12,
            Some("middle"),
            &label,
            None,
        );
        out.push_str("</g>");
    }
    text(out, "cm-state", text_x, y + 38, None, style.label, None);
    text(
        out,
        "cm-meta",
        text_x + STATE_COL,
        y + 38,
        None,
        &fit(
            &format!("· {duration}{}", tool_part(tool)),
            meta_room,
            SMALL_FONT,
        ),
        None,
    );
    if let Some(pending) = &pending {
        text(
            out,
            "cm-pending",
            right - CARD_PAD,
            y + 38,
            Some("end"),
            pending,
            None,
        );
    }
    out.push_str("</g></a>");
}

/// 접힌 하위 실행(`+N` 배지·백그라운드 카드)의 설명(`<title>`)입니다.
///
/// 첫 줄에는 숫자가 살아 있는 수인지 전체 수인지 적고, 이어서 최대
/// [`CHILD_TITLES_SHOWN`]개의 하위 실행 제목을 적습니다. 더 있으면 `…외 N개`로 마칩니다.
fn folded_tip(folded: &FoldedChildren) -> String {
    let mut tip = if folded.live > 0 {
        if folded.live == folded.total {
            format!("실행 중인 하위 실행 {}개", folded.live)
        } else {
            format!(
                "실행 중인 하위 실행 {}개 (전체 {}개)",
                folded.live, folded.total
            )
        }
    } else {
        format!("하위 실행 {}개 (전체 · 모두 종료·죽음)", folded.total)
    };
    let shown = folded.titles.len().min(CHILD_TITLES_SHOWN);
    for title in &folded.titles[..shown] {
        tip.push('\n');
        tip.push_str(title);
    }
    let rest = folded.titles.len() - shown;
    if rest > 0 {
        put!(tip, "\n…외 {rest}개");
    }
    tip
}

/// 기기 열 맨 아래에 놓는 작은 "백그라운드 실행 N개" 카드입니다(M9 3단계).
fn write_background_card(out: &mut String, background: &FoldedChildren, x: i64, y: i64) {
    let label = format!("백그라운드 실행 {}개", background.total);
    let live_text = (background.live > 0).then(|| format!("{}개 실행 중", background.live));
    let live_room = live_text
        .as_deref()
        .map_or(0, |text| text_width(text, SMALL_FONT) + 8);
    let label_room = COLUMN - 2 * CARD_PAD - live_room;
    out.push_str("<g class=\"cm-bg\"><title>");
    escape_into(out, &folded_tip(background));
    out.push_str("</title>");
    rect(out, "cm-bg-card", x, y, COLUMN, BG_CARD, 6);
    text(
        out,
        "cm-bg-label",
        x + CARD_PAD,
        y + 20,
        None,
        &fit(&label, label_room, PROJECT_FONT),
        None,
    );
    if let Some(live) = live_text {
        text(
            out,
            "cm-bg-live",
            x + COLUMN - CARD_PAD,
            y + 20,
            Some("end"),
            &live,
            None,
        );
    }
    out.push_str("</g>");
}

/// 맵에 없는 보낸 쪽(외부 노드·화면 밖 세션)을 묶는 글로벌 "외부" 상자입니다(M9 3단계 B).
///
/// 열 아래 왼쪽 가장자리에 놓이므로 세션 카드의 좌표는 변하지 않습니다.
fn write_external_box(out: &mut String, snapshot: &Snapshot, x: i64, y: i64) {
    let count = snapshot.external_senders.len();
    let label = if count > 1 {
        format!("외부 ({count})")
    } else {
        "외부".to_owned()
    };
    let mut tip = if count > 0 {
        format!("외부 보낸 쪽 ({count})")
    } else {
        "외부 보낸 쪽".to_owned()
    };
    let shown = snapshot.external_senders.len().min(CHILD_TITLES_SHOWN);
    for sender in &snapshot.external_senders[..shown] {
        tip.push('\n');
        tip.push_str(sender);
    }
    let rest = snapshot.external_senders.len() - shown;
    if rest > 0 {
        put!(tip, "\n…외 {rest}개");
    }
    out.push_str("<g class=\"cm-external\"><title>");
    escape_into(out, &tip);
    out.push_str("</title>");
    rect(out, "cm-ext-box", x, y, EXT_WIDTH, EXT_HEIGHT, 6);
    text(
        out,
        "cm-ext-label",
        x + EXT_WIDTH / 2,
        y + 18,
        Some("middle"),
        &fit(&label, EXT_WIDTH - 2 * CARD_PAD, SMALL_FONT),
        None,
    );
    out.push_str("</g>");
}

/// 메시지 경로 엣지 마스크의 id입니다(그림마다 하나, 엣지가 있을 때만).
const EDGE_MASK: &str = "cm-edge-mask";

/// 메시지 경로 엣지를 전용 층(`<g class="cm-edges">`)에 그립니다(M9 3단계 B).
///
/// 층은 카드들보다 문서 뒤(위)에 놓이지만 **카드 자리를 뺀 마스크**를 씌워 카드의 글을
/// 가리지 않습니다. 곡선은 카드와 프로젝트 상자 사이의 여백과 기기 열 사이에 보이고,
/// 화살촉은 카드 가장자리에 닿은 채로 끝납니다. 마스크는 흰 바탕에 양 끝이 될 수 있는
/// 상자들(세션 카드·백그라운드 카드·외부 상자)을 검은 사각형으로 덮은 것입니다. 차례는
/// 모델이 정한 엣지 차례이고, 서로 마주 보는 두 엣지는 서로 비껴 겹치지 않습니다.
fn write_edges(
    out: &mut String,
    edges: &[MapEdge],
    anchors: &BTreeMap<EdgeEndpoint, BoxRect>,
    width: i64,
    height: i64,
) {
    put!(
        out,
        "<defs><mask id=\"{EDGE_MASK}\" maskUnits=\"userSpaceOnUse\" x=\"0\" y=\"0\" width=\"{width}\" height=\"{height}\">\
         <rect x=\"0\" y=\"0\" width=\"{width}\" height=\"{height}\" fill=\"#fff\"/>"
    );
    for rect in anchors.values() {
        put!(
            out,
            "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"6\" fill=\"#000\"/>",
            rect.x,
            rect.y,
            rect.w,
            rect.h
        );
    }
    put!(
        out,
        "</mask></defs><g class=\"cm-edges\" mask=\"url(#{EDGE_MASK})\">"
    );
    let pairs: BTreeSet<(&EdgeEndpoint, &EdgeEndpoint)> =
        edges.iter().map(|edge| (&edge.from, &edge.to)).collect();
    let frame_left = (MARGIN + 4) as f64;
    let frame_right = (width - MARGIN - 4) as f64;

    for edge in edges {
        let (Some(&from_box), Some(&to_box)) = (anchors.get(&edge.from), anchors.get(&edge.to))
        else {
            continue;
        };
        let facing = pairs.contains(&(&edge.to, &edge.from));
        let first = edge.from < edge.to;
        let geom = edge_geometry(
            &edge.from,
            from_box,
            to_box,
            EdgeStyle { facing, first },
            frame_left,
            frame_right,
        );
        let dashed = if edge.best_matched_by == MatchedBy::None {
            " is-dashed"
        } else {
            ""
        };
        let stroke = fmt_num(edge_stroke_width(edge.count));
        out.push_str("<g class=\"cm-edge");
        out.push_str(dashed);
        out.push_str("\"><title>");
        escape_into(out, &edge_tip(edge));
        put!(
            out,
            "</title><path class=\"cm-edge-hit\" d=\"{}\"/>\
             <path class=\"cm-edge-path\" d=\"{}\" stroke-width=\"{stroke}\"/>\
             <polygon class=\"cm-edge-head\" points=\"{}\"/></g>",
            geom.path,
            geom.path,
            geom.head
        );
    }
    out.push_str("</g>");
}

struct EdgeGeometry {
    path: String,
    head: String,
}

/// 서로 마주 보는 두 엣지(가는 선·오는 선)를 갈라 놓는 세로 간격의 절반입니다.
const EDGE_PAIR_OFFSET: f64 = 7.0;
/// 같은 기기 열 안의 두 카드를 이을 때 카드 가장자리에서 곡선의 꼭지까지 거리입니다.
/// 카드와 프로젝트 상자 사이(8px)와 기기 열 사이(18px)의 여백 안에 듭니다.
const EDGE_BOW: f64 = 18.0;
const EDGE_BOW_NEAR: f64 = 8.0;
const EDGE_BOW_FAR: f64 = 26.0;

/// 두 엣지의 모양 가운데 계산에 필요한 것입니다.
#[derive(Debug, Clone, Copy)]
struct EdgeStyle {
    /// 반대 방향 엣지가 있어 서로 비켜야 하는지입니다.
    facing: bool,
    /// 마주 보는 쌍에서 차례상 앞선 쪽인지입니다.
    first: bool,
}

/// 두 상자 사이의 곡선 경로와 도착 화살촉을 계산합니다.
fn edge_geometry(
    from_end: &EdgeEndpoint,
    from: BoxRect,
    to: BoxRect,
    style: EdgeStyle,
    frame_left: f64,
    frame_right: f64,
) -> EdgeGeometry {
    // 1. 외부 상자(열 아래) → 카드: 첫 기기 열의 카드면 상자 윗면에서 틀 왼쪽 여백을 따라
    //    올라가 카드 왼쪽 가장자리로 들어가고, 다른 열이면 상자 오른쪽면에서 오른쪽으로
    //    나가 카드 왼쪽 가장자리로 들어갑니다(가운데 카드에 가려진 부분은 보이지 않습니다).
    if *from_end == EdgeEndpoint::External {
        let x2 = to.x as f64;
        let y2 = to.mid_y() as f64;
        if to.x - from.x <= COLUMN {
            let x1 = from.x as f64 + 20.0;
            let y1 = from.y as f64;
            let cx = (x2 - 14.0).max(frame_left);
            return quad_edge(x1, y1, cx, (y1 + y2) / 2.0, x2, y2);
        }
        let x1 = from.right() as f64;
        let y1 = from.mid_y() as f64;
        let mx = (x1 + x2) / 2.0;
        return cubic_edge(x1, y1, mx, y1, mx, y2, x2, y2);
    }

    // 2. 같은 기기 열 안의 두 상자(세션 카드는 열 안쪽 여백만큼 안쪽, 백그라운드 카드는
    //    열 전체 너비): 카드 옆 여백으로 휘어 올라갑니다(내려갑니다). 오른쪽 여백이 넉넉하면
    //    오른쪽(맨 오른쪽 열이면 왼쪽)으로 휘고, 마주 보는 쌍은 가까운 곡선과 먼 곡선으로
    //    갈라 놓습니다.
    if (from.x - to.x).abs() <= BOX_PAD {
        let right_room = frame_right - from.right().max(to.right()) as f64;
        let left_room = from.x.min(to.x) as f64 - frame_left;
        let use_right = right_room >= left_room;
        let wanted = if !style.facing {
            EDGE_BOW
        } else if style.first {
            EDGE_BOW_NEAR
        } else {
            EDGE_BOW_FAR
        };
        let room = if use_right { right_room } else { left_room };
        let bow = wanted.min(room);
        let (x1, x2, cx) = if use_right {
            (
                from.right() as f64,
                to.right() as f64,
                from.right().max(to.right()) as f64 + bow,
            )
        } else {
            (from.x as f64, to.x as f64, from.x.min(to.x) as f64 - bow)
        };
        let y1 = from.mid_y() as f64;
        let y2 = to.mid_y() as f64;
        return quad_edge(x1, y1, cx, (y1 + y2) / 2.0, x2, y2);
    }

    // 3. 다른 기기 열 사이(기기 간 선): 마주 보는 변끼리 이어지는 S자 3차 곡선입니다.
    let left_to_right = from.x < to.x;
    let x1 = if left_to_right {
        from.right() as f64
    } else {
        from.x as f64
    };
    let x2 = if left_to_right {
        to.x as f64
    } else {
        to.right() as f64
    };
    // 마주 보는 쌍은 차례상 앞선 쪽이 7px 위로, 뒤 쪽이 7px 아래로 비켴 두 곡선을 가립니다.
    let shift = if style.facing {
        if style.first {
            -EDGE_PAIR_OFFSET
        } else {
            EDGE_PAIR_OFFSET
        }
    } else {
        0.0
    };
    let y1 = from.mid_y() as f64 + shift;
    let y2 = to.mid_y() as f64 + shift;
    let mx = (x1 + x2) / 2.0;
    cubic_edge(x1, y1, mx, y1, mx, y2, x2, y2)
}
fn quad_edge(x1: f64, y1: f64, cx: f64, cy: f64, x2: f64, y2: f64) -> EdgeGeometry {
    let (ux, uy) = unit_dir(x2 - cx, y2 - cy);
    let end_x = x2 - ux * (EDGE_HEAD_LEN * 0.6);
    let end_y = y2 - uy * (EDGE_HEAD_LEN * 0.6);
    let path = format!(
        "M{},{}Q{},{},{},{}",
        fmt_num(x1),
        fmt_num(y1),
        fmt_num(cx),
        fmt_num(cy),
        fmt_num(end_x),
        fmt_num(end_y),
    );
    EdgeGeometry {
        path,
        head: arrow_head(x2, y2, ux, uy),
    }
}

#[allow(clippy::too_many_arguments)]
fn cubic_edge(
    x1: f64,
    y1: f64,
    c1x: f64,
    c1y: f64,
    c2x: f64,
    c2y: f64,
    x2: f64,
    y2: f64,
) -> EdgeGeometry {
    let (ux, uy) = unit_dir(x2 - c2x, y2 - c2y);
    let end_x = x2 - ux * (EDGE_HEAD_LEN * 0.6);
    let end_y = y2 - uy * (EDGE_HEAD_LEN * 0.6);
    let path = format!(
        "M{},{}C{},{},{},{},{},{}",
        fmt_num(x1),
        fmt_num(y1),
        fmt_num(c1x),
        fmt_num(c1y),
        fmt_num(c2x),
        fmt_num(c2y),
        fmt_num(end_x),
        fmt_num(end_y),
    );
    EdgeGeometry {
        path,
        head: arrow_head(x2, y2, ux, uy),
    }
}

fn unit_dir(dx: f64, dy: f64) -> (f64, f64) {
    let mag = dx.hypot(dy);
    if mag < 1e-6 {
        (1.0, 0.0)
    } else {
        (dx / mag, dy / mag)
    }
}

fn arrow_head(x: f64, y: f64, ux: f64, uy: f64) -> String {
    let bx = x - ux * EDGE_HEAD_LEN;
    let by = y - uy * EDGE_HEAD_LEN;
    let lx = bx - uy * EDGE_HEAD_HALF;
    let ly = by + ux * EDGE_HEAD_HALF;
    let rx = bx + uy * EDGE_HEAD_HALF;
    let ry = by - ux * EDGE_HEAD_HALF;
    format!(
        "{},{} {},{} {},{}",
        fmt_num(x),
        fmt_num(y),
        fmt_num(lx),
        fmt_num(ly),
        fmt_num(rx),
        fmt_num(ry),
    )
}

/// 건수에 따른 엣지 선 굵기입니다(1건 1.5px, 건당 +0.5px, 상한 5px).
fn edge_stroke_width(count: usize) -> f64 {
    let steps = count.saturating_sub(1).min(EDGE_STROKE_MAX_STEPS);
    EDGE_STROKE_MIN + (steps as f64) * EDGE_STROKE_STEP
}

/// 엣지 `<title>` 설명입니다: `"보낸 → 받은 · N건 · 마지막 HH:MM"`(UTC).
fn edge_tip(edge: &MapEdge) -> String {
    let date = edge.last_ts.as_offset_datetime();
    let clock = format!("{:02}:{:02}", date.hour(), date.minute());
    let mut tip = format!(
        "{} → {} · {}건 · 마지막 {clock}",
        edge.from_label, edge.to_label, edge.count
    );
    match edge.best_matched_by {
        MatchedBy::Tool => tip.push_str("\n시각으로 짐작함"),
        MatchedBy::None => tip.push_str("\n보낸 세션을 모름"),
        MatchedBy::NameTool | MatchedBy::Name => {}
    }
    tip
}

/// 좌표를 소수 1자리까지 간결하게 적습니다(`-0` 방지, 정수면 소수점 생략).
fn fmt_num(value: f64) -> String {
    let tenths = (value * 10.0).round() as i64;
    if tenths % 10 == 0 {
        format!("{}", tenths / 10)
    } else {
        let sign = if tenths < 0 { "-" } else { "" };
        let abs = tenths.unsigned_abs();
        format!("{sign}{}.{}", abs / 10, abs % 10)
    }
}

/// 카드에 적는 이름입니다. 없거나 비어 있으면 목록과 같은 안내 글입니다. 타임라인은
/// 제목([`super::session_title`])을 따로 두어 이 글을 쓰지 않습니다.
fn display_name(name: Option<&str>) -> &str {
    name.map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("이름 없는 세션")
}

/// 둘째 줄에 이어 붙이는 도구 이름입니다(` · Bash`). 없으면 빈 글입니다.
fn tool_part(tool: Option<&str>) -> Cow<'_, str> {
    match tool.map(str::trim).filter(|tool| !tool.is_empty()) {
        Some(tool) => Cow::Owned(format!(" · {tool}")),
        None => Cow::Borrowed(""),
    }
}

/// 상태에 들어간 뒤 지난 시간입니다("12분"). 목록의 `formatAge`와 같은 단위이고
/// 하루 이상은 "N일"입니다(그림이라 "어제"라고 적지 않습니다). 시각이 거슬러 가
/// 면 0초입니다.
pub(crate) fn duration_text(at: Timestamp, since: Timestamp) -> String {
    let secs = at
        .unix_timestamp()
        .checked_sub(since.unix_timestamp())
        .unwrap_or(0)
        .max(0);
    if secs < 60 {
        format!("{secs}초")
    } else if secs < 3_600 {
        format!("{}분", secs / 60)
    } else if secs < 86_400 {
        format!("{}시간", secs / 3_600)
    } else {
        format!("{}일", secs / 86_400)
    }
}

/// 진행 중인 원격 조작의 표시 글입니다("kill 요청 중"). 끝난 조작이거나 모양을 읽을
/// 수 없으면 `None`입니다.
fn pending_text(action: Option<&Value>) -> Option<String> {
    let action = action?.as_object()?;
    let open = matches!(
        action.get("status").and_then(Value::as_str),
        Some("pending" | "delivered")
    );
    if !open {
        return None;
    }
    let kind = action
        .get("kind")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
        .unwrap_or("조작");
    Some(format!("{kind} 요청 중"))
}

/// 기준 시각 줄입니다: `기준 시각: <RFC 3339> (UTC)`.
fn stamp_line(snapshot: &Snapshot) -> String {
    format!("기준 시각: {} (UTC)", snapshot.at)
}

/// 스타일 규칙입니다. 색은 모두 [`super::palette`]에서 옵니다.
///
/// `unknown`의 사선 무늬입니다([`HATCH_ID`]). 선 색은 스타일의 `--m-unknown`에서
/// 정합니다.
fn write_hatch(out: &mut String) {
    put!(
        out,
        "<defs><pattern id=\"{HATCH_ID}\" width=\"6\" height=\"6\" patternUnits=\"userSpaceOnUse\" patternTransform=\"rotate(45)\">         <line class=\"cm-hatch\" x1=\"0\" y1=\"0\" x2=\"0\" y2=\"6\" stroke-width=\"2\"/></pattern></defs>"
    );
}

/// 글꼴은 웹 UI와 같습니다. CSS에 `<`·`&`를 쓰지 않아 `<style>` 안을 XML 글로
/// 그대로 둘 수 있습니다(이웃 선택자 `>`도 쓰지 않습니다). `with_edges`가 거짓이면
/// (`links=0` 또는 경로 없음) 엣지 규칙을 넣지 않아 기존 골든 SVG와 바이트 단위까지
/// 같습니다.
fn write_style(out: &mut String, with_edges: bool) {
    out.push_str("<style>");
    put!(out, ".{CLASS}{{color-scheme:light dark;");
    write_neutrals(out, &LIGHT);
    for state in STATES {
        put!(out, "--m-{}:{};", state.key, state.light);
    }
    out.push_str(
        "font-family:-apple-system,\"Apple SD Gothic Neo\",\"Pretendard\",\"Noto Sans KR\",\"Malgun Gothic\",system-ui,sans-serif;}",
    );
    put!(out, "@media (prefers-color-scheme:dark){{.{CLASS}{{");
    write_neutrals(out, &DARK);
    for state in STATES {
        put!(out, "--m-{}:{};", state.key, state.dark);
    }
    out.push_str("}}");
    // 상태의 색은 `--c` 한 이름으로 쓰고 상태 클래스가 그 값을 정합니다.
    for state in STATES {
        put!(out, ".{CLASS} .cm-s-{0}{{--c:var(--m-{0});}}", state.key);
    }
    // `unknown`은 채우기 색을 쓰지 않습니다(2026-12-14 설계 §2). 투명한 바탕의 사선
    // 무늬에 얇은 테두리만 둡니다. 색 조각(범례)도 같은 무늬입니다.
    put!(
        out,
        ".{CLASS} .cm-s-unknown .cm-stripe,         .{CLASS} rect.cm-swatch.cm-s-unknown{{fill:url(#{HATCH_ID});stroke:var(--m-unknown);stroke-width:.5;         }}.{CLASS} .cm-hatch{{stroke:var(--m-unknown);}}"
    );
    put!(
        out,
        ".{CLASS} text{{fill:var(--m-text);\
         }}.{CLASS} .cm-frame,\
         .{CLASS} .cm-box,\
         .{CLASS} .cm-card{{stroke:var(--m-line);\
         }}.{CLASS} .cm-frame{{fill:var(--m-frame);\
         }}.{CLASS} .cm-box{{fill:var(--m-card);\
         }}.{CLASS} .cm-card{{fill:var(--m-frame);\
         }}.{CLASS} .cm-stripe,\
         .{CLASS} .cm-swatch{{fill:var(--c);\
         }}.{CLASS} .cm-rule{{stroke:var(--m-line);\
         }}.{CLASS} .cm-dot{{fill:var(--m-focus);\
         }}.{CLASS} .cm-dot.is-offline{{fill:var(--m-dim);\
         }}.{CLASS} .cm-host.is-offline{{opacity:.55;\
         }}.{CLASS} .cm-link{{cursor:pointer;\
         }}.{CLASS} .cm-link:hover .cm-name,\
         .{CLASS} .cm-link:focus-visible .cm-name{{text-decoration:underline;\
         }}.{CLASS} .cm-s-needs_approval .cm-card{{stroke:var(--c);stroke-width:2.5;\
         }}.{CLASS} .cm-id8,\
         .{CLASS} .cm-hostmeta,\
         .{CLASS} .cm-legend-label,\
         .{CLASS} .cm-meta,\
         .{CLASS} .cm-stamp{{fill:var(--m-dim);\
         }}.{CLASS} .cm-hostname{{font-size:{HOST_FONT}px;font-weight:650;\
         }}.{CLASS} .cm-proj{{font-size:{PROJECT_FONT}px;font-weight:600;fill:var(--m-dim);\
         }}.{CLASS} .cm-name{{font-size:{NAME_FONT}px;font-weight:600;\
         }}.{CLASS} .cm-id8,\
         .{CLASS} .cm-hostmeta,\
         .{CLASS} .cm-state,\
         .{CLASS} .cm-meta,\
         .{CLASS} .cm-pending,\
         .{CLASS} .cm-legend-label,\
         .{CLASS} .cm-stamp{{font-size:{SMALL_FONT}px;\
         }}.{CLASS} .cm-state{{fill:var(--c);font-weight:600;\
         }}.{CLASS} .cm-s-ended .cm-name,\
         .{CLASS} .cm-s-ended .cm-state{{fill:var(--m-dim);\
         }}.{CLASS} .cm-pending{{fill:var(--m-needs_approval);font-weight:600;\
         }}.{CLASS} .cm-badge-box{{fill:var(--m-card);stroke:var(--m-line);\
         }}.{CLASS} .cm-badge.is-live .cm-badge-box{{stroke:var(--m-working);\
         }}.{CLASS} .cm-badge-text{{font-size:{SMALL_FONT}px;font-weight:600;fill:var(--m-dim);\
         }}.{CLASS} .cm-badge.is-live .cm-badge-text{{fill:var(--m-working);\
         }}.{CLASS} .cm-bg-card{{fill:var(--m-card);stroke:var(--m-line);stroke-dasharray:4 3;\
         }}.{CLASS} .cm-bg-label{{font-size:{PROJECT_FONT}px;font-weight:600;fill:var(--m-dim);\
         }}.{CLASS} .cm-bg-live{{font-size:{SMALL_FONT}px;font-weight:600;fill:var(--m-working);\
         }}.{CLASS} .cm-empty{{font-size:{NAME_FONT}px;fill:var(--m-dim);\
         }}.{CLASS} .cm-stamp{{fill:var(--m-dim);}}"
    );
    if with_edges {
        put!(
            out,
            ".{CLASS} .cm-ext-box{{fill:var(--m-card);stroke:var(--m-line);stroke-dasharray:4 3;\
             }}.{CLASS} .cm-ext-label{{font-size:{SMALL_FONT}px;font-weight:600;fill:var(--m-dim);\
             }}.{CLASS} .cm-edge-hit{{fill:none;stroke:transparent;stroke-width:12;pointer-events:stroke;\
             }}.{CLASS} .cm-edge-path{{fill:none;stroke:var(--m-waiting_input);stroke-linecap:round;opacity:.8;\
             }}.{CLASS} .cm-edge-head{{fill:var(--m-waiting_input);opacity:.85;\
             }}.{CLASS} .cm-edge.is-dashed .cm-edge-path{{stroke:var(--m-dim);stroke-dasharray:5 4;\
             }}.{CLASS} .cm-edge.is-dashed .cm-edge-head{{fill:var(--m-dim);\
             }}.{CLASS} .cm-edge:hover .cm-edge-path,\
             .{CLASS} .cm-edge:hover .cm-edge-head{{opacity:1;}}"
        );
    }
    out.push_str("</style>");
}

/// 바탕색 변수들입니다(`--m-frame` 따위). 타임라인 렌더러도 같은 여섯을 씁니다.
pub(super) fn write_neutrals(out: &mut String, neutral: &Neutral) {
    put!(
        out,
        "--m-frame:{};--m-card:{};--m-line:{};--m-text:{};--m-dim:{};--m-focus:{};",
        neutral.frame,
        neutral.card,
        neutral.line,
        neutral.text,
        neutral.dim,
        neutral.focus,
    );
}

/// percent 표기입니다. 웹 UI의 `encodeURIComponent`와 같은 글자를 그대로 둡니다
/// (`A-Z a-z 0-9 - _ . ! ~ * ' ( )`). 그 밖의 바이트는 `%XX`(대문자)입니다. 링크의
/// 조각에 `/`·`?`·`#`·`%`가 들어 있어도 세부 화면 주소가 하나로 읽힙니다.
pub(super) fn encode_component(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => out.push(char::from(byte)),
            other => {
                out.push('%');
                // `other`는 바이트라 두 자리 안에 듭니다.
                let high = usize::from(other >> 4);
                let low = usize::from(other & 0x0f);
                out.push(char::from(HEX[high]));
                out.push(char::from(HEX[low]));
            }
        }
    }
    out
}

/// XML 이스케이프입니다. `&`·`<`·`>`·따옴표는 글자 참조로, 탭·줄바꿈은 속성 값에서
/// 공백으로 바뀌지 않게 숫자 참조로 적습니다. XML 1.0에 넣을 수 없는 제어 문자는
/// 뺍니다(남기면 브라우저가 문서 전체를 읽지 못합니다).
pub(super) fn escape_into(out: &mut String, text: &str) {
    for unit in text.chars() {
        match unit {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            unit if is_xml_char(unit) => out.push(unit),
            _ => {}
        }
    }
}

/// XML 1.0 문서에 들어갈 수 있는 글자인지입니다. 탭·줄바꿈·쉼표 자리 바꿈과 제어
/// 문자, `U+FFFE`·`U+FFFF`는 따로 다루거나 뺍니다.
const fn is_xml_char(unit: char) -> bool {
    matches!(
        unit,
        '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}'
    )
}

/// 글의 추정 너비입니다. 글꼴을 알 수 없어 넉넉히 잡습니다: U+2000 위(한글·한자·
/// 활자 기호)는 1em, 그 밖은 0.62em입니다. 배치 시험 하네스(`tests/ui/layout.js`)의
/// 규칙보다 조금 넉넉해 실제 글꼴이 약간 더 넓어도 카드를 넘지 않습니다.
pub(super) fn text_width(text: &str, font: i64) -> i64 {
    text.chars().map(|unit| char_width(unit, font)).sum()
}

/// 글자 하나의 추정 너비입니다([`text_width`]). XML에 넣을 수 없어 그림에서 빠지는
/// 글자는 자리를 차지하지 않습니다(세지 않으면 글을 너무 일찍 자릅니다).
fn char_width(unit: char, font: i64) -> i64 {
    if !is_xml_char(unit) {
        0
    } else if unit as u32 >= 0x2000 {
        font
    } else {
        font * 62 / 100
    }
}

/// 글을 추정 너비가 `max`를 넘지 않게 자릅니다. 넘지 않으면 그대로, 넘으면
/// 말줄임표(`…`)를 붙입니다.
///
/// 자르는 단위는 글자(`char`)라 조합 글자나 이모지 묶음이 나뉠 수 있습니다. 전체
/// 글은 카드의 설명(`<title>`)에 있습니다.
pub(super) fn fit<'a>(text: &'a str, max: i64, font: i64) -> Cow<'a, str> {
    if text_width(text, font) <= max {
        return Cow::Borrowed(text);
    }
    // 말줄임표 자리를 먼저 뺍니다.
    let room = (max - char_width('…', font)).max(0);
    let mut used = 0;
    let mut end = 0;
    for unit in text.chars() {
        used += char_width(unit, font);
        if used > room {
            break;
        }
        end += unit.len_utf8();
    }
    let mut cut = text[..end].trim_end().to_owned();
    cut.push('…');
    Cow::Owned(cut)
}

/// `<rect>` 하나입니다. `class`는 이 모듈의 상수 글자라 이스케이프하지 않습니다.
fn rect(out: &mut String, class: &str, x: i64, y: i64, width: i64, height: i64, rx: i64) {
    put!(
        out,
        "<rect class=\"{class}\" x=\"{x}\" y=\"{y}\" width=\"{width}\" height=\"{height}\" rx=\"{rx}\"/>"
    );
}

/// 한 줄 글입니다. `x`·`y`는 글의 시작점(왼쪽, 기준선)이고 `anchor`는
/// `text-anchor`(`Some("end")`)입니다. `tip`이 있으면 글 위에 올려 두면 보이는
/// 설명(`<title>`)을 답니다. `body`와 `tip`은 이스케이프하기 전의 글입니다.
/// `class`·`anchor`는 이 모듈의 상수 글자입니다.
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ccwatch_core::state::DisplayState;
    use serde_json::json;

    use super::*;
    // 그림을 읽는 도구들은 타임라인 렌더러의 시험과 같이 씁니다.
    use super::super::svg_test::Rect;
    use super::super::svg_test::Tag;
    use super::super::svg_test::assert_well_formed;
    use super::super::svg_test::bodies;
    use super::super::svg_test::decode;
    use super::super::svg_test::rects;
    use super::super::svg_test::tags;
    use super::super::svg_test::texts;
    use super::super::svg_test::viewbox;

    /// 기준 시각(초)입니다: 2023-11-14T22:13:20Z. 시각은 모두 `T0 + n초`입니다.
    const T0: i64 = 1_700_000_000;
    /// [`T0`]의 표기입니다([`Timestamp`]은 밀리초 세 자리까지 적습니다).
    const T0_TEXT: &str = "2023-11-14T22:13:20.000Z";
    /// 그림에서 차례로 `index`번째 엣지 화살촉의 꼭짓점 목록입니다(`points`). 값에 공백이
    /// 들어 있어 [`tags`]로는 읽지 못하므로 글에서 직접 찾습니다.
    fn edge_head(svg: &str, index: usize) -> &str {
        let needle = "<polygon class=\"cm-edge-head\" points=\"";
        let mut rest = svg;
        for _ in 0..=index {
            rest = &rest[rest.find(needle).expect("an edge head") + needle.len()..];
        }
        &rest[..rest.find("\"").expect("the attribute ends")]
    }

    /// 골든 파일의 경로입니다(`links=0`·경로 없음).
    const GOLDEN_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/map.svg");
    /// 메시지 경로 엣지가 든 새 골든 파일의 경로입니다(M9 3단계 B).
    const GOLDEN_EDGES_PATH: &str =
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/map_edges.svg");

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid")
    }

    /// 카드 하나입니다. `since`는 `T0`부터의 초입니다.
    fn card(
        id: &str,
        state: DisplayState,
        since: i64,
        tool: Option<&str>,
        name: Option<&str>,
        pending: Option<Value>,
    ) -> SessionCard {
        SessionCard {
            session_id: id.to_owned(),
            id8: super::super::id8(id),
            name: name.map(str::to_owned),
            display_state: state,
            state_since: at(T0 + since),
            tool: tool.map(str::to_owned),
            pending_action: pending,
            folded_children: None,
        }
    }

    fn project(name: Option<&str>, cwd: Option<&str>, sessions: Vec<SessionCard>) -> ProjectGroup {
        ProjectGroup {
            project: name.map(str::to_owned),
            cwd: cwd.map(str::to_owned),
            sessions,
        }
    }

    fn host(name: &str, status: HostStatus, projects: Vec<ProjectGroup>) -> HostGroup {
        HostGroup {
            host: name.to_owned(),
            status,
            projects,
            background: None,
        }
    }

    /// `at = T0`, 기록 시작은 하루 전인 구조입니다.
    fn snapshot(live: bool, hosts: Vec<HostGroup>) -> Snapshot {
        Snapshot {
            at: at(T0),
            server_time: at(T0 + 3_600),
            recorded_since: Some(at(T0 - 86_400)),
            live,
            hosts,
            edges: Vec::new(),
            external_senders: Vec::new(),
        }
    }

    /// 골든 파일의 모델입니다. 기기 셋(끊긴 기기, 세션 없는 기기 포함), 프로젝트
    /// 여럿, 아홉 상태, 특수 문자가 든 이름, 진행 중인 조작, 이름 없는 세션을 모두
    /// 담습니다. 과거 시점입니다(기록 시작 줄이 그려집니다).
    fn golden_model() -> Snapshot {
        let pending = json!({
            "action_id": "0f0f0f0f-1111-4222-8333-444444444444",
            "kind": "kill",
            "status": "pending",
        });
        let mac_c = vec![project(
            Some("~/working/sandbox/play"),
            Some("/Users/alice/working/sandbox/play"),
            vec![card(
                "11111111-aaaa-4bbb-8ccc-000000000001",
                DisplayState::Unknown,
                -3_600,
                None,
                Some("mac-c에서 돌던 세션"),
                None,
            )],
        )];
        let long = "아주 긴 세션 이름입니다. 말줄임표가 붙어야 합니다. 아주 긴 세션 이름입니다.";
        let mac_b = vec![
            project(
                Some("~/working/apps/project-a"),
                Some("/Users/alice/working/apps/project-a"),
                vec![
                    card(
                        "caafa479-2eb5-46ea-a355-7cb7625fe2e2",
                        DisplayState::NeedsApproval,
                        -720,
                        None,
                        Some("빌드 <실패> & \"수정\""),
                        None,
                    ),
                    {
                        let mut parent = card(
                            "0f0f0f0f-1111-4222-8333-444444444444",
                            DisplayState::Working,
                            -60,
                            Some("Bash"),
                            Some("배포 스크립트 수정"),
                            Some(pending),
                        );
                        parent.folded_children = Some(FoldedChildren {
                            total: 3,
                            live: 1,
                            titles: vec![
                                "하위 빌드 확인".to_owned(),
                                "단위 시험 실행".to_owned(),
                                "project-a · h0000003".to_owned(),
                            ],
                        });
                        parent
                    },
                    card(
                        "deadbeef-0000-0000-0000-000000000001",
                        DisplayState::Idle,
                        -180_000,
                        Some("Read"),
                        Some("\"quoted\" & 'name'"),
                        None,
                    ),
                    card(
                        "a0000000-0000-0000-0000-000000000002",
                        DisplayState::Working,
                        -259_205,
                        None,
                        None,
                        None,
                    ),
                ],
            ),
            project(
                Some("~/working/tools/ccwatch/"),
                None,
                vec![card(
                    "b0000000-0000-0000-0000-000000000003",
                    DisplayState::Errored,
                    -59,
                    Some("TodoWrite"),
                    Some("<script>alert('x')</script>"),
                    None,
                )],
            ),
            project(
                None,
                Some("/Users/alice"),
                vec![card(
                    "c0000000-0000-0000-0000-000000000004",
                    DisplayState::WaitingInput,
                    0,
                    None,
                    None,
                    None,
                )],
            ),
            project(
                Some("tmp"),
                None,
                vec![
                    card(
                        "d0000000-0000-0000-0000-000000000005",
                        DisplayState::Starting,
                        -3,
                        None,
                        Some(long),
                        None,
                    ),
                    card(
                        "e0000000-0000-0000-0000-000000000006",
                        DisplayState::Dead,
                        -7_200,
                        None,
                        None,
                        None,
                    ),
                    card(
                        "f0000000-0000-0000-0000-000000000007",
                        DisplayState::Ended,
                        -90_000,
                        None,
                        None,
                        None,
                    ),
                ],
            ),
        ];
        let mut mac_b_host = host("mac-b", HostStatus::Online, mac_b);
        mac_b_host.background = Some(FoldedChildren {
            total: 2,
            live: 1,
            titles: vec![
                "임시 정리 작업".to_owned(),
                "cron-check · bg000002".to_owned(),
            ],
        });
        snapshot(
            false,
            vec![
                host("mac-c", HostStatus::Offline, mac_c),
                mac_b_host,
                host("linux-a", HostStatus::Online, Vec::new()),
            ],
        )
    }

    /// 배치의 규칙을 봅니다(모델을 모르고 그림만 봅니다): 틀은 `viewBox` 안에 있고
    /// 모든 상자·카드·범례·글은 틀 안에 있으며 서로 겹치지 않습니다.
    fn assert_laid_out(svg: &str) {
        let (width, height) = viewbox(svg);
        assert!(
            svg.contains(&format!(
                "width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\">"
            )),
            "the root carries its size"
        );
        let frame = rects(svg, "cm-frame");
        assert_eq!(frame.len(), 1, "one frame");
        let frame = frame[0];
        assert_eq!(
            (frame.x, frame.y, frame.right(), frame.bottom()),
            (MARGIN, MARGIN, width - MARGIN, height - MARGIN),
            "the frame fills the viewBox less the margin"
        );

        let boxes = rects(svg, "cm-box");
        let cards = rects(svg, "cm-card");
        let links = tags(svg, "a", "cm-link");
        assert_eq!(cards.len(), links.len(), "every card is wrapped in a link");
        assert_eq!(
            rects(svg, "cm-stripe").len(),
            cards.len(),
            "a stripe per card"
        );
        let mut columns: BTreeMap<i64, Vec<Rect>> = BTreeMap::new();
        for (index, item) in boxes.iter().enumerate() {
            assert!(
                frame.contains(item),
                "box {index} leaves the frame: {item:?}"
            );
            assert_eq!(item.width, COLUMN);
            assert!(
                boxes
                    .iter()
                    .skip(index + 1)
                    .all(|that| !item.overlaps(that)),
                "box {index} overlaps another"
            );
            columns.entry(item.x).or_default().push(*item);
        }
        // 한 열의 상자는 위에서 아래로 일정한 간격으로, 열은 일정한 너비로 떨어져
        // 있습니다.
        let lefts: Vec<i64> = columns.keys().copied().collect();
        for pair in lefts.windows(2) {
            assert_eq!(pair[1] - pair[0], COLUMN + COLUMN_GAP, "columns");
        }
        for (x, mut column) in columns {
            column.sort_by_key(|item| item.y);
            assert_eq!(
                column[0].y,
                frame.y + PAD + HEADER,
                "boxes start under the header"
            );
            for pair in column.windows(2) {
                assert_eq!(
                    pair[1].y,
                    pair[0].bottom() + BOX_GAP,
                    "boxes in the column at {x}"
                );
            }
        }
        for (index, card) in cards.iter().enumerate() {
            assert!(frame.contains(card), "card {index} leaves the frame");
            assert_eq!((card.width, card.height), (COLUMN - 2 * BOX_PAD, CARD));
            assert_eq!(
                boxes.iter().filter(|item| item.contains(card)).count(),
                1,
                "card {index} is in exactly one box"
            );
            assert!(
                cards
                    .iter()
                    .skip(index + 1)
                    .all(|that| !card.overlaps(that)),
                "card {index} overlaps another"
            );
        }

        // 백그라운드 실행 카드는 기기 열 안에 있고 프로젝트 상자와 겹치지 않습니다.
        let bg_cards = rects(svg, "cm-bg-card");
        for (index, bg) in bg_cards.iter().enumerate() {
            assert!(frame.contains(bg), "bg card {index} leaves the frame");
            assert_eq!((bg.width, bg.height), (COLUMN, BG_CARD));
            assert!(
                boxes.iter().all(|item| !bg.overlaps(item)),
                "bg card {index} overlaps a project box"
            );
            assert!(
                bg_cards
                    .iter()
                    .skip(index + 1)
                    .all(|that| !bg.overlaps(that)),
                "bg card {index} overlaps another bg card"
            );
        }
        // `+N` 배지는 자기 카드 안에 있고 이름과 겹치지 않습니다.
        for badge in rects(svg, "cm-badge-box") {
            assert!(frame.contains(&badge), "badge leaves the frame: {badge:?}");
            assert_eq!(
                cards.iter().filter(|card| card.contains(&badge)).count(),
                1,
                "badge sits inside exactly one card: {badge:?}"
            );
        }

        // 외부 보낸 쪽 상자는 열 아래 틀 안에 있고 상자·백그라운드 카드와 겹치지 않습니다.
        let ext_boxes = rects(svg, "cm-ext-box");
        for ext in &ext_boxes {
            assert!(frame.contains(ext), "ext box leaves the frame: {ext:?}");
            assert_eq!((ext.width, ext.height), (EXT_WIDTH, EXT_HEIGHT));
            assert!(
                boxes
                    .iter()
                    .chain(bg_cards.iter())
                    .all(|item| !ext.overlaps(item)),
                "ext box overlaps a column item"
            );
        }

        // 범례는 열(및 외부 상자) 아래에 있고 항목끼리 겹치지 않습니다.
        let lowest = boxes
            .iter()
            .chain(bg_cards.iter())
            .chain(ext_boxes.iter())
            .map(Rect::bottom)
            .max()
            .unwrap_or(frame.y);
        let mut swatches = Vec::new();
        for state in STATES {
            swatches.extend(rects(svg, &format!("cm-swatch cm-s-{}", state.key)));
        }
        assert_eq!(swatches.len(), STATES.len(), "a swatch per state");
        for (index, item) in swatches.iter().enumerate() {
            assert!(frame.contains(item), "swatch {index} leaves the frame");
            assert!(
                item.y >= lowest + FOOT_GAP,
                "the legend is below the columns"
            );
            assert!(
                swatches
                    .iter()
                    .skip(index + 1)
                    .all(|that| !item.overlaps(that)),
                "legend items overlap"
            );
        }

        // 글은 틀 안에서 시작하거나(왼쪽 정렬) 틀 안에서 끝납니다(오른쪽 정렬).
        for class in [
            "cm-hostname",
            "cm-hostmeta",
            "cm-proj",
            "cm-empty",
            "cm-id8",
            "cm-name",
            "cm-state",
            "cm-meta",
            "cm-pending",
            "cm-legend-label",
            "cm-stamp",
        ] {
            for item in texts(svg, class) {
                assert!(
                    item.y > frame.y && item.y < frame.bottom(),
                    "{class} at y {} leaves the frame",
                    item.y
                );
                if item.end_anchored {
                    assert!(
                        item.x <= frame.right() - PAD,
                        "{class} ends inside the frame"
                    );
                } else {
                    assert!(item.x >= frame.x + PAD, "{class} starts inside the frame");
                }
            }
        }
        // 카드의 이름과 둘째 줄은 추정 너비로 카드 안에 들어갑니다. 진행 중인 조작이
        // 있으면 그 자리를 비워 둡니다.
        let pending = texts(svg, "cm-pending");
        for card in &cards {
            let text_x = card.x + STRIPE + 6;
            let marked = pending
                .iter()
                .any(|item| (item.x, item.y) == (card.right() - CARD_PAD, card.y + 38));
            let tail = if marked { PENDING_COL } else { 0 };
            let name = texts(svg, "cm-name")
                .into_iter()
                .find(|item| (item.x, item.y) == (text_x + ID8_COL, card.y + 20))
                .expect("a name on the card");
            assert!(
                name.x + text_width(&name.body, NAME_FONT) <= card.right() - CARD_PAD - tail,
                "the name leaves the card: {:?}",
                name.body
            );
            let meta = texts(svg, "cm-meta")
                .into_iter()
                .find(|item| (item.x, item.y) == (text_x + STATE_COL, card.y + 38))
                .expect("a second line on the card");
            assert!(
                meta.x + text_width(&meta.body, SMALL_FONT) <= card.right() - CARD_PAD - tail,
                "the second line leaves the card: {:?}",
                meta.body
            );
        }
        // 기준 시각은 맨 아래 줄입니다.
        let stamp = texts(svg, "cm-stamp");
        assert!(stamp.last().is_some_and(|item| item.y < frame.bottom()));
        assert!(
            stamp.iter().all(|item| item.y >= lowest + FOOT_GAP),
            "the moment is below the columns"
        );
    }

    /// `<style>` 안의 글입니다.
    fn style_of(svg: &str) -> String {
        let (_, rest) = svg.split_once("<style>").expect("a style");
        let (style, _) = rest.split_once("</style>").expect("the style ends");
        assert!(
            !style.contains('<') && !style.contains('>') && !style.contains('&'),
            "the CSS is plain XML text"
        );
        style.to_owned()
    }

    /// 스타일의 (밝은 테마 변수, 어두운 테마 변수)입니다. 어두운 쪽은
    /// `@media (prefers-color-scheme: dark)` 칸에 있습니다.
    fn theme_variables(svg: &str) -> (String, String) {
        let style = style_of(svg);
        let (light, rest) = style
            .split_once("@media (prefers-color-scheme:dark){.ccwmap{")
            .expect("a dark block");
        let (dark, _) = rest.split_once("}}").expect("the dark block ends");
        (light.to_owned(), dark.to_owned())
    }

    /// 링크의 설명(`<title>`)을 되돌린 글입니다.
    fn link_tip(link: &Tag<'_>) -> String {
        let rest = link.inner.trim_start_matches("<title>");
        let (tip, _) = rest.split_once("</title>").expect("the link has a tooltip");
        decode(tip)
    }

    #[test]
    fn the_same_model_gives_the_same_text_and_matches_the_golden_file() {
        let model = golden_model();
        let svg = render(&model);
        assert_eq!(svg, render(&model), "the renderer is deterministic");
        assert_well_formed(&svg);
        // 그림을 일부러 바꿨다면 `CCWATCH_UPDATE_GOLDEN=1`로 다시 쓰고 차이를 읽습니다.
        if std::env::var_os("CCWATCH_UPDATE_GOLDEN").is_some() {
            std::fs::write(GOLDEN_PATH, format!("{svg}\n")).expect("write the golden file");
            return;
        }
        let golden = include_str!("../../tests/golden/map.svg");
        assert_eq!(
            svg,
            golden.trim_end(),
            "the golden file is stale; render it again with \
             `CCWATCH_UPDATE_GOLDEN=1 cargo test -p ccwatch-hub map::svg` and read the difference"
        );
    }

    #[test]
    fn the_golden_picture_is_laid_out_inside_its_viewbox() {
        let svg = render(&golden_model());
        assert_laid_out(&svg);
        // 기기 셋: 여백과 틀 안쪽, 열 셋, 열 사이 둘.
        assert_eq!(
            viewbox(&svg).0,
            2 * (MARGIN + PAD) + 3 * COLUMN + 2 * COLUMN_GAP
        );
        assert_eq!(rects(&svg, "cm-box").len(), 5);
        assert_eq!(rects(&svg, "cm-card").len(), 10);
        assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\" class=\"ccwmap\" "));
        assert!(svg.ends_with("</svg>"));
        assert!(
            svg.contains("<title>ccwatch 세션 맵</title><style>"),
            "the title comes first"
        );
    }

    #[test]
    fn a_single_session_fits_in_one_small_column() {
        let svg = render(&snapshot(
            true,
            vec![host(
                "mac-b",
                HostStatus::Online,
                vec![project(
                    Some("~/working/tools/ccwatch"),
                    Some("/Users/alice/working/tools/ccwatch"),
                    vec![card(
                        "caafa479-2eb5-46ea-a355-7cb7625fe2e2",
                        DisplayState::NeedsApproval,
                        -12,
                        Some("Edit"),
                        Some("빌드"),
                        None,
                    )],
                )],
            )],
        ));
        assert_laid_out(&svg);
        let (width, height) = viewbox(&svg);
        assert_eq!(width, 2 * (MARGIN + PAD) + COLUMN);
        // 머리글, 상자 하나(카드 하나), 범례 두 줄, 기준 시각 한 줄입니다.
        assert_eq!(
            height,
            2 * (MARGIN + PAD) + HEADER + box_height(1) + FOOT_GAP + 2 * LEGEND + STAMP
        );
        assert_eq!(bodies(&svg, "cm-proj"), ["ccwatch"]);
        assert_eq!(bodies(&svg, "cm-name"), ["빌드"]);
        assert_eq!(bodies(&svg, "cm-state"), ["승인 대기"]);
        assert_eq!(bodies(&svg, "cm-meta"), ["· 12초 · Edit"]);
        assert_eq!(bodies(&svg, "cm-id8"), ["caafa479"]);
        assert_eq!(
            link_tip(&tags(&svg, "a", "cm-link")[0]),
            "빌드\n승인 대기 · 12초 · Edit"
        );
    }

    #[test]
    fn user_text_is_escaped_everywhere() {
        let svg = render(&golden_model());
        assert_well_formed(&svg);
        // 이름에 든 `<script>`·`&`·따옴표는 글자 참조입니다. 브라우저에서 실행되거나
        // 요소가 될 수 없습니다.
        assert!(!svg.contains("<script"));
        assert!(
            svg.contains("&lt;script&gt;alert(&apos;x&apos;)&lt;/script&gt;"),
            "{svg:?}"
        );
        let names = bodies(&svg, "cm-name");
        assert!(names.contains(&"빌드 <실패> & \"수정\"".to_owned()));
        assert!(names.contains(&"\"quoted\" & 'name'".to_owned()));
        assert!(names.contains(&"<script>alert('x')</script>".to_owned()));
        // 링크의 설명에는 잘리기 전의 이름이 그대로 있습니다.
        let tips: Vec<String> = tags(&svg, "a", "cm-link").iter().map(link_tip).collect();
        assert!(
            tips.contains(&"<script>alert('x')</script>\n오류 · 59초 · TodoWrite".to_owned()),
            "{tips:?}"
        );

        // 기기 이름·프로젝트·작업 디렉터리도 사용자와 모델이 쓴 글입니다. 기기 이름은
        // 앞뒤 공백을 다듬어 적습니다.
        let host_name = " a<b&c\"d'e>\t ";
        let svg = render(&snapshot(
            false,
            vec![host(
                host_name,
                HostStatus::Online,
                vec![project(
                    Some("x/y<z&w>"),
                    Some("/p<q>&r\"s"),
                    vec![card(
                        "id-000000",
                        DisplayState::Working,
                        -60,
                        None,
                        None,
                        None,
                    )],
                )],
            )],
        ));
        assert_well_formed(&svg);
        let hostname = &tags(&svg, "text", "cm-hostname")[0];
        assert_eq!(
            hostname.inner,
            "<title>a&lt;b&amp;c&quot;d&apos;e&gt;</title>a&lt;b&amp;c&quot;d&apos;e&gt;",
            "the tooltip keeps the whole name"
        );
        assert_eq!(bodies(&svg, "cm-hostname"), ["a<b&c\"d'e>"]);
        assert_eq!(bodies(&svg, "cm-proj"), ["y<z&w>"]);
        assert!(
            svg.contains(
                "<title>x/y&lt;z&amp;w&gt;&#10;/p&lt;q&gt;&amp;r&quot;s</title><rect class=\"cm-box\""
            ),
            "the project tooltip carries the full path and the working directory"
        );
    }

    #[test]
    fn characters_xml_cannot_hold_are_dropped() {
        let dirty = "a\u{0}b\u{8}c\u{b}\u{c}\u{1f}d\u{fffe}e\tf\ng\rh";
        let svg = render(&snapshot(
            true,
            vec![host(
                "h",
                HostStatus::Online,
                vec![project(
                    Some("p"),
                    None,
                    vec![card(
                        "id-000000",
                        DisplayState::Working,
                        -5,
                        None,
                        Some(dirty),
                        None,
                    )],
                )],
            )],
        ));
        assert_well_formed(&svg);
        // 제어 문자는 빠지고 탭·줄바꿈·쉼표 자리 바꿈은 글자 참조로 살아 있습니다.
        assert_eq!(bodies(&svg, "cm-name"), ["abcde\tf\ng\rh"]);
        assert!(!svg.contains('\u{fffe}'));
    }

    #[test]
    fn without_sessions_the_map_is_a_single_line() {
        for model in [
            snapshot(true, vec![]),
            snapshot(false, vec![]),
            snapshot(true, vec![host("mac-c", HostStatus::Offline, vec![])]),
            snapshot(
                false,
                vec![host(
                    "h",
                    HostStatus::Online,
                    vec![project(Some("p"), None, vec![])],
                )],
            ),
        ] {
            let svg = render(&model);
            assert_well_formed(&svg);
            assert_eq!(viewbox(&svg), (EMPTY_WIDTH, EMPTY_HEIGHT));
            assert!(!svg.contains("<g "), "no columns");
            assert!(!svg.contains("<line"), "no rules");
            assert!(
                !svg.contains("<g class=\"cm-legend\">"),
                "no legend (its style rule is always there)"
            );
            assert_eq!(bodies(&svg, "cm-empty"), [EMPTY_TEXT.to_owned()]);
            assert_eq!(
                bodies(&svg, "cm-stamp"),
                [format!("기준 시각: {T0_TEXT} (UTC)")]
            );
            assert!(!svg.contains("기록 시작"), "one line only");
        }
    }

    #[test]
    fn a_host_has_a_header_and_an_offline_column_is_dimmed() {
        let svg = render(&golden_model());
        assert_eq!(bodies(&svg, "cm-hostname"), ["mac-c", "mac-b", "linux-a"]);
        assert_eq!(bodies(&svg, "cm-hostmeta"), ["offline", "online", "online"]);
        assert_eq!(svg.matches("<g class=\"cm-host\">").count(), 2);
        assert_eq!(svg.matches("<g class=\"cm-host is-offline\">").count(), 1);
        // 끊긴 기기(`mac-c`)의 열 전체가 흐린 group 안에 있습니다.
        let dimmed = svg
            .find("<g class=\"cm-host is-offline\">")
            .expect("a dimmed column");
        let first_box = svg.find("<rect class=\"cm-box\"").expect("a box");
        let next_column = svg.find("<g class=\"cm-host\">").expect("an online column");
        assert!(dimmed < first_box && first_box < next_column);
        // 점은 상태 자리 왼쪽에 늘 같은 곳에 있고, 글은 열의 오른쪽에 맞춥니다.
        let dots = tags(&svg, "circle", "cm-dot");
        assert_eq!(dots.len(), 2);
        for (index, dot) in dots.iter().enumerate() {
            let column = MARGIN + PAD + units(index + 1) * (COLUMN + COLUMN_GAP);
            assert_eq!(dot.number("cx"), column + COLUMN - STATUS_COL);
        }
        assert_eq!(tags(&svg, "circle", "cm-dot is-offline").len(), 1);
        let meta = texts(&svg, "cm-hostmeta");
        assert!(meta.iter().all(|item| item.end_anchored));
        // 세션이 없는 기기와 열 사이의 구분선입니다.
        assert_eq!(bodies(&svg, "cm-empty"), ["세션이 없습니다"]);
        assert_eq!(tags(&svg, "line", "cm-rule").len(), 2);
        let style = style_of(&svg);
        assert!(style.contains(".ccwmap .cm-host.is-offline{opacity:.55;}"));
        assert!(style.contains(".ccwmap .cm-dot.is-offline{fill:var(--m-dim);}"));

        // 긴 기기 이름은 상태 자리를 침범하지 않게 자랍니다. 설명에는 전체가 있습니다.
        let long = "very-long-device-name-".repeat(6);
        let svg = render(&snapshot(
            true,
            vec![host(
                &long,
                HostStatus::Online,
                vec![project(
                    Some("p"),
                    None,
                    vec![card(
                        "s-0000000-0000-0000-000000000000",
                        DisplayState::Working,
                        -1,
                        None,
                        None,
                        None,
                    )],
                )],
            )],
        ));
        assert_laid_out(&svg);
        let hostname = &tags(&svg, "text", "cm-hostname")[0];
        let shown = texts(&svg, "cm-hostname")[0].body.clone();
        assert!(shown.ends_with('…'));
        assert!(long.starts_with(shown.trim_end_matches('…')));
        assert!(
            hostname
                .inner
                .starts_with(&format!("<title>{long}</title>"))
        );
        assert!(
            hostname.number("x") + text_width(&shown, HOST_FONT)
                <= hostname.number("x") + COLUMN - STATUS_COL - SWATCH - CARD_PAD
        );
    }

    #[test]
    fn every_state_has_its_colour_and_approval_is_emphasised() {
        let states = [
            DisplayState::NeedsApproval,
            DisplayState::Errored,
            DisplayState::Dead,
            DisplayState::Working,
            DisplayState::WaitingInput,
            DisplayState::Idle,
            DisplayState::Starting,
            DisplayState::Unknown,
            DisplayState::Ended,
        ];
        let sessions = states
            .iter()
            .enumerate()
            .map(|(index, state)| {
                card(
                    &format!("s{index}-0000-0000-0000-000000000000"),
                    *state,
                    -60,
                    None,
                    Some("세션"),
                    None,
                )
            })
            .collect();
        let svg = render(&snapshot(
            true,
            vec![host(
                "h",
                HostStatus::Online,
                vec![project(Some("p"), None, sessions)],
            )],
        ));
        assert_laid_out(&svg);
        for state in states {
            let key = state.as_str();
            assert_eq!(
                tags(&svg, "g", &format!("cm-session cm-s-{key}")).len(),
                1,
                "{key}"
            );
        }
        let labels: Vec<&str> = states.iter().map(|state| style(*state).label).collect();
        assert_eq!(bodies(&svg, "cm-state"), labels);
        let (light, dark) = theme_variables(&svg);
        let style = style_of(&svg);
        for state in STATES {
            assert!(
                light.contains(&format!("--m-{}:{};", state.key, state.light)),
                "{}",
                state.key
            );
            assert!(
                dark.contains(&format!("--m-{}:{};", state.key, state.dark)),
                "{}",
                state.key
            );
            assert!(
                style.contains(&format!(
                    ".ccwmap .cm-s-{0}{{--c:var(--m-{0});}}",
                    state.key
                )),
                "{}",
                state.key
            );
        }
        assert!(style.contains(".ccwmap .cm-stripe,.ccwmap .cm-swatch{fill:var(--c);}"));
        assert!(style.contains(".ccwmap .cm-state{fill:var(--c);font-weight:600;}"));
        // 승인 대기만 굵은 상태 색 테두리입니다.
        let emphasis = ".ccwmap .cm-s-needs_approval .cm-card{stroke:var(--c);stroke-width:2.5;}";
        assert_eq!(style.matches(emphasis).count(), 1);
        assert_eq!(
            style.matches("stroke-width").count(),
            2,
            "approval is bold and the unknown hatch has a thin outline"
        );
        assert!(
            style.contains("cm-s-unknown .cm-stripe"),
            "the stripe is hatched"
        );
        assert!(
            style.contains("rect.cm-swatch.cm-s-unknown"),
            "the swatch is hatched"
        );
        assert!(style.contains("fill:url(#ccwmap-hatch);stroke:var(--m-unknown);stroke-width:.5;"));
        assert!(style.contains(".cm-hatch{stroke:var(--m-unknown);}"));
        assert_eq!(
            style.matches(".cm-card{stroke:").count(),
            2,
            "the plain border and the approval border"
        );
        // 두 테마의 바탕색과 어두운 테마의 미디어 칸이 있습니다.
        assert!(light.contains(&format!(
            "--m-frame:{};--m-card:{};--m-line:{};--m-text:{};--m-dim:{};--m-focus:{};",
            LIGHT.frame, LIGHT.card, LIGHT.line, LIGHT.text, LIGHT.dim, LIGHT.focus,
        )));
        assert!(dark.contains(&format!(
            "--m-frame:{};--m-card:{};--m-line:{};--m-text:{};--m-dim:{};--m-focus:{};",
            DARK.frame, DARK.card, DARK.line, DARK.text, DARK.dim, DARK.focus,
        )));
        assert!(style.contains("@media (prefers-color-scheme:dark){.ccwmap{"));
        assert!(style.contains("font-family:-apple-system,\"Apple SD Gothic Neo\""));
    }

    #[test]
    fn every_card_is_a_link_to_its_session_detail() {
        let svg = render(&golden_model());
        let links = tags(&svg, "a", "cm-link");
        let ids = [
            "11111111-aaaa-4bbb-8ccc-000000000001",
            "caafa479-2eb5-46ea-a355-7cb7625fe2e2",
            "0f0f0f0f-1111-4222-8333-444444444444",
            "deadbeef-0000-0000-0000-000000000001",
            "a0000000-0000-0000-0000-000000000002",
            "b0000000-0000-0000-0000-000000000003",
            "c0000000-0000-0000-0000-000000000004",
            "d0000000-0000-0000-0000-000000000005",
            "e0000000-0000-0000-0000-000000000006",
            "f0000000-0000-0000-0000-000000000007",
        ];
        let hrefs: Vec<&str> = links.iter().map(|link| link.attrs["href"]).collect();
        assert_eq!(
            hrefs,
            ids.iter().map(|id| format!("#/s/{id}")).collect::<Vec<_>>()
        );
        for link in &links {
            assert!(link.inner.starts_with("<title>"), "{:?}", link.inner);
            let sessions = link.inner.matches("<g class=\"cm-session cm-s-").count();
            assert_eq!(sessions, 1, "one card per link");
            assert!(link.inner.ends_with("</g>"));
            // 띠와 카드와 글이 모두 링크 안에 있습니다. 누르면 상세 화면으로 갑니다.
            assert!(link.inner.contains("<rect class=\"cm-stripe\""));
            assert!(link.inner.contains("<text class=\"cm-name\""));
        }

        // 세부 화면 주소는 웹 UI와 같은 규칙으로 percent 표기합니다.
        let id = "a/b?c#d%e&f g'h\"i 가";
        let svg = render(&snapshot(
            true,
            vec![host(
                "h",
                HostStatus::Online,
                vec![project(
                    Some("p"),
                    None,
                    vec![card(id, DisplayState::Working, -1, None, None, None)],
                )],
            )],
        ));
        assert_well_formed(&svg);
        assert!(
            svg.contains(
                "<a class=\"cm-link\" href=\"#/s/a%2Fb%3Fc%23d%25e%26f%20g'h%22i%20%EA%B0%80\">"
            ),
            "{}",
            &svg[svg.find("<a class=").expect("a link")..]
        );
    }

    #[test]
    fn link_components_match_the_browser_encoder() {
        // `encodeURIComponent`가 그대로 두는 글자와 `%XX`(대문자)입니다.
        assert_eq!(encode_component("AZaz09-_.!~*'()"), "AZaz09-_.!~*'()");
        assert_eq!(
            encode_component("a b+c/d?e#f%g&h=i[j]"),
            "a%20b%2Bc%2Fd%3Fe%23f%25g%26h%3Di%5Bj%5D"
        );
        assert_eq!(encode_component("가"), "%EA%B0%80");
        assert_eq!(encode_component(""), "");
    }

    #[test]
    fn a_pending_remote_action_is_marked_and_reserves_its_room() {
        let pending =
            |kind: &str, status: &str| json!({"action_id": "a", "kind": kind, "status": status});
        let sessions = vec![
            card(
                "kill-0000",
                DisplayState::Working,
                -60,
                Some("Bash"),
                Some("kill 요청 중인 세션"),
                Some(pending("kill", "pending")),
            ),
            card(
                "resume-000",
                DisplayState::Dead,
                -60,
                None,
                None,
                Some(pending("resume", "delivered")),
            ),
            card(
                "done-0000",
                DisplayState::Working,
                -60,
                Some("Bash"),
                Some("끝난 조작"),
                Some(pending("kill", "succeeded")),
            ),
            card(
                "odd-00000",
                DisplayState::Working,
                -60,
                Some("Bash"),
                None,
                Some(json!({"kind": "  ", "status": "pending"})),
            ),
            card(
                "shape-000",
                DisplayState::Working,
                -60,
                Some("Bash"),
                None,
                Some(json!("pending")),
            ),
        ];
        let svg = render(&snapshot(
            true,
            vec![host(
                "h",
                HostStatus::Online,
                vec![project(Some("p"), None, sessions)],
            )],
        ));
        assert_laid_out(&svg);
        // 끝난 조작과 모양을 읽을 수 없는 값은 표시하지 않습니다.
        assert_eq!(
            bodies(&svg, "cm-pending"),
            ["kill 요청 중", "resume 요청 중", "조작 요청 중"]
        );
        assert!(
            texts(&svg, "cm-pending")
                .iter()
                .all(|item| item.end_anchored)
        );
        let links = tags(&svg, "a", "cm-link");
        assert_eq!(
            link_tip(&links[0]),
            "kill 요청 중인 세션\n작업 중 · 1분 · Bash\nkill 요청 중"
        );
        assert_eq!(link_tip(&links[2]), "끝난 조작\n작업 중 · 1분 · Bash");
        let style = style_of(&svg);
        assert!(
            style.contains(".ccwmap .cm-pending{fill:var(--m-needs_approval);font-weight:600;}")
        );
    }

    #[test]
    fn durations_use_the_units_of_the_list() {
        for (secs, text) in [
            (0, "0초"),
            (59, "59초"),
            (60, "1분"),
            (3_599, "59분"),
            (3_600, "1시간"),
            (86_399, "23시간"),
            (86_400, "1일"),
            // 기기 시계가 거슬러 가 상태에 든 시각이 기준 시각보다 늦을 수 있습니다.
            (-1, "0초"),
            (-100, "0초"),
        ] {
            assert_eq!(duration_text(at(T0), at(T0 - secs)), text, "{secs}");
        }
        // 목록과 같이 모든 상태의 지속을 셉니다. 도구 이름은 앞뒤 공백을 다듬습니다.
        let svg = render(&snapshot(
            true,
            vec![host(
                "h",
                HostStatus::Online,
                vec![project(
                    Some("p"),
                    None,
                    vec![
                        card(
                            "idle-0000",
                            DisplayState::Idle,
                            -7_200,
                            Some(" Read "),
                            None,
                            None,
                        ),
                        card(
                            "blank-000",
                            DisplayState::Dead,
                            -86_401,
                            Some("   "),
                            None,
                            None,
                        ),
                    ],
                )],
            )],
        ));
        assert_eq!(bodies(&svg, "cm-meta"), ["· 2시간 · Read", "· 1일"]);
        assert_eq!(
            bodies(&svg, "cm-name"),
            ["이름 없는 세션", "이름 없는 세션"]
        );
    }

    #[test]
    fn the_footer_has_the_legend_and_the_moment_in_utc() {
        let mut model = golden_model();
        let svg = render(&model);
        let labels: Vec<String> = STATES.iter().map(|state| state.label.to_owned()).collect();
        assert_eq!(bodies(&svg, "cm-legend-label"), labels);
        // 시각은 UTC 고정입니다. 과거 시점에는 기록 시작도 적습니다.
        assert_eq!(
            bodies(&svg, "cm-stamp"),
            [
                format!("기준 시각: {T0_TEXT} (UTC)"),
                format!("기록 시작: {} (UTC)", at(T0 - 86_400)),
            ]
        );
        model.live = true;
        let svg = render(&model);
        assert_eq!(
            bodies(&svg, "cm-stamp"),
            [format!("기준 시각: {T0_TEXT} (UTC)")]
        );
        assert_laid_out(&svg);
        model.live = false;
        model.recorded_since = None;
        let svg = render(&model);
        assert_eq!(
            bodies(&svg, "cm-stamp"),
            [format!("기준 시각: {T0_TEXT} (UTC)")]
        );
        assert_laid_out(&svg);
    }

    #[test]
    fn the_legend_wraps_inside_a_narrow_map() {
        let one = render(&snapshot(
            true,
            vec![host(
                "h",
                HostStatus::Online,
                vec![project(
                    Some("p"),
                    None,
                    vec![card(
                        "s-0000000-0000-0000-000000000000",
                        DisplayState::Working,
                        -60,
                        None,
                        None,
                        None,
                    )],
                )],
            )],
        ));
        assert_laid_out(&one);
        let rows: BTreeMap<i64, usize> = STATES
            .iter()
            .map(|state| {
                let swatch = rects(&one, &format!("cm-swatch cm-s-{}", state.key))[0];
                (swatch.y, 0)
            })
            .collect();
        assert_eq!(rows.len(), 2, "nine items do not fit one 320px row");
        let (places, rows) = legend_layout(COLUMN);
        assert_eq!(places.len(), STATES.len());
        assert_eq!(rows, 2);
        assert_eq!(places[0], (0, 0), "the first item starts the first row");
        assert_eq!(places[4].1, 1, "입력 대기 starts the second row");
        // 넓은 맵에서는 한 줄입니다.
        assert_eq!(legend_layout(2 * (COLUMN + COLUMN_GAP) + COLUMN).1, 1);
        // 범례가 한 줄 늘어나면 그림도 그만큼 길어집니다.
        let wide = render(&snapshot(
            true,
            vec![
                host("a", HostStatus::Online, Vec::new()),
                host("b", HostStatus::Online, Vec::new()),
                host(
                    "c",
                    HostStatus::Online,
                    vec![project(
                        Some("p"),
                        None,
                        vec![card(
                            "s-0000000-0000-0000-000000000000",
                            DisplayState::Working,
                            -60,
                            None,
                            None,
                            None,
                        )],
                    )],
                ),
            ],
        ));
        assert_laid_out(&wide);
        assert_eq!(viewbox(&wide).1, viewbox(&one).1 - LEGEND);
    }

    #[test]
    fn a_project_box_is_titled_with_the_last_path_piece() {
        assert_eq!(project_title(Some("~/working/tools/ccwatch")), "ccwatch");
        assert_eq!(project_title(Some("~/working/tools/ccwatch/")), "ccwatch");
        assert_eq!(project_title(Some("tmp")), "tmp");
        assert_eq!(project_title(Some("/")), "(프로젝트 없음)");
        assert_eq!(project_title(Some("  ")), "(프로젝트 없음)");
        assert_eq!(project_title(None), "(프로젝트 없음)");
        let svg = render(&golden_model());
        assert_eq!(
            bodies(&svg, "cm-proj"),
            ["play", "project-a", "ccwatch", "(프로젝트 없음)", "tmp"]
        );
        // 긴 프로젝트 이름도 상자 안에서 자랍니다.
        let long = format!("~/working/{}", "very-long-project-name-".repeat(6));
        let svg = render(&snapshot(
            true,
            vec![host(
                "h",
                HostStatus::Online,
                vec![project(
                    Some(&long),
                    None,
                    vec![card(
                        "s-0000000-0000-0000-000000000000",
                        DisplayState::Working,
                        -1,
                        None,
                        None,
                        None,
                    )],
                )],
            )],
        ));
        assert_laid_out(&svg);
        let title = &texts(&svg, "cm-proj")[0];
        assert!(title.body.ends_with('…'));
        assert!(title.body.chars().count() > 20);
    }

    #[test]
    fn a_long_name_is_cut_but_the_tooltip_keeps_it_all() {
        let long = "긴 이름입니다 열 글자씩 ".repeat(8);
        let svg = render(&snapshot(
            true,
            vec![host(
                "h",
                HostStatus::Online,
                vec![project(
                    Some("p"),
                    None,
                    vec![card(
                        "s-long-000-0000-0000-0000-000000000000",
                        DisplayState::Working,
                        -60,
                        Some("Bash"),
                        Some(&long),
                        None,
                    )],
                )],
            )],
        ));
        assert_laid_out(&svg);
        let name = &texts(&svg, "cm-name")[0].body;
        assert!(name.ends_with('…'));
        assert!(name.chars().count() < long.chars().count());
        assert!(long.starts_with(name.trim_end_matches('…')));
        assert_eq!(
            link_tip(&tags(&svg, "a", "cm-link")[0]),
            format!("{}\n작업 중 · 1분 · Bash", long.trim_end())
        );
    }

    #[test]
    fn text_is_cut_with_an_ellipsis_only_when_it_is_too_wide() {
        assert!(matches!(fit("short", 100, SMALL_FONT), Cow::Borrowed(_)));
        assert_eq!(fit("short", 100, SMALL_FONT), "short");
        // 1em 글자 셋(33)에 말줄임표 자리(11)를 뺀 39px 안에서입니다.
        let wide = "가".repeat(40);
        let cut = fit(&wide, 50, SMALL_FONT);
        assert_eq!(cut, "가가가…");
        assert!(matches!(cut, Cow::Owned(_)));
        // 자리가 말줄임표보다 좁으면 말줄임표만 남습니다.
        assert_eq!(fit("abcdef", 5, SMALL_FONT), "…");
        // 좁은 글자는 0.62em, U+2000 위는 1em입니다.
        assert_eq!(text_width("ab가", 10), 6 + 6 + 10);
        assert_eq!(text_width("", 10), 0);
        // 말줄임표(11px)를 뺀 29px에 `ab c`까지 들어갑니다.
        assert_eq!(fit("ab cd ef gh", 40, SMALL_FONT), "ab c…");
        // 자른 끝이 공백이면(35px에 `ab cde `까지) 떼고 붙입니다.
        assert_eq!(fit("ab cde fg", 47, SMALL_FONT), "ab cde…");
    }

    #[test]
    fn parent_badge_shows_live_or_total_caps_tooltip_at_ten_and_background_renders_per_host() {
        // 1. live > 0이면 `+live`, 12개 제목이면 10개만 적고 `…외 2개`.
        let mut live_parent = card(
            "p-live-000",
            DisplayState::Working,
            -60,
            Some("Bash"),
            Some("활성 부모"),
            None,
        );
        live_parent.folded_children = Some(FoldedChildren {
            total: 12,
            live: 3,
            titles: (1..=12).map(|i| format!("하위 작업 {i}")).collect(),
        });
        // 2. live == 0이면 `+total`, 툴팁에 전체·모두 종료·죽음을 명시.
        let mut done_parent = card(
            "p-done-000",
            DisplayState::WaitingInput,
            -120,
            None,
            Some("완료 부모"),
            None,
        );
        done_parent.folded_children = Some(FoldedChildren {
            total: 4,
            live: 0,
            titles: vec![
                "끝난 1".to_owned(),
                "끝난 2".to_owned(),
                "끝난 3".to_owned(),
                "끝난 4".to_owned(),
            ],
        });

        let mut h1 = host(
            "mac-b",
            HostStatus::Online,
            vec![project(
                Some("~/working/ccwatch"),
                None,
                vec![live_parent, done_parent],
            )],
        );
        h1.background = Some(FoldedChildren {
            total: 2,
            live: 1,
            titles: vec!["임시 A".to_owned(), "임시 B".to_owned()],
        });
        // 프로젝트 없이 백그라운드 실행만 있는 기기도 빈 맵이 아닙니다.
        let mut h2 = host("mac-c", HostStatus::Online, Vec::new());
        h2.background = Some(FoldedChildren {
            total: 3,
            live: 0,
            titles: vec![
                "미니 1".to_owned(),
                "미니 2".to_owned(),
                "미니 3".to_owned(),
            ],
        });

        let svg = render(&snapshot(true, vec![h1, h2]));
        assert_well_formed(&svg);
        assert_laid_out(&svg);
        assert!(!svg.contains(EMPTY_TEXT));
        assert_eq!(bodies(&svg, "cm-badge-text"), ["+3", "+4"]);
        assert!(svg.contains("실행 중인 하위 실행 3개 (전체 12개)"));
        assert!(svg.contains("하위 작업 10"));
        assert!(!svg.contains("하위 작업 11"));
        assert!(svg.contains("…외 2개"));
        assert!(svg.contains("하위 실행 4개 (전체 · 모두 종료·죽음)"));
        assert_eq!(
            bodies(&svg, "cm-bg-label"),
            ["백그라운드 실행 2개", "백그라운드 실행 3개"]
        );
        assert_eq!(bodies(&svg, "cm-bg-live"), ["1개 실행 중"]);

        // 백그라운드 카드만 하나 있는 맵도 빈 그림이 아니라 기기 열을 그립니다.
        let mut only_bg = host("wsl", HostStatus::Online, Vec::new());
        only_bg.background = Some(FoldedChildren {
            total: 2,
            live: 2,
            titles: vec!["w1".to_owned(), "w2".to_owned()],
        });
        let bg_only_svg = render(&snapshot(true, vec![only_bg]));
        assert_well_formed(&bg_only_svg);
        assert!(!bg_only_svg.contains(EMPTY_TEXT));
        assert_eq!(bodies(&bg_only_svg, "cm-bg-label"), ["백그라운드 실행 2개"]);
    }

    /// 메시지 경로 엣지가 든 골든 모델입니다(M9 3단계 B).
    ///
    /// 기존 `golden_model()`에 같은 기기·기기 사이·양방향·다건 굵기·`tool` 추정·
    /// `none` 점선(외부 상자)·백그라운드 카드 엣지를 모두 붙입니다.
    fn golden_edges_model() -> Snapshot {
        let mut model = golden_model();
        model.edges = vec![
            // 같은 기기(mac-b) 안의 엣지 (count=1, name+tool).
            MapEdge {
                from: EdgeEndpoint::Session {
                    session_id: "caafa479-2eb5-46ea-a355-7cb7625fe2e2".to_owned(),
                },
                to: EdgeEndpoint::Session {
                    session_id: "0f0f0f0f-1111-4222-8333-444444444444".to_owned(),
                },
                from_label: "빌드 <실패> & \"수정\"".to_owned(),
                to_label: "배포 스크립트 수정".to_owned(),
                count: 1,
                last_ts: at(T0 - 180),
                best_matched_by: MatchedBy::NameTool,
            },
            // 기기 사이(mac-b → mac-c) 다건 엣지 (count=5, name).
            MapEdge {
                from: EdgeEndpoint::Session {
                    session_id: "0f0f0f0f-1111-4222-8333-444444444444".to_owned(),
                },
                to: EdgeEndpoint::Session {
                    session_id: "11111111-aaaa-4bbb-8ccc-000000000001".to_owned(),
                },
                from_label: "배포 스크립트 수정".to_owned(),
                to_label: "mac-c에서 돌던 세션".to_owned(),
                count: 5,
                last_ts: at(T0 - 120),
                best_matched_by: MatchedBy::Name,
            },
            // 역방향(mac-c → mac-b) `tool` 추정 엣지 (count=12 → 굵기 상한).
            MapEdge {
                from: EdgeEndpoint::Session {
                    session_id: "11111111-aaaa-4bbb-8ccc-000000000001".to_owned(),
                },
                to: EdgeEndpoint::Session {
                    session_id: "0f0f0f0f-1111-4222-8333-444444444444".to_owned(),
                },
                from_label: "mac-c에서 돌던 세션".to_owned(),
                to_label: "배포 스크립트 수정".to_owned(),
                count: 12,
                last_ts: at(T0 - 60),
                best_matched_by: MatchedBy::Tool,
            },
            // 백그라운드 카드 → 세션 카드.
            MapEdge {
                from: EdgeEndpoint::Background {
                    host: "mac-b".to_owned(),
                },
                to: EdgeEndpoint::Session {
                    session_id: "b0000000-0000-0000-0000-000000000003".to_owned(),
                },
                from_label: "mac-b 백그라운드 실행".to_owned(),
                to_label: "<script>alert('x')</script>".to_owned(),
                count: 2,
                last_ts: at(T0 - 30),
                best_matched_by: MatchedBy::NameTool,
            },
            // 외부 상자 → mac-c 세션 (`none` 점선).
            MapEdge {
                from: EdgeEndpoint::External,
                to: EdgeEndpoint::Session {
                    session_id: "11111111-aaaa-4bbb-8ccc-000000000001".to_owned(),
                },
                from_label: "원격 브리지 <세션>".to_owned(),
                to_label: "mac-c에서 돌던 세션".to_owned(),
                count: 3,
                last_ts: at(T0 - 15),
                best_matched_by: MatchedBy::None,
            },
        ];
        model.external_senders = vec!["원격 브리지 <세션>".to_owned()];
        model
    }

    #[test]
    fn edges_keep_card_positions_stable_and_match_the_edges_golden_file() {
        let plain = golden_model();
        let plain_svg = render(&plain);
        let with_edges = golden_edges_model();
        let edges_svg = render(&with_edges);

        assert_eq!(edges_svg, render(&with_edges), "deterministic with edges");
        assert_well_formed(&edges_svg);
        assert_laid_out(&edges_svg);

        // 핵심: 엣지를 켜도 기존 세션 카드·프로젝트 상자·백그라운드 카드 좌표는 1px도 변하지 않습니다.
        assert_eq!(rects(&plain_svg, "cm-box"), rects(&edges_svg, "cm-box"));
        assert_eq!(rects(&plain_svg, "cm-card"), rects(&edges_svg, "cm-card"));
        assert_eq!(
            rects(&plain_svg, "cm-bg-card"),
            rects(&edges_svg, "cm-bg-card")
        );

        // 굵기(1..N, 상한 5), 점선(`none`), 화살촉, 외부 상자, `<title>`을 확인합니다.
        let paths = tags(&edges_svg, "path", "cm-edge-path");
        assert_eq!(paths.len(), 5);
        let widths: Vec<&str> = paths.iter().map(|t| t.attrs["stroke-width"]).collect();
        assert_eq!(widths, ["1.5", "3.5", "5", "2", "2.5"]);
        assert_eq!(tags(&edges_svg, "polygon", "cm-edge-head").len(), 5);
        assert_eq!(
            edges_svg.matches("<g class=\"cm-edge is-dashed\">").count(),
            1
        );
        assert_eq!(rects(&edges_svg, "cm-ext-box").len(), 1);
        assert_eq!(bodies(&edges_svg, "cm-ext-label"), ["외부"]);

        // 엣지 층은 카드보다 문서 뒤(위)에 있고 카드 자리를 뺀 마스크를 씌워 카드의 글을
        // 가리지 않습니다. 마스크는 흰 바탕 위에 양 끝이 될 수 있는 상자(세션 카드·백그라운드
        // 카드·외부 상자)만 검은 사각형으로 덮습니다.
        let mask_at = edges_svg
            .find("<mask id=\"cm-edge-mask\" maskUnits=\"userSpaceOnUse\"")
            .expect("a mask");
        let layer_at = edges_svg
            .find("<g class=\"cm-edges\" mask=\"url(#cm-edge-mask)\">")
            .expect("the edge layer");
        let last_card = edges_svg.rfind("<rect class=\"cm-card\"").expect("cards");
        assert!(
            mask_at < layer_at && layer_at > last_card,
            "the edge layer comes after the cards"
        );
        let (view_w, view_h) = viewbox(&edges_svg);
        assert!(edges_svg.contains(&format!(
            "<rect x=\"0\" y=\"0\" width=\"{view_w}\" height=\"{view_h}\" fill=\"#fff\"/>"
        )));
        let covered = edges_svg[mask_at..layer_at]
            .matches("fill=\"#000\"")
            .count();
        assert_eq!(
            covered,
            rects(&edges_svg, "cm-card").len()
                + rects(&edges_svg, "cm-bg-card").len()
                + rects(&edges_svg, "cm-ext-box").len(),
            "every endpoint box is cut out of the layer"
        );
        // 누르기(설명 보기) 자리의 곡선은 보이는 곡선과 같습니다.
        let hits = tags(&edges_svg, "path", "cm-edge-hit");
        assert_eq!(hits.len(), paths.len());
        for (hit, path) in hits.iter().zip(&paths) {
            assert_eq!(hit.attrs["d"], path.attrs["d"]);
        }

        // 곡선의 모양: 보내는 쪽 상자의 가장자리에서 받는 쪽 상자의 가장자리로 갑니다.
        // - 같은 기기 열 안(빌드 → 배포): 카드 오른쪽 여백으로 휘어 화살촉이 받는 카드의
        //   오른쪽 가장자리(676,168)에 닿습니다.
        assert!(
            paths[0].attrs["d"].starts_with("M676,110Q694,139,"),
            "{}",
            paths[0].attrs["d"]
        );
        assert!(
            edge_head(&edges_svg, 0).starts_with("676,168 "),
            "{}",
            edge_head(&edges_svg, 0)
        );
        // - 기기 사이(mac-b → mac-c)와 그 반대: 마주 보는 카드 변(372·338) 사이의 S자 곡선이고
        //   마주 보는 쌍은 7px씩 비켴 서로 가리지 않습니다. 화살촉은 받는 카드의 가장자리에.
        assert!(
            paths[1].attrs["d"].starts_with("M372,161C"),
            "{}",
            paths[1].attrs["d"]
        );
        assert!(edge_head(&edges_svg, 1).starts_with("338,103 "));
        assert!(
            paths[2].attrs["d"].starts_with("M338,117C"),
            "{}",
            paths[2].attrs["d"]
        );
        assert!(edge_head(&edges_svg, 2).starts_with("372,175 "));
        // - 백그라운드 카드 → 세션 카드: 열 오른쪽 가장자리에서 올라갑니다.
        assert!(
            paths[3].attrs["d"].starts_with("M684,754Q702,568,"),
            "{}",
            paths[3].attrs["d"]
        );
        assert!(edge_head(&edges_svg, 3).starts_with("676,382 "));
        // - 외부 상자 → 첫 열의 카드: 상자 윗면에서 틀 왼쪽 여백을 따라 올라갑니다(점선).
        assert!(
            paths[4].attrs["d"].starts_with("M46,780Q20,445,"),
            "{}",
            paths[4].attrs["d"]
        );
        assert!(edge_head(&edges_svg, 4).starts_with("34,110 "));
        // 곡선과 화살촉은 틀 안에 있습니다(좌표가 모두 viewBox 안의 정수나 소수 1자리 수).
        for path in &paths {
            for number in path.attrs["d"]
                .split(&[',', 'M', 'Q', 'C'][..])
                .filter(|part| !part.is_empty())
            {
                let value: f64 = number.parse().expect("a coordinate");
                assert!((0.0..=view_w as f64).contains(&value), "{number}");
            }
        }

        // 툴팁 형식("보낸 → 받은 · N건 · 마지막 HH:MM")과 한계 표시·이스케이프 확인.
        assert!(
            edges_svg.contains("배포 스크립트 수정 → mac-c에서 돌던 세션 · 5건 · 마지막 22:11")
        );
        assert!(edges_svg.contains(
            "mac-c에서 돌던 세션 → 배포 스크립트 수정 · 12건 · 마지막 22:12&#10;시각으로 짐작함"
        ));
        assert!(edges_svg.contains(
            "원격 브리지 &lt;세션&gt; → mac-c에서 돌던 세션 · 3건 · 마지막 22:13&#10;보낸 세션을 모름"
        ));
        assert!(!edges_svg.contains("<script>"));

        // `links=0`(edges 비움)이면 기존 골든 `map.svg`와 바이트 단위까지 동일합니다.
        let mut stripped = with_edges.clone();
        stripped.edges.clear();
        stripped.external_senders.clear();
        assert_eq!(render(&stripped), plain_svg);

        if std::env::var_os("CCWATCH_UPDATE_GOLDEN").is_some() {
            std::fs::write(GOLDEN_EDGES_PATH, format!("{edges_svg}\n"))
                .expect("write the edges golden file");
            return;
        }
        let golden = include_str!("../../tests/golden/map_edges.svg");
        assert_eq!(
            edges_svg,
            golden.trim_end(),
            "the edges golden file is stale; render it again with \
             `CCWATCH_UPDATE_GOLDEN=1 cargo test -p ccwatch-hub map::svg` and read the difference"
        );
    }

    #[test]
    fn edge_stroke_width_grows_with_count_and_caps_at_five() {
        assert_eq!(edge_stroke_width(1), 1.5);
        assert_eq!(edge_stroke_width(2), 2.0);
        assert_eq!(edge_stroke_width(4), 3.0);
        assert_eq!(edge_stroke_width(8), 5.0);
        assert_eq!(edge_stroke_width(999), 5.0);
    }
}
