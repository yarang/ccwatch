//! 응답을 묶음별 누계로 접습니다 (docs/tasks/m8.md §1).
//!
//! 묶음은 `(모델, 출처, 1시간)`이고 값은 그 묶음의 누계입니다. 응답은
//! [`Tally::add`]로 차례로 더합니다.
//!
//! # 같은 응답은 한 번만 셉니다
//!
//! Claude Code는 한 응답을 **내용 블록마다 한 줄씩** 기록하고 줄마다 같은 `usage`를
//! 붙입니다. 실측(2026-12-11): `usage`가 있는 줄 1,958개, 서로 다른 `message.id`
//! 1,003개. 그래서 [`Response::id`]로 한 번만 셉니다.
//!
//! - 같은 id가 같은 값으로 다시 나오면 아무것도 하지 않습니다.
//! - 같은 id가 **다른 값**으로 다시 나오면 마지막 값으로 바꿉니다. 앞의 것을 빼고
//!   새 것을 더합니다. 묶음 시각도 다시 나온 줄의 것을 씁니다.
//!
//! id는 **최근 [`ID_TAIL`]개**만 기억합니다(꼬리). 반복 줄은 서로 가까이 있어
//! 200개면 충분합니다. 꼬리에서 밀려난 id가 아주 뒤에 다시 나오면 새 응답으로 셉니다.
//! 알려진 한계입니다.
//!
//! [`Tally`]는 통째로 JSON으로 저장됩니다([`super::collect`]). 에이전트가 다시
//! 시작해도 꼬리와 누계를 이어 씁니다.

use std::collections::BTreeMap;
use std::collections::VecDeque;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::UsageCounters;
use ccwatch_core::wire::UsageSource;
use serde::Deserialize;
use serde::Serialize;

use super::transcript::Response;
use super::transcript::bucket_of;

/// 기억하는 응답 id의 수입니다(§1.2: 최대 200개).
pub const ID_TAIL: usize = 200;

/// 묶음의 열쇠입니다: 모델·출처·UTC 정시(1시간).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Bucket {
    /// 응답을 만든 모델의 이름입니다.
    pub model: String,
    /// 본문 응답인지 서브에이전트 응답인지입니다.
    pub source: UsageSource,
    /// 묶음의 시각입니다: `2026-12-11T03:00:00Z`.
    pub bucket: String,
}

/// 기억하고 있는 응답 하나입니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    /// `message.id`입니다.
    id: String,
    /// 더해진 묶음입니다. 같은 id가 다른 값으로 다시 나오면 여기서 뺍니다.
    bucket: Bucket,
    /// 더해진 토큰 수입니다.
    tokens: UsageCounters,
}

/// 응답 하나를 더한 결과입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Added {
    /// 새 응답입니다. 그 묶음에 더했습니다.
    New(Bucket),
    /// 같은 응답의 반복 줄이었습니다. 바뀐 것이 없습니다.
    Same,
    /// 같은 id가 다른 값으로 다시 나왔습니다. `from`에서 빼고 `to`에 더했습니다.
    Replaced { from: Bucket, to: Bucket },
    /// 줄의 시각이 표현할 수 없는 범위여서 묶음을 정할 수 없어 세지 않았습니다.
    Dropped,
}

impl Added {
    /// 이 응답으로 바뀐 묶음들입니다(0개·1개·2개).
    pub fn changed(&self) -> impl Iterator<Item = &Bucket> {
        let pair = match self {
            Self::New(bucket) => (Some(bucket), None),
            Self::Replaced { from, to } => (Some(from), Some(to)),
            Self::Same | Self::Dropped => (None, None),
        };
        pair.0.into_iter().chain(pair.1)
    }
}

/// 한 세션의 묶음별 누계입니다.
///
/// JSON으로 저장할 때 묶음은 글자가 아닌 열쇠라 [`TallyJson`]의 꼴(묶음과 누계의
/// 짝 목록)을 씁니다.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "TallyJson", into = "TallyJson")]
pub struct Tally {
    /// 최근에 본 응답 id와 그 값입니다. 앞이 가장 오래된 것입니다.
    ids: VecDeque<Seen>,
    /// 묶음별 누계입니다.
    buckets: BTreeMap<Bucket, UsageCounters>,
}

/// [`Tally`]를 JSON으로 옮기는 꼴입니다. 빈 객체도 빈 [`Tally`]입니다.
#[derive(Serialize, Deserialize)]
struct TallyJson {
    #[serde(default)]
    ids: VecDeque<Seen>,
    #[serde(default)]
    buckets: Vec<(Bucket, UsageCounters)>,
}

impl From<Tally> for TallyJson {
    fn from(tally: Tally) -> Self {
        Self {
            ids: tally.ids,
            buckets: tally.buckets.into_iter().collect(),
        }
    }
}

impl From<TallyJson> for Tally {
    fn from(json: TallyJson) -> Self {
        Self {
            ids: json.ids,
            buckets: json.buckets.into_iter().collect(),
        }
    }
}

impl Tally {
    /// 응답 하나를 더합니다.
    ///
    /// 줄에 시각이 없으면 `now`의 묶음입니다. 같은 응답이 여러 줄에 반복되면
    /// [`Added::Same`]으로 한 번만 셉니다.
    pub fn add(&mut self, response: &Response, now: Timestamp) -> Added {
        let Some(bucket) = bucket_of(response, now) else {
            return Added::Dropped;
        };
        let tokens = response.tokens;
        let seen = self.ids.iter().position(|seen| seen.id == response.id);
        let Some(at) = seen else {
            self.ids.push_back(Seen {
                id: response.id.clone(),
                bucket: bucket.clone(),
                tokens,
            });
            if self.ids.len() > ID_TAIL {
                self.ids.pop_front();
            }
            self.plus(&bucket, tokens);
            return Added::New(bucket);
        };
        let old = self
            .ids
            .remove(at)
            .expect("the position came from the search");
        self.ids.push_back(old.clone());
        if old.bucket == bucket && old.tokens == tokens {
            return Added::Same;
        }
        self.minus(&old);
        *self.ids.back_mut().expect("just pushed") = Seen {
            id: response.id.clone(),
            bucket: bucket.clone(),
            tokens,
        };
        self.plus(&bucket, tokens);
        Added::Replaced {
            from: old.bucket,
            to: bucket,
        }
    }

    /// 묶음의 누계입니다. 없는 묶음은 0입니다.
    pub fn get(&self, bucket: &Bucket) -> UsageCounters {
        self.buckets.get(bucket).copied().unwrap_or_default()
    }

    /// 묶음과 누계입니다. 열쇠 순서(출처·모델·시각의 글자순)입니다.
    pub fn iter(&self) -> impl Iterator<Item = (&Bucket, &UsageCounters)> {
        self.buckets.iter()
    }

    /// 묶음의 수입니다.
    pub fn len(&self) -> usize {
        self.buckets.len()
    }

    /// 묶음이 하나도 없는지 알려 줍니다.
    pub fn is_empty(&self) -> bool {
        self.buckets.is_empty()
    }

    /// 기억하고 있는 응답 id의 수입니다([`ID_TAIL`] 이하).
    pub fn remembered(&self) -> usize {
        self.ids.len()
    }

    /// 모든 묶음을 더한 누계입니다.
    pub fn total(&self) -> UsageCounters {
        self.buckets
            .values()
            .fold(UsageCounters::default(), |sum, counters| {
                sum.saturating_add(*counters)
            })
    }

    /// 묶음에 더합니다.
    fn plus(&mut self, bucket: &Bucket, tokens: UsageCounters) {
        let counters = self.buckets.entry(bucket.clone()).or_default();
        *counters = counters.saturating_add(tokens);
    }

    /// 묶음에서 뺍니다. 0이 되면 묶음을 지웁니다.
    fn minus(&mut self, seen: &Seen) {
        if let Some(counters) = self.buckets.get_mut(&seen.bucket) {
            *counters = counters.saturating_sub(seen.tokens);
            if counters.is_zero() {
                self.buckets.remove(&seen.bucket);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Timestamp = Timestamp::UNIX_EPOCH;

    fn response(id: &str, at: &str, tokens: UsageCounters) -> Response {
        Response {
            id: id.to_owned(),
            model: "claude-opus-5-5".to_owned(),
            subagent: false,
            at: Timestamp::parse(at).ok(),
            tokens,
        }
    }

    fn tokens(output: u64) -> UsageCounters {
        UsageCounters {
            output,
            messages: 1,
            ..UsageCounters::default()
        }
    }

    fn bucket(source: UsageSource, at: &str) -> Bucket {
        Bucket {
            model: "claude-opus-5-5".to_owned(),
            source,
            bucket: at.to_owned(),
        }
    }

    const H3: &str = "2026-12-11T03:00:00Z";
    const H4: &str = "2026-12-11T04:00:00Z";

    #[test]
    fn the_same_response_on_many_lines_is_counted_once() {
        // 실측: `usage`가 있는 줄 1,958개, 서로 다른 id 1,003개. 줄마다 같은 usage입니다.
        let mut tally = Tally::default();
        for line in 0..4 {
            let at = format!("2026-12-11T03:{line:02}:00Z");
            let added = tally.add(&response("msg_1", &at, tokens(341)), NOW);
            if line == 0 {
                assert_eq!(added, Added::New(bucket(UsageSource::Main, H3)));
            } else {
                assert_eq!(added, Added::Same, "줄의 시각이 달라도 같은 응답입니다");
            }
        }
        assert_eq!(tally.len(), 1);
        assert_eq!(tally.get(&bucket(UsageSource::Main, H3)), tokens(341));
        assert_eq!(tally.remembered(), 1);
    }

    #[test]
    fn a_repeated_id_with_other_values_replaces_the_old_ones() {
        let mut tally = Tally::default();
        tally.add(&response("a", "2026-12-11T03:10:00Z", tokens(10)), NOW);
        tally.add(&response("b", "2026-12-11T03:20:00Z", tokens(20)), NOW);
        tally.add(&response("c", "2026-12-11T04:20:00Z", tokens(30)), NOW);
        assert_eq!(
            tally.total(),
            UsageCounters {
                output: 60,
                messages: 3,
                ..UsageCounters::default()
            }
        );

        // `b`가 다른 값으로 다시 나왔습니다. 03시 묶음에서 빼고 새 묶음에 더합니다.
        // 다시 나온 줄의 시각이 04시라 04시 묶음으로 옮겨갑니다.
        let added = tally.add(&response("b", "2026-12-11T04:30:00Z", tokens(25)), NOW);
        assert_eq!(
            added,
            Added::Replaced {
                from: bucket(UsageSource::Main, H3),
                to: bucket(UsageSource::Main, H4),
            }
        );
        assert_eq!(tally.get(&bucket(UsageSource::Main, H3)), tokens(10));
        assert_eq!(
            tally.get(&bucket(UsageSource::Main, H4)),
            UsageCounters {
                output: 55,
                messages: 2,
                ..UsageCounters::default()
            },
            "04시 묶음에는 c(30)와 옮겨 온 b(25)가 듭니다"
        );
        assert_eq!(tally.total().output, 65);
        assert_eq!(tally.total().messages, 3, "응답은 여전히 세 번");
        assert_eq!(tally.remembered(), 3);

        // 같은 묶음 안에서 값만 바뀐 경우도 뺀 뒤 더합니다.
        let added = tally.add(&response("a", "2026-12-11T03:40:00Z", tokens(11)), NOW);
        assert_eq!(
            added,
            Added::Replaced {
                from: bucket(UsageSource::Main, H3),
                to: bucket(UsageSource::Main, H3),
            }
        );
        assert_eq!(tally.get(&bucket(UsageSource::Main, H3)), tokens(11));
        assert_eq!(tally.total().output, 66);
    }

    #[test]
    fn a_moved_response_leaves_no_empty_bucket_behind() {
        let mut tally = Tally::default();
        tally.add(&response("a", "2026-12-11T03:10:00Z", tokens(10)), NOW);
        tally.add(&response("a", "2026-12-11T04:10:00Z", tokens(10)), NOW);
        assert_eq!(tally.len(), 1, "the 03:00 bucket became empty and is gone");
        assert_eq!(
            tally.get(&bucket(UsageSource::Main, H3)),
            UsageCounters::default()
        );
        assert_eq!(tally.get(&bucket(UsageSource::Main, H4)), tokens(10));
    }

    #[test]
    fn models_sources_and_hours_are_separate_buckets() {
        let mut tally = Tally::default();
        let mut subagent = response("s1", "2026-12-11T03:10:00Z", tokens(5));
        subagent.subagent = true;
        let mut other = response("z1", "2026-12-11T03:10:00Z", tokens(7));
        other.model = "glm-5.4".to_owned();
        let no_time = Response {
            at: None,
            ..response("n1", "unused", tokens(9))
        };
        tally.add(&response("m1", "2026-12-11T03:10:00Z", tokens(1)), NOW);
        tally.add(&subagent, NOW);
        tally.add(&other, NOW);
        tally.add(&response("m2", "2026-12-11T04:10:00Z", tokens(2)), NOW);
        // 시각이 없는 줄은 읽은 시각(`now`)의 묶음입니다.
        let now = Timestamp::parse("2026-12-11T05:30:00Z").expect("valid");
        tally.add(&no_time, now);
        assert_eq!(tally.len(), 5);
        // 차례는 열쇠의 글자순입니다: 모델 → 출처(`main`이 먼저) → 시각.
        let listed: Vec<(UsageSource, &str, &str, u64)> = tally
            .iter()
            .map(|(key, counters)| {
                (
                    key.source,
                    key.model.as_str(),
                    key.bucket.as_str(),
                    counters.output,
                )
            })
            .collect();
        assert_eq!(
            listed,
            [
                (UsageSource::Main, "claude-opus-5-5", H3, 1),
                (UsageSource::Main, "claude-opus-5-5", H4, 2),
                (
                    UsageSource::Main,
                    "claude-opus-5-5",
                    "2026-12-11T05:00:00Z",
                    9
                ),
                (UsageSource::Subagent, "claude-opus-5-5", H3, 5),
                (UsageSource::Main, "glm-5.4", H3, 7),
            ]
        );
        assert_eq!(tally.total().output, 24);
        assert_eq!(tally.total().messages, 5);
    }

    #[test]
    fn only_the_last_two_hundred_ids_are_remembered() {
        let mut tally = Tally::default();
        for index in 0..ID_TAIL {
            let id = format!("msg_{index}");
            tally.add(&response(&id, "2026-12-11T03:10:00Z", tokens(1)), NOW);
        }
        assert_eq!(tally.remembered(), ID_TAIL);
        assert_eq!(tally.total().messages, ID_TAIL as u64);
        // 꼬리의 마지막 id가 다시 나오면 반복입니다.
        let last = format!("msg_{}", ID_TAIL - 1);
        assert_eq!(
            tally.add(&response(&last, "2026-12-11T03:10:00Z", tokens(1)), NOW),
            Added::Same
        );
        // 하나 더 더하면 맨 앞의 id가 밀려나고, 밀려난 id가 다시 나오면 새 응답으로 셉니다.
        tally.add(&response("msg_new", "2026-12-11T03:10:00Z", tokens(1)), NOW);
        assert_eq!(tally.remembered(), ID_TAIL);
        assert_eq!(
            tally.add(&response("msg_0", "2026-12-11T03:10:00Z", tokens(1)), NOW),
            Added::New(bucket(UsageSource::Main, H3)),
            "an evicted id is counted again (known limit)"
        );
        assert_eq!(tally.total().messages, ID_TAIL as u64 + 2);
    }

    #[test]
    fn a_tally_survives_json_intact() {
        // 커서 파일에 통째로 들어갑니다. 에이전트가 다시 시작해도 꼬리와 누계가 이어집니다.
        let mut tally = Tally::default();
        tally.add(&response("a", "2026-12-11T03:10:00Z", tokens(10)), NOW);
        let mut subagent = response("s", "2026-12-11T03:10:00Z", tokens(5));
        subagent.subagent = true;
        tally.add(&subagent, NOW);
        let text = serde_json::to_string(&tally).expect("serializable");
        let back: Tally = serde_json::from_str(&text).expect("deserializable");
        assert_eq!(back, tally);
        // 돌려받은 것에 반복 줄을 더하면 여전히 한 번만 셉니다.
        let mut back = back;
        assert_eq!(
            back.add(&response("a", "2026-12-11T03:11:00Z", tokens(10)), NOW),
            Added::Same
        );
        assert_eq!(back.total().messages, 2);
        assert!(
            serde_json::from_str::<Tally>("{}")
                .expect("an empty tally")
                .is_empty()
        );
    }
}
