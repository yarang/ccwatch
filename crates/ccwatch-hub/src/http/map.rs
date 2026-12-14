//! 세션 맵의 끝점 (docs/tasks/m6.md §1.4, §2.2, §3).
//!
//! ```text
//! GET /api/v1/map?at=<RFC3339>&all=0|1&headless=all&links=0|1        시점의 구조 (JSON)
//! GET /api/v1/map.svg?at=<RFC3339>&all=0|1&headless=all&links=0|1&download=0|1
//!                                                                 시점의 구조 (SVG)
//! GET /api/v1/timeline?from=&to=&host=&project=&all=0|1&headless=all&show=ghosts
//!                                                                 세션별 상태 구간 (JSON)
//! GET /api/v1/timeline.svg?from=&to=&host=&project=&all=&headless=&download=0|1
//!                                                                 세션별 상태 구간 (SVG)
//! ```
//!
//! 인증·접근 규칙은 다른 읽기 끝점과 같습니다(인증 없음, tailnet 안에서만,
//! `docs/deploy.md` §6). 응답에는 세션 이름과 작업 디렉터리가 들어 있습니다. 타임라인
//! 줄에는 제목(이름이 없으면 마지막 프롬프트의 첫 줄)과 메시지의 글(가림 처리된
//! 프롬프트 앞부분·알림)도 들어 있습니다. 둘 다 `events`·`sessions`에 이미 저장된
//! 글입니다("M6 후속").
//!
//! 받아들여지지 않는 요청은 모두 400과 `{"error": "<코드>"}`입니다. 코드는 기계가
//! 읽는 값입니다. SVG 끝점의 오류도 같은 JSON 본문입니다(그림으로 감싸지 않습니다).
//!
//! | 코드 | 뜻 |
//! |---|---|
//! | `invalid_at`·`invalid_from`·`invalid_to` | RFC 3339 시각이 아닙니다 |
//! | `invalid_query` | 질의 문자열의 percent 표기나 UTF-8이 깨졌습니다 |
//! | `range_too_long` | 기간이 7일을 넘습니다 |
//! | `inverted_range` | `from`이 `to`보다 늦습니다 |
//! | `before_recorded_history` | `at`이 기록 시작보다 이릅니다 |
//!
//! `all`·`download`의 오류는 `/api/v1/sessions`의 `all`과 같은 글입니다(같은 함수가
//! 읽습니다). 타임라인의 `all`은 **뜻이 다릅니다**: 창이 시작하기 전에 이미 죽어
//! 있던 세션의 줄도 넣습니다(`ended` 구간은 `all`이어도 돌아오지 않습니다).
//! `headless`는 `all`일 때만 임시 실행을 접지 않고(M9 3단계 A), `links`는 `0`일 때만
//! 세션 사이 메시지 경로를 빼습니다(M9 3단계 B, 기본은 넣습니다). 구조 맵의 메시지
//! 경로는 기준 시각 `at` 전 24시간의 세션 사이 메시지를 카드 사이 선으로 그린 것으로
//! 이름·id·기기·시각·짝짓기 규칙만 쓰고 메시지 본문은 들어 있지 않습니다.
//!
//! SVG 응답은 `image/svg+xml; charset=utf-8`이고 `Cache-Control: no-store`입니다(그림이
//! 시점마다 다릅니다). `download=1`이면 `Content-Disposition: attachment`와 파일
//! 이름입니다. 구조 맵은 기준 시각, 타임라인은 기간의 끝(`to`)으로 `ccwatch-map-`·
//! `ccwatch-timeline-<YYYYMMDD-HHMMSS>.svg`입니다. 문서로 직접 열 수 있는 SVG라
//! 아이콘과 같은 CSP 헤더도 보냅니다([`crate::ui::SVG_CONTENT_SECURITY_POLICY`]).
//! 웹 UI가 `fetch`로 받아 문서 안에 넣을 때는 페이지의 CSP가 그대로 적용됩니다.
//!
//! 핸들러는 질의 문자열을 읽고 응답만 만듭니다. 일은 `map`(순수 함수)과
//! `store::map`(DB 조회)에 있습니다.

use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::RawQuery;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::HeaderValue;
use axum::http::StatusCode;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::get;
use ccwatch_core::envelope::Timestamp;
use tower::ServiceBuilder;
use tower_http::timeout::TimeoutLayer;

use crate::error::AppError;
use crate::http::detail::single;
use crate::http::overview::flag;
use crate::http::overview::flag_or;
use crate::http::overview::include_ended;
use crate::http::overview::show_ghosts;
use crate::map::Snapshot;
use crate::map::Timeline;
use crate::map::check_range;
use crate::map::render_svg;
use crate::map::render_timeline_svg;
use crate::map::timeline::DEFAULT_RANGE;
use crate::state::AppState;

/// 읽기 요청 하나가 끝나야 하는 시간입니다(`overview`과 같습니다).
const READ_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// 질의 문자열이 percent 표기나 UTF-8로 읽히지 않을 때의 코드입니다.
const INVALID_QUERY: &str = "invalid_query";

/// 세션 맵 SVG의 응답 형식입니다.
const SVG_CONTENT_TYPE: &str = "image/svg+xml; charset=utf-8";

/// 내려받는 구조 맵 파일 이름의 앞부분입니다. 뒤에 기준 시각(`YYYYMMDD-HHMMSS`,
/// UTC)과 `.svg`가 붙습니다.
const MAP_DOWNLOAD_NAME: &str = "ccwatch-map-";

/// 내려받는 타임라인 파일 이름의 앞부분입니다. 뒤에 기간의 끝(`to`, `YYYYMMDD-HHMMSS`,
/// UTC)과 `.svg`가 붙습니다.
const TIMELINE_DOWNLOAD_NAME: &str = "ccwatch-timeline-";

/// 세션 맵의 라우터입니다.
pub(crate) fn router() -> Router<AppState> {
    let bounded = || {
        ServiceBuilder::new().layer(TimeoutLayer::with_status_code(
            StatusCode::SERVICE_UNAVAILABLE,
            READ_REQUEST_TIMEOUT,
        ))
    };
    Router::new()
        .route("/api/v1/map", get(map).layer(bounded()))
        .route("/api/v1/map.svg", get(map_svg).layer(bounded()))
        .route("/api/v1/timeline", get(timeline).layer(bounded()))
        .route("/api/v1/timeline.svg", get(timeline_svg).layer(bounded()))
}

/// `GET /api/v1/map`: 시점 `at`의 구조입니다.
///
/// `at`이 없거나 지금이면 지금의 구조입니다(`live: true`). `all`은
/// `/api/v1/sessions`와 같은 함수로 읽습니다. 어느 모드든 `all`이 아니면 끝난 세션과
/// 24시간 넘게 죽은 세션은 뺍니다([`MapQuery::all`]). `links`가 참이면(기본) 기준
/// 시각 전 24시간의 세션 사이 메시지를 `edges`로 실습니다.
async fn map(
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
) -> Result<Json<Snapshot>, AppError> {
    let query = map_query(query.as_deref())?;
    let snapshot = read_snapshot(&state, query).await?;
    Ok(Json(snapshot))
}

/// `GET /api/v1/map.svg`: 시점의 구조를 SVG로 그린 것입니다.
///
/// 질의와 오류는 `GET /api/v1/map`과 같습니다. `download=1`이면 첨부 파일로
/// 내려옵니다. 이름은 기준 시각(UTC)으로 정합니다. 지금의 구조라면 그 순간입니다.
async fn map_svg(
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
) -> Result<Response, AppError> {
    let raw = query.as_deref();
    let query = map_query(raw)?;
    let download = flag(raw, "download")?;
    let snapshot = read_snapshot(&state, query).await?;
    let name = download.then(|| format!("{MAP_DOWNLOAD_NAME}{}.svg", snapshot.at.utc_compact()));
    Ok(svg_response(render_svg(&snapshot), name))
}

/// `GET /api/v1/timeline.svg`: 기간의 상태 구간을 SVG로 그린 것입니다 (M6 3단계).
///
/// 질의와 오류는 `GET /api/v1/timeline`과 같습니다. `download=1`이면 첨부 파일로
/// 내려오고 이름은 기간의 끝(`to`, UTC)입니다. `to`가 없으면 지금입니다.
async fn timeline_svg(
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
) -> Result<Response, AppError> {
    let raw = query.as_deref();
    let query = timeline_query(raw, Timestamp::now())?;
    let download = flag(raw, "download")?;
    let (timeline, now) = read_timeline(&state, query).await?;
    let name =
        download.then(|| format!("{TIMELINE_DOWNLOAD_NAME}{}.svg", timeline.to.utc_compact()));
    // 그림의 "지금" 선과 구간의 끝이 같은 지금을 봅니다.
    Ok(svg_response(render_timeline_svg(&timeline, now), name))
}

/// SVG 응답입니다: 본문은 그림이고 머리글은 형식·보관 정책, 그리고 `name`이 있으면
/// (내려받기) 그 파일 이름의 첨부 파일입니다. 구조 맵·타임라인·토큰 사용량 그림이
/// 같은 머리글을 씁니다(`usage`).
pub(super) fn svg_response(svg: String, name: Option<String>) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(SVG_CONTENT_TYPE),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(crate::ui::SVG_CONTENT_SECURITY_POLICY),
    );
    if let Some(name) = &name {
        headers.insert(header::CONTENT_DISPOSITION, attachment(name));
    }
    (headers, Body::from(svg)).into_response()
}

/// 첨부 파일을 뜻하는 `Content-Disposition` 값입니다.
///
/// 이름은 허브가 만든 ASCII 글자라 늘 머리글에 쓸 수 있습니다. 그래도 쓸 수 없는
/// 값이 되면 이름을 빼고 첨부라는 사실만 남깁니다.
fn attachment(name: &str) -> HeaderValue {
    HeaderValue::from_str(&format!("attachment; filename=\"{name}\""))
        .unwrap_or_else(|_| HeaderValue::from_static("attachment"))
}

/// `headless` 질의 매개변수를 읽습니다(M9 3단계).
///
/// 없으면 `false`(기본: 임시 실행 접기), `headless=all`이면 `true`(접지 않음)입니다.
/// 그 밖의 값이나 중복은 400입니다.
fn show_all_headless(query: Option<&str>) -> Result<bool, AppError> {
    match single(query, "headless")? {
        None => Ok(false),
        Some("all") => Ok(true),
        Some(other) => Err(AppError::BadRequest(format!(
            "the query parameter `headless` must be \"all\", not {other:?}"
        ))),
    }
}

/// `links` 질의 매개변수를 읽습니다(M9 3단계 B).
///
/// 없으면 `true`(기준 시각 전 24시간의 메시지 경로를 그립니다). `links=0`·`links=false`면
/// `false`(경로 끄기), `links=1`·`links=true`면 `true`, 그 밖의 값이나 중복은 400입니다.
/// `all`·`download`과 같은 함수로 읽되 기본값만 다릅니다.
fn include_links(query: Option<&str>) -> Result<bool, AppError> {
    flag_or(query, "links", true)
}

/// `at`과 `all`·`headless`·`links`를 읽습니다. `/api/v1/map`과 `/api/v1/map.svg`가 같은
/// 규칙으로 읽습니다.
fn map_query(query: Option<&str>) -> Result<MapQuery, AppError> {
    Ok(MapQuery {
        at: time(query, "at")?,
        all: include_ended(query)?,
        headless_all: show_all_headless(query)?,
        links: include_links(query)?,
    })
}

/// `store::map_snapshot_with_links`를 블로킹 풀에서 부릅니다. 바깥 `?`는 DB 읽기 실패,
/// 안쪽 `?`는 기록 시작보다 이른 시점(400)입니다.
async fn read_snapshot(state: &AppState, query: MapQuery) -> Result<Snapshot, AppError> {
    state
        .blocking(move |store| {
            store.map_snapshot_with_links(
                Timestamp::now(),
                query.at,
                query.all,
                query.headless_all,
                query.links,
            )
        })
        .await?
        .map_err(AppError::from)
}

/// `GET /api/v1/timeline`: 기간의 상태 구간입니다.
///
/// `to`가 없으면 지금이고, `from`이 없으면 `to`의 6시간 전입니다. `host`·`project`는
/// 그 값과 글자까지 같은 줄만 남깁니다. 빈 값은 없는 것으로 봅니다. `all=1`이면
/// 창이 시작하기 전에 이미 죽어 있던 세션의 줄도 넣습니다.
///
/// 줄마다 제목(`title`)과 창 안의 메시지(`messages`: 사용자 메시지·응답 완료·알림,
/// 줄마다 최근 500개까지)가 있습니다. 어느 것을 넣을지는 모델이 정합니다.
async fn timeline(
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
) -> Result<Json<Timeline>, AppError> {
    let query = timeline_query(query.as_deref(), Timestamp::now())?;
    let (timeline, _) = read_timeline(&state, query).await?;
    Ok(Json(timeline))
}

/// `store::timeline`을 블로킹 풀에서 부릅니다(두 타임라인 끝점이 같은 길입니다).
/// 구간을 자른 데 쓴 지금을 함께 돌려줍니다. 그림의 "지금" 선이 같은 순간을
/// 봐야 하기 때문입니다.
async fn read_timeline(
    state: &AppState,
    query: TimelineQuery,
) -> Result<(Timeline, Timestamp), AppError> {
    let TimelineQuery {
        from,
        to,
        host,
        project,
        all,
        headless_all,
        show_ghosts,
    } = query;
    state
        .blocking(move |store| {
            let now = Timestamp::now();
            let timeline = store.timeline_with(
                now,
                from,
                to,
                host.as_deref(),
                project.as_deref(),
                all,
                headless_all,
                show_ghosts,
            )?;
            Ok((timeline, now))
        })
        .await
}

/// `/api/v1/map`·`/api/v1/map.svg`의 질의입니다.
struct MapQuery {
    /// 보는 시각입니다. 없으면 지금입니다.
    at: Option<Timestamp>,
    /// 끝난 세션과 24시간 넘게 죽은 세션도 넣습니다. 지금의 구조와 과거 시점이 같은
    /// 규칙입니다(목록은 죽은 세션을 오래된 것까지 모두 보입니다).
    all: bool,
    /// 임시 실행을 접지 않고 모두 카드로 둡니다(`headless=all`).
    headless_all: bool,
    /// 기준 시각 전 24시간의 메시지 경로(엣지)를 넣습니다(기본 참, `links=0`으로 끔).
    links: bool,
}

/// `/api/v1/timeline`·`/api/v1/timeline.svg`의 질의입니다. 기본값이 채워져 있습니다.
#[derive(Debug)]
struct TimelineQuery {
    from: Timestamp,
    to: Timestamp,
    host: Option<String>,
    project: Option<String>,
    /// 창이 시작하기 전에 이미 죽어 있던 세션의 줄도 넣습니다(구조 맵의 `all`과 뜻이
    /// 다릅니다. 끝난 구간은 어느 경우에도 돌아오지 않습니다).
    all: bool,
    /// 임시 실행을 접지 않고 세션마다 한 줄로 둡니다(`headless=all`).
    headless_all: bool,
    /// 숨긴 유령 세션의 줄도 돌려줍니다(`show=ghosts`, 2026-12-14 설계 §1).
    show_ghosts: bool,
}

/// `timeline`의 질의를 읽고 기본값을 채웁니다. 기간도 여기서 검사합니다.
///
/// 기본값은 `to = now`, `from = to - 6시간`입니다. 시각이 둘 다 없거나 하나만
/// 있어도 이 규칙 그대로입니다. 기간은 [`check_range`]로 검사합니다(7일 상한,
/// 거꾸로 된 기간). DB를 읽기 전에 끝나는 검사입니다. 시각·기간·이름 차례로
/// 읽으므로 여러 값이 잘못됐을 때는 앞의 것이 먼저 400이 됩니다.
fn timeline_query(query: Option<&str>, now: Timestamp) -> Result<TimelineQuery, AppError> {
    let to = match time(query, "to")? {
        Some(to) => to,
        None => now,
    };
    let from = match time(query, "from")? {
        Some(from) => from,
        // 연도 0 근처라 6시간을 뺄 수 없는 `to`는 받지 않습니다.
        None => to
            .checked_sub(DEFAULT_RANGE)
            .ok_or_else(|| AppError::BadRequest("invalid_to".to_owned()))?,
    };
    check_range(from, to)?;
    Ok(TimelineQuery {
        from,
        to,
        host: name(query, "host")?,
        project: name(query, "project")?,
        all: flag(query, "all")?,
        headless_all: show_all_headless(query)?,
        show_ghosts: show_ghosts(query)?,
    })
}

/// 질의 문자열에서 RFC 3339 시각 하나를 읽습니다. 없으면 `None`입니다. 두 번
/// 나오거나(400, `single`의 글) 시각이 아니면 400과 `invalid_<key>`입니다.
///
/// `GET /api/v1/activity`(M7)의 `from`·`to`도 이 함수로 읽어 두 끝점의 규칙이
/// 같습니다.
pub(super) fn time(query: Option<&str>, key: &str) -> Result<Option<Timestamp>, AppError> {
    let Some(raw) = single(query, key)? else {
        return Ok(None);
    };
    let text = decode(raw)?;
    Timestamp::parse(&text)
        .map(Some)
        .map_err(|_| AppError::BadRequest(format!("invalid_{key}")))
}

/// 질의 문자열에서 이름 하나를 읽습니다. 없거나 비어 있으면 `None`입니다.
///
/// `GET /api/v1/activity`(M7)의 `session`·`host`·`project`도 이 함수로 읽습니다.
pub(super) fn name(query: Option<&str>, key: &str) -> Result<Option<String>, AppError> {
    let Some(raw) = single(query, key)? else {
        return Ok(None);
    };
    let text = decode(raw)?;
    Ok((!text.is_empty()).then_some(text))
}

/// 질의 문자열의 한 조각을 읽습니다. percent 표기(`%XX`)는 풀고 `+`는 글자
/// 그대로 둡니다.
///
/// `+`를 공백으로 바꾸지 않는 이유는 시각 때문입니다. RFC 3339 시각은
/// `+09:00` 같은 시간대를 될 수 있고, 브라우저의 `URLSearchParams`는 공백을
/// `+`가 아니라 `%20`으로 적습니다.
fn decode(text: &str) -> Result<String, AppError> {
    let bytes = text.as_bytes();
    if !bytes.contains(&b'%') {
        return Ok(text.to_owned());
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte != b'%' {
            out.push(byte);
            index += 1;
            continue;
        }
        let digits = bytes
            .get(index + 1..index + 3)
            .ok_or_else(|| AppError::BadRequest(INVALID_QUERY.to_owned()))?;
        let digit = |byte: &u8| {
            char::from(*byte)
                .to_digit(16)
                .ok_or_else(|| AppError::BadRequest(INVALID_QUERY.to_owned()))
        };
        let value = digit(&digits[0])? * 16 + digit(&digits[1])?;
        out.push(u8::try_from(value).unwrap_or(u8::MAX));
        index += 3;
    }
    String::from_utf8(out).map_err(|_| AppError::BadRequest(INVALID_QUERY.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::overview::include_ended;
    use crate::map::MapError;
    use crate::map::snapshot::live;
    use axum::body::to_bytes;

    const T: i64 = 1_733_082_242;
    /// `T`는 2024-12-01T19:44:02Z입니다. 그날 0시의 유닉스 시각(초)입니다.
    const MIDNIGHT: i64 = T - 71_042;
    /// [`MIDNIGHT`]의 RFC 3339 표기입니다.
    const NIGHT: &str = "2024-12-01T00:00:00Z";

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid")
    }

    /// 오류는 글자로 바꿔 비교합니다(`AppError`는 `PartialEq`가 아닙니다).
    fn parsed_map_query(query: Option<&str>) -> Result<(Option<Timestamp>, bool), String> {
        map_query(query)
            .map(|query| (query.at, query.all))
            .map_err(|err| err.to_string())
    }

    fn range(query: Option<&str>, now: Timestamp) -> Result<(Timestamp, Timestamp), String> {
        timeline_query(query, now)
            .map(|query| (query.from, query.to))
            .map_err(|err| err.to_string())
    }

    #[test]
    fn the_map_time_is_optional_and_must_be_rfc3339() {
        assert_eq!(parsed_map_query(None), Ok((None, false)));
        assert_eq!(parsed_map_query(Some("all=1")), Ok((None, true)));
        assert_eq!(
            parsed_map_query(Some("at=2024-12-01T19:44:02Z")),
            Ok((Some(at(T)), false))
        );
        assert_eq!(
            parsed_map_query(Some("at=2024-12-01T19:44:02.000Z&all=true")),
            Ok((Some(at(T)), true))
        );
        // 시간대가 있으면 UTC로 맞춥니다. `+`는 글자 그대로 남아 시간대로 읽힙니다.
        assert_eq!(
            parsed_map_query(Some("at=2024-12-02T04:44:02+09:00")),
            Ok((Some(at(T)), false))
        );
        assert_eq!(
            parsed_map_query(Some("at=2024-12-02T04:44:02%2B09:00")),
            Ok((Some(at(T)), false))
        );
        for bad in [
            "at=",
            "at=soon",
            "at=2024-12-01",
            "at=1",
            "at=a&at=b",
            "all=2",
        ] {
            assert!(parsed_map_query(Some(bad)).is_err(), "{bad:?}");
        }
        assert_eq!(parsed_map_query(Some("at=soon")).unwrap_err(), "invalid_at");
    }

    #[test]
    fn download_is_a_flag_with_the_same_rules_as_all() {
        let download = |query: Option<&str>| flag(query, "download").map_err(|err| err.to_string());
        assert_eq!(download(None), Ok(false));
        assert_eq!(download(Some("at=2024-12-01T00:00:00Z")), Ok(false));
        assert_eq!(download(Some("download=1")), Ok(true));
        assert_eq!(download(Some("download=true&all=1")), Ok(true));
        assert_eq!(download(Some("download=0")), Ok(false));
        assert_eq!(download(Some("download=false")), Ok(false));
        assert_eq!(
            download(Some("download=yes")).unwrap_err(),
            "the query parameter `download` must be 0 or 1, not \"yes\""
        );
        assert_eq!(
            download(Some("download=1&download=0")).unwrap_err(),
            "the query parameter `download` appears more than once"
        );
        // 다른 매개변수는 보지 않습니다. `all`도 같은 함수로 읽습니다.
        assert_eq!(download(Some("all=1")), Ok(false));
        assert_eq!(
            include_ended(Some("all=1")).map_err(|err| err.to_string()),
            Ok(true)
        );
    }

    #[tokio::test]
    async fn an_svg_response_is_never_cached_and_downloads_under_its_name() {
        let svg = crate::map::render_svg(&live(&[], &[], at(T), None, false));
        let response = svg_response(svg, None);
        let inline = response.headers().clone();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            inline.get(header::CONTENT_TYPE),
            Some(&HeaderValue::from_static("image/svg+xml; charset=utf-8"))
        );
        assert_eq!(
            inline.get(header::CACHE_CONTROL),
            Some(&HeaderValue::from_static("no-store"))
        );
        assert_eq!(
            inline.get(header::X_CONTENT_TYPE_OPTIONS),
            Some(&HeaderValue::from_static("nosniff"))
        );
        // 문서로 직접 열 수 있는 SVG라 아이콘과 같은 정책을 싣습니다.
        assert_eq!(
            inline
                .get(header::CONTENT_SECURITY_POLICY)
                .and_then(|value| value.to_str().ok()),
            Some(crate::ui::SVG_CONTENT_SECURITY_POLICY)
        );
        assert!(
            !inline.contains_key(header::CONTENT_DISPOSITION),
            "inline unless asked"
        );
        let (_, body) = response.into_parts();
        let text = to_bytes(body, 1 << 20).await.expect("a body");
        assert!(text.starts_with(b"<svg xmlns=\"http://www.w3.org/2000/svg\""));

        // 내려받기면 첨부 파일입니다. 구조 맵의 이름은 기준 시각(UTC)이고 타임라인은
        // 기간의 끝입니다.
        let response = svg_response(
            String::new(),
            Some(format!("ccwatch-map-{}.svg", at(T).utc_compact())),
        );
        let parts = response.headers().clone();
        assert_eq!(
            parts.get(header::CACHE_CONTROL),
            Some(&HeaderValue::from_static("no-store"))
        );
        assert_eq!(
            parts.get(header::CONTENT_DISPOSITION),
            Some(&HeaderValue::from_static(
                "attachment; filename=\"ccwatch-map-20241201-194402.svg\""
            ))
        );
        let response = svg_response(
            String::new(),
            Some(format!("ccwatch-timeline-{}.svg", at(T).utc_compact())),
        );
        assert_eq!(
            response.headers().get(header::CONTENT_DISPOSITION),
            Some(&HeaderValue::from_static(
                "attachment; filename=\"ccwatch-timeline-20241201-194402.svg\""
            ))
        );
        // 이름이 없으면(내려받기가 아님) 첨부 머리글이 없습니다(위에서 `inline`로
        // 확인했습니다). 내려받기면 같은 형식·보관 정책 머리글이 남아 있습니다.
        assert_eq!(
            parts.get(header::CONTENT_TYPE),
            Some(&HeaderValue::from_static("image/svg+xml; charset=utf-8"))
        );
        assert_eq!(
            parts.get(header::CONTENT_SECURITY_POLICY),
            Some(&HeaderValue::from_static(
                crate::ui::SVG_CONTENT_SECURITY_POLICY
            ))
        );
    }

    #[test]
    fn an_attachment_header_never_fails() {
        assert_eq!(
            attachment("ccwatch-map-20241201-194402.svg"),
            HeaderValue::from_static("attachment; filename=\"ccwatch-map-20241201-194402.svg\"")
        );
        // 머리글에 쓸 수 없는 글자가 섞이면 이름 없이 첨부라는 사실만 남깁니다.
        assert_eq!(
            attachment("bad\nname"),
            HeaderValue::from_static("attachment")
        );
    }

    #[test]
    fn the_timeline_range_defaults_to_the_last_six_hours() {
        let now = at(T);
        let six_hours = 21_600;
        assert_eq!(range(None, now), Ok((at(T - six_hours), now)));
        assert_eq!(range(Some("host=mac-c"), now), Ok((at(T - six_hours), now)));
        // `to`만 있으면 그때부터 6시간 전까지입니다.
        let to = format!("to={NIGHT}");
        assert_eq!(
            range(Some(&to), now),
            Ok((at(MIDNIGHT - six_hours), at(MIDNIGHT)))
        );
        // `from`만 있으면 지금까지입니다.
        let from = format!("from={NIGHT}");
        assert_eq!(range(Some(&from), now), Ok((at(MIDNIGHT), now)));
        // 둘 다 있으면 그대로입니다. 정확히 7일은 받습니다.
        let week = format!("from={NIGHT}&to=2024-12-08T00:00:00Z");
        assert_eq!(
            range(Some(&week), now),
            Ok((at(MIDNIGHT), at(MIDNIGHT + 604_800)))
        );
        assert_eq!(DEFAULT_RANGE, Duration::from_secs(21_600));
    }

    #[test]
    fn the_timeline_range_is_bounded_and_ordered() {
        let now = at(T + 10 * 86_400);
        let long = format!("from={NIGHT}&to=2024-12-08T00:00:01Z");
        assert_eq!(range(Some(&long), now).unwrap_err(), "range_too_long");
        let inverted = "from=2024-12-02T00:00:00Z&to=2024-12-01T00:00:00Z";
        assert_eq!(range(Some(inverted), now).unwrap_err(), "inverted_range");
        for (query, code) in [
            ("from=soon", "invalid_from"),
            ("to=", "invalid_to"),
            // `to`를 먼저 읽습니다.
            ("from=1&to=2", "invalid_to"),
            ("from=1&to=2024-12-01T00:00:00Z", "invalid_from"),
            (
                "to=a&to=b",
                "the query parameter `to` appears more than once",
            ),
        ] {
            assert_eq!(range(Some(query), now).unwrap_err(), code, "{query:?}");
        }
        // 검사는 DB를 읽기 전에 끝나므로 `now`보다 늦은 기간도 같은 규칙입니다.
        let future = "from=2999-01-01T00:00:00Z&to=2999-01-01T01:00:00Z";
        assert!(range(Some(future), now).is_ok());
    }

    #[test]
    fn host_and_project_are_optional_exact_names() {
        let now = at(T);
        let query = |text: &str| timeline_query(Some(text), now).map_err(|err| err.to_string());
        let both = query("host=mac-c&project=%7E%2Fworking%2Ftools%2Fccwatch").expect("ok");
        assert_eq!(both.host.as_deref(), Some("mac-c"));
        assert_eq!(both.project.as_deref(), Some("~/working/tools/ccwatch"));
        // 빈 값은 없는 것입니다. 있는 이름과 맞는 것이 없으면 빈 타임라인일 뿐입니다.
        for empty in ["host=", "project=", "host=&project="] {
            let parsed = query(empty).expect("ok");
            assert_eq!((parsed.host, parsed.project), (None, None), "{empty:?}");
        }
        assert!(
            query("host=a&host=b")
                .unwrap_err()
                .contains("more than once")
        );
        // 모르는 매개변수는 다른 끝점과 같이 무시합니다(`all`은 아래에서 따로 봅니다).
        assert!(query("limit=5").is_ok());
        // 시각·기간·이름 차례로 읽으므로 여러 값이 틀리면 앞의 것이 먼저 400입니다.
        assert_eq!(query("to=soon&all=2").unwrap_err(), "invalid_to");
        assert!(
            query("all=2&host=a&host=b")
                .unwrap_err()
                .contains("more than once")
        );
    }

    /// 타임라인 두 끝점의 질의를 (from, to, 기기, 프로젝트, all)으로 옮긴 것입니다.
    type Parsed = (Timestamp, Timestamp, Option<String>, Option<String>, bool);

    fn full_query(query: Option<&str>) -> Result<Parsed, String> {
        timeline_query(query, at(T))
            .map(|query| (query.from, query.to, query.host, query.project, query.all))
            .map_err(|err| err.to_string())
    }

    #[test]
    fn the_timeline_all_flag_is_off_by_default() {
        // `all=1`은 창 내내 죽어 있던 줄도 넣습니다. 뜻은 다르지만 `/api/v1/sessions`의
        // `all`과 같은 규칙과 글로 읽습니다.
        let (_, _, host, project, all) = full_query(None).expect("ok");
        assert_eq!((host, project, all), (None, None, false));
        let (_, _, host, project, all) =
            full_query(Some("host=mac-c&project=%7E%2Fp&all=1")).expect("ok");
        assert_eq!(
            (host.as_deref(), project.as_deref(), all),
            (Some("mac-c"), Some("~/p"), true)
        );
        for (text, all) in [("all=0", false), ("all=false", false), ("all=true", true)] {
            assert_eq!(full_query(Some(text)).expect("ok").4, all, "{text:?}");
        }
        for bad in ["all=", "all=2", "all=yes", "all=1&all=0"] {
            assert!(
                full_query(Some(bad)).unwrap_err().contains("`all`"),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn percent_encoding_is_decoded_but_a_plus_stays() {
        fn decoded(text: &str) -> Result<String, String> {
            decode(text).map_err(|err| err.to_string())
        }
        assert_eq!(decoded("plain"), Ok("plain".to_owned()));
        assert_eq!(decoded("%7Eworking"), Ok("~working".to_owned()));
        assert_eq!(
            decoded("%ed%95%9c%ea%b5%ad%ec%96%b4"),
            Ok("한국어".to_owned())
        );
        assert_eq!(decoded("a+b"), Ok("a+b".to_owned()));
        assert_eq!(
            decoded("2024-12-02T01:25:00+09:00").expect("ok"),
            "2024-12-02T01:25:00+09:00"
        );
        for bad in ["%2", "%zz", "%2G", "100%", "%ff"] {
            assert_eq!(decoded(bad).unwrap_err(), INVALID_QUERY, "{bad:?}");
        }
    }

    #[test]
    fn map_errors_are_400_with_their_code() {
        for (error, code) in [
            (MapError::BeforeRecordedHistory, "before_recorded_history"),
            (MapError::RangeTooLong, "range_too_long"),
            (MapError::InvertedRange, "inverted_range"),
        ] {
            assert_eq!(AppError::from(error).to_string(), code);
        }
    }

    #[test]
    fn headless_parameter_accepts_only_all() {
        let parse = |q: Option<&str>| show_all_headless(q).map_err(|err| err.to_string());
        assert_eq!(parse(None), Ok(false));
        assert_eq!(parse(Some("")), Ok(false));
        assert_eq!(parse(Some("all=1")), Ok(false));
        assert_eq!(parse(Some("headless=all")), Ok(true));
        assert_eq!(parse(Some("all=1&headless=all")), Ok(true));
        for bad in [
            "headless",
            "headless=",
            "headless=1",
            "headless=true",
            "headless=fold",
            "headless=all&headless=all",
        ] {
            let err = parse(Some(bad)).expect_err("must reject invalid headless");
            assert!(err.contains("headless"), "{bad:?} -> {err}");
        }
    }

    #[test]
    fn links_parameter_defaults_to_on_and_rejects_bad_values() {
        let parse = |q: Option<&str>| include_links(q).map_err(|err| err.to_string());
        assert_eq!(parse(None), Ok(true));
        assert_eq!(parse(Some("")), Ok(true));
        assert_eq!(parse(Some("all=1")), Ok(true));
        assert_eq!(parse(Some("links=1")), Ok(true));
        assert_eq!(parse(Some("links=true")), Ok(true));
        assert_eq!(parse(Some("links=0")), Ok(false));
        assert_eq!(parse(Some("links=false")), Ok(false));
        assert_eq!(parse(Some("all=1&links=0")), Ok(false));
        for bad in ["links", "links=", "links=2", "links=yes", "links=0&links=1"] {
            let err = parse(Some(bad)).expect_err("must reject invalid links");
            assert!(err.contains("`links`"), "{bad:?} -> {err}");
        }
    }
}
