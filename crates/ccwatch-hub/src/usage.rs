//! 토큰 사용량의 읽기 모형 (M8 1·2단계, docs/tasks/m8.md §1.4·§2).
//!
//! 기기가 보낸 묶음별 누계(`usage` 표)를 화면이 읽기 좋은 꼴로 묶습니다. DB에서 행을
//! 읽는 일은 [`crate::store::usage`]가 하고, 여기서는 읽은 합계를 묶는 기준별 행으로
//! 만들고 응답을 조립합니다.
//!
//! - [`Group`]: 묶는 기준(기기·모델·제공자·날짜·세션).
//! - [`provider_of`]·[`Providers`]: 모델 이름으로 제공자를 정하는 규칙입니다(2단계).
//!   봉투의 `provider`는 도구(`claude`)를 가리켜 모델의 회사가 아니라서, hub가 모델
//!   이름의 접두사로 정합니다.
//! - [`report`]: `GET /api/v1/usage`의 응답. 묶는 기준별 합계와 전체 합계입니다.
//! - [`day_of`]: 1시간 묶음이 속한 날짜. `group=day`는 hub의 `[mattermost] timezone`
//!   (없으면 UTC)로 셉니다.
//! - [`session_usage`]: 세션 목록·상세에 붙는 모델별 합계.
//!
//! 합계의 `total`은 입력+캐시 생성+캐시 읽기+출력입니다(2단계의 "토큰" 열). 사고
//! 토큰은 출력의 일부라 `total`에 더하지 않고 따로 보입니다.
//!
//! 모델 `<synthetic>`([`SYNTHETIC_MODEL`])은 **읽기에서만 뺍니다**(2단계). Claude Code가
//! 내부적으로 쓰는 자리표시자로 토큰이 모두 0입니다. 행은 그대로 저장되고
//! [`counted`]가 거르는 모든 읽기(합계·세션 JSON·그림)에서 빠집니다.

use std::collections::BTreeMap;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::UsageCounters;
use jiff::tz::TimeZone;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;
use time::Duration;

use crate::error::HubError;

/// 읽기에서 빼는 모델 이름입니다. Claude Code의 내부 자리표시자 `<synthetic>`입니다.
pub const SYNTHETIC_MODEL: &str = "<synthetic>";

/// 모델이 읽기에 드는가입니다. `<synthetic>`만 빼고 나머지는 모두 듭니다.
///
/// 저장소의 SQL이 같은 조건으로 거르고, 이 함수는 SQL을 거치지 않는 조립
/// ([`session_usage`])가 같은 규칙을 지키게 합니다.
pub fn counted(model: &str) -> bool {
    model != SYNTHETIC_MODEL
}

/// 어느 규칙에도 맞지 않는 모델의 제공자입니다.
pub const OTHER_PROVIDER: &str = "기타";

/// 모델 이름으로 제공자를 정하는 규칙 하나입니다: 이름이 `prefix`로 시작하면
/// 제공자는 `name`입니다. `hub.toml`의 `[[usage.providers]]` 한 항목과 같은 모양입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderRule {
    /// 모델 이름의 접두사입니다. 대소문자를 가립니다.
    pub prefix: String,
    /// 제공자의 이름입니다.
    pub name: String,
}

/// 기본 규칙입니다. 차례대로 맞아 보고 먼저 맞는 것이 이깁니다.
///
/// 운영자는 `hub.toml`의 `[[usage.providers]]`로 앞에 규칙을 더합니다
/// ([`Providers::new`]). 그래서 기본 규칙을 덮어쓰거나(같은 접두사에 다른 이름)
/// 더 잘게 나눌 수 있습니다(`claude-haiku-`를 따로 세는 따위).
const DEFAULT_RULES: [(&str, &str); 11] = [
    ("claude-", "Anthropic"),
    ("glm-", "Z.ai"),
    ("gemini-", "Google"),
    ("gemma-", "Google (Gemma)"),
    ("qwen", "Qwen"),
    ("gpt-", "OpenAI"),
    ("o1", "OpenAI"),
    ("o3", "OpenAI"),
    ("o4", "OpenAI"),
    ("deepseek", "DeepSeek"),
    ("llama", "Meta (Llama)"),
];

/// 모델 이름의 제공자입니다. 순수 함수로 기본 규칙([`DEFAULT_RULES`])만으로 정합니다.
///
/// 앞뒤 공백을 뗀 이름이 규칙의 접두사 가운데 하나로 시작하면(차례대로 맞아 보고
/// 먼저 맞는 것이 이깁니다) 그 규칙의 이름이고, 어느 것도 아니면
/// [`OTHER_PROVIDER`]입니다. 시계·설정·DB를 모릅니다. 운영자가 규칙을 더했으면
/// [`Providers::of`]가 그것을 먼저 맞아 본 뒤 이 함수를 부릅니다.
pub fn provider_of(model: &str) -> &'static str {
    let model = model.trim();
    DEFAULT_RULES
        .iter()
        .find(|(prefix, _)| model.starts_with(prefix))
        .map(|(_, name)| *name)
        .unwrap_or(OTHER_PROVIDER)
}

/// 제공자를 정하는 규칙표입니다: 운영자의 규칙(`hub.toml`의 `[[usage.providers]]`)이
/// 먼저, 기본 규칙([`provider_of`])이 그 뒤입니다. 먼저 맞는 규칙이 이깁니다.
///
/// 기본 규칙은 코드에 있으므로 표는 운영자의 규칙만 들고 있습니다. 없는 표
/// ([`Providers::default`])는 기본 규칙만입니다. 읽기는 이 표 하나로 제공자를 묶고
/// 거르므로 화면·API·그림이 같은 제공자를 보입니다. 저장소의 SQL
/// (`crate::store::usage`)이 [`Providers::of`]와 같은 결과를 내야 하므로 시험이 둘을
/// 맞춰 봅니다.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Providers {
    overrides: Vec<ProviderRule>,
}

impl Providers {
    /// 운영자의 규칙 `overrides`를 기본 규칙 앞에 둔 표를 만듭니다.
    ///
    /// `overrides`는 [`crate::config::UsageConfig`]가 이미 검사한 것(비어 있지 않은
    /// 접두사와 이름)이어야 합니다. 검사 없이 빈 접두사가 들어오면 모든 모델이 그
    /// 규칙에 맞습니다(`starts_with("")`는 늘 참).
    pub fn new(overrides: Vec<ProviderRule>) -> Self {
        Self { overrides }
    }

    /// 표의 규칙들입니다 (접두사, 이름). 먼저 맞는 차례입니다. 운영자의 것이 먼저,
    /// 기본 규칙이 그 뒤입니다. 저장소가 이 차례로 SQL을 만듭니다.
    pub fn rules(&self) -> impl Iterator<Item = (&str, &str)> {
        self.overrides
            .iter()
            .map(|rule| (rule.prefix.as_str(), rule.name.as_str()))
            .chain(DEFAULT_RULES.iter().copied())
    }

    /// 모델 이름의 제공자입니다. 운영자의 규칙 가운데 처음 맞는 것의 이름이고 없으면
    /// [`provider_of`]의 결과(기본 규칙, 그것도 아니면 [`OTHER_PROVIDER`])입니다.
    pub fn of(&self, model: &str) -> &str {
        let model = model.trim();
        self.overrides
            .iter()
            .find(|rule| model.starts_with(&rule.prefix))
            .map(|rule| rule.name.as_str())
            .unwrap_or_else(|| provider_of(model))
    }
}

/// `from`이 없을 때의 기본 기간입니다: 지금부터 30일.
pub const DEFAULT_RANGE: Duration = Duration::days(30);

/// 한 번에 읽을 수 있는 기간의 상한입니다(§1.4: 400일, 보관 기간과 같습니다).
pub const MAX_RANGE: Duration = Duration::days(400);

/// 묶는 기준입니다(`GET /api/v1/usage?group=`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Group {
    /// 기기별입니다. 기기 이름순.
    Host,
    /// 모델별입니다. 모델 이름순.
    Model,
    /// 제공자별입니다(2단계). 제공자 이름순.
    Provider,
    /// 날짜별입니다. hub의 시간대 기준이고 날짜순.
    Day,
    /// 세션별입니다. 합계가 큰 것부터.
    Session,
}

impl Group {
    /// 모든 기준입니다. `group`이 없을 때의 기본값은 첫 것입니다.
    pub const ALL: [Group; 5] = [
        Group::Host,
        Group::Model,
        Group::Provider,
        Group::Day,
        Group::Session,
    ];

    /// 질의 문자열의 이름입니다.
    pub const fn as_str(self) -> &'static str {
        match self {
            Group::Host => "host",
            Group::Model => "model",
            Group::Provider => "provider",
            Group::Day => "day",
            Group::Session => "session",
        }
    }

    /// 이름을 기준으로 되읽습니다. 모르는 이름은 `None`입니다.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|group| group.as_str() == text)
    }
}

/// `GET /api/v1/usage`의 질의입니다. 검사(기간·이름)를 마친 값입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageQuery {
    /// 기간의 시작입니다. 이 시각의 묶음부터 들어갑니다.
    pub from: Timestamp,
    /// 기간의 끝입니다. 이 시각의 묶음은 빠집니다.
    pub to: Timestamp,
    /// 묶는 기준입니다.
    pub group: Group,
    /// 이 기기 이름의 행만 남깁니다. 없으면 모두.
    pub host: Option<String>,
    /// 이 모델 이름의 행만 남깁니다. 없으면 모두.
    pub model: Option<String>,
    /// 이 제공자(모델 이름으로 정한 [`Providers::of`]의 결과)의 행만 남깁니다. 없으면
    /// 모두입니다(2단계).
    pub provider: Option<String>,
    /// 이 세션 id의 행만 남깁니다. 없으면 모두입니다(2단계: 세션 상세의 그림).
    pub session: Option<String>,
}

/// 세션별 합계 한 행입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTotal {
    /// 기기 이름입니다.
    pub host: String,
    /// 세션 id입니다.
    pub session_id: String,
    /// hub의 `sessions` 표에 이 세션이 있는지입니다. 채우기(`ccwatch usage backfill`)
    /// 로 들어온 행은 hub가 세션을 모를 수 있습니다(화면은 "(hub에 없는 세션)"으로
    /// 묶습니다, 2단계).
    pub known: bool,
    /// 합계입니다.
    pub counters: UsageCounters,
}

/// 기간 안의 합계입니다. 묶는 기준에 따라 셋 중 하나의 꼴입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsageTotals {
    /// 기기별·모델별·제공자별 합계입니다. 기기·모델은 이름순, 제공자는 읽는 쪽이
    /// 이름순으로 접습니다.
    Named(Vec<(String, UsageCounters)>),
    /// 세션별 합계입니다.
    Sessions(Vec<SessionTotal>),
    /// 날짜로 묶기 전의 1시간 묶음별 합계입니다(시각순). 시간대는 읽는 쪽만 알아서
    /// 날짜로 접지 않고 넘깁니다.
    Hours(Vec<(Timestamp, UsageCounters)>),
}

/// 묶음 하나의 합계를 응답에 쓰는 꼴입니다. `total`은 입력·캐시 생성·캐시 읽기·
/// 출력의 합입니다.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Counters {
    /// 입력 토큰입니다.
    pub input: u64,
    /// 출력 토큰입니다(사고 토큰 포함).
    pub output: u64,
    /// 캐시 생성 입력 토큰입니다.
    pub cache_creation: u64,
    /// 캐시 읽기 입력 토큰입니다.
    pub cache_read: u64,
    /// 출력 가운데 사고에 쓰인 토큰입니다.
    pub thinking: u64,
    /// 응답 수입니다.
    pub messages: u64,
    /// `input + cache_creation + cache_read + output`입니다.
    pub total: u64,
}

impl From<UsageCounters> for Counters {
    fn from(counters: UsageCounters) -> Self {
        Self {
            total: counters.total(),
            input: counters.input,
            output: counters.output,
            cache_creation: counters.cache_creation,
            cache_read: counters.cache_read,
            thinking: counters.thinking,
            messages: counters.messages,
        }
    }
}

/// 묶는 기준별 행 하나입니다. 기준의 열쇠와 합계입니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GroupRow {
    /// 기기 이름입니다. `group=host`·`session`에만 있습니다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// 모델 이름입니다. `group=model`에만 있습니다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 제공자의 이름입니다(모델 이름으로 정한 것). `group=provider`·`model`에만 있습니다
    /// (2단계).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// 날짜입니다(`YYYY-MM-DD`, 응답의 `timezone` 기준). `group=day`에만 있습니다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub day: Option<String>,
    /// 세션 id입니다. `group=session`에만 있습니다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// hub의 `sessions` 표에 세션이 있는지입니다. `group=session`에만 있습니다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub known: Option<bool>,
    /// 합계입니다. 행 안에 같은 차례로 펼쳐집니다.
    #[serde(flatten)]
    pub counters: Counters,
}

/// `GET /api/v1/usage`의 응답입니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    /// 응답을 만든 hub 시각입니다.
    pub server_time: Timestamp,
    /// 기간의 시작입니다.
    pub from: Timestamp,
    /// 기간의 끝입니다.
    pub to: Timestamp,
    /// 묶는 기준입니다.
    pub group: Group,
    /// `day`를 셀 때 쓴 시간대의 이름입니다. 그 밖의 기준에서는 쓰이지 않지만 늘
    /// 있습니다(예: `Asia/Seoul`, `UTC`).
    pub timezone: String,
    /// 묶는 기준별 합계입니다. 기준이 정한 차례입니다.
    pub groups: Vec<GroupRow>,
    /// 기간 안의 전체 합계입니다.
    pub total: Counters,
}

/// 1시간 묶음이 속한 날짜입니다(`YYYY-MM-DD`).
///
/// 묶음은 1시간 폭이라 **가운데 시각**이 속한 날짜로 셉니다. 정시 시간대(`Asia/Seoul`,
/// `UTC`)에서는 묶음이 하루를 넘지 않아 시작 시각과 같은 날입니다. 30분·45분 시간대
/// (`Asia/Kolkata`의 `+05:30`)에서는 자정이 묶음 가운데 걸치는데, 가운데로 세면 그
/// 묶음이 올바른 날에 듭니다.
///
/// 시각이 표현할 수 없는 범위면 `None`입니다.
pub fn day_of(bucket: Timestamp, zone: &TimeZone) -> Option<String> {
    let middle = bucket.checked_add(Duration::minutes(30))?;
    let instant = jiff::Timestamp::from_second(middle.unix_timestamp()).ok()?;
    let offset = zone.to_offset_info(instant).offset();
    let local = offset.to_datetime(instant);
    Some(format!(
        "{:04}-{:02}-{:02}",
        local.year(),
        local.month(),
        local.day()
    ))
}

/// 읽은 합계로 응답을 만듭니다.
///
/// `zone`·`timezone`은 `group=day`의 날짜를 세는 시간대와 그 이름입니다. `providers`는
/// `group=model`의 행에 제공자를 붙이는 규칙표입니다(2단계).
pub fn report(
    query: &UsageQuery,
    totals: UsageTotals,
    server_time: Timestamp,
    zone: &TimeZone,
    timezone: &str,
    providers: &Providers,
) -> Result<Report, HubError> {
    // 열쇠가 없는 행의 바탕입니다. 묶는 기준의 열쇠만 채웁니다.
    let blank = |counters: &UsageCounters| GroupRow {
        host: None,
        model: None,
        provider: None,
        day: None,
        session_id: None,
        known: None,
        counters: (*counters).into(),
    };
    let (groups, matches) = match (query.group, totals) {
        (Group::Host, UsageTotals::Named(rows)) => {
            let groups = rows
                .iter()
                .map(|(name, counters)| GroupRow {
                    host: Some(name.clone()),
                    ..blank(counters)
                })
                .collect();
            (groups, true)
        }
        (Group::Model, UsageTotals::Named(rows)) => {
            // 모델마다 제공자를 붙입니다. 모델은 이름순 그대로입니다.
            let groups = rows
                .iter()
                .map(|(model, counters)| GroupRow {
                    model: Some(model.clone()),
                    provider: Some(providers.of(model).to_owned()),
                    ..blank(counters)
                })
                .collect();
            (groups, true)
        }
        (Group::Provider, UsageTotals::Named(rows)) => {
            // 저장소가 이미 제공자로 묶었지만 같은 이름의 규칙이 여럿이면(운영자가
            // 기본 규칙과 같은 이름을 다른 접두사에 쓰면) 한 제공자로 합칩니다.
            // 이름순이라 차례가 늘 같습니다. `기타`는 한글이라 늘 마지막입니다.
            let mut by_name: BTreeMap<&str, UsageCounters> = BTreeMap::new();
            for (name, counters) in &rows {
                let sum = by_name.entry(name.as_str()).or_default();
                *sum = sum.saturating_add(*counters);
            }
            let groups = by_name
                .into_iter()
                .map(|(name, counters)| GroupRow {
                    provider: Some(name.to_owned()),
                    ..blank(&counters)
                })
                .collect();
            (groups, true)
        }
        (Group::Session, UsageTotals::Sessions(rows)) => {
            let mut rows = rows;
            // 합계가 큰 것부터입니다(화면은 상위 20개를 보입니다). 같으면 기기·세션
            // 이름순이라 차례가 늘 같습니다.
            rows.sort_by(|a, b| {
                b.counters
                    .total()
                    .cmp(&a.counters.total())
                    .then_with(|| (&a.host, &a.session_id).cmp(&(&b.host, &b.session_id)))
            });
            let groups = rows
                .into_iter()
                .map(|row| GroupRow {
                    host: Some(row.host),
                    session_id: Some(row.session_id),
                    known: Some(row.known),
                    ..blank(&row.counters)
                })
                .collect();
            (groups, true)
        }
        (Group::Day, UsageTotals::Hours(hours)) => {
            let mut days: BTreeMap<String, UsageCounters> = BTreeMap::new();
            for (bucket, counters) in hours {
                let Some(day) = day_of(bucket, zone) else {
                    continue;
                };
                let sum = days.entry(day).or_default();
                *sum = sum.saturating_add(counters);
            }
            let groups = days
                .into_iter()
                .map(|(day, counters)| GroupRow {
                    day: Some(day),
                    ..blank(&counters)
                })
                .collect();
            (groups, true)
        }
        // 저장소는 묶는 기준에 맞는 꼴만 돌려줍니다. 다른 꼴이 오면 저장소의 버그입니다.
        _ => (Vec::new(), false),
    };
    if !matches {
        return Err(HubError::UsageShape);
    }
    let total = groups.iter().fold(UsageCounters::default(), |sum, row| {
        sum.saturating_add(UsageCounters {
            input: row.counters.input,
            output: row.counters.output,
            cache_creation: row.counters.cache_creation,
            cache_read: row.counters.cache_read,
            thinking: row.counters.thinking,
            messages: row.counters.messages,
        })
    });
    Ok(Report {
        server_time,
        from: query.from,
        to: query.to,
        group: query.group,
        timezone: timezone.to_owned(),
        groups,
        total: total.into(),
    })
}

/// 세션 목록·상세에 붙는 `usage` 객체입니다: 모델별 합계와 그 합계.
///
/// `models`는 모델 이름순입니다. 각 모델에 `provider`(모델 이름으로 정한 제공자,
/// 2단계)가 붙습니다. 모델 `<synthetic>`은 빼고, 남는 모델이 하나도 없으면(사용량
/// 행이 읽기에 없으면) `None`이라 응답에 `usage` 키 자체가 없습니다.
pub fn session_usage(providers: &Providers, models: &[(String, UsageCounters)]) -> Option<Value> {
    let models: Vec<&(String, UsageCounters)> =
        models.iter().filter(|(model, _)| counted(model)).collect();
    if models.is_empty() {
        return None;
    }
    let total = models
        .iter()
        .fold(UsageCounters::default(), |sum, (_, counters)| {
            sum.saturating_add(*counters)
        });
    let mut listed = Vec::with_capacity(models.len());
    for (model, counters) in models {
        // `model`이 먼저, 그 다음 `provider`가 오도록 맨 앞에 넣습니다.
        let mut row = serde_json::Map::new();
        row.insert("model".to_owned(), json!(model));
        row.insert("provider".to_owned(), json!(providers.of(model)));
        row.extend(fields(*counters));
        listed.push(Value::Object(row));
    }
    let mut usage = serde_json::Map::new();
    usage.insert("models".to_owned(), Value::Array(listed));
    usage.extend(fields(total));
    Some(Value::Object(usage))
}

/// 합계를 응답의 열 일곱 개로 옮깁니다([`Counters`]의 차례, `total`이 마지막).
fn fields(counters: UsageCounters) -> serde_json::Map<String, Value> {
    serde_json::to_value(Counters::from(counters))
        .ok()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_796_947_200; // 2026-12-11T00:00:00Z
    const HOUR: i64 = 3_600;

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid")
    }

    /// 입력 `input`과 늘 같은 나머지(출력 2, 캐시 생성 3, 캐시 읽기 4, 사고 1, 응답 1)입니다.
    fn counters(input: u64) -> UsageCounters {
        UsageCounters {
            input,
            output: 2,
            cache_creation: 3,
            cache_read: 4,
            thinking: 1,
            messages: 1,
        }
    }

    fn query(group: Group) -> UsageQuery {
        UsageQuery {
            from: at(T0 - 30 * 24 * HOUR),
            to: at(T0),
            group,
            host: None,
            model: None,
            provider: None,
            session: None,
        }
    }

    fn zone(name: &str) -> Option<TimeZone> {
        crate::mattermost::named_zone(name)
    }

    /// UTC 시간대와 기본 제공자 규칙표입니다(시험의 기본값). 소유한 값이라 부르는 쪽이
    /// 참조로 넘깁니다(`&plain`).
    fn plain() -> (TimeZone, Providers) {
        (zone("UTC").expect("utc"), Providers::default())
    }

    fn rule(prefix: &str, name: &str) -> ProviderRule {
        ProviderRule {
            prefix: prefix.to_owned(),
            name: name.to_owned(),
        }
    }

    #[test]
    fn the_provider_is_decided_by_the_model_name_prefix() {
        // 운영에서 지금 보이는 모델들입니다(2026-12-11).
        for (model, provider) in [
            ("claude-fable-5-1", "Anthropic"),
            ("claude-fable-5-2", "Anthropic"),
            ("claude-haiku-5-5", "Anthropic"),
            ("claude-opus-5-5", "Anthropic"),
            ("claude-sonnet-5-5", "Anthropic"),
            ("glm-4.6", "Z.ai"),
            ("glm-5.1", "Z.ai"),
            ("glm-5.3", "Z.ai"),
            ("glm-5.4", "Z.ai"),
            ("gemma-4-e4b-it-mlx", "Google (Gemma)"),
            ("qwen3-coder", "Qwen"),
            // 그 밖의 기본 규칙입니다. `qwen`은 접두사 뒤에 `-`가 없어 그대로
            // 붙은 이름도 맞습니다.
            ("gemini-3-pro", "Google"),
            ("gpt-5.2", "OpenAI"),
            ("o1", "OpenAI"),
            ("o3-mini", "OpenAI"),
            ("o4-mini", "OpenAI"),
            ("deepseek-v4", "DeepSeek"),
            ("llama-4-maverick", "Meta (Llama)"),
            // 어느 규칙에도 맞지 않으면 "기타"입니다. 대소문자를 가립니다(`qwen`은
            // 소문자 접두사라 `Qwen3-coder`는 맞지 않습니다).
            ("<synthetic>", "기타"),
            ("(unknown)", "기타"),
            ("Claude-opus-5-5", "기타"),
            ("Qwen3-coder", "기타"),
            ("GLM-5.4", "기타"),
            ("mixtral-8x7b", "기타"),
            ("", "기타"),
        ] {
            assert_eq!(provider_of(model), provider, "{model:?}");
            assert_eq!(Providers::default().of(model), provider, "{model:?}");
        }
        // 앞뒤 공백은 뗍니다(기기가 그렇게 보내지만 흉내를 냅니다).
        assert_eq!(provider_of("  glm-5.4\n"), "Z.ai");
        assert_eq!(OTHER_PROVIDER, "기타");
        // 기본 규칙은 운영자의 규칙이 없을 때 그대로입니다.
        let plain = Providers::default();
        let rules: Vec<(&str, &str)> = plain.rules().collect();
        assert_eq!(rules.len(), DEFAULT_RULES.len());
        assert!(
            rules
                .iter()
                .all(|(prefix, name)| !prefix.is_empty() && !name.is_empty())
        );
        assert_eq!(rules[0], ("claude-", "Anthropic"), "차례는 표 그대로입니다");
        // 이름 가운데 글자는 접두사가 아닙니다.
        assert_eq!(provider_of("my-claude-proxy"), "기타");
        assert_eq!(provider_of("openai-gpt-5.2"), "기타");
    }

    #[test]
    fn operator_rules_are_checked_first_and_the_first_match_wins() {
        // (1) 기본 규칙과 같은 접두사에 다른 이름: 운영자의 것이 덮어씁니다.
        let renamed = Providers::new(vec![rule("claude-", "내 회사 클로드")]);
        assert_eq!(renamed.of("claude-opus-5-5"), "내 회사 클로드");
        assert_eq!(renamed.of("glm-5.4"), "Z.ai", "나머지는 기본 규칙입니다");
        // (2) 더 잘게 나누기: 앞에 둔 좁은 접두사가 넓은 기본 규칙보다 먼저 맞습니다.
        let split = Providers::new(vec![rule("claude-haiku-", "Haiku")]);
        assert_eq!(split.of("claude-haiku-5-5"), "Haiku");
        assert_eq!(split.of("claude-opus-5-5"), "Anthropic");
        // (3) 운영자의 규칙 사이에서도 차례가 뜻입니다. 먼저 적은 것이 이깁니다.
        let ordered = Providers::new(vec![rule("glm-", "지푸"), rule("glm-5", "GLM 5")]);
        assert_eq!(ordered.of("glm-5.4"), "지푸");
        let flipped = Providers::new(vec![rule("glm-5", "GLM 5"), rule("glm-", "지푸")]);
        assert_eq!(flipped.of("glm-5.4"), "GLM 5");
        assert_eq!(flipped.of("glm-4.6"), "지푸");
        // (4) 모르는 모델을 운영자가 가져갈 수 있습니다. 없는 것은 여전히 "기타"입니다.
        let added = Providers::new(vec![rule("mistral", "Mistral")]);
        assert_eq!(added.of("mistral-large"), "Mistral");
        assert_eq!(added.of("mixtral-8x7b"), "기타");
        // 운영자의 규칙이 기본 규칙 앞에 옵니다.
        let table: Vec<(&str, &str)> = ordered.rules().collect();
        assert_eq!(
            table[..3],
            [
                ("glm-", "지푸"),
                ("glm-5", "GLM 5"),
                ("claude-", "Anthropic")
            ]
        );
        assert_eq!(table.len(), DEFAULT_RULES.len() + 2);
        // 대소문자와 앞뒤 공백을 다루는 규칙은 기본 규칙과 같습니다.
        assert_eq!(renamed.of(" Claude-opus-5-5 "), "기타");
        assert_eq!(renamed.of(" claude-opus-5-5 "), "내 회사 클로드");
    }

    #[test]
    fn model_rows_carry_their_provider_and_providers_are_folded_by_name() {
        let (utc, plain) = plain();
        let totals = UsageTotals::Named(vec![
            ("claude-opus-5-5".to_owned(), counters(1)),
            ("glm-5.4".to_owned(), counters(2)),
            ("gpt-5.2".to_owned(), counters(4)),
            ("mixtral".to_owned(), counters(8)),
        ]);
        let models = report(
            &query(Group::Model),
            totals.clone(),
            at(T0),
            &utc,
            "UTC",
            &plain,
        )
        .expect("a report");
        assert_eq!(
            serde_json::to_value(&models).expect("serializable")["groups"],
            json!([
                {"model": "claude-opus-5-5", "provider": "Anthropic", "input": 1, "output": 2,
                 "cache_creation": 3, "cache_read": 4, "thinking": 1, "messages": 1, "total": 10},
                {"model": "glm-5.4", "provider": "Z.ai", "input": 2, "output": 2,
                 "cache_creation": 3, "cache_read": 4, "thinking": 1, "messages": 1, "total": 11},
                {"model": "gpt-5.2", "provider": "OpenAI", "input": 4, "output": 2,
                 "cache_creation": 3, "cache_read": 4, "thinking": 1, "messages": 1, "total": 13},
                {"model": "mixtral", "provider": "기타", "input": 8, "output": 2,
                 "cache_creation": 3, "cache_read": 4, "thinking": 1, "messages": 1, "total": 17},
            ]),
            "모델은 이름순 그대로이고 제공자가 붙습니다"
        );
        assert_eq!(models.total.total, 51);

        // 제공자로 묶으면 이름순입니다. `기타`는 한글이라 늘 마지막입니다.
        let providers = report(
            &query(Group::Provider),
            UsageTotals::Named(vec![
                ("Z.ai".to_owned(), counters(2)),
                ("기타".to_owned(), counters(8)),
                ("Anthropic".to_owned(), counters(1)),
            ]),
            at(T0),
            &utc,
            "UTC",
            &plain,
        )
        .expect("a report");
        assert_eq!(
            serde_json::to_value(&providers).expect("serializable")["groups"],
            json!([
                {"provider": "Anthropic", "input": 1, "output": 2, "cache_creation": 3,
                 "cache_read": 4, "thinking": 1, "messages": 1, "total": 10},
                {"provider": "Z.ai", "input": 2, "output": 2, "cache_creation": 3,
                 "cache_read": 4, "thinking": 1, "messages": 1, "total": 11},
                {"provider": "기타", "input": 8, "output": 2, "cache_creation": 3,
                 "cache_read": 4, "thinking": 1, "messages": 1, "total": 17},
            ])
        );
        assert_eq!(providers.total.input, 11);

        // 운영자의 규칙은 모델 행의 제공자에도 씁니다.
        let custom = Providers::new(vec![rule("gpt-", "우리 프록시")]);
        let models =
            report(&query(Group::Model), totals, at(T0), &utc, "UTC", &custom).expect("a report");
        let listed: Vec<(&str, &str)> = models
            .groups
            .iter()
            .map(|row| {
                (
                    row.model.as_deref().unwrap_or_default(),
                    row.provider.as_deref().unwrap_or_default(),
                )
            })
            .collect();
        assert_eq!(
            listed,
            [
                ("claude-opus-5-5", "Anthropic"),
                ("glm-5.4", "Z.ai"),
                ("gpt-5.2", "우리 프록시"),
                ("mixtral", "기타"),
            ]
        );
    }

    #[test]
    fn a_shape_that_does_not_match_the_group_is_an_error() {
        let (utc, plain) = plain();
        // 제공자 묶기에 세션·시간 모양이 오면 저장소의 버그입니다.
        for totals in [
            UsageTotals::Sessions(Vec::new()),
            UsageTotals::Hours(Vec::new()),
        ] {
            let err = report(&query(Group::Provider), totals, at(T0), &utc, "UTC", &plain)
                .expect_err("the store returned the wrong shape");
            assert!(matches!(err, HubError::UsageShape), "{err}");
        }
    }

    #[test]
    fn groups_round_trip_and_default_to_host() {
        for group in Group::ALL {
            assert_eq!(Group::parse(group.as_str()), Some(group));
            assert_eq!(
                serde_json::to_value(group).expect("serializable"),
                json!(group.as_str())
            );
        }
        assert_eq!(Group::parse("Host"), None);
        assert_eq!(Group::parse(""), None);
        assert_eq!(Group::parse("sessions"), None);
        assert_eq!(Group::ALL[0], Group::Host);
        assert_eq!(DEFAULT_RANGE, Duration::days(30));
        assert_eq!(MAX_RANGE, Duration::days(400));
    }

    #[test]
    fn counters_add_up_without_double_counting_thinking() {
        let counters = Counters::from(UsageCounters {
            input: 12,
            output: 3_401,
            cache_creation: 49_033,
            cache_read: 841_736,
            thinking: 2_840,
            messages: 17,
        });
        assert_eq!(counters.total, 12 + 49_033 + 841_736 + 3_401);
        assert_eq!(
            serde_json::to_value(counters).expect("serializable"),
            json!({
                "input": 12, "output": 3401, "cache_creation": 49033,
                "cache_read": 841736, "thinking": 2840, "messages": 17,
                "total": 894182,
            })
        );
    }

    #[test]
    fn a_day_is_the_middle_of_the_bucket_in_the_hub_zone() {
        let utc = zone("UTC").expect("utc");
        // 정시 시간대에서는 묶음의 시작 시각과 같은 날입니다.
        assert_eq!(day_of(at(T0), &utc).as_deref(), Some("2026-12-11"));
        assert_eq!(
            day_of(at(T0 + 23 * HOUR), &utc).as_deref(),
            Some("2026-12-11")
        );
        assert_eq!(day_of(at(T0 - HOUR), &utc).as_deref(), Some("2026-12-10"));
        // 연도의 끝에서도 날짜는 셉니다. 묶음의 가운데 시각이 날짜를 정합니다.
        let eve = Timestamp::parse("2026-12-31T23:00:00Z").expect("valid");
        assert_eq!(day_of(eve, &utc).as_deref(), Some("2026-12-31"));
        // 표현할 수 있는 마지막 해의 끝에서는 30분을 더할 수 없어 날짜가 없습니다.
        // (`Timestamp`는 연도 9999까지만 씁니다.) 응답은 그 묶음을 건너뜁니다.
        let end = Timestamp::parse("9999-12-31T23:00:00Z").expect("valid");
        assert_eq!(day_of(end, &utc), None);

        let Some(seoul) = zone("Asia/Seoul") else {
            // 이 기기에 tzdb가 없습니다. UTC가 아닌 시간대는 시험할 수 없습니다.
            return;
        };
        // `15:00Z`는 서울에서 자정입니다. 그 앞의 `14:00Z` 묶음은 전날입니다.
        assert_eq!(
            day_of(at(T0 + 15 * HOUR), &seoul).as_deref(),
            Some("2026-12-12")
        );
        assert_eq!(
            day_of(at(T0 + 14 * HOUR), &seoul).as_deref(),
            Some("2026-12-11")
        );

        let Some(kolkata) = zone("Asia/Kolkata") else {
            return;
        };
        // `+05:30`: 자정은 `18:30Z`이라 `18:00Z` 묶음에 걸칩니다. 가운데 시각으로 세어
        // 다음 날이 됩니다.
        assert_eq!(
            day_of(at(T0 + 18 * HOUR), &kolkata).as_deref(),
            Some("2026-12-12")
        );
        assert_eq!(
            day_of(at(T0 + 17 * HOUR), &kolkata).as_deref(),
            Some("2026-12-11")
        );
    }

    #[test]
    fn named_rows_carry_only_their_own_key() {
        let totals = UsageTotals::Named(vec![
            ("mac-c".to_owned(), counters(1)),
            ("mac-b".to_owned(), counters(5)),
        ]);
        let hosts = report(
            &query(Group::Host),
            totals.clone(),
            at(T0),
            &zone("UTC").expect("utc"),
            "UTC",
            &Providers::default(),
        )
        .expect("a report");
        assert_eq!(
            serde_json::to_value(&hosts).expect("serializable")["groups"],
            json!([
                {"host": "mac-c", "input": 1, "output": 2, "cache_creation": 3, "cache_read": 4,
                 "thinking": 1, "messages": 1, "total": 10},
                {"host": "mac-b", "input": 5, "output": 2, "cache_creation": 3, "cache_read": 4,
                 "thinking": 1, "messages": 1, "total": 14},
            ]),
            "기기 행에는 제공자 열쇠가 없습니다(1단계 모양 그대로)"
        );
        let models = report(
            &query(Group::Model),
            totals,
            at(T0),
            &zone("UTC").expect("utc"),
            "UTC",
            &Providers::default(),
        )
        .expect("a report");
        assert_eq!(models.groups.len(), 2);
        assert_eq!(models.groups[0].model.as_deref(), Some("mac-c"));
        assert_eq!(models.groups[0].host, None);
        // 모델 이름이 어느 규칙에도 맞지 않으면 "기타"입니다.
        assert_eq!(models.groups[0].provider.as_deref(), Some("기타"));
        assert_eq!(
            models.total.input, 6,
            "the grand total is the sum of the groups"
        );
        assert_eq!(models.total.total, 24);
        assert_eq!(
            (models.from, models.to),
            (query(Group::Model).from, query(Group::Model).to)
        );
    }

    #[test]
    fn sessions_are_sorted_by_total_and_days_by_date() {
        let totals = UsageTotals::Sessions(vec![
            SessionTotal {
                host: "mac-b".to_owned(),
                session_id: "b".to_owned(),
                known: true,
                counters: counters(1),
            },
            SessionTotal {
                host: "mac-c".to_owned(),
                session_id: "z".to_owned(),
                known: false,
                counters: counters(9),
            },
            SessionTotal {
                host: "mac-c".to_owned(),
                session_id: "a".to_owned(),
                known: true,
                counters: counters(1),
            },
        ]);
        let sessions = report(
            &query(Group::Session),
            totals,
            at(T0),
            &zone("UTC").expect("utc"),
            "UTC",
            &Providers::default(),
        )
        .expect("a report");
        let listed: Vec<(&str, &str, bool)> = sessions
            .groups
            .iter()
            .map(|row| {
                (
                    row.host.as_deref().unwrap_or_default(),
                    row.session_id.as_deref().unwrap_or_default(),
                    row.known.unwrap_or_default(),
                )
            })
            .collect();
        assert_eq!(
            listed,
            [
                ("mac-c", "z", false),
                ("mac-b", "b", true),
                ("mac-c", "a", true)
            ]
        );
        let json = serde_json::to_value(&sessions).expect("serializable");
        assert_eq!(
            json["groups"][0],
            json!({"host": "mac-c", "session_id": "z", "known": false, "input": 9, "output": 2,
                   "cache_creation": 3, "cache_read": 4, "thinking": 1, "messages": 1, "total": 18})
        );
        assert_eq!(json["group"], "session");

        // 날짜는 접어서 시각순입니다. UTC이면 전날의 23시 묶음만이 12-10입니다.
        let hours = UsageTotals::Hours(vec![
            (at(T0 + 16 * HOUR), counters(7)),
            (at(T0 - HOUR), counters(1)),
            (at(T0 + 15 * HOUR), counters(2)),
            (at(T0), counters(3)),
        ]);
        let utc = zone("UTC").expect("utc");
        let days = report(
            &query(Group::Day),
            hours.clone(),
            at(T0),
            &utc,
            "UTC",
            &Providers::default(),
        )
        .expect("a report");
        assert_eq!(
            serde_json::to_value(&days).expect("serializable")["groups"],
            json!([
                {"day": "2026-12-10", "input": 1, "output": 2, "cache_creation": 3, "cache_read": 4,
                 "thinking": 1, "messages": 1, "total": 10},
                {"day": "2026-12-11", "input": 12, "output": 6, "cache_creation": 9, "cache_read": 12,
                 "thinking": 3, "messages": 3, "total": 39},
            ])
        );
        assert_eq!(days.timezone, "UTC");
        if let Some(seoul) = zone("Asia/Seoul") {
            // 서울(`+09:00`)에서는 자정(15:00Z)부터 다음 날입니다.
            let days = report(
                &query(Group::Day),
                hours,
                at(T0),
                &seoul,
                "Asia/Seoul",
                &Providers::default(),
            )
            .expect("a report");
            let listed: Vec<(&str, u64)> = days
                .groups
                .iter()
                .map(|row| (row.day.as_deref().unwrap_or_default(), row.counters.input))
                .collect();
            assert_eq!(listed, [("2026-12-11", 4), ("2026-12-12", 9)]);
            assert_eq!(days.timezone, "Asia/Seoul");
        }
    }

    #[test]
    fn a_mismatched_shape_is_an_error_not_a_wrong_report() {
        let err = report(
            &query(Group::Day),
            UsageTotals::Named(Vec::new()),
            at(T0),
            &zone("UTC").expect("utc"),
            "UTC",
            &Providers::default(),
        )
        .expect_err("the store returned the wrong shape");
        assert!(matches!(err, HubError::UsageShape), "{err}");
    }

    #[test]
    fn session_usage_lists_models_with_their_provider_and_their_sum() {
        let plain = Providers::default();
        assert_eq!(session_usage(&plain, &[]), None, "no rows, no key");
        let usage = session_usage(
            &plain,
            &[
                ("claude-opus-5-5".to_owned(), counters(2)),
                ("glm-5.4".to_owned(), counters(7)),
            ],
        )
        .expect("an object");
        assert_eq!(
            usage,
            json!({
                "models": [
                    {"model": "claude-opus-5-5", "provider": "Anthropic", "input": 2,
                     "output": 2, "cache_creation": 3, "cache_read": 4, "thinking": 1,
                     "messages": 1, "total": 11},
                    {"model": "glm-5.4", "provider": "Z.ai", "input": 7, "output": 2,
                     "cache_creation": 3, "cache_read": 4, "thinking": 1, "messages": 1,
                     "total": 16},
                ],
                "input": 9, "output": 4, "cache_creation": 6, "cache_read": 8,
                "thinking": 2, "messages": 2, "total": 27,
            })
        );
        // 운영자의 규칙은 세션 JSON에도 씁니다. `model` 다음에 `provider`가 옵니다.
        let custom = Providers::new(vec![rule("glm-", "지푸")]);
        let usage =
            session_usage(&custom, &[("glm-5.4".to_owned(), counters(1))]).expect("an object");
        assert_eq!(
            serde_json::to_value(&usage).expect("value")["models"],
            json!([{"model": "glm-5.4", "provider": "지푸", "input": 1, "output": 2,
                    "cache_creation": 3, "cache_read": 4, "thinking": 1, "messages": 1,
                    "total": 10}])
        );
    }

    #[test]
    fn the_synthetic_placeholder_is_left_out_of_reads() {
        // `<synthetic>`은 Claude Code의 내부 자리표시자(토큰이 모두 0)라 읽기에서
        // 뺍니다. 저장소가 거른 것과 조립이 거른 것이 같은 규칙입니다.
        assert!(!counted(SYNTHETIC_MODEL));
        assert!(counted("claude-opus-5-5"));
        assert!(counted(""));
        assert!(
            counted("<synthetic>x"),
            "같은 이름만 빼고 접두사는 아닙니다"
        );
        assert_eq!(provider_of(SYNTHETIC_MODEL), "기타");

        let plain = Providers::default();
        // 세션 JSON: `<synthetic>`만 있는 세션은 사용량이 없는 것과 같습니다.
        assert_eq!(
            session_usage(&plain, &[(SYNTHETIC_MODEL.to_owned(), counters(1))],),
            None,
            "only the placeholder: no usage key"
        );
        // 다른 모델과 섞여 있으면 그것만 빼고 합계도 그것만 셉니다.
        let usage = session_usage(
            &plain,
            &[
                (SYNTHETIC_MODEL.to_owned(), counters(100)),
                ("glm-5.4".to_owned(), counters(7)),
            ],
        )
        .expect("an object");
        assert_eq!(
            serde_json::to_value(&usage).expect("value"),
            json!({
                "models": [
                    {"model": "glm-5.4", "provider": "Z.ai", "input": 7, "output": 2,
                     "cache_creation": 3, "cache_read": 4, "thinking": 1, "messages": 1,
                     "total": 16},
                ],
                "input": 7, "output": 2, "cache_creation": 3, "cache_read": 4,
                "thinking": 1, "messages": 1, "total": 16,
            })
        );
    }
}
