//! 토큰 사용량 표 `usage`의 저장소 메서드 (M8 1단계, docs/tasks/m8.md §1.4).
//!
//! - [`Store::usage_upsert`]: 기기가 보낸 묶음별 누계를 덮어씁니다(멱등). 여섯 누계가
//!   모두 0인 행은 지웁니다. 기기가 다시 계산해 없어진 묶음을 비우는 뜻입니다.
//! - [`Store::usage_totals`]: `GET /api/v1/usage`가 읽는 기간 안의 합계입니다. 묶는
//!   기준([`Group`])마다 SQL로 묶습니다. 날짜 묶기만 시간대가 필요해 1시간 묶음별
//!   합계로 넘기고 접는 일은 [`crate::usage`]가 합니다.
//! - [`usage_by_session`]·[`usage_of_session`]: 세션 목록·상세에 붙이는 모델별 합계.
//! - [`Store::usage_extent`]: 한 세션의 처음·마지막 묶음 시각(2단계: 세션 상세 그림의 기간).
//! - [`prune`]: 보관 기간([`USAGE_KEEP`], 400일)이 지난 행을 지웁니다.
//!   [`super::Store::retain`]가 다른 표와 같은 차례에 부릅니다.
//!
//! 창은 `from <= bucket < to`입니다. 묶음은 1시간 폭이라 `to` 시각의 묶음은 기간
//! 밖입니다. `bucket` 열은 고정 길이의 RFC 3339 글자라 글자 비교가 시각 비교입니다.
//!
//! 기기는 같은 묶음을 몇 번이고 다시 보냅니다(에이전트가 다시 시작할 때, 보내다
//! 실패했을 때). 행은 묶음의 **누계**라 덮어쓰기만 하면 되고 어느 쪽이 늦게 와도
//! 결과가 같습니다.
//!
//! # 제공자와 `<synthetic>` (M8 2단계)
//!
//! 모든 읽기는 모델 `<synthetic>`([`SYNTHETIC_MODEL`])을 **셈에서 뺍니다.** 행은
//! 그대로 저장됩니다. 제공자는 모델 이름의 접두사로 정하는 규칙([`Providers`],
//! [`Store::with_usage_providers`])이라 SQLite가 모릅니다. 그래서 제공자로 묶거나
//! 제공자로 거를 때만 안쪽 `SELECT`에서 모델마다 제공자를 계산합니다([`scope`]).
//! 나머지 읽기는 1단계의 SQL 그대로입니다.

use std::collections::HashMap;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::UsageCounters;
use ccwatch_core::wire::UsageError;
use ccwatch_core::wire::UsageRow;
use ccwatch_core::wire::usage_hour;
use rusqlite::Connection;
use rusqlite::Row;
use rusqlite::TransactionBehavior;
use rusqlite::params;
use rusqlite::types::Value as SqlValue;
use serde_json::Value;
use time::Duration;

use crate::error::HubError;
use crate::usage::Group;
use crate::usage::OTHER_PROVIDER;
use crate::usage::Providers;
use crate::usage::SYNTHETIC_MODEL;
use crate::usage::SessionTotal;
use crate::usage::UsageQuery;
use crate::usage::UsageTotals;
use crate::usage::session_usage;

use super::Store;
use super::column;
use super::required_timestamp;

/// 사용량 행의 보관 기간입니다(§1.4: 400일). 이벤트(30일)와 별개입니다.
pub const USAGE_KEEP: Duration = Duration::days(400);

/// 누계 여섯 열을 더하는 목록입니다. 열 차례는 [`counters_at`]가 읽는 차례입니다.
const SUMS: &str = "COALESCE(SUM(input), 0), COALESCE(SUM(output), 0), \
     COALESCE(SUM(cache_creation), 0), COALESCE(SUM(cache_read), 0), \
     COALESCE(SUM(thinking), 0), COALESCE(SUM(messages), 0)";

/// 행을 덮어쓰는 문입니다. 같은 묶음이 이미 있으면 누계와 받은 시각만 바뀝니다.
const UPSERT: &str = "INSERT INTO usage
    (host, session_id, model, source, bucket,
     input, output, cache_creation, cache_read, thinking, messages, updated_at)
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
    ON CONFLICT(host, session_id, model, source, bucket) DO UPDATE SET
        input = excluded.input,
        output = excluded.output,
        cache_creation = excluded.cache_creation,
        cache_read = excluded.cache_read,
        thinking = excluded.thinking,
        messages = excluded.messages,
        updated_at = excluded.updated_at";

/// 묶음 하나를 지우는 문입니다.
const DELETE: &str = "DELETE FROM usage
    WHERE host = ?1 AND session_id = ?2 AND model = ?3 AND source = ?4 AND bucket = ?5";

/// 보관 기간이 지난 행을 지우는 문입니다. 기준은 허브가 받은 시각입니다.
const DELETE_OLD: &str = "DELETE FROM usage WHERE updated_at < ?1";

/// `usage` 표의 열 앞에 붙일 별칭의 점(`u.`)입니다. 별칭이 없으면 빈 글자입니다.
///
/// 세션별 쿼리는 `sessions` 표를 함께 보므로 열이 어느 표의 것인지 적어야 합니다.
/// `alias`는 상수(`""` 아니면 `"u"`)라 SQL에 직접 이어 붙여도 됩니다.
fn dot(alias: &str) -> String {
    if alias.is_empty() {
        String::new()
    } else {
        format!("{alias}.")
    }
}

/// 읽기의 범위입니다: `FROM` 절부터 시작하는 SQL과 그것에 묶는 값입니다.
struct Scope {
    /// `FROM usage … WHERE …`입니다. 묶는 기준이 제공자이거나 제공자로 거를 때는
    /// 모델마다 제공자를 계산하는 안쪽 `SELECT`를 감쌉니다([`scope`]).
    sql: String,
    /// SQL의 묶는 값입니다. 차례로 `?1`번 자리부터 듭니다.
    args: Vec<SqlValue>,
}

/// `n`번째 자리 표시입니다(`?n`).
fn bind(n: usize) -> String {
    format!("?{n}")
}

/// 걸러내기 값 하나입니다. 없으면 `NULL`(모든 행을 남깁니다).
fn optional(name: Option<&str>) -> SqlValue {
    name.map(|name| SqlValue::Text(name.to_owned()))
        .unwrap_or(SqlValue::Null)
}

/// 기간과 걸러내기 조건입니다([`Scope`]).
///
/// 자리는 차례로 `from`, `to`, `host`, `model`이고 세션 걸러내기가 있으면 그 뒤에
/// 옵니다. 없는 걸러내기(`NULL`)는 모든 행을 남깁니다. 모델 `<synthetic>`은 저장은
/// 돼 있지만 어느 읽기에서도 세지 않습니다. 상수라 SQL에 글자 그대로 적어도
/// 됩니다(`<`·`>`는 묶음 문자열 안에서 글자일 뿐입니다).
///
/// # 제공자
///
/// 제공자로 묶거나([`Group::Provider`]) 제공자로 거를 때만 SQLite가 모델마다
/// 제공자를 계산합니다. 규칙은 [`Providers`]의 것과 같습니다: 안쪽 `SELECT`의
/// `CASE`가 차례대로 맞아 보고 먼저 맞는 것이 이기며 어느 것도 아니면
/// [`OTHER_PROVIDER`]입니다. `substr(model, 1, length(접두사)) = 접두사`가
/// `starts_with`와 같은 뜻입니다(둘 다 대소문자를 가리고 글자 수로 셉니다). 접두사와
/// 이름은 운영자가 적은 글자라 SQL에 넣지 않고 묶는 값으로만 넘깁니다. 안쪽과
/// 바깥이 같은 별칭을 쓰므로 바깥의 `{별칭}.host` 같은 열 지정은 그대로입니다.
///
/// 나머지 경우는 1단계의 SQL 그대로입니다(규칙을 계산하는 값이 없습니다).
fn scope(query: &UsageQuery, providers: &Providers, alias: &str) -> Scope {
    let d = dot(alias);
    let mut args = vec![
        SqlValue::Text(column(query.from)),
        SqlValue::Text(column(query.to)),
        optional(query.host.as_deref()),
        optional(query.model.as_deref()),
    ];
    let mut filters = format!(
        "{d}bucket >= ?1 AND {d}bucket < ?2 \
         AND (?3 IS NULL OR {d}host = ?3) \
         AND (?4 IS NULL OR {d}model = ?4) \
         AND {d}model <> '{SYNTHETIC_MODEL}'"
    );
    if let Some(session) = query.session.as_deref() {
        args.push(SqlValue::Text(session.to_owned()));
        let at = bind(args.len());
        filters.push_str(&format!(" AND ({at} IS NULL OR {d}session_id = {at})"));
    }
    if query.group != Group::Provider && query.provider.is_none() {
        return Scope {
            sql: format!(" FROM usage {alias} WHERE {filters}"),
            args,
        };
    }
    let mut whens = String::new();
    for (prefix, rule_name) in providers.rules() {
        let prefix_at = bind(args.len() + 1);
        let name_at = bind(args.len() + 2);
        args.push(SqlValue::Text(prefix.to_owned()));
        args.push(SqlValue::Text(rule_name.to_owned()));
        whens.push_str(&format!(
            " WHEN substr({d}model, 1, length({prefix_at})) = {prefix_at} THEN {name_at}"
        ));
    }
    let other = bind(args.len() + 1);
    args.push(SqlValue::Text(OTHER_PROVIDER.to_owned()));
    // 바깥에서 `model`로 묶을 수 있도록 모델 이름도 넘깁니다.
    let mut sql = format!(
        " FROM (SELECT {d}host, {d}session_id, {d}model, {d}bucket, {d}input, {d}output, \
                 {d}cache_creation, {d}cache_read, {d}thinking, {d}messages, \
                 CASE{whens} ELSE {other} END AS provider \
           FROM usage {alias} WHERE {filters}) {alias}"
    );
    if let Some(provider) = query.provider.as_deref() {
        let wanted = bind(args.len() + 1);
        args.push(SqlValue::Text(provider.to_owned()));
        sql.push_str(&format!(" WHERE {d}provider = {wanted}"));
    }
    Scope { sql, args }
}

/// 열 여섯 개에서 누계를 읽습니다. `index`가 `input` 열입니다.
fn counters_at(row: &Row<'_>, index: usize) -> rusqlite::Result<UsageCounters> {
    let mut values = [0_i64; 6];
    for (offset, value) in values.iter_mut().enumerate() {
        *value = row.get(index + offset)?;
    }
    let mut counters = [0_u64; 6];
    for (slot, value) in counters.iter_mut().zip(values) {
        *slot = unsigned(index, value)?;
    }
    let [
        input,
        output,
        cache_creation,
        cache_read,
        thinking,
        messages,
    ] = counters;
    Ok(UsageCounters {
        input,
        output,
        cache_creation,
        cache_read,
        thinking,
        messages,
    })
}

/// SQLite의 64비트 정수를 누계(음수 아닌 정수)로 옮깁니다.
///
/// 음수는 표의 검사가 막으므로 일어나면 열이 깨졌다는 뜻입니다. 추측하여 고치지
/// 않고 읽기 오류로 알립니다.
fn unsigned(index: usize, value: i64) -> rusqlite::Result<u64> {
    u64::try_from(value).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Integer,
            Box::new(std::io::Error::other("a usage counter is negative")),
        )
    })
}

impl Store {
    /// 기기가 보낸 사용량 행을 저장합니다(덮어쓰기). 저장하거나 지운 행의 수입니다.
    ///
    /// 한 트랜잭션입니다. 하나라도 검사에 어긋나면 아무것도 저장하지 않습니다. 행은
    /// 끝점이 이미 검사했지만 저장소는 믿지 않고 다시 검사합니다.
    ///
    /// 누계가 모두 0인 행은 **지웁니다.** 기기가 기록 파일을 다시 계산해 없어진 묶음을
    /// 0으로 보내기 때문입니다. 그대로 두면 0인 행이 쌓이고, 세션에 `usage` 키가
    /// 붙는 조건("행이 있을 때만")도 어긋납니다.
    pub fn usage_upsert(
        &self,
        host: &str,
        rows: &[UsageRow],
        now: Timestamp,
    ) -> Result<usize, HubError> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut changed = 0_usize;
        for row in rows {
            row.check()?;
            let bucket = column(usage_hour(&row.bucket).ok_or(UsageError::InvalidBucket)?);
            let counters = row.counters();
            let done = if counters.is_zero() {
                tx.execute(
                    DELETE,
                    params![host, row.session_id, row.model, row.source, bucket],
                )?
            } else {
                let integer =
                    |value: u64| i64::try_from(value).map_err(|_| UsageError::InvalidCounter);
                tx.execute(
                    UPSERT,
                    params![
                        host,
                        row.session_id,
                        row.model,
                        row.source,
                        bucket,
                        integer(counters.input)?,
                        integer(counters.output)?,
                        integer(counters.cache_creation)?,
                        integer(counters.cache_read)?,
                        integer(counters.thinking)?,
                        integer(counters.messages)?,
                        column(now),
                    ],
                )?
            };
            changed += usize::from(done > 0);
        }
        tx.commit()?;
        Ok(changed)
    }

    /// 기간 안의 사용량을 묶는 기준별로 합칩니다(`GET /api/v1/usage`).
    ///
    /// 창은 `from <= bucket < to`이고 걸러내기는 글자까지 같은 것만 남깁니다. 기간의
    /// 검사(400일 상한, 거꾸로 된 기간)는 끝점이 이미 했습니다. 묶음은 행이 있어야
    /// 생깁니다. 차례는 기준에 따라 기기·모델은 이름순, 날짜는 시각순입니다. 세션은
    /// 저장소가 정하지 않고 읽는 쪽([`crate::usage::report`])이 합계 크기로 정합니다.
    pub fn usage_totals(&self, query: &UsageQuery) -> Result<UsageTotals, HubError> {
        let conn = self.lock();
        // 세션은 `sessions` 표를 함께 보므로 별칭이 필요합니다. 제공자를 계산할 때도
        // 같은 별칭이 안쪽과 바깥에 서므로 열 지정은 그대로입니다.
        let scope = scope(
            query,
            &self.usage_providers,
            if query.group == Group::Session {
                "u"
            } else {
                ""
            },
        );
        // 묶는 값은 자리 표시의 차례대로입니다.
        macro_rules! bind {
            () => {
                rusqlite::params_from_iter(scope.args.iter())
            };
        }
        match query.group {
            Group::Host | Group::Model | Group::Provider => {
                let name = query.group.as_str();
                let sql = format!(
                    "SELECT {name}, {SUMS}{} GROUP BY {name} ORDER BY {name}",
                    scope.sql
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt.query_map(bind!(), |row| {
                    Ok((row.get::<_, String>(0)?, counters_at(row, 1)?))
                })?;
                Ok(UsageTotals::Named(rows.collect::<Result<Vec<_>, _>>()?))
            }
            Group::Session => {
                // 세션이 hub에 있는지는 `sessions` 표에 행이 있는지입니다. 채우기
                // (`ccwatch usage backfill`)로 들어온 과거의 세션은 없을 수 있습니다.
                let sql = format!(
                    "SELECT u.host, u.session_id, {SUMS}, \
                     EXISTS(SELECT 1 FROM sessions s WHERE s.session_id = u.session_id){} \
                     GROUP BY u.host, u.session_id",
                    scope.sql
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt.query_map(bind!(), |row| {
                    Ok(SessionTotal {
                        host: row.get::<_, String>(0)?,
                        session_id: row.get::<_, String>(1)?,
                        counters: counters_at(row, 2)?,
                        known: row.get::<_, i64>(8)? == 1,
                    })
                })?;
                Ok(UsageTotals::Sessions(rows.collect::<Result<Vec<_>, _>>()?))
            }
            Group::Day => {
                let mut stmt = conn.prepare_cached(&format!(
                    "SELECT bucket, {SUMS}{} GROUP BY bucket ORDER BY bucket",
                    scope.sql
                ))?;
                let rows = stmt.query_map(bind!(), |row| {
                    Ok((required_timestamp(row, 0)?, counters_at(row, 1)?))
                })?;
                Ok(UsageTotals::Hours(rows.collect::<Result<Vec<_>, _>>()?))
            }
        }
    }

    /// 한 세션의 읽기에 드는 묶음 가운데 처음과 마지막 시각입니다(M8 2단계: 세션 상세
    /// 그림의 기간). 모델 `<synthetic>`만 있는 세션처럼 읽을 묶음이 없으면 `None`입니다.
    ///
    /// 세션 JSON의 `started_at`(허브가 세션을 처음 알게 된 시각)으로 기간을 정하면
    /// 틀릴 수 있습니다. 기기가 허브에 닿지 않은 채 작업한 뒤 나중에 이벤트와 사용량을
    /// 함께 보내면 묶음이 `started_at`보다 앞섭니다. 그래서 묶음 자체에서 정합니다.
    pub fn usage_extent(&self, session: &str) -> Result<Option<(Timestamp, Timestamp)>, HubError> {
        let conn = self.lock();
        // 묶음이 하나도 없으면 집계 함수가 `NULL`을 돌려줍니다(행은 늘 하나입니다).
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT MIN(bucket), MAX(bucket) FROM usage \
             WHERE session_id = ?1 AND model <> '{SYNTHETIC_MODEL}'"
        ))?;
        let (first, last): (Option<String>, Option<String>) =
            stmt.query_row([session], |row| Ok((row.get(0)?, row.get(1)?)))?;
        match (first, last) {
            (Some(first), Some(last)) => Ok(Some((
                super::parse_column(&first, 0)?,
                super::parse_column(&last, 1)?,
            ))),
            // 둘 중 하나만 비는 일은 없습니다(같은 행을 봅니다). 비면 없는 것으로 둡니다.
            _ => Ok(None),
        }
    }
}

/// 모든 세션의 `usage` 객체입니다(세션 id → 객체). 읽기에 드는 사용량 행이 있는
/// 세션만 있습니다. 세션 목록이 한 번에 읽습니다.
pub(super) fn usage_by_session(
    conn: &Connection,
    providers: &Providers,
) -> Result<HashMap<String, Value>, HubError> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT session_id, model, {SUMS} FROM usage WHERE model <> '{SYNTHETIC_MODEL}' \
         GROUP BY session_id, model \
         ORDER BY session_id, model"
    ))?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            counters_at(row, 2)?,
        ))
    })?;
    let models = rows.collect::<Result<Vec<_>, _>>()?;
    Ok(grouped(models)
        .into_iter()
        .map(|(session_id, models)| {
            let usage = session_usage(providers, &models).unwrap_or(Value::Null);
            (session_id, usage)
        })
        .collect())
}

/// 한 세션의 `usage` 객체입니다. 읽기에 드는 사용량 행이 없으면 `None`입니다.
pub(super) fn usage_of_session(
    conn: &Connection,
    providers: &Providers,
    session_id: &str,
) -> Result<Option<Value>, HubError> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT model, {SUMS} FROM usage \
         WHERE session_id = ?1 AND model <> '{SYNTHETIC_MODEL}' \
         GROUP BY model ORDER BY model"
    ))?;
    let rows = stmt.query_map([session_id], |row| {
        Ok((row.get::<_, String>(0)?, counters_at(row, 1)?))
    })?;
    let models = rows.collect::<Result<Vec<_>, _>>()?;
    Ok(session_usage(providers, &models))
}

/// (세션, 모델, 누계)의 목록을 세션별로 모읍니다.
fn grouped(
    rows: Vec<(String, String, UsageCounters)>,
) -> HashMap<String, Vec<(String, UsageCounters)>> {
    let mut by_session: HashMap<String, Vec<(String, UsageCounters)>> = HashMap::new();
    for (session_id, model, counters) in rows {
        by_session
            .entry(session_id)
            .or_default()
            .push((model, counters));
    }
    by_session
}

/// 보관 기간([`USAGE_KEEP`])이 지난 행을 지웁니다. 지운 행의 수입니다.
///
/// 기준은 hub가 행을 **받은 시각**입니다. 채우기로 과거의 묶음이 들어올 수 있어
/// 묶음 시각으로 세면 방금 받은 행이 바로 지워질 수 있습니다. 받은 시각으로 세면
/// 다른 표와 같이 기기 시계가 틀려도 보관 기간이 틀리지 않습니다.
pub(super) fn prune(conn: &Connection, now: Timestamp) -> Result<usize, HubError> {
    let Some(cutoff) = now.checked_sub(USAGE_KEEP) else {
        return Ok(0);
    };
    Ok(conn.execute(DELETE_OLD, [column(cutoff)])?)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::config::HostEntry;
    use crate::usage::ProviderRule;
    use ccwatch_core::envelope::ENVELOPE_VERSION;
    use ccwatch_core::envelope::Envelope;
    use ccwatch_core::envelope::PROVIDER;
    use ccwatch_core::wire::IngestBody;
    use ccwatch_core::wire::UsageSource;
    use ccwatch_core::wire::usage_bucket;
    use serde_json::json;

    const SESSION: &str = "caafa479-2eb5-46ea-a355-7cb7625fe2e2";
    const OTHER: &str = "0f0f0f0f-1111-4222-8333-444444444444";
    /// 2026-12-11T00:00:00Z입니다.
    const T0: i64 = 1_796_947_200;
    const HOUR: i64 = 3_600;
    const DAY: i64 = 86_400;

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

    fn sum(inputs: &[u64]) -> UsageCounters {
        inputs
            .iter()
            .fold(UsageCounters::default(), |total, input| {
                total.saturating_add(counters(*input))
            })
    }

    /// `hour`은 T0부터의 시각(초)입니다.
    fn row(session: &str, model: &str, source: UsageSource, hour: i64, input: u64) -> UsageRow {
        UsageRow::new(
            session,
            model,
            source,
            usage_bucket(at(hour)),
            counters(input),
        )
        .expect("a valid row")
    }

    fn open() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().expect("temp dir");
        let store =
            Store::open(&dir.path().join("hub.db"), Duration::seconds(1_800)).expect("open");
        (dir, store)
    }

    fn query(group: Group, from: i64, to: i64) -> UsageQuery {
        UsageQuery {
            from: at(from),
            to: at(to),
            group,
            host: None,
            model: None,
            provider: None,
            session: None,
        }
    }

    /// 걸러내기만 바꾼 질의입니다.
    fn with(query: &UsageQuery, set: impl FnOnce(&mut UsageQuery)) -> UsageQuery {
        let mut next = query.clone();
        set(&mut next);
        next
    }

    /// (이름, 입력)의 목록입니다. `Named` 모양이 아니면 실패합니다.
    fn named(totals: &UsageTotals) -> Vec<(String, u64)> {
        match totals {
            UsageTotals::Named(rows) => rows
                .iter()
                .map(|(name, counters)| (name.clone(), counters.input))
                .collect(),
            other => panic!("not named: {other:?}"),
        }
    }

    /// 저장된 행을 (기기, 세션, 모델, 출처, 묶음, 입력, 받은 시각)으로 돌려줍니다.
    type Stored = (String, String, String, String, String, i64, String);

    fn stored(store: &Store) -> Vec<Stored> {
        let conn = store.lock();
        let mut stmt = conn
            .prepare(
                "SELECT host, session_id, model, source, bucket, input, updated_at FROM usage \
                 ORDER BY host, session_id, model, source, bucket",
            )
            .expect("prepare");
        stmt.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
            ))
        })
        .expect("query")
        .map(|row| row.expect("a row"))
        .collect()
    }

    #[test]
    fn upserts_overwrite_the_same_bucket_and_zero_rows_delete() {
        let (_dir, store) = open();
        // 저장된 행 가운데 (세션, 출처)로 하나를 찾습니다.
        let pick = |rows: &[Stored], session: &str, source: &str| -> Stored {
            rows.iter()
                .find(|row| row.1 == session && row.3 == source)
                .cloned()
                .expect("the row")
        };
        let rows = vec![
            row(SESSION, "claude-opus-5-5", UsageSource::Main, T0, 10),
            row(SESSION, "claude-opus-5-5", UsageSource::Subagent, T0, 20),
            row(OTHER, "glm-5.4", UsageSource::Main, T0 + HOUR, 30),
        ];
        assert_eq!(
            store
                .usage_upsert("mac-b", &rows, at(T0 + 10))
                .expect("store"),
            3
        );
        // 같은 본문을 다시 보내도 행은 그대로입니다(덮어쓰기만). 받은 시각은 바뀝니다.
        assert_eq!(
            store
                .usage_upsert("mac-b", &rows, at(T0 + 20))
                .expect("store"),
            3
        );
        let again = stored(&store);
        assert_eq!(again.len(), 3);
        assert!(again.iter().all(|row| row.6 == "2026-12-11T00:00:20.000Z"));
        // 묶음 시각은 hub의 열 꼴(밀리초 세 자리)로 저장됩니다.
        assert_eq!(pick(&again, SESSION, "main").4, "2026-12-11T00:00:00.000Z");
        assert_eq!(pick(&again, OTHER, "main").4, "2026-12-11T01:00:00.000Z");
        assert!(again.iter().all(|row| row.0 == "mac-b"));

        // 값이 다른 행은 덮어씁니다. 같은 모델의 다른 출처 행은 그대로입니다.
        let bigger = row(SESSION, "claude-opus-5-5", UsageSource::Main, T0, 99);
        assert_eq!(
            store
                .usage_upsert("mac-b", &[bigger], at(T0 + 30))
                .expect("store"),
            1
        );
        let after = stored(&store);
        assert_eq!(after.len(), 3);
        assert_eq!(pick(&after, SESSION, "main").5, 99, "{after:?}");
        assert_eq!(pick(&after, SESSION, "subagent").5, 20);
        assert_eq!(pick(&after, SESSION, "main").6, "2026-12-11T00:00:30.000Z");

        // 누계가 모두 0인 행은 지웁니다. 없는 묶음의 0은 아무 일도 하지 않습니다.
        let zero = UsageRow::new(
            SESSION,
            "claude-opus-5-5",
            UsageSource::Main,
            "2026-12-11T00:00:00Z",
            UsageCounters::default(),
        )
        .expect("a valid row");
        assert_eq!(
            store
                .usage_upsert("mac-b", std::slice::from_ref(&zero), at(T0 + 40))
                .expect("store"),
            1
        );
        assert_eq!(stored(&store).len(), 2);
        assert_eq!(
            store
                .usage_upsert("mac-b", &[zero], at(T0 + 50))
                .expect("store"),
            0
        );
        assert_eq!(stored(&store).len(), 2);

        // `host`는 본문의 기기 이름입니다. 다른 기기의 같은 묶음은 다른 행입니다.
        let other_host = row(SESSION, "claude-opus-5-5", UsageSource::Main, T0, 10);
        assert_eq!(
            store
                .usage_upsert("mac-c", std::slice::from_ref(&other_host), at(T0 + 60))
                .expect("store"),
            1
        );
        assert_eq!(stored(&store).len(), 3);
    }

    #[test]
    fn a_bad_row_stores_nothing() {
        let (_dir, store) = open();
        let good = row(SESSION, "claude-opus-5-5", UsageSource::Main, T0, 10);
        let mut bad = row(SESSION, "claude-opus-5-5", UsageSource::Main, T0, 10);
        bad.bucket = "2026-12-11T00:30:00Z".to_owned();
        assert!(matches!(
            store
                .usage_upsert("mac-b", &[good, bad], at(T0))
                .expect_err("rejected"),
            HubError::UsageRow(UsageError::InvalidBucket)
        ));
        assert!(stored(&store).is_empty(), "nothing is stored");
        let mut bad = row(SESSION, "claude-opus-5-5", UsageSource::Main, T0, 10);
        bad.source = "agent".to_owned();
        assert!(matches!(
            store
                .usage_upsert("mac-b", &[bad], at(T0))
                .expect_err("rejected"),
            HubError::UsageRow(UsageError::InvalidSource)
        ));
        // 빈 목록은 받습니다.
        assert_eq!(store.usage_upsert("mac-b", &[], at(T0)).expect("empty"), 0);
    }

    /// 세션 행 하나를 직접 넣습니다(`known` 판정에 쓰입니다).
    fn known_session(store: &Store, session: &str) {
        let conn = store.lock();
        conn.execute("INSERT OR IGNORE INTO hosts (name) VALUES ('mac-b')", [])
            .expect("host");
        conn.execute(
            "INSERT INTO sessions (session_id, host_id, state, state_since, last_event_at,
                                   started_at, view_json)
             VALUES (?1, 1, 'working', '2026-12-11T00:00:00.000Z', '2026-12-11T00:00:00.000Z',
                     '2026-12-11T00:00:00.000Z', '{}')",
            [session],
        )
        .expect("a session");
    }

    #[test]
    fn totals_are_grouped_and_filtered_inside_the_window() {
        let (_dir, store) = open();
        let rows = vec![
            row(SESSION, "claude-opus-5-5", UsageSource::Main, T0, 1),
            row(SESSION, "claude-opus-5-5", UsageSource::Subagent, T0, 2),
            row(SESSION, "glm-5.4", UsageSource::Main, T0 + HOUR, 3),
            row(
                OTHER,
                "claude-opus-5-5",
                UsageSource::Main,
                T0 + 2 * HOUR,
                4,
            ),
            row(OTHER, "glm-5.4", UsageSource::Subagent, T0 + 3 * HOUR, 5),
            // 창 밖입니다.
            row(OTHER, "glm-5.4", UsageSource::Subagent, T0 + 5 * HOUR, 6),
        ];
        store.usage_upsert("mac-b", &rows, at(T0)).expect("store");
        store
            .usage_upsert(
                "mac-c",
                &[row(OTHER, "glm-5.4", UsageSource::Main, T0 + HOUR, 70)],
                at(T0),
            )
            .expect("store");
        known_session(&store, SESSION);

        // 창은 `[from, to)`입니다. `to` 시각의 묶음(T0 + 5h)은 빠집니다.
        let window = (T0, T0 + 5 * HOUR);
        assert_eq!(
            store
                .usage_totals(&query(Group::Host, window.0, window.1))
                .expect("totals"),
            UsageTotals::Named(vec![
                ("mac-b".to_owned(), sum(&[1, 2, 3, 4, 5])),
                ("mac-c".to_owned(), counters(70)),
            ])
        );
        assert_eq!(
            store
                .usage_totals(&query(Group::Model, window.0, window.1))
                .expect("totals"),
            UsageTotals::Named(vec![
                // 세션의 본문(1)·서브에이전트(2)와 다른 세션(4). 출처는 모델 묶음에서
                // 합쳐집니다.
                ("claude-opus-5-5".to_owned(), sum(&[1, 2, 4])),
                ("glm-5.4".to_owned(), sum(&[3, 5, 70])),
            ])
        );
        let mut sessions = match store
            .usage_totals(&query(Group::Session, window.0, window.1))
            .expect("totals")
        {
            UsageTotals::Sessions(sessions) => sessions,
            other => panic!("{other:?}"),
        };
        sessions.sort_by(|a, b| (&a.host, &a.session_id).cmp(&(&b.host, &b.session_id)));
        assert_eq!(
            sessions,
            [
                SessionTotal {
                    host: "mac-b".to_owned(),
                    session_id: OTHER.to_owned(),
                    known: false,
                    counters: sum(&[4, 5]),
                },
                SessionTotal {
                    host: "mac-b".to_owned(),
                    session_id: SESSION.to_owned(),
                    known: true,
                    counters: sum(&[1, 2, 3]),
                },
                SessionTotal {
                    host: "mac-c".to_owned(),
                    session_id: OTHER.to_owned(),
                    known: false,
                    counters: counters(70),
                },
            ]
        );
        assert_eq!(
            store
                .usage_totals(&query(Group::Day, window.0, window.1))
                .expect("totals"),
            UsageTotals::Hours(vec![
                (at(T0), sum(&[1, 2])),
                (at(T0 + HOUR), sum(&[3, 70])),
                (at(T0 + 2 * HOUR), counters(4)),
                (at(T0 + 3 * HOUR), counters(5)),
            ])
        );

        // 걸러내기는 글자까지 같은 것만 남깁니다.
        let with = |host: &str, model: &str| UsageQuery {
            host: Some(host.to_owned()),
            model: Some(model.to_owned()),
            ..query(Group::Host, window.0, window.1)
        };
        assert_eq!(
            store
                .usage_totals(&with("mac-c", "glm-5.4"))
                .expect("totals"),
            UsageTotals::Named(vec![("mac-c".to_owned(), counters(70))])
        );
        assert_eq!(
            store
                .usage_totals(&with("mac-b", "claude-opus-5-5"))
                .expect("totals"),
            UsageTotals::Named(vec![("mac-b".to_owned(), sum(&[1, 2, 4]))])
        );
        assert_eq!(
            store
                .usage_totals(&with("mac-b", "glm-5.4"))
                .expect("totals"),
            UsageTotals::Named(vec![("mac-b".to_owned(), sum(&[3, 5]))])
        );
        // 걸러낸 결과가 비어도 빈 목록이지 오류가 아닙니다.
        assert_eq!(
            store
                .usage_totals(&with("nope", "glm-5.4"))
                .expect("totals"),
            UsageTotals::Named(Vec::new())
        );
        assert_eq!(
            store
                .usage_totals(&query(Group::Session, T0 + 5 * HOUR, T0 + 6 * HOUR))
                .expect("totals"),
            UsageTotals::Sessions(vec![SessionTotal {
                host: "mac-b".to_owned(),
                session_id: OTHER.to_owned(),
                known: false,
                counters: counters(6),
            }])
        );
    }

    #[test]
    fn sessions_carry_their_model_totals_only_when_rows_exist() {
        let (_dir, store) = open();
        let conn = store.lock();
        assert!(
            usage_by_session(&conn, &store.usage_providers)
                .expect("none")
                .is_empty()
        );
        assert_eq!(
            usage_of_session(&conn, &store.usage_providers, SESSION).expect("none"),
            None
        );
        drop(conn);
        let rows = vec![
            row(SESSION, "glm-5.4", UsageSource::Main, T0, 7),
            row(SESSION, "claude-opus-5-5", UsageSource::Main, T0, 2),
            row(
                SESSION,
                "claude-opus-5-5",
                UsageSource::Subagent,
                T0 + HOUR,
                3,
            ),
            row(OTHER, "claude-opus-5-5", UsageSource::Main, T0, 5),
        ];
        store.usage_upsert("mac-b", &rows, at(T0)).expect("store");
        let conn = store.lock();
        let all = usage_by_session(&conn, &store.usage_providers).expect("all");
        assert_eq!(all.len(), 2);
        let usage = all.get(SESSION).expect("the session");
        assert_eq!(
            usage["models"],
            serde_json::json!([
                {"model": "claude-opus-5-5", "provider": "Anthropic", "input": 5, "output": 4,
                 "cache_creation": 6, "cache_read": 8, "thinking": 2, "messages": 2, "total": 23},
                {"model": "glm-5.4", "provider": "Z.ai", "input": 7, "output": 2,
                 "cache_creation": 3, "cache_read": 4, "thinking": 1, "messages": 1,
                 "total": 16},
            ])
        );
        assert_eq!(usage["total"], 39);
        assert_eq!(
            usage_of_session(&conn, &store.usage_providers, OTHER)
                .expect("one")
                .expect("rows")["models"][0]["input"],
            5
        );
        assert_eq!(
            usage_of_session(&conn, &store.usage_providers, "unknown-session").expect("none"),
            None
        );
    }

    #[test]
    fn rows_are_kept_for_four_hundred_days_from_when_the_hub_got_them() {
        let (_dir, store) = open();
        // 묶음 시각은 아주 과거입니다(채우기로 들어온 행). hub는 T0에 받았습니다.
        let old = row(
            SESSION,
            "claude-opus-5-5",
            UsageSource::Main,
            T0 - 300 * DAY,
            10,
        );
        store
            .usage_upsert("mac-b", std::slice::from_ref(&old), at(T0))
            .expect("store");
        {
            let conn = store.lock();
            assert_eq!(prune(&conn, at(T0 + 399 * DAY)).expect("prune"), 0);
            // 정확히 400일은 아직 남습니다. 그 다음 순간부터 지웁니다.
            assert_eq!(prune(&conn, at(T0 + 400 * DAY)).expect("prune"), 0);
            assert_eq!(prune(&conn, at(T0 + 400 * DAY + 1)).expect("prune"), 1);
        }
        assert!(stored(&store).is_empty());
        assert_eq!(USAGE_KEEP, Duration::days(400));

        // 받은 시각이 기준이라 묶음 시각이 과거(300일 전)여도 400일은 남습니다. 이벤트
        // (30일)는 이때 다 지워졌을 시각입니다.
        store.usage_upsert("mac-b", &[old], at(T0)).expect("store");
        let thirty = Duration::days(30);
        let ninety = Duration::days(90);
        let report = store
            .retain(at(T0 + 300 * DAY), thirty, ninety)
            .expect("retain");
        assert_eq!(report.usage_deleted, 0);
        assert_eq!(stored(&store).len(), 1);
        let report = store
            .retain(at(T0 + 400 * DAY), thirty, ninety)
            .expect("retain");
        assert_eq!(report.usage_deleted, 0, "exactly 400 days is still kept");
        let report = store
            .retain(at(T0 + 400 * DAY + HOUR), thirty, ninety)
            .expect("retain");
        assert_eq!(report.usage_deleted, 1);
        assert!(stored(&store).is_empty());
        let report = store
            .retain(at(T0 + 401 * DAY), thirty, ninety)
            .expect("retain");
        assert_eq!(report.usage_deleted, 0, "nothing left to delete");
    }

    // ---- M8 2단계: 제공자·`<synthetic>`·세션 걸러내기 ----

    /// 2026-12-11 운영에서 보이는 모델들과 기본 규칙의 나머지 가지들입니다.
    const MODELS: [&str; 17] = [
        "<synthetic>",
        "claude-fable-5-1",
        "claude-fable-5-2",
        "claude-haiku-5-5",
        "claude-opus-5-5",
        "claude-sonnet-5-5",
        "gemma-4-e4b-it-mlx",
        "glm-4.6",
        "glm-5.1",
        "glm-5.3",
        "glm-5.4",
        "qwen3-coder",
        "gemini-3-pro",
        "gpt-5.2",
        "o3-mini",
        "deepseek-v4",
        "llama-4-maverick",
    ];

    /// 모델마다 한 행을 넣습니다. `i`번째 모델은 입력 `i + 1`, 묶음 `T0 + i시`입니다.
    /// `prefix`가 세션 id의 앞부분입니다.
    fn seed_models(store: &Store, prefix: &str) {
        let rows: Vec<UsageRow> = MODELS
            .iter()
            .enumerate()
            .map(|(at, model)| {
                row(
                    &format!("{prefix}-{at}"),
                    model,
                    UsageSource::Main,
                    T0 + at as i64 * HOUR,
                    at as u64 + 1,
                )
            })
            .collect();
        store.usage_upsert("mac-b", &rows, at(T0)).expect("store");
    }

    /// 이벤트가 하나 있어 목록·상세로 읽을 수 있는 세션을 만듭니다(기기 `mac-b`).
    /// `known_session`과 달리 저장된 보기가 온전해서 `sessions_json`이 읽습니다.
    fn real_session(store: &Store, session: &str, seq: u64) {
        let envelope = Envelope {
            v: ENVELOPE_VERSION,
            provider: PROVIDER.to_owned(),
            host: "mac-b".to_owned(),
            seq,
            ts: at(T0),
            claude_pid: Some(22_380),
            proc_start: None,
            parent_claude_pid: None,
            parent_proc_start: None,
            entrypoint: None,
            event: "SessionStart".to_owned(),
            session_id: session.to_owned(),
            cwd: "/work".to_owned(),
            data: json!({"source": "startup"})
                .as_object()
                .cloned()
                .unwrap_or_default(),
        };
        store
            .ingest(
                &HostEntry {
                    name: "mac-b".to_owned(),
                    token_sha256: "x".repeat(64),
                },
                &IngestBody {
                    host: "mac-b".to_owned(),
                    events: vec![envelope],
                },
                at(T0 + 10),
            )
            .expect("ingest");
    }

    #[test]
    fn the_synthetic_placeholder_is_stored_but_never_read() {
        let (_dir, store) = open();
        const ONLY: &str = "0a0a0a0a-1111-4222-8333-444444444444";
        let rows = vec![
            row(SESSION, "glm-5.4", UsageSource::Main, T0, 10),
            row(SESSION, SYNTHETIC_MODEL, UsageSource::Main, T0, 100),
            row(OTHER, "claude-opus-5-5", UsageSource::Main, T0 + HOUR, 1),
            row(
                OTHER,
                SYNTHETIC_MODEL,
                UsageSource::Subagent,
                T0 + 2 * HOUR,
                50,
            ),
            // `<synthetic>` 행만 있는 세션입니다.
            row(ONLY, SYNTHETIC_MODEL, UsageSource::Main, T0 + 3 * HOUR, 7),
        ];
        store.usage_upsert("mac-b", &rows, at(T0)).expect("store");
        // 행은 그대로 저장돼 있습니다. 읽기에서만 빠집니다.
        assert_eq!(stored(&store).len(), 5);
        let window = (T0, T0 + 5 * HOUR);
        let totals = |query: &UsageQuery| store.usage_totals(query).expect("totals");

        // 어느 묶는 기준에서도 `<synthetic>`은 보이지 않습니다.
        assert_eq!(
            named(&totals(&query(Group::Host, window.0, window.1))),
            [("mac-b".to_owned(), 11)]
        );
        assert_eq!(
            named(&totals(&query(Group::Model, window.0, window.1))),
            [
                ("claude-opus-5-5".to_owned(), 1),
                ("glm-5.4".to_owned(), 10)
            ],
            "모델 이름순, `<synthetic>`은 없습니다"
        );
        assert_eq!(
            named(&totals(&query(Group::Provider, window.0, window.1))),
            [("Anthropic".to_owned(), 1), ("Z.ai".to_owned(), 10)],
            "`<synthetic>`은 기타에도 들어가지 않습니다"
        );
        let days = match totals(&query(Group::Day, window.0, window.1)) {
            UsageTotals::Hours(hours) => hours,
            other => panic!("not hours: {other:?}"),
        };
        assert_eq!(
            days.iter()
                .map(|(bucket, counters)| (*bucket, counters.input))
                .collect::<Vec<_>>(),
            [(at(T0), 10), (at(T0 + HOUR), 1)],
            "`<synthetic>`만 든 시간 묶음은 아예 없습니다"
        );
        let sessions = match totals(&query(Group::Session, window.0, window.1)) {
            UsageTotals::Sessions(sessions) => sessions,
            other => panic!("not sessions: {other:?}"),
        };
        assert_eq!(
            sessions
                .iter()
                .map(|row| (row.session_id.as_str(), row.counters.input, row.known))
                .collect::<Vec<_>>(),
            // 저장소는 묶은 차례(기기·세션 id)대로 돌려주고 합계 크기로 정리는
            // 읽는 쪽(`usage::report`)이 합니다. `<synthetic>`만 있는 세션은 없습니다.
            [(OTHER, 1, false), (SESSION, 10, false)]
        );
        // 모델로 거르면 빈 결과입니다(저장은 돼 있습니다).
        for group in Group::ALL {
            let filtered = with(&query(group, window.0, window.1), |next| {
                next.model = Some(SYNTHETIC_MODEL.to_owned());
            });
            let empty = match &totals(&filtered) {
                UsageTotals::Named(rows) => rows.is_empty(),
                UsageTotals::Sessions(rows) => rows.is_empty(),
                UsageTotals::Hours(rows) => rows.is_empty(),
            };
            assert!(empty, "{group:?}");
        }

        // 세션 JSON도 같습니다. `<synthetic>`만 있는 세션에는 `usage` 키가 없습니다.
        let conn = store.lock();
        let all = usage_by_session(&conn, &store.usage_providers).expect("all");
        assert_eq!(all.len(), 2, "{all:?}");
        assert_eq!(
            all.get(SESSION).expect("the session")["models"][0]["model"],
            "glm-5.4"
        );
        assert_eq!(all.get(SESSION).expect("the session")["total"], 19);
        assert_eq!(
            usage_of_session(&conn, &store.usage_providers, ONLY).expect("none"),
            None
        );
        assert_eq!(
            usage_of_session(&conn, &store.usage_providers, OTHER)
                .expect("one")
                .expect("rows")["models"][0]["model"],
            "claude-opus-5-5"
        );
        drop(conn);
        // 이벤트가 하나 있어 목록·상세로 읽을 수 있는 세션들입니다.
        real_session(&store, ONLY, 1);
        real_session(&store, SESSION, 2);
        let listed = store.sessions_json(at(T0 + DAY), true).expect("list");
        let find = |id: &str| {
            listed
                .iter()
                .find(|row| row["session_id"] == id)
                .expect("listed")
        };
        assert_eq!(find(ONLY).get("usage"), None, "{listed:?}");
        assert_eq!(find(SESSION)["usage"]["total"], 19);
        let detail = store
            .session_detail(ONLY, at(T0 + DAY))
            .expect("a detail")
            .expect("the session");
        assert_eq!(detail.get("usage"), None, "{detail:?}");
        // 읽기에서 뺀다고 특별히 다루지 않습니다. 보관 기간은 다른 행과 같습니다
        // (`rows_are_kept_for_four_hundred_days_from_when_the_hub_got_them`).
        assert_eq!(
            stored(&store)
                .iter()
                .filter(|row| row.2 == SYNTHETIC_MODEL)
                .count(),
            3
        );
    }

    #[test]
    fn totals_can_be_grouped_and_filtered_by_provider() {
        let (_dir, store) = open();
        let rows = vec![
            row(SESSION, "claude-opus-5-5", UsageSource::Main, T0, 1),
            row(SESSION, "glm-5.4", UsageSource::Main, T0 + HOUR, 2),
            row(OTHER, "gpt-5.2", UsageSource::Subagent, T0 + 2 * HOUR, 4),
            row(OTHER, "mixtral-8x7b", UsageSource::Main, T0 + 3 * HOUR, 8),
        ];
        store.usage_upsert("mac-b", &rows, at(T0)).expect("store");
        store
            .usage_upsert(
                "mac-c",
                &[row(OTHER, "gemma-4-e4b-it-mlx", UsageSource::Main, T0, 70)],
                at(T0),
            )
            .expect("store");
        known_session(&store, OTHER);
        let window = (T0, T0 + 5 * HOUR);
        let totals = |query: &UsageQuery| store.usage_totals(query).expect("totals");
        let base = query(Group::Host, window.0, window.1);

        // 제공자별입니다. 이름순이고 `기타`는 한글이라 늘 마지막입니다.
        assert_eq!(
            named(&totals(&query(Group::Provider, window.0, window.1))),
            [
                ("Anthropic".to_owned(), 1),
                ("Google (Gemma)".to_owned(), 70),
                ("OpenAI".to_owned(), 4),
                ("Z.ai".to_owned(), 2),
                ("기타".to_owned(), 8),
            ]
        );
        // 제공자로 거르면 어느 묶는 기준에서도 그 제공자의 모델만 남습니다.
        let zai = |group: Group| {
            with(&query(group, window.0, window.1), |next| {
                next.provider = Some("Z.ai".to_owned());
            })
        };
        assert_eq!(
            named(&totals(&zai(Group::Host))),
            [("mac-b".to_owned(), 2)],
            "묶는 기준이 제공자가 아니어도 거를 수 있습니다"
        );
        assert_eq!(
            named(&totals(&zai(Group::Model))),
            [("glm-5.4".to_owned(), 2)]
        );
        assert_eq!(
            named(&totals(&zai(Group::Provider))),
            [("Z.ai".to_owned(), 2)]
        );
        let days = match &totals(&zai(Group::Day)) {
            UsageTotals::Hours(hours) => hours.clone(),
            other => panic!("not hours: {other:?}"),
        };
        assert_eq!(days.len(), 1);
        assert_eq!((days[0].0, days[0].1.input), (at(T0 + HOUR), 2));
        let sessions = match &totals(&zai(Group::Session)) {
            UsageTotals::Sessions(rows) => rows.clone(),
            other => panic!("not sessions: {other:?}"),
        };
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, SESSION);
        assert_eq!(sessions[0].counters.input, 2);

        // `기타`에는 어느 규칙에도 맞지 않는 모델만 듭니다.
        let other = with(&base, |next| {
            next.group = Group::Model;
            next.provider = Some(OTHER_PROVIDER.to_owned());
        });
        assert_eq!(named(&totals(&other)), [("mixtral-8x7b".to_owned(), 8)]);
        // 다른 걸러내기와 겹칩니다(모두 맞아야 남습니다).
        let both = |host: &str, model: &str, provider: &str| {
            with(&base, |next| {
                next.host = Some(host.to_owned());
                next.model = Some(model.to_owned());
                next.provider = Some(provider.to_owned());
            })
        };
        assert_eq!(
            named(&totals(&both("mac-b", "glm-5.4", "Z.ai"))),
            [("mac-b".to_owned(), 2)]
        );
        assert!(named(&totals(&both("mac-c", "glm-5.4", "Z.ai"))).is_empty());
        assert!(named(&totals(&both("mac-b", "glm-5.4", "Anthropic"))).is_empty());
        // 규칙이 만들지 않는 이름은 아무것도 남기지 않습니다(오류가 아닙니다).
        for group in Group::ALL {
            let nobody = with(&query(group, window.0, window.1), |next| {
                next.provider = Some("nobody".to_owned());
            });
            let empty = match &totals(&nobody) {
                UsageTotals::Named(rows) => rows.is_empty(),
                UsageTotals::Sessions(rows) => rows.is_empty(),
                UsageTotals::Hours(rows) => rows.is_empty(),
            };
            assert!(empty, "{group:?}");
        }
        // 제공자로 묶는 질의에 걸러내기가 없으면 1단계의 SQL과 결과가 같습니다.
        let hosts = named(&totals(&base));
        let all: u64 = hosts.iter().map(|(_, input)| *input).sum();
        let providers = named(&totals(&query(Group::Provider, window.0, window.1)));
        assert_eq!(providers.iter().map(|(_, input)| *input).sum::<u64>(), all);
    }

    #[test]
    fn the_sql_provider_matches_the_rust_rule_for_every_model() {
        let (_dir, store) = open();
        seed_models(&store, "m");
        let window = (T0, T0 + 24 * HOUR);
        let providers = store.usage_providers.clone();
        // 모델마다 Rust 규칙(`Providers::of`)이 정한 제공자를 모읍니다. `<synthetic>`은
        // 읽기에 없으니 뺍니다.
        let mut expected: BTreeMap<&str, Vec<(&str, u64)>> = BTreeMap::new();
        for (at, model) in MODELS.iter().enumerate() {
            if !crate::usage::counted(model) {
                continue;
            }
            expected
                .entry(providers.of(model))
                .or_default()
                .push((model, at as u64 + 1));
        }
        for (provider, models) in &expected {
            let filtered = with(&query(Group::Model, window.0, window.1), |next| {
                next.provider = Some((*provider).to_owned());
            });
            let mut got = named(&store.usage_totals(&filtered).expect("totals"));
            got.sort();
            let mut want: Vec<(String, u64)> = models
                .iter()
                .map(|(model, input)| ((*model).to_owned(), *input))
                .collect();
            want.sort();
            assert_eq!(got, want, "{provider}");
        }
        // 제공자로 묶은 합계도 같습니다.
        let mut grouped = named(
            &store
                .usage_totals(&query(Group::Provider, window.0, window.1))
                .expect("totals"),
        );
        grouped.sort();
        let mut want: Vec<(String, u64)> = expected
            .iter()
            .map(|(provider, models)| {
                ((*provider).to_owned(), models.iter().map(|(_, n)| *n).sum())
            })
            .collect();
        want.sort();
        assert_eq!(grouped, want);
    }

    #[test]
    fn operator_rules_reach_every_read() {
        let rule = |prefix: &str, name: &str| ProviderRule {
            prefix: prefix.to_owned(),
            name: name.to_owned(),
        };
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("hub.db");
        let custom = Store::open(&path, Duration::seconds(1_800))
            .expect("open")
            .with_usage_providers(vec![rule("claude-haiku-", "Haiku")]);
        let plain =
            Store::open(&dir.path().join("plain.db"), Duration::seconds(1_800)).expect("open");
        let rows = vec![
            row(SESSION, "claude-haiku-5-5", UsageSource::Main, T0, 1),
            row(SESSION, "claude-opus-5-5", UsageSource::Main, T0 + HOUR, 2),
            row(OTHER, "glm-5.4", UsageSource::Main, T0 + 2 * HOUR, 4),
        ];
        for store in [&custom, &plain] {
            store.usage_upsert("mac-b", &rows, at(T0)).expect("store");
        }
        let window = (T0, T0 + 5 * HOUR);
        let by_provider = |store: &Store| {
            named(
                &store
                    .usage_totals(&query(Group::Provider, window.0, window.1))
                    .expect("totals"),
            )
        };
        // 운영자의 좁은 규칙이 넓은 기본 규칙보다 먼저 맞습니다. 나머지는 그대로입니다.
        assert_eq!(
            by_provider(&custom),
            [
                ("Anthropic".to_owned(), 2),
                ("Haiku".to_owned(), 1),
                ("Z.ai".to_owned(), 4)
            ]
        );
        assert_eq!(
            by_provider(&plain),
            [("Anthropic".to_owned(), 3), ("Z.ai".to_owned(), 4)],
            "규칙을 넣지 않은 저장소는 기본 규칙만입니다"
        );
        // 걸러내기도 같습니다. Anthropic에서 haiku는 빠집니다.
        let anthropic = |store: &Store| {
            named(
                &store
                    .usage_totals(&with(&query(Group::Model, window.0, window.1), |next| {
                        next.provider = Some("Anthropic".to_owned());
                    }))
                    .expect("totals"),
            )
        };
        assert_eq!(
            anthropic(&custom),
            [("claude-opus-5-5".to_owned(), 2)],
            "먼저 맞는 좁은 규칙이 이깁니다"
        );
        assert_eq!(
            anthropic(&plain),
            [
                ("claude-haiku-5-5".to_owned(), 1),
                ("claude-opus-5-5".to_owned(), 2)
            ]
        );
        let haiku = with(&query(Group::Session, window.0, window.1), |next| {
            next.provider = Some("Haiku".to_owned());
        });
        let sessions = match custom.usage_totals(&haiku).expect("totals") {
            UsageTotals::Sessions(rows) => rows,
            other => panic!("not sessions: {other:?}"),
        };
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, SESSION);
        assert_eq!(sessions[0].counters.input, 1);

        // 세션 JSON에도 운영자의 제공자가 붙습니다.
        let conn = custom.lock();
        let usage = usage_of_session(&conn, &custom.usage_providers, SESSION)
            .expect("one")
            .expect("rows");
        assert_eq!(usage["models"][0]["provider"], "Haiku");
        assert_eq!(usage["models"][0]["model"], "claude-haiku-5-5");
        assert_eq!(usage["models"][1]["provider"], "Anthropic");
        drop(conn);
        let conn = plain.lock();
        let usage = usage_of_session(&conn, &plain.usage_providers, SESSION)
            .expect("one")
            .expect("rows");
        assert_eq!(usage["models"][0]["provider"], "Anthropic");
    }

    #[test]
    fn the_extent_of_a_session_is_its_first_and_last_bucket() {
        let (_dir, store) = open();
        const ONLY: &str = "0a0a0a0a-1111-4222-8333-444444444444";
        assert_eq!(store.usage_extent(SESSION).expect("none"), None);
        store
            .usage_upsert(
                "mac-b",
                &[
                    row(OTHER, "glm-5.4", UsageSource::Main, T0 + 5 * HOUR, 8),
                    row(
                        SESSION,
                        "claude-opus-5-5",
                        UsageSource::Main,
                        T0 + 2 * HOUR,
                        1,
                    ),
                    // 같은 세션의 다른 기기·모델·출처 행도 그 세션의 묶음입니다.
                    row(SESSION, "glm-5.4", UsageSource::Subagent, T0, 2),
                    // `<synthetic>`은 읽기에서 빠지므로 더 이른 시각에도 기간에 들어가지
                    // 않습니다.
                    row(
                        SESSION,
                        SYNTHETIC_MODEL,
                        UsageSource::Main,
                        T0 - 9 * DAY,
                        100,
                    ),
                    row(ONLY, SYNTHETIC_MODEL, UsageSource::Main, T0, 1),
                ],
                at(T0),
            )
            .expect("store");
        assert_eq!(
            store.usage_extent(SESSION).expect("an extent"),
            Some((at(T0), at(T0 + 2 * HOUR)))
        );
        assert_eq!(
            store.usage_extent(OTHER).expect("an extent"),
            Some((at(T0 + 5 * HOUR), at(T0 + 5 * HOUR)))
        );
        assert_eq!(store.usage_extent(ONLY).expect("none"), None);
        assert_eq!(store.usage_extent("unknown-session").expect("none"), None);
    }

    #[test]
    fn a_session_filter_narrows_every_group() {
        let (_dir, store) = open();
        store
            .usage_upsert(
                "mac-b",
                &[
                    row(SESSION, "glm-5.4", UsageSource::Main, T0, 1),
                    row(
                        SESSION,
                        "claude-opus-5-5",
                        UsageSource::Subagent,
                        T0 + HOUR,
                        2,
                    ),
                    row(OTHER, "glm-5.4", UsageSource::Main, T0, 4),
                ],
                at(T0),
            )
            .expect("store");
        let window = (T0, T0 + 5 * HOUR);
        let scoped = |group: Group, session: &str| {
            with(&query(group, window.0, window.1), |next| {
                next.session = Some(session.to_owned());
            })
        };
        let totals = |query: &UsageQuery| store.usage_totals(query).expect("totals");
        assert_eq!(
            named(&totals(&scoped(Group::Host, SESSION))),
            [("mac-b".to_owned(), 3)]
        );
        assert_eq!(
            named(&totals(&scoped(Group::Model, SESSION))),
            [("claude-opus-5-5".to_owned(), 2), ("glm-5.4".to_owned(), 1)]
        );
        assert_eq!(
            named(&totals(&scoped(Group::Provider, SESSION))),
            [("Anthropic".to_owned(), 2), ("Z.ai".to_owned(), 1)]
        );
        let hours = match &totals(&scoped(Group::Day, SESSION)) {
            UsageTotals::Hours(hours) => hours.clone(),
            other => panic!("not hours: {other:?}"),
        };
        assert_eq!(hours.len(), 2, "OTHER의 4는 빠집니다: {hours:?}");
        let sessions = match &totals(&scoped(Group::Session, SESSION)) {
            UsageTotals::Sessions(rows) => rows.clone(),
            other => panic!("not sessions: {other:?}"),
        };
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, SESSION);
        // 세션 걸러내기와 제공자 걸러내기는 같이 쓸 수 있습니다.
        let both = with(&scoped(Group::Model, SESSION), |next| {
            next.provider = Some("Z.ai".to_owned());
        });
        assert_eq!(named(&totals(&both)), [("glm-5.4".to_owned(), 1)]);
        // 없는 세션은 빈 결과입니다.
        assert!(named(&totals(&scoped(Group::Model, "nope"))).is_empty());
    }
}
