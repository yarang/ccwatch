//! Mattermost 사용자의 시간대 (docs/tasks/m5-4.md §1·§2·§3).
//!
//! Mattermost 글의 시각은 읽는 사람의 시간대로 씁니다. `/ccw show`는 명령을 친 사용자,
//! 고정 상태 글은 `allowed_user_ids`의 첫 사용자입니다. 어느 사용자인지는 부르는 쪽이
//! 정하고, 이 모듈은 그 사용자의 시간대를 찾습니다.
//!
//! ```text
//! 사용자 id ─ 캐시에 유효한 결과가 있음 ─▶ 그 시간대
//!      │ 없음
//!      ▼
//! GET /api/v4/users/{id} (봇 토큰, 3초 상한) ─▶ 프로필의 IANA 이름 ─▶ 시스템 tzdb
//!      │ 실패 (1분 캐시)                            │ 이름 없음·모르는 이름 (10분 캐시)
//!      ▼                                            ▼
//!   대체 시간대                                   대체 시간대
//! ```
//!
//! - [`profile_timezone`]: 프로필 응답에서 쓸 이름을 고릅니다. 순수 함수입니다.
//! - [`is_iana_name`]·[`named_zone`]: IANA 이름의 모양과 시스템 tzdb에서 찾은 시간대.
//! - [`TimezoneLookup`]: 봇 토큰으로 프로필을 읽고 사용자별로 결과를 캐시합니다.
//! - [`StatusTimezone`]: 고정 상태 글이 쓰는 "첫 사용자의 시간대"입니다.
//!
//! # 조회를 아끼는 법
//!
//! 프로필 읽기는 Mattermost API 호출이라 기다림이고, 슬래시 명령은 10초 안에 답해야
//! 합니다. 그래서 결과를 사용자별로 메모리에 캐시합니다. 성공은 10분, 실패는 1분입니다.
//! 실패를 캐시하는 것은 Mattermost가 느리거나 죽어 있을 때 명령마다 기다리지 않기
//! 위해서입니다. 조회에 실패해도 오류가 아니라 대체 시간대로 답합니다. 시각은 글의
//! 부수적인 부분이고, 글 자체는 늘 나가야 하기 때문입니다.
//!
//! 캐시의 키는 사용자 id입니다. 조회는 `allowed_user_ids`에 든 사용자에 대해서만
//! 일어나므로 캐시의 크기는 설정의 사용자 수를 넘지 않습니다.
//!
//! # 시간대 데이터베이스
//!
//! 시간대 규칙은 시스템 tzdb(`/usr/share/zoneinfo`)만 씁니다. 실행 파일에 넣지
//! 않으므로 tzdb가 없는 기기에서는 `UTC`가 아닌 이름을 모두 알 수 없고, 대체 시간대로
//! 답합니다. 대체 시간대조차 찾지 못하면 허브는 시작하지 않습니다(`[mattermost]
//! timezone`, [`crate::mattermost::MattermostConfig::resolve`]).
//!
//! `UTC`는 예외로 tzdb 없이도 씁니다([`named_zone`]). 그래서 `timezone`을 적지 않은
//! (기본값 `UTC`) 허브는 tzdb가 없는 기기에서도 시작하고, 시각은 모두 `UTC`로
//! 나갑니다. `timezone`에 다른 이름을 적었는데 찾지 못했을 때만 시작이 거절됩니다.
//!
//! 이름으로 찾는 일([`named_zone`])은 파일을 읽습니다. 처음 한 번은 tzdb 디렉터리를
//! 훑고, 빗나간 조회가 있고 마지막 점검이 5분 전이면 다시 훑습니다. 그래서 async
//! 코드에서는 블로킹 풀에서 부릅니다([`TimezoneLookup::resolve`]).

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;

use jiff::tz::TimeZone;
use jiff::tz::TimeZoneDatabase;
use serde_json::Value;
use tokio::time::Instant;

use crate::mattermost::status_api::StatusApi;
use crate::mattermost::status_api::is_user_id;

/// 조회에 성공한 결과를 다시 묻지 않고 쓰는 시간입니다 (§1: 10분).
pub(crate) const FOUND_TTL: Duration = Duration::from_secs(10 * 60);

/// 조회에 실패한 뒤 다시 묻기까지 기다리는 시간입니다 (§1: 1분).
pub(crate) const FAILED_TTL: Duration = Duration::from_secs(60);

/// IANA 시간대 이름의 길이 상한입니다(바이트). 가장 긴 tzdb 이름도 32자입니다.
const NAME_BYTES: usize = 64;

/// Mattermost 사용자 프로필(`GET /api/v4/users/{user_id}`의 응답)에 적힌 시간대의 IANA
/// 이름입니다 (§1).
///
/// `timezone.useAutomaticTimezone`이 `"true"`이면 `automaticTimezone`, 아니면
/// `manualTimezone`입니다. 고른 값이 비어 있거나 글이 아니거나 `timezone`이 없으면
/// `None`입니다. 자동 시간대를 골랐는데 그 값이 비어 있으면 수동 값을 대신 쓰지
/// 않습니다. 사용자가 고른 설정이 "자동"인데 그 값을 알 수 없다는 뜻이므로 알 수
/// 없음으로 둡니다.
///
/// 이름의 모양이 맞는지, tzdb에 있는지는 보지 않습니다. 그것은 [`is_iana_name`]과
/// [`named_zone`]의 일입니다.
pub(crate) fn profile_timezone(profile: &Value) -> Option<&str> {
    let timezone = profile.get("timezone")?;
    let automatic = timezone.get("useAutomaticTimezone").and_then(Value::as_str) == Some("true");
    let chosen = if automatic {
        "automaticTimezone"
    } else {
        "manualTimezone"
    };
    timezone
        .get(chosen)?
        .as_str()
        .filter(|name| !name.is_empty())
}

/// IANA 시간대 이름의 모양입니다: `/`로 이은 한 조각 이상의 영숫자·`_`·`-`·`+`.
///
/// `Asia/Seoul`, `America/Argentina/Buenos_Aires`, `Etc/GMT+5` 같은 이름입니다. 빈
/// 조각(맨 앞·맨 뒤의 `/`, `//`), 공백, 그 밖의 글자, 64바이트를 넘는 이름은 받지
/// 않습니다. `.`가 없으므로 `..`도 받지 않습니다. 대소문자는 가리지 않습니다. 찾는
/// 쪽이 가리지 않기 때문입니다.
///
/// 이름은 Mattermost 사용자가 프로필에 적는 값입니다. 모양을 먼저 걸러야 파일을 읽는
/// 일([`named_zone`])에 쓸데없는 값이 들어가지 않습니다.
pub(crate) fn is_iana_name(name: &str) -> bool {
    name.len() <= NAME_BYTES
        && name.split('/').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+'))
        })
}

/// IANA 이름의 시간대입니다 (§2). 시스템 tzdb에 없거나 이름이 모양에 맞지 않으면
/// `None`입니다.
///
/// `UTC`는 예외로 시스템 tzdb가 없어도 찾습니다. 기본 대체 시간대이고, tzdb가 설치되지
/// 않은 기기에서도 허브는 시작해야 하기 때문입니다. tzdb가 하나도 없으면 jiff의 데이터
/// 베이스는 빈 것이 되어 `UTC`조차 못 찾습니다([`zone_in`]).
///
/// 이 함수는 파일을 읽습니다(모듈 문서 참고). async 코드에서는 바로 부르지 말고
/// [`TimezoneLookup::resolve`]처럼 블로킹 풀에서 부르십시오. 시작할 때의 설정 검사는
/// 동기 코드에서 바로 부릅니다.
pub(crate) fn named_zone(name: &str) -> Option<TimeZone> {
    zone_in(jiff::tz::db(), name)
}

/// 시간대 데이터베이스 `db`에서 IANA 이름 `name`의 시간대입니다 (§2). 모양이 맞지
/// 않거나 `db`에 없으면 `None`입니다.
///
/// `UTC`(`utc` 같은 대소문자 차이까지)는 `db`를 묻지 않고 바로 돌려줍니다. 빈 데이터
/// 베이스([`TimeZoneDatabase::none`], tzdb가 없는 기기의 상태)는 `UTC`조차 못 찾기
/// 때문입니다.
fn zone_in(db: &TimeZoneDatabase, name: &str) -> Option<TimeZone> {
    if !is_iana_name(name) {
        return None;
    }
    if name.eq_ignore_ascii_case("utc") {
        return Some(TimeZone::UTC);
    }
    db.get(name).ok()
}

/// 사용자의 시간대를 찾습니다 (§1). 프로필 조회와 캐시를 겁니다.
///
/// 봇 토큰이 없으면(`[mattermost.status]` 표가 없으면) 조회하지 않고 늘 대체
/// 시간대입니다. 시각을 쓰는 곳마다 새로 만들지 말고 한 값을 같이 씁니다. 캐시가
/// 여기에 들어 있기 때문입니다.
pub(crate) struct TimezoneLookup {
    /// 봇 토큰으로 사용자 프로필을 읽는 Mattermost API입니다. 토큰이 없으면 `None`입니다.
    api: Option<Arc<dyn StatusApi>>,
    /// 사용자의 시간대를 알 수 없을 때 쓰는 시간대입니다(`[mattermost] timezone`).
    fallback: TimeZone,
    /// 사용자 id → 최근 조회의 결과와 그 유효 기간입니다.
    cache: Mutex<HashMap<String, Cached>>,
}

/// 캐시에 든 조회 하나입니다.
struct Cached {
    /// 그 사용자의 시간대입니다. 알 수 없었으면 대체 시간대입니다.
    zone: TimeZone,
    /// 이 결과를 믿는 마지막 순간입니다. 지났으면 다시 묻습니다.
    until: Instant,
}

impl TimezoneLookup {
    /// `api`로 프로필을 읽고, 알 수 없으면 `fallback`입니다. `fallback`은 이미 tzdb에서
    /// 찾은 값입니다.
    pub(crate) fn new(api: Option<Arc<dyn StatusApi>>, fallback: TimeZone) -> Self {
        Self {
            api,
            fallback,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// 사용자 `user_id`의 시간대입니다. 사용자가 없거나 알 수 없으면 대체 시간대입니다.
    ///
    /// 실패는 오류가 아닙니다. 시각은 글의 부수적인 부분이라 대체 시간대로 답합니다.
    /// 봇 토큰이 없으면, 사용자 id가 요청 경로에 쓸 수 없는 모양이면, 캐시에 아직
    /// 유효한 결과가 있으면 Mattermost를 부르지 않습니다.
    pub(crate) async fn zone_of(&self, user_id: Option<&str>) -> TimeZone {
        let Some(api) = &self.api else {
            return self.fallback.clone();
        };
        let Some(user_id) = user_id.filter(|id| is_user_id(id)) else {
            return self.fallback.clone();
        };
        if let Some(zone) = self.cached(user_id) {
            return zone;
        }
        let (zone, ttl) = match api.user_timezone(user_id).await {
            Ok(name) => (self.resolve(name.as_deref()).await, FOUND_TTL),
            Err(failure) => {
                // 주소와 토큰이 들어가지 않는 종류만 남깁니다. 글은 대체 시간대로 나갑니다.
                // 실패는 1분 캐시되므로 이 경고는 사용자마다 1분에 한 번을 넘지 않습니다.
                tracing::warn!(
                    error = %failure.describe(),
                    "cannot read the time zone of a Mattermost user; using the fallback time zone"
                );
                (self.fallback.clone(), FAILED_TTL)
            }
        };
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                user_id.to_owned(),
                Cached {
                    zone: zone.clone(),
                    until: Instant::now() + ttl,
                },
            );
        zone
    }

    /// 캐시에 아직 유효한 결과가 있으면 그것입니다.
    fn cached(&self, user_id: &str) -> Option<TimeZone> {
        let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        let cached = cache.get(user_id)?;
        (Instant::now() < cached.until).then(|| cached.zone.clone())
    }

    /// 프로필에서 읽은 이름의 시간대입니다. 이름이 없거나 모양이 다르거나 시스템 tzdb에
    /// 없으면 대체 시간대입니다.
    ///
    /// 이름으로 찾는 일은 파일을 읽습니다(모듈 문서 참고). 그래서 블로킹 풀에서 부릅니다.
    async fn resolve(&self, name: Option<&str>) -> TimeZone {
        let found = match name {
            Some(name) if is_iana_name(name) => {
                let name = name.to_owned();
                tokio::task::spawn_blocking(move || named_zone(&name))
                    .await
                    .ok()
                    .flatten()
            }
            _ => None,
        };
        found.unwrap_or_else(|| self.fallback.clone())
    }
}

impl fmt::Debug for TimezoneLookup {
    /// API 클라이언트(봇 토큰이 들어 있습니다)는 보이지 않습니다.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let cached = self
            .cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        f.debug_struct("TimezoneLookup")
            .field("api", &self.api.as_ref().map(|_| "<client>"))
            .field("fallback", &self.fallback)
            .field("cached", &cached)
            .finish()
    }
}

/// 고정 상태 글의 "갱신" 시각에 쓰는 시간대의 출처입니다 (M5 4단계 §4).
///
/// 고정 글은 채널 모두가 읽지만 시간대는 하나여야 하므로 `allowed_user_ids`의 첫
/// 사용자의 시간대를 씁니다. 그 사용자의 시간대를 알 수 없으면 대체 시간대입니다.
#[derive(Clone)]
pub(crate) struct StatusTimezone {
    lookup: Arc<TimezoneLookup>,
    /// 첫 사용자의 id입니다. 목록이 비어 있으면 없습니다(설정 검사가 막으므로 평소에는
    /// 일어나지 않습니다).
    user_id: Option<String>,
}

impl StatusTimezone {
    /// `lookup`으로 `user_id`의 시간대를 읽습니다.
    pub(crate) fn new(lookup: Arc<TimezoneLookup>, user_id: Option<String>) -> Self {
        Self { lookup, user_id }
    }

    /// 이번 글에 쓸 시간대입니다. 조회에 실패해도 대체 시간대를 돌려주므로 고정 글의
    /// 갱신을 막지 않습니다.
    pub(crate) async fn get(&self) -> TimeZone {
        self.lookup.zone_of(self.user_id.as_deref()).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccwatch_core::envelope::Timestamp;
    use futures_util::future::BoxFuture;
    use reqwest::StatusCode;
    use serde_json::json;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    use crate::mattermost::status_api::Failure;
    use crate::mattermost::status_api::Patch;
    use crate::notify::sink::SendFailure;

    /// 가짜 API가 프로필 조회에 내는 답입니다.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Reply {
        /// 프로필에 이 IANA 이름이 있습니다.
        Zone(&'static str),
        /// 프로필에 시간대가 없습니다.
        Missing,
        /// 403으로 거절합니다.
        Refused,
    }

    /// 사용자별로 정해진 대로 프로필 조회에 답하고 물어본 id를 세는 가짜 API입니다.
    /// 적어 두지 않은 사용자는 `Refused`입니다.
    struct FakeApi {
        replies: Mutex<HashMap<String, Reply>>,
        /// 물어본 사용자 id입니다(물어본 순서대로).
        asked: Mutex<Vec<String>>,
        calls: AtomicUsize,
    }

    impl FakeApi {
        fn new() -> Self {
            Self {
                replies: Mutex::new(HashMap::new()),
                asked: Mutex::new(Vec::new()),
                calls: AtomicUsize::new(0),
            }
        }

        /// 사용자 `user_id`의 프로필 조회가 이 답으로 응답받게 합니다.
        fn answer(&self, user_id: &str, reply: Reply) {
            self.replies
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(user_id.to_owned(), reply);
        }

        /// 프로필 조회를 받은 횟수입니다.
        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }

        /// 프로필 조회를 물어본 사용자 id입니다(물어본 순서대로).
        fn asked(&self) -> Vec<String> {
            self.asked
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    impl StatusApi for FakeApi {
        fn patch<'a>(
            &'a self,
            _post_id: &'a str,
            _message: &'a str,
        ) -> BoxFuture<'a, Result<Patch, Failure>> {
            Box::pin(async { Err(Failure::Unreadable("not used")) })
        }

        fn create<'a>(
            &'a self,
            _channel_id: &'a str,
            _message: &'a str,
        ) -> BoxFuture<'a, Result<String, Failure>> {
            Box::pin(async { Err(Failure::Unreadable("not used")) })
        }

        fn pin<'a>(&'a self, _post_id: &'a str) -> BoxFuture<'a, Result<(), Failure>> {
            Box::pin(async { Err(Failure::Unreadable("not used")) })
        }

        fn open_dialog<'a>(&'a self, _request: &'a Value) -> BoxFuture<'a, Result<(), Failure>> {
            Box::pin(async { Err(Failure::Unreadable("not used")) })
        }

        fn user_timezone<'a>(
            &'a self,
            user_id: &'a str,
        ) -> BoxFuture<'a, Result<Option<String>, Failure>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.asked
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(user_id.to_owned());
            let reply = self
                .replies
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(user_id)
                .copied()
                .unwrap_or(Reply::Refused);
            Box::pin(async move {
                match reply {
                    Reply::Zone(name) => Ok(Some(name.to_owned())),
                    Reply::Missing => Ok(None),
                    Reply::Refused => {
                        Err(Failure::Http(SendFailure::Status(StatusCode::FORBIDDEN)))
                    }
                }
            })
        }
    }

    /// 가짜 API와 UTC 대체 시간대를 든 조회입니다. 시험마다 하나씩 만들어 캐시를
    /// 비운 상태로 시작합니다.
    fn lookup(api: &Arc<FakeApi>) -> TimezoneLookup {
        TimezoneLookup::new(Some(api.clone()), TimeZone::UTC)
    }

    /// 멈춘 시계를 `secs`초 앞으로 돌립니다.
    async fn advance(secs: u64) {
        tokio::time::advance(Duration::from_secs(secs)).await;
    }

    /// 시스템 tzdb가 있으면 참입니다. 없는 환경에서는 tzdb가 필요한 시험을 건너뜁니다
    /// (docs/tasks/m5-4.md §5). macOS·Linux는 보통 `/usr/share/zoneinfo`에 있습니다.
    fn has_tzdb() -> bool {
        std::path::Path::new("/usr/share/zoneinfo/Asia/Seoul").is_file()
    }

    // ---- §5-1 프로필 해석 ----

    #[test]
    fn a_profile_names_the_automatic_or_the_manual_zone() {
        let profile =
            |timezone: Value| json!({"id": "u1", "username": "ops", "timezone": timezone});
        // 자동 시간대를 쓰는 사용자입니다. 수동 값이 있어도 자동 값을 씁니다.
        assert_eq!(
            profile_timezone(&profile(json!({
                "useAutomaticTimezone": "true",
                "automaticTimezone": "America/New_York",
                "manualTimezone": "Asia/Seoul",
            }))),
            Some("America/New_York")
        );
        // 수동 시간대를 쓰는 사용자입니다.
        assert_eq!(
            profile_timezone(&profile(json!({
                "useAutomaticTimezone": "false",
                "automaticTimezone": "America/New_York",
                "manualTimezone": "Asia/Seoul",
            }))),
            Some("Asia/Seoul")
        );
        // `"true"`가 아니면(없거나 다른 글이거나 다른 자료형이면) 수동입니다.
        for flag in [
            Value::Null,
            json!(""),
            json!("TRUE"),
            json!("True"),
            json!(true),
            json!(1),
            json!(9),
            json!({}),
        ] {
            assert_eq!(
                profile_timezone(&profile(json!({
                    "useAutomaticTimezone": flag,
                    "automaticTimezone": "America/New_York",
                    "manualTimezone": "Asia/Seoul",
                }))),
                Some("Asia/Seoul"),
                "{flag}"
            );
        }
        assert_eq!(
            profile_timezone(&profile(json!({"manualTimezone": "Asia/Seoul"}))),
            Some("Asia/Seoul")
        );

        // 고른 값이 비어 있으면 다른 쪽을 대신 쓰지 않습니다. 알 수 없음입니다.
        for empty in [json!(""), Value::Null, json!(0), json!(["Asia/Seoul"])] {
            assert_eq!(
                profile_timezone(&profile(json!({
                    "useAutomaticTimezone": "true",
                    "automaticTimezone": empty,
                    "manualTimezone": "Asia/Seoul",
                }))),
                None,
                "{empty}"
            );
            assert_eq!(
                profile_timezone(&profile(json!({
                    "useAutomaticTimezone": "false",
                    "automaticTimezone": "America/New_York",
                    "manualTimezone": empty,
                }))),
                None,
                "{empty}"
            );
        }
        // 비어 있지 않으면 모양을 보지 않고 이름을 돌려줍니다. 모양은 `is_iana_name`이
        // 검사합니다(조회 시험의 `u-blank`).
        assert_eq!(
            profile_timezone(&profile(json!({"manualTimezone": " "}))),
            Some(" ")
        );

        // 시간대가 없거나 모양이 다른 프로필은 알 수 없음입니다.
        for broken in [
            json!({}),
            json!({"timezone": null}),
            json!({"timezone": {}}),
            json!({"timezone": "Asia/Seoul"}),
            json!({"timezone": {"manualTimezone": 9}}),
            json!({"timezone": {"manualTimezone": ["Asia/Seoul"]}}),
            json!({"timezone": {"useAutomaticTimezone": 9}}),
            json!({"timezone": {"useAutomaticTimezone": "true"}}),
            json!(null),
            json!([]),
            json!("Asia/Seoul"),
        ] {
            assert_eq!(profile_timezone(&broken), None, "{broken}");
        }
    }

    // ---- §2 IANA 이름 → 시각 ----

    #[test]
    fn an_iana_name_is_a_slash_separated_list_of_plain_words() {
        for good in [
            "UTC",
            "utc",
            "Asia/Seoul",
            "america/new_york",
            "America/Argentina/Buenos_Aires",
            "America/Port-au-Prince",
            "Etc/GMT+5",
            "Etc/GMT0",
            "US/East-Indiana",
            &"a".repeat(NAME_BYTES),
        ] {
            assert!(is_iana_name(good), "{good:?}");
        }
        for bad in [
            "",
            " ",
            " Asia/Seoul",
            "Asia/Seoul ",
            "Asia/Seoul\n",
            "/Asia/Seoul",
            "Asia/Seoul/",
            "Asia//Seoul",
            ".",
            "..",
            "./Asia/Seoul",
            "../Asia/Seoul",
            "Asia/..",
            "Asia/./Seoul",
            "Asia/Seoul/..",
            "+09:00",
            "EST5EDT,M3.2.0,M11.1.0",
            "Asia/Seoul?x=1",
            "Asia/Seoul#x",
            "서울/Seoul",
            &"a".repeat(NAME_BYTES + 1),
        ] {
            assert!(!is_iana_name(bad), "{bad:?}");
        }
        assert_eq!(NAME_BYTES, 64);
    }

    #[test]
    fn a_name_that_cannot_be_a_zone_finds_no_zone() {
        // tzdb가 있어도 없어도 같습니다. 모양이 다른 이름은 파일을 읽지 않고 알 수 없습니다.
        for bad in [
            "",
            " ",
            "/Asia/Seoul",
            "../etc/passwd",
            "Asia/..",
            "+09:00",
            "서울",
        ] {
            assert_eq!(named_zone(bad), None, "{bad:?}");
        }
        // `UTC`는 특별해서 tzdb가 없어도 찾습니다. 아래 시험이 그 이유를 지킵니다.
        for name in ["UTC", "utc", "Utc"] {
            assert_eq!(named_zone(name), Some(TimeZone::UTC), "{name:?}");
        }
    }

    #[test]
    fn utc_is_found_even_where_there_is_no_time_zone_database() {
        // 시스템에 tzdb가 하나도 없으면(예: tzdata가 설치되지 않은 컨테이너) jiff의
        // 데이터베이스는 이렇게 빈 것입니다. 빈 데이터베이스는 `UTC`조차 못 찾습니다.
        // 이 시험은 어떤 기기에서 돌아도 같습니다. 시스템 tzdb를 치울 필요가 없습니다.
        let none = TimeZoneDatabase::none();
        assert!(none.is_definitively_empty());
        assert!(
            none.get("UTC").is_err(),
            "an empty database knows no zone at all"
        );

        // 기본 대체 시간대가 `UTC`라서, `UTC`만은 데이터베이스를 묻지 않고 찾습니다.
        // 그래야 tzdb가 없는 기기에서도 허브가 시작합니다.
        for name in ["UTC", "utc", "Utc"] {
            assert_eq!(zone_in(&none, name), Some(TimeZone::UTC), "{name:?}");
        }
        // 그 밖의 이름은 여전히 알 수 없습니다. `Etc/UTC`도 tzdb의 항목이라 못 찾습니다.
        for (name, label) in [
            ("Asia/Seoul", "a real zone"),
            ("Etc/UTC", "a link to UTC"),
            ("Mars/Olympus", "an unknown zone"),
            ("../etc/passwd", "not an IANA name"),
        ] {
            assert_eq!(zone_in(&none, name), None, "{label}");
        }
    }

    #[test]
    fn names_are_looked_up_in_the_system_tzdb() {
        if !has_tzdb() {
            eprintln!("skipping: this system has no /usr/share/zoneinfo");
            return;
        }
        // 시각에 따른 오프셋과 약어로 맞는 시간대를 찾았는지 봅니다. 2024-07-08T22:46:44Z는
        // 1_720_493_204초, 2024-01-10T21:46:44Z는 1_704_941_204초입니다. 거기서 2년을 더해
        // 2026년의 여름·겨울로 삼습니다.
        let summer = Timestamp::from_unix_secs(1_720_493_204 + 2 * 365 * 86_400).expect("a time");
        let winter =
            Timestamp::from_unix_secs(1_704_941_204 + (366 + 365) * 86_400).expect("a time");
        let instant = |at: Timestamp| {
            jiff::Timestamp::from_second(at.unix_timestamp()).expect("a supported time")
        };
        let seoul = named_zone("Asia/Seoul").expect("Asia/Seoul is in the tzdb");
        assert_eq!(seoul.to_offset_info(instant(summer)).abbreviation(), "KST");
        assert_eq!(
            seoul.to_offset_info(instant(winter)).offset().seconds(),
            9 * 3_600
        );
        // 대소문자를 가리지 않습니다.
        assert_eq!(named_zone("asia/SEOUL"), Some(seoul));

        let new_york = named_zone("America/New_York").expect("America/New_York");
        let july = new_york.to_offset_info(instant(summer));
        assert_eq!(
            (july.abbreviation(), july.offset().seconds()),
            ("EDT", -4 * 3_600)
        );
        let january = new_york.to_offset_info(instant(winter));
        assert_eq!(
            (january.abbreviation(), january.offset().seconds()),
            ("EST", -5 * 3_600)
        );

        // 시스템 tzdb에 없는 이름은 알 수 없습니다.
        for unknown in ["Mars/Olympus", "Asia/Seul", "Europe/Seoul"] {
            assert_eq!(named_zone(unknown), None, "{unknown:?}");
        }
    }

    // ---- §5-2 캐시 ----

    #[tokio::test(start_paused = true)]
    async fn a_looked_up_zone_is_asked_for_again_after_ten_minutes() {
        let api = Arc::new(FakeApi::new());
        api.answer("u1", Reply::Zone("UTC"));
        let lookup = lookup(&api);
        assert_eq!(lookup.zone_of(Some("u1")).await, TimeZone::UTC);
        assert_eq!(lookup.zone_of(Some("u1")).await, TimeZone::UTC);
        assert_eq!(
            api.calls(),
            1,
            "the second request inside ten minutes is not sent"
        );

        // 10분이 지나기 전에는 묻지 않고, 지나면 다시 묻습니다.
        advance(9 * 60 + 59).await;
        assert_eq!(lookup.zone_of(Some("u1")).await, TimeZone::UTC);
        assert_eq!(api.calls(), 1, "the found time zone is still fresh");
        advance(1).await;
        assert_eq!(lookup.zone_of(Some("u1")).await, TimeZone::UTC);
        assert_eq!(
            api.calls(),
            2,
            "ten minutes later Mattermost is asked again"
        );
        assert_eq!(FOUND_TTL, Duration::from_secs(600));
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_lookup_is_the_fallback_and_is_not_repeated_for_a_minute() {
        let api = Arc::new(FakeApi::new());
        let lookup = lookup(&api);
        // 실패는 오류가 아니라 대체 시간대입니다.
        assert_eq!(lookup.zone_of(Some("u1")).await, TimeZone::UTC);
        assert_eq!(lookup.zone_of(Some("u1")).await, TimeZone::UTC);
        assert_eq!(api.calls(), 1, "Mattermost is not asked again at once");

        // 1분이 지나기 전에는 묻지 않습니다.
        advance(59).await;
        assert_eq!(lookup.zone_of(Some("u1")).await, TimeZone::UTC);
        assert_eq!(api.calls(), 1, "the failure is still fresh");

        // 그 사이에 고쳐졌다면 1분 뒤의 조회에 바로 반영됩니다. 성공은 10분을 씁니다.
        api.answer("u1", Reply::Zone("UTC"));
        advance(1).await;
        assert_eq!(lookup.zone_of(Some("u1")).await, TimeZone::UTC);
        assert_eq!(api.calls(), 2, "a minute later Mattermost is asked again");
        advance(60).await;
        assert_eq!(lookup.zone_of(Some("u1")).await, TimeZone::UTC);
        assert_eq!(api.calls(), 2, "the found time zone lasts ten minutes");
        assert_eq!(FAILED_TTL, Duration::from_secs(60));
    }

    #[tokio::test(start_paused = true)]
    async fn users_are_looked_up_separately() {
        let api = Arc::new(FakeApi::new());
        api.answer("ua", Reply::Zone("UTC"));
        // `u-b`는 적어 두지 않아 거절입니다.
        let lookup = lookup(&api);
        for _ in 0..2 {
            assert_eq!(lookup.zone_of(Some("ua")).await, TimeZone::UTC);
            assert_eq!(lookup.zone_of(Some("ub")).await, TimeZone::UTC);
        }
        assert_eq!(api.asked(), ["ua", "ub"], "each user is asked once");
        assert_eq!(
            api.calls(),
            2,
            "one user's answer is not shared with another"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_empty_unknown_or_malformed_name_means_the_fallback() {
        let api = Arc::new(FakeApi::new());
        api.answer("uempty", Reply::Missing);
        api.answer("uunknown", Reply::Zone("Mars/Olympus"));
        api.answer("ushaped", Reply::Zone("../../etc/passwd"));
        api.answer("ublank", Reply::Zone(" "));
        let lookup = lookup(&api);
        for (user, label) in [
            ("uempty", "no zone in the profile"),
            ("uunknown", "a name the tzdb does not know"),
            ("ushaped", "a name that is not an IANA name"),
            ("ublank", "a blank name"),
        ] {
            assert_eq!(lookup.zone_of(Some(user)).await, TimeZone::UTC, "{label}");
            assert_eq!(lookup.zone_of(Some(user)).await, TimeZone::UTC, "{label}");
        }
        // 모두 "조회는 됐다"이므로 10분 동안 다시 묻지 않습니다.
        assert_eq!(api.calls(), 4);
        assert_eq!(api.asked(), ["uempty", "uunknown", "ushaped", "ublank"]);
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_is_asked_without_a_usable_user_id_or_a_bot_token() {
        // 요청 경로에 쓸 수 없는 모양의 id와 없는 id는 묻지 않습니다.
        let api = Arc::new(FakeApi::new());
        let lookup = lookup(&api);
        for user in [
            None,
            Some(""),
            Some("../../etc/passwd"),
            Some("u/1"),
            Some("글"),
        ] {
            assert_eq!(lookup.zone_of(user).await, TimeZone::UTC, "{user:?}");
        }
        assert_eq!(api.calls(), 0);
        assert!(
            lookup
                .cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty(),
            "nothing to remember"
        );

        // 봇 토큰이 없으면(`[mattermost.status]` 표가 없으면) 묻지도 않고 캐시하지도
        // 않습니다. 대체 시간대만 씁니다.
        let fallback = TimeZone::posix("KST-9").expect("a POSIX time zone");
        let without = TimezoneLookup::new(None, fallback.clone());
        assert_eq!(without.zone_of(Some("u1")).await, fallback);
        assert!(
            without
                .cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_pinned_post_uses_the_first_allowed_users_time_zone() {
        let api = Arc::new(FakeApi::new());
        api.answer("ufirst", Reply::Zone("UTC"));
        let lookup = Arc::new(lookup(&api));
        let status = StatusTimezone::new(Arc::clone(&lookup), Some("ufirst".to_owned()));
        for _ in 0..2 {
            assert_eq!(status.get().await, TimeZone::UTC);
        }
        // 첫 사용자만 묻습니다. 다른 사용자의 시간대는 쓰지 않습니다.
        assert_eq!(api.asked(), ["ufirst"]);

        // 첫 사용자가 없으면(비어 있는 목록) 묻지 않고 대체 시간대입니다.
        let nobody = StatusTimezone::new(lookup, None);
        assert_eq!(nobody.get().await, TimeZone::UTC);
        assert_eq!(api.calls(), 1);
    }

    #[tokio::test]
    async fn the_fallback_time_zone_is_used_verbatim() {
        // 대체 시간대가 `UTC`가 아니어도 그대로 돌아갑니다. 시각을 찍는 일은 `format`의
        // 몫이라 여기서는 같은 값인지만 봅니다.
        let api = Arc::new(FakeApi::new());
        let kst = TimeZone::posix("KST-9").expect("a POSIX time zone");
        let lookup = TimezoneLookup::new(Some(api.clone()), kst.clone());
        // 거절된 사용자는 대체 시간대입니다.
        assert_eq!(lookup.zone_of(Some("u1")).await, kst);
        assert_eq!(api.calls(), 1);
    }

    #[test]
    fn the_debug_output_hides_the_api_client() {
        let api = Arc::new(FakeApi::new());
        let lookup = lookup(&api);
        let shown = format!("{lookup:?}");
        assert!(shown.contains("api: Some(\"<client>\")"), "{shown}");
        assert!(shown.contains("fallback: TimeZone(UTC)"), "{shown}");
        assert!(shown.contains("cached: 0"), "{shown}");
        let none = TimezoneLookup::new(None, TimeZone::UTC);
        assert!(format!("{none:?}").contains("api: None"));
    }
}
