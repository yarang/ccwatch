//! 토큰 사용량 끝점 (M8 1단계, docs/tasks/m8.md §1.2·§1.4·§2).
//!
//! ```text
//! POST /api/v1/usage      기기가 묶음별 누계를 보냅니다. 저장(덮어쓰기) (기기 토큰 필요)
//! GET  /api/v1/usage      기간의 합계를 묶는 기준별로 (인증 없음, 다른 읽기 끝점과 같음)
//! GET  /api/v1/usage.svg  기간의 합계를 날짜(시간)별 쌓은 막대로 그린 그림 (M8 2단계)
//! ```
//!
//! # `POST /api/v1/usage`
//!
//! 인증은 `POST /api/v1/ingest`와 같습니다(`agents`). 모르는 토큰은 401, 본문의 `host`가
//! 토큰의 기기와 다르면 403입니다. 본문은 `{"host":"…","rows":[…]}`이고 한 번에 최대
//! 2,000행입니다. 행은 묶음 `(session_id, model, source, bucket)`의 누계라 같은 행을
//! 다시 보내면 hub는 덮어쓰기만 합니다(멱등). 그래서 기기는 실패하면 그대로 다시
//! 보냅니다.
//!
//! 검사에 어긋난 본문은 **통째로** 받지 않습니다. 400과 `{"error": "<코드>"}`입니다.
//!
//! | 코드 | 뜻 |
//! |---|---|
//! | `too_many_rows` | 행이 2,000개를 넘습니다 |
//! | `invalid_body` | 본문의 모양이 맞지 않습니다(필수 필드 누락, 다른 자료형, JSON 아님) |
//! | `invalid_session_id` | 세션 id가 비어 있거나 제어 문자가 있거나 너무 깁니다 |
//! | `invalid_model` | 모델 이름이 비어 있거나 제어 문자가 있거나 100자를 넘습니다 |
//! | `invalid_source` | `source`가 `main`·`subagent`가 아닙니다 |
//! | `invalid_bucket` | `bucket`이 RFC 3339 시각이 아니거나 UTC 정시가 아닙니다 |
//! | `invalid_counter` | 누계가 음수이거나 정수가 아니거나 64비트를 넘습니다 |
//!
//! serde의 오류 메시지는 본문의 값을 되풀이할 수 있어 응답에 넘기지 않습니다. 코드만
//! 넘깁니다([`usage_body_code`]). 본문이 1 MiB를 넘으면 413입니다.
//!
//! # `GET /api/v1/usage`
//!
//! `?from=&to=&group=host|model|provider|day|session&host=&model=&provider=&session=`입니다.
//! 기본 기간은 지금부터 30일이고 최대 400일입니다. 기간의 오류는 타임라인과 같은
//! 코드입니다(`invalid_from`·`invalid_to`·`range_too_long`·`inverted_range`). `group`이
//! 다섯 이름 중 하나가 아니면 `invalid_group`입니다. `group=day`의 날짜는 hub의
//! `[mattermost] timezone`(없으면 `UTC`)으로 셉니다.
//!
//! 걸러내기는 글자까지 같은 것만 남깁니다. `provider`(2단계)는 모델 이름의 접두사로
//! 정한 제공자(`usage::Providers`, `hub.toml`의 `[[usage.providers]]`가 앞에서 맞아
//! 봅니다)이고 `session`(2단계)은 세션 상세 그림이 씁니다.
//!
//! 응답의 행(2단계): `group=model`의 행마다 `provider`가 붙고 `group=provider`의 행은
//! `provider`를 열쇠로 합니다(제공자 이름순, `기타`가 마지막). 1단계의 열쇠와 모양은
//! 그대로입니다.
//!
//! 모델 `<synthetic>`(Claude Code의 내부 자리표시자, 토큰이 모두 0)은 **읽기에서
//! 뺍니다.** 행은 저장돼 있지만 이 끝점·세션 JSON·그림 어디에도 나오지 않습니다.
//!
//! 응답에는 기기 이름·모델 이름·제공자 이름·세션 id와 정수만 있습니다. 대화
//! 내용·경로는 들어 있지 않습니다. 기기가 그런 것을 보내지 않기 때문입니다.
//!
//! # `GET /api/v1/usage.svg` (M8 2단계)
//!
//! 질의·기간·오류는 `GET /api/v1/usage`와 같습니다(`group`은 보지 않습니다). 더
//! 받는 것은 셋입니다.
//!
//! | 매개변수 | 뜻 |
//! |---|---|
//! | `hide_cache_read=1` | 캐시 읽기를 그리지 않습니다(기본: 보임). 설명에는 남습니다 |
//! | `hourly=1` | 막대를 1시간묶음으로 그립니다(기본: 날짜). 48시간까지이고 넘으면 `range_too_long`입니다 |
//! | `download=1` | `Content-Disposition: attachment`와 파일 이름 `ccwatch-usage-<기간의 끝>.svg` |
//!
//! 그림은 허브가 만들어 **같은 질의면 늘 같은 그림**입니다(`map::svg_usage`). 묶음이
//! 없는 날짜(시간)도 빈 자리로 그립니다. 날짜와 축의 시각은 `group=day`와 같은
//! 시간대로 세고 그 이름이 그림에 적힙니다. 응답 머리글은 `/api/v1/timeline.svg`와
//! 같습니다(`map`).
//!
//! **세션 그림**(`session=<id>`만 있고 `from`·`to`가 없을 때)은 기간이 그 세션의 묶음을
//! 모두 덮습니다(처음 묶음 ~ 마지막 묶음 + 1시간, 400일 상한). `hourly`를 적지 않으면
//! 48시간 이하일 때 1시간 막대, 그 밖은 하루 막대입니다. 세션 상세의 "사용량"이
//! 이 꼴로 받습니다.

use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::RawQuery;
use axum::extract::State;
use axum::extract::rejection::BytesRejection;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::routing::post;
use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::MAX_USAGE_BYTES;
use ccwatch_core::wire::MAX_USAGE_ROWS;
use ccwatch_core::wire::UsageBody;
use ccwatch_core::wire::UsageError;
use ccwatch_core::wire::UsageResponse;
use ccwatch_core::wire::usage_body_code;
use jiff::tz::TimeZone;
use tower::ServiceBuilder;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::timeout::TimeoutLayer;

use crate::error::AppError;
use crate::error::HubError;
use crate::http::agents::AGENT_REQUEST_TIMEOUT;
use crate::http::agents::Agent;
use crate::http::map::name;
use crate::http::map::svg_response;
use crate::http::map::time;
use crate::http::overview::flag;
use crate::map::check_range_within;
use crate::map::id8;
use crate::map::render_usage_svg;
use crate::map::svg_usage::Chart;
use crate::map::svg_usage::Scope;
use crate::map::svg_usage::day_bars;
use crate::map::svg_usage::hour_bars;
use crate::state::AppState;
use crate::usage::DEFAULT_RANGE;
use crate::usage::Group;
use crate::usage::MAX_RANGE;
use crate::usage::Report;
use crate::usage::UsageQuery;
use crate::usage::UsageTotals;
use crate::usage::report as assemble;

/// 읽기 요청 하나가 끝나야 하는 시간입니다(`overview`과 같습니다).
const READ_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// 시간별 그림(`hourly=1`)으로 볼 수 있는 가장 긴 기간입니다. 이보다 길면 막대가
/// 너무 촘촘해 읽을 수 없습니다(하루 24개 · 이틀).
const HOURLY_MAX: time::Duration = time::Duration::hours(48);

/// 내려받는 사용량 그림 파일 이름의 앞부분입니다. 뒤에 기간의 끝(`to`,
/// `YYYYMMDD-HHMMSS`, UTC)과 `.svg`가 붙습니다.
const USAGE_DOWNLOAD_NAME: &str = "ccwatch-usage-";

/// 토큰 사용량 끝점의 라우터입니다.
///
/// 쓰기(`POST`)는 에이전트 쓰기 끝점과 같은 상한입니다(본문 1 MiB, 30초). 읽기(`GET`)는
/// 다른 읽기 끝점과 같습니다(10초).
pub(crate) fn router() -> Router<AppState> {
    let write = ServiceBuilder::new()
        .layer(RequestBodyLimitLayer::new(MAX_USAGE_BYTES))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            AGENT_REQUEST_TIMEOUT,
        ));
    let read = || {
        ServiceBuilder::new().layer(TimeoutLayer::with_status_code(
            StatusCode::SERVICE_UNAVAILABLE,
            READ_REQUEST_TIMEOUT,
        ))
    };
    Router::new()
        .route(
            "/api/v1/usage",
            get(usage_report)
                .layer(read())
                .merge(post(upload).layer(write)),
        )
        .route("/api/v1/usage.svg", get(usage_svg).layer(read()))
}

/// `POST /api/v1/usage`: 기기가 보낸 묶음별 누계를 저장합니다(덮어쓰기).
async fn upload(
    agent: Agent,
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<UsageResponse>, AppError> {
    let body = body?;
    // 모양이 다른 본문은 코드로만 알립니다. serde의 메시지는 본문의 값을 되풀이할 수
    // 있습니다.
    let request: UsageBody = serde_json::from_slice(&body)
        .map_err(|err| AppError::BadRequest(usage_body_code(&err).code().to_owned()))?;
    AppError::check_host(&agent.0.name, &request.host)?;
    check(&request)?;
    let agent = agent.0;
    let upserted = state
        .blocking(move |store| store.usage_upsert(&agent.name, &request.rows, Timestamp::now()))
        .await?;
    Ok(Json(UsageResponse {
        server_time: Timestamp::now(),
        upserted,
    }))
}

/// 저장 전에 묶음을 검사합니다(§1.4). 거절하면 통째로 저장되지 않습니다.
fn check(request: &UsageBody) -> Result<(), AppError> {
    if request.rows.len() > MAX_USAGE_ROWS {
        return Err(code(UsageError::TooManyRows));
    }
    for row in &request.rows {
        row.check().map_err(code)?;
    }
    Ok(())
}

/// 검사 오류를 400 응답으로 옮깁니다. 본문은 `{"error": "<코드>"}`입니다.
fn code(error: UsageError) -> AppError {
    AppError::BadRequest(error.code().to_owned())
}

/// `GET /api/v1/usage`: 기간의 사용량을 묶는 기준별 합계로 돌려줍니다.
async fn usage_report(
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
) -> Result<Json<Report>, AppError> {
    let query = usage_query(query.as_deref(), Timestamp::now())?;
    let (zone, timezone) = day_zone(&state);
    let server_time = Timestamp::now();
    let totals = read_totals(&state, query.clone()).await?;
    let report = assemble(
        &query,
        totals,
        server_time,
        &zone,
        &timezone,
        state.store().usage_providers(),
    )?;
    Ok(Json(report))
}

/// `GET /api/v1/usage.svg`: 기간의 사용량을 날짜(또는 시간)별 쌓은 막대로 그린
/// 것입니다 (M8 2단계).
///
/// 질의·기간·오류는 `GET /api/v1/usage`와 같습니다(`group`은 보지 않습니다. 그림은
/// 늘 기간의 1시간 묶음을 읽습니다). `hourly=1`이면 1시간마다 한 막대이고(48시간
///까지) 아니면 하루마다 한 막대입니다. `download=1`이면 첨부 파일로 내려오고 이름은
/// 기간의 끝(`to`, UTC)입니다.
///
/// # 세션 그림
///
/// `session`만 있고 `from`·`to`가 없으면(세션 상세의 "사용량" 그림) 기간은 **그 세션의
/// 묶음을 모두 덮는 것**입니다: 처음 묶음부터 마지막 묶음의 한 시간 뒤까지
/// ([`Store::usage_extent`](crate::Store::usage_extent)). 세션 JSON의 `started_at`으로
/// 정하지 않습니다. 기기가 허브에 닿지 않은 채 작업한 뒤 나중에 보낸 세션은 묶음이
/// `started_at`보다 앞서기 때문입니다. 400일을 넘으면 끝에서 400일입니다. 이때
/// `hourly`를 적지 않으면 기간이 48시간 이하일 때만 1시간 막대입니다(적으면 그
/// 값 그대로입니다). 읽을 묶음이 없는 세션은 빈 그림입니다.
async fn usage_svg(
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
) -> Result<Response, AppError> {
    let raw = query.as_deref();
    let mut query = usage_query(raw, Timestamp::now())?;
    let download = flag(raw, "download")?;
    let hide_cache_read = flag(raw, "hide_cache_read")?;
    let hourly = opt_flag(raw, "hourly")?;
    let session_picture = query.session.is_some() && !has_key(raw, "from") && !has_key(raw, "to");
    if session_picture
        && let Some(session) = query.session.clone()
        && let Some((first, last)) = state
            .blocking(move |store| store.usage_extent(&session))
            .await?
    {
        // 창은 끝을 빼므로 마지막 묶음의 한 시간 뒤까지입니다. 400일을 넘으면 끝에서
        // 400일입니다.
        let to = last.checked_add(time::Duration::hours(1)).unwrap_or(last);
        let limit = to.checked_sub(MAX_RANGE);
        query.from = limit.filter(|limit| first < *limit).unwrap_or(first);
        query.to = to;
    }
    // 세션 그림에서 `hourly`를 적지 않으면 기간이 48시간 이하일 때 1시간 막대입니다.
    let hourly = hourly.unwrap_or(session_picture && within(query.from, query.to, HOURLY_MAX));
    if hourly {
        check_range_within(query.from, query.to, HOURLY_MAX)?;
    }
    query.group = Group::Day;
    let (zone, timezone) = day_zone(&state);
    let hours = match read_totals(&state, query.clone()).await? {
        UsageTotals::Hours(hours) => hours,
        // 저장소는 날짜 묶기에 1시간 묶음만 돌려줍니다. 다른 꼴이 오면 버그입니다.
        _ => return Err(AppError::Internal(HubError::UsageShape)),
    };
    let bars = if hourly {
        hour_bars(hours, query.from, query.to, &zone)
    } else {
        day_bars(hours, query.from, query.to, &zone)
    };
    // 머리줄에 적을 걸러내기입니다. 적은 차례로 모읍니다.
    let mut scope = Vec::new();
    for (key, value) in [
        ("기기", query.host.as_deref()),
        ("제공자", query.provider.as_deref()),
        ("모델", query.model.as_deref()),
    ] {
        if let Some(value) = value {
            scope.push(Scope {
                key,
                value: value.to_owned(),
            });
        }
    }
    if let Some(session) = query.session.as_deref() {
        // 세션 id는 앞 8자만 적습니다(운영자가 세션을 가리키는 짧은 이름).
        scope.push(Scope {
            key: "세션",
            value: id8(session),
        });
    }
    let chart = Chart {
        from: query.from,
        to: query.to,
        bars,
        hourly,
        hide_cache_read,
        timezone,
        scope,
    };
    let name = download.then(|| format!("{USAGE_DOWNLOAD_NAME}{}.svg", query.to.utc_compact()));
    Ok(svg_response(render_usage_svg(&chart), name))
}

/// 날짜 묶기의 시간대와 그 이름입니다. `[mattermost] timezone`이고 표가 없으면
/// UTC입니다. `GET /api/v1/usage?group=day`와 그림이 같은 시간대로 셉니다.
fn day_zone(state: &AppState) -> (TimeZone, String) {
    match state.mattermost() {
        Some(mattermost) => {
            let (zone, name) = mattermost.day_zone();
            (zone.clone(), name.to_owned())
        }
        None => (TimeZone::UTC, "UTC".to_owned()),
    }
}

/// 기간 안의 1시간 묶음별 합계를 블로킹 풀에서 읽습니다(`usage_totals`).
async fn read_totals(state: &AppState, query: UsageQuery) -> Result<UsageTotals, AppError> {
    state
        .blocking(move |store| store.usage_totals(&query))
        .await
}

/// 질의 문자열에 `key`가 있는지입니다(값이 비어 있어도 있습니다).
fn has_key(query: Option<&str>, key: &str) -> bool {
    query.is_some_and(|query| {
        query
            .split('&')
            .filter(|pair| !pair.is_empty())
            .any(|pair| pair.split_once('=').unwrap_or((pair, "")).0 == key)
    })
}

/// 깃발 하나를 읽습니다. 질의에 없으면 `None`입니다(끝점이 기본값을 정합니다). 값은
/// `flag`와 같은 규칙입니다(0 아니면 1, 두 번 나오면 400).
fn opt_flag(query: Option<&str>, key: &str) -> Result<Option<bool>, AppError> {
    if !has_key(query, key) {
        return Ok(None);
    }
    flag(query, key).map(Some)
}

/// 기간이 `max` 안인지입니다(길이는 초로 셉니다).
fn within(from: Timestamp, to: Timestamp, max: time::Duration) -> bool {
    time::Duration::seconds(to.unix_timestamp().saturating_sub(from.unix_timestamp())) <= max
}

/// `/api/v1/usage`의 질의를 읽고 기본값을 채웁니다. 기간도 여기서 검사합니다.
/// `GET /api/v1/usage.svg`도 같은 함수로 읽습니다.
///
/// 기본값은 `to = now`, `from = to - 30일`입니다. 시각이 하나만 있어도 이 규칙
/// 그대로입니다(`map`의 타임라인과 같은 차례). 기간은 [`MAX_RANGE`](400일)까지이고
/// 거꾸로 된 기간은 받지 않습니다. 시각·기간·기준·이름 차례로 읽으므로 여러 값이
/// 잘못됐을 때는 앞의 것이 먼저 400이 됩니다. 없는 이름·빈 이름은 걸러내지 않습니다.
/// 제공자가 실제로 있는 이름인지도 여기서 보지 않습니다(없는 이름은 빈 결과일
/// 뿐입니다).
fn usage_query(query: Option<&str>, now: Timestamp) -> Result<UsageQuery, AppError> {
    let to = time(query, "to")?.unwrap_or(now);
    let from = match time(query, "from")? {
        Some(from) => from,
        // 연도 0 근처라 30일을 뺄 수 없는 `to`는 받지 않습니다.
        None => to
            .checked_sub(DEFAULT_RANGE)
            .ok_or_else(|| AppError::BadRequest("invalid_to".to_owned()))?,
    };
    check_range_within(from, to, MAX_RANGE)?;
    let group = match name(query, "group")? {
        Some(word) => {
            Group::parse(&word).ok_or_else(|| AppError::BadRequest("invalid_group".to_owned()))?
        }
        None => Group::Host,
    };
    Ok(UsageQuery {
        from,
        to,
        group,
        host: name(query, "host")?,
        model: name(query, "model")?,
        provider: name(query, "provider")?,
        session: name(query, "session")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::usage::USAGE_KEEP;

    const T: i64 = 1_796_947_200; // 2026-12-11T00:00:00Z
    const DAY: i64 = 86_400;

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid")
    }

    fn parsed(query: Option<&str>) -> Result<UsageQuery, String> {
        usage_query(query, at(T + 10 * DAY)).map_err(|err| err.to_string())
    }

    #[test]
    fn the_range_defaults_to_thirty_days_and_the_group_to_host() {
        let query = parsed(None).expect("defaults");
        assert_eq!(
            (query.from, query.to),
            (at(T + 10 * DAY - 30 * DAY), at(T + 10 * DAY))
        );
        assert_eq!(query.group, Group::Host);
        assert_eq!(
            (query.host, query.model, query.provider, query.session),
            (None, None, None, None)
        );
        let query = parsed(Some("host=mac-c&model=glm-5.4")).expect("filters");
        assert_eq!(query.host.as_deref(), Some("mac-c"));
        assert_eq!(query.model.as_deref(), Some("glm-5.4"));
        // 2단계의 걸러내기(제공자·세션)도 같은 규칙입니다.
        let query = parsed(Some(
            "provider=Z.ai&session=caafa479-2eb5-46ea-a355-7cb7625fe2e2",
        ))
        .expect("more filters");
        assert_eq!(query.provider.as_deref(), Some("Z.ai"));
        assert_eq!(
            query.session.as_deref(),
            Some("caafa479-2eb5-46ea-a355-7cb7625fe2e2")
        );
        // 제공자 이름에 빈칸이나 특수 문자가 있어도 글자까지 같습니다(percent 표기).
        let query = parsed(Some("provider=%EA%B8%B0%ED%83%80")).expect("korean");
        assert_eq!(query.provider.as_deref(), Some("기타"));
        for group in Group::ALL {
            assert_eq!(
                parsed(Some(&format!("group={}", group.as_str())))
                    .expect("a group")
                    .group,
                group
            );
        }
        // 빈 이름·빈 기준은 없는 것입니다. 모르는 매개변수는 무시합니다.
        let query =
            parsed(Some("group=&host=&model=&provider=&session=&limit=5")).expect("empty values");
        assert_eq!(
            (
                query.group,
                query.host,
                query.model,
                query.provider,
                query.session
            ),
            (Group::Host, None, None, None, None)
        );
        assert_eq!(DEFAULT_RANGE.whole_days(), 30);
        assert_eq!(MAX_RANGE.whole_days(), 400);
        assert_eq!(USAGE_KEEP.whole_days(), MAX_RANGE.whole_days());
        // 정확히 400일은 받고 1초라도 더면 거절합니다.
        let exact = format!(
            "from={}&to={}",
            at(T).to_string().replace(':', "%3A"),
            at(T + 400 * DAY).to_string().replace(':', "%3A")
        );
        assert!(parsed(Some(&exact)).is_ok());
        let long = format!(
            "from={}&to={}",
            at(T).to_string().replace(':', "%3A"),
            at(T + 400 * DAY + 1).to_string().replace(':', "%3A")
        );
        assert_eq!(parsed(Some(&long)).unwrap_err(), "range_too_long");
    }

    #[test]
    fn bad_queries_are_400_with_codes() {
        for (query, code) in [
            ("group=hour", "invalid_group"),
            ("group=Host", "invalid_group"),
            (
                "group=day&group=model",
                "the query parameter `group` appears more than once",
            ),
            ("from=soon", "invalid_from"),
            ("to=", "invalid_to"),
            (
                "host=a&host=b",
                "the query parameter `host` appears more than once",
            ),
            (
                "model=a&model=b",
                "the query parameter `model` appears more than once",
            ),
            (
                "provider=a&provider=b",
                "the query parameter `provider` appears more than once",
            ),
            (
                "session=a&session=b",
                "the query parameter `session` appears more than once",
            ),
            ("from=%zz", "invalid_query"),
        ] {
            assert_eq!(parsed(Some(query)).unwrap_err(), code, "{query:?}");
        }
        let inverted = format!(
            "from={}&to={}",
            at(T).to_string().replace(':', "%3A"),
            at(T - DAY).to_string().replace(':', "%3A")
        );
        assert_eq!(parsed(Some(&inverted)).unwrap_err(), "inverted_range");
        // 여러 값이 틀리면 앞의 것이(시각 → 기간 → 기준 → 이름) 먼저 400입니다.
        assert_eq!(
            parsed(Some("to=soon&group=hour")).unwrap_err(),
            "invalid_to"
        );
        let too_long = format!(
            "from={}&to={}",
            at(T).to_string().replace(':', "%3A"),
            at(T + 401 * DAY).to_string().replace(':', "%3A")
        );
        assert_eq!(
            parsed(Some(&format!("{too_long}&group=hour"))).unwrap_err(),
            "range_too_long"
        );
        // 연도 0 근처의 `to`에서는 기본 30일을 뺄 수 있습니다(`time`이 연도 0 이전도
        // 표현합니다). 거절하지 않고 그대로 셉니다.
        let zero = parsed(Some(&format!(
            "to={}",
            "0000-01-01T00:00:00Z".replace(':', "%3A")
        )))
        .expect("a representable range");
        assert_eq!(zero.to.to_string(), "0000-01-01T00:00:00.000Z");
    }

    #[test]
    fn codes_are_the_codes_of_the_wire_contract() {
        for error in UsageError::ALL {
            assert_eq!(
                code(error).to_string(),
                error.code(),
                "the response body carries the code"
            );
        }
        assert_eq!(MAX_USAGE_ROWS, 2_000);
        assert_eq!(MAX_USAGE_BYTES, 1024 * 1024);
    }

    #[test]
    fn a_body_that_is_not_the_wire_shape_is_its_code() {
        let err = serde_json::from_slice::<UsageBody>(b"not json").expect_err("not json");
        assert_eq!(usage_body_code(&err), UsageError::InvalidBody);
        let err =
            serde_json::from_slice::<UsageBody>(br#"{"host":"mac-b","rows":[{"session_id":"s"}]}"#)
                .expect_err("a missing field");
        assert_eq!(usage_body_code(&err), UsageError::InvalidBody);
        let body: UsageBody = serde_json::from_slice(
            br#"{"host":"mac-b","rows":[{"session_id":"s","model":"m","source":"main","bucket":"2026-12-11T00:30:00Z","input":1,"output":1,"cache_creation":1,"cache_read":1,"thinking":1,"messages":1}]}"#,
        )
        .expect("the shape is right");
        assert_eq!(
            check(&body).err().map(|err| err.to_string()),
            Some("invalid_bucket".to_owned()),
            "the shape parses but the row does not pass the checks"
        );
        let mut too_many = UsageBody {
            host: "mac-b".to_owned(),
            rows: Vec::new(),
        };
        too_many.rows = vec![body.rows[0].clone(); MAX_USAGE_ROWS + 1];
        assert_eq!(
            check(&too_many).err().map(|err| err.to_string()),
            Some("too_many_rows".to_owned())
        );
        assert_eq!(
            code(UsageError::InvalidCounter).to_string(),
            "invalid_counter"
        );
        assert_eq!(code(UsageError::TooManyRows).to_string(), "too_many_rows");
    }
}
