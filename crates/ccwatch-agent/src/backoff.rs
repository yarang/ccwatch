//! 재시도 대기: 지수로 늘어나는 백오프(1초 → 60초)와 지터.
//!
//! 허브가 죽었거나 네트워크가 끊겼을 때 매초 다시 시도하면 소용없는 요청이 쌓입니다.
//! 반대로 포기하면 이벤트가 밀리므로, 기다리는 시간만 늘리고 시도는 계속합니다.
//! 지터를 섞는 이유는 여러 기기가 같은 순간에 함께 몰려드리는 일을 막기 위해서입니다.

use std::time::Duration;

/// 실패할 때마다 기다리는 시간입니다. 성공하면 처음부터 다시 셉니다.
#[derive(Debug, Clone)]
pub struct Backoff {
    /// 첫 실패 뒤의 기본 대기입니다.
    base: Duration,
    /// 대기의 상한입니다.
    max: Duration,
    /// 대기에 더하거나 빼는 비율의 최댓값입니다(예: `0.2`는 ±20%).
    jitter: f64,
    /// 연달아 실패한 횟수입니다.
    failures: u32,
}

/// 운영 기본값: 1초에서 시작해 60초에서 멈추고 ±20%의 지터를 둡니다.
pub const DEFAULT_BASE: Duration = Duration::from_secs(1);
/// 운영 기본 상한입니다.
pub const DEFAULT_MAX: Duration = Duration::from_secs(60);
/// 운영 기본 지터입니다.
pub const DEFAULT_JITTER: f64 = 0.2;

impl Backoff {
    /// 운영 기본값입니다: 1초 → 60초, 지터 ±20%.
    pub fn operational() -> Self {
        Self::new(DEFAULT_BASE, DEFAULT_MAX)
    }

    /// `base`에서 시작해 두 배씩 늘어나고 `max`에서 멈추는 백오프입니다. 지터는 ±20%입니다.
    ///
    /// `base`와 `max`는 0보다 커야 하고 `max`는 `base` 이상이어야 합니다. 어긋나면
    /// 판정을 위해 바로잡습니다(0초 대기는 성급한 반복을 만들고, 상한이 시작보다
    /// 작으면 의미가 없습니다).
    pub fn new(base: Duration, max: Duration) -> Self {
        let base = max_floor(base);
        Self {
            base,
            max: max_floor(max).max(base),
            jitter: DEFAULT_JITTER,
            failures: 0,
        }
    }

    /// 지터 없는 백오프입니다. 대기 시간을 정확히 비교하는 테스트에서 씁니다.
    pub fn deterministic(base: Duration, max: Duration) -> Self {
        Self {
            jitter: 0.0,
            ..Self::new(base, max)
        }
    }

    /// 성공한 뒤에 부릅니다. 다음 실패는 다시 첫 대기부터 시작합니다.
    pub fn reset(&mut self) {
        self.failures = 0;
    }

    /// 연달아 실패한 횟수입니다(`reset` 뒤에는 0).
    pub fn failures(&self) -> u32 {
        self.failures
    }

    /// 첫 실패 뒤의 기본 대기입니다. 다른 루프가 같은 규칙을 쓰게 합니다.
    pub fn base(&self) -> Duration {
        self.base
    }

    /// 대기의 상한입니다. 다른 루프가 같은 규칙을 쓰게 합니다.
    pub fn max(&self) -> Duration {
        self.max
    }

    /// 이번 실패 뒤에 기다려야 할 시간입니다. 부를 때마다 길어집니다.
    ///
    /// `n`번째 실패의 기본 대기는 `base × 2^(n-1)`이고 `max`에서 멈춥니다. 여기에
    /// ±`jitter`의 무작위 비율을 곱하고 다시 `max`로 자릅니다.
    pub fn next_delay(&mut self) -> Duration {
        let exponent = self.failures.min(62);
        self.failures = self.failures.saturating_add(1);
        let base = grow(self.base, exponent).min(self.max);
        // 상한이 비정상적으로 클 때는 곱셈이 넘칠 수 있어 지터를 생략합니다.
        if self.jitter > 0.0 && base.as_secs() < u64::MAX / 4 {
            let unit: f64 = rand::random();
            let factor = 1.0 + (unit * 2.0 - 1.0) * self.jitter;
            let jittered = Duration::from_secs_f64(base.as_secs_f64() * factor);
            return jittered.min(self.max);
        }
        base
    }
}

/// 0이거나 너무 짧은 대기를 1밀리초로 올립니다.
fn max_floor(value: Duration) -> Duration {
    value.max(Duration::from_millis(1))
}

/// `base`를 2의 `exponent`제곱만큼 늘립니다. 넘치면 `Duration`의 최댓값입니다.
fn grow(base: Duration, exponent: u32) -> Duration {
    let mut value = base;
    for _ in 0..exponent {
        match value.checked_mul(2) {
            Some(next) => value = next,
            None => return Duration::MAX,
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn doubles_until_the_cap() {
        let mut backoff = Backoff::deterministic(ms(100), ms(1_000));
        let delays: Vec<Duration> = (0..8).map(|_| backoff.next_delay()).collect();
        assert_eq!(
            delays,
            [
                ms(100),
                ms(200),
                ms(400),
                ms(800),
                ms(1_000),
                ms(1_000),
                ms(1_000),
                ms(1_000)
            ]
        );
        assert_eq!(backoff.failures(), 8);
    }

    #[test]
    fn operational_values_are_one_second_to_sixty_seconds() {
        let mut backoff = Backoff::deterministic(DEFAULT_BASE, DEFAULT_MAX);
        let expected = [
            Duration::from_secs(1),
            Duration::from_secs(2),
            Duration::from_secs(4),
            Duration::from_secs(8),
            Duration::from_secs(16),
            Duration::from_secs(32),
            Duration::from_secs(60),
            Duration::from_secs(60),
        ];
        for want in expected {
            assert_eq!(backoff.next_delay(), want);
        }
        assert_eq!(Backoff::operational().jitter, 0.2);
    }

    #[test]
    fn reset_starts_over() {
        let mut backoff = Backoff::deterministic(ms(100), ms(10_000));
        for _ in 0..5 {
            backoff.next_delay();
        }
        assert_eq!(backoff.next_delay(), ms(3_200));
        backoff.reset();
        assert_eq!(backoff.failures(), 0);
        assert_eq!(backoff.next_delay(), ms(100));
    }

    #[test]
    fn jitter_stays_inside_its_band_and_under_the_cap() {
        // 첫 실패의 대기는 1초 ±20% 안에 듭니다.
        for _ in 0..200 {
            let delay = Backoff::new(ms(1_000), ms(60_000)).next_delay();
            assert!(delay >= ms(800), "{delay:?}");
            assert!(delay <= ms(1_200), "{delay:?}");
        }
        // 상한 근처에서는 위로는 60초를 넘지 않고 아래로는 -20%까지 내려갑니다.
        let mut capped = Backoff::new(ms(1_000), DEFAULT_MAX);
        for _ in 0..6 {
            capped.next_delay();
        }
        for _ in 0..200 {
            let delay = capped.next_delay();
            assert!(delay <= DEFAULT_MAX, "{delay:?}");
            assert!(delay >= Duration::from_secs(48), "{delay:?}");
        }
    }

    #[test]
    fn absurd_parameters_are_repaired() {
        // 0초 대기는 성급한 반복을 만들고, 상한이 시작보다 작으면 의미가 없습니다.
        let mut zero = Backoff::deterministic(Duration::ZERO, Duration::ZERO);
        let first = zero.next_delay();
        assert!(first >= Duration::from_millis(1));
        assert_eq!(first, Duration::from_millis(1));

        let mut inverted = Backoff::deterministic(ms(500), ms(10));
        assert_eq!(inverted.next_delay(), ms(500), "max is raised to the base");
        assert_eq!(
            inverted.next_delay(),
            ms(500),
            "and then stays at the raised cap"
        );
    }

    #[test]
    fn many_failures_never_overflow() {
        let mut backoff = Backoff::deterministic(Duration::from_secs(1), Duration::MAX);
        for _ in 0..200 {
            let delay = backoff.next_delay();
            assert!(delay > Duration::ZERO);
            assert!(delay <= Duration::MAX);
        }
        assert_eq!(backoff.failures(), 200);
    }
}
