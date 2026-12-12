//! 시간 길이 표기. `--idle-after 30m`을 읽고, `AGE` 열을 `3m`처럼 씁니다.

use time::Duration;

/// 시간 길이를 읽지 못했습니다.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "invalid duration {0:?}: expected <number><unit> such as 30m, 90s, 2h, 7d \
     (units: s, m, h, d, w; a bare number means minutes)"
)]
pub struct DurationParseError(String);

/// 초 단위를 [`Duration`]으로 바꿉니다. `i64` 초는 손실 없이 들어갑니다.
fn seconds(secs: i64) -> Duration {
    Duration::seconds(secs)
}

/// 단위 글자 하나가 뜻하는 초 수입니다. 모르는 단위는 `None`입니다.
fn unit_seconds(unit: char) -> Option<i64> {
    match unit {
        's' => Some(1),
        'm' => Some(60),
        'h' => Some(3_600),
        'd' => Some(86_400),
        'w' => Some(604_800),
        _ => None,
    }
}

/// `30m`, `90s`, `2h`, `7d`, `1w`, `1h30m` 꼴의 시간 길이를 읽습니다.
///
/// - 단위는 `s`(초), `m`(분), `h`(시간), `d`(일), `w`(주)입니다.
/// - 단위 없이 숫자만 있으면 분입니다(`30`은 `30m`).
/// - 이어 붙인 꼴(`1h30m`)은 더합니다. 순서는 묻지 않습니다.
/// - 음수, 소수점, 빈 값, 모르는 단위는 오류입니다.
pub fn parse_duration(text: &str) -> Result<Duration, DurationParseError> {
    let text = text.trim();
    if let Ok(minutes) = text.parse::<i64>() {
        let total = minutes
            .checked_mul(60)
            .ok_or_else(|| DurationParseError(text.to_owned()))?;
        return Ok(seconds(total));
    }

    let mut total_secs = 0_i64;
    let mut rest = text;
    while !rest.is_empty() {
        let digit_end = rest
            .chars()
            .position(|c| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let invalid = || DurationParseError(text.to_owned());
        let number: i64 = rest[..digit_end].parse().map_err(|_| invalid())?;
        let Some(unit) = rest[digit_end..].chars().next() else {
            // 단위 없는 숫자는 입력 전체일 때만 허용했습니다.
            return Err(invalid());
        };
        let part = number
            .checked_mul(unit_seconds(unit).ok_or_else(invalid)?)
            .ok_or_else(invalid)?;
        total_secs = total_secs.checked_add(part).ok_or_else(invalid)?;
        rest = &rest[digit_end + unit.len_utf8()..];
    }
    if text.is_empty() {
        // 빈 입력은 여기까지 옵니다. 반복문이 한 번도 돌지 않았기 때문입니다.
        return Err(DurationParseError(text.to_owned()));
    }
    Ok(seconds(total_secs))
}

/// 지난 시간을 표에 넣기 좋은 짧은 표기로 씁니다.
///
/// 가장 큰 단위 하나만 쓰고 내림합니다: `40s`, `3m`, `2h`, `5d`. 음수는 `0s`입니다.
pub fn format_age(age: Duration) -> String {
    let secs = age.whole_seconds().max(0);
    let (unit, size) = if secs < 60 {
        ("s", 1)
    } else if secs < 3_600 {
        ("m", 60)
    } else if secs < 86_400 {
        ("h", 3_600)
    } else {
        ("d", 86_400)
    };
    format!("{}{unit}", secs / size)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 초 단위로 비교하기 쉬운 꼴입니다.
    fn secs(text: &str) -> Result<i64, DurationParseError> {
        parse_duration(text).map(|d| d.whole_seconds())
    }

    #[test]
    fn parses_each_unit() {
        assert_eq!(secs("45s"), Ok(45));
        assert_eq!(secs("30m"), Ok(1_800));
        assert_eq!(secs("2h"), Ok(7_200));
        assert_eq!(secs("7d"), Ok(604_800));
        assert_eq!(secs("1w"), Ok(604_800));
        assert_eq!(secs("0s"), Ok(0));
    }

    #[test]
    fn bare_number_means_minutes() {
        assert_eq!(secs("30"), Ok(1_800));
        assert_eq!(secs("0"), Ok(0));
    }

    #[test]
    fn parses_combined_units_and_surrounding_space() {
        assert_eq!(secs("1h30m"), Ok(5_400));
        assert_eq!(secs("30m1h"), Ok(5_400));
        assert_eq!(secs("  90s  "), Ok(90));
    }

    #[test]
    fn rejects_malformed_input() {
        for text in [
            "", "  ", "m", "h30", "5x", "1.5h", "-5m", "+5m", "5 m", "5mm", "1h30", "5s5",
        ] {
            assert!(parse_duration(text).is_err(), "{text:?} must be rejected");
        }
    }

    #[test]
    fn rejects_overflow() {
        assert!(parse_duration("99999999999999999999m").is_err());
        assert!(parse_duration("9223372036854775807h").is_err());
        assert!(parse_duration("9223372036854775807w").is_err());
        assert!(parse_duration("9223372036854775807").is_err());
        // 자리 수가 많아도 i64 초 안에 들어가면 받습니다.
        assert_eq!(secs("99999999999h"), Ok(359_999_999_996_400));
    }

    #[test]
    fn formats_age_with_the_largest_unit() {
        assert_eq!(format_age(Duration::seconds(0)), "0s");
        assert_eq!(format_age(Duration::seconds(40)), "40s");
        assert_eq!(format_age(Duration::seconds(59)), "59s");
        assert_eq!(format_age(Duration::seconds(60)), "1m");
        assert_eq!(format_age(Duration::seconds(90)), "1m");
        assert_eq!(format_age(Duration::seconds(3_599)), "59m");
        assert_eq!(format_age(Duration::seconds(3_600)), "1h");
        assert_eq!(format_age(Duration::seconds(86_399)), "23h");
        assert_eq!(format_age(Duration::seconds(86_400)), "1d");
        assert_eq!(format_age(Duration::seconds(-5)), "0s");
    }
}
