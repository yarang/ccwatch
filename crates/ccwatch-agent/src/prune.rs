//! spool 정리 (M1 명세 "Spool pruning").
//!
//! 한 시간에 한 번, **오래되었고** **커서보다 전부 앞선** spool 파일을 지웁니다.
//!
//! - 오래되었음: 파일 이름의 UTC 날짜가 `spool_keep_days`일보다 이전이고, 수정
//!   시각도 그만큼 지났습니다. 둘 다 보는 이유는 시계가 거꾸로 맞춰져 오래된
//!   이름의 파일에 새 줄이 쓰이는 경우를 막기 위해서입니다.
//! - 커서보다 전부 앞선: 파일 이름이 커서의 파일 이름보다 앞입니다. 이름 순서로
//!   읽으므로, 앞선 파일은 확인이 끝난 것입니다.
//! - **커서의 파일은 절대 지우지 않습니다.** 커서가 그 파일 안을 가리키는 동안은
//!   아직 확인하지 않은 줄이 있을 수 있습니다.
//!
//! 이름에서 날짜를 읽을 수 없는 파일(`notes.jsonl`)은 우리가 만든 것이 아니므로
//! 건드리지 않습니다.

use std::time::Duration;
use std::time::SystemTime;

use ccwatch_core::envelope::Timestamp;
use time::Date;
use time::Duration as TimeDuration;

use crate::cursor::Cursor;
use crate::error::AgentError;
use crate::spool::Spool;
use crate::spool::SpoolFile;

/// 보관 일수의 상한입니다. 이보다 큰 값은 "아무것도 지우지 않음"과 같습니다.
const MAX_KEEP_DAYS: u64 = 100_000_000;

/// 하루의 초 수입니다.
const SECS_PER_DAY: u64 = 86_400;

/// 정리 결과입니다.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pruned {
    /// 지운 파일의 이름입니다(이름 순서).
    pub deleted: Vec<String>,
}

/// `now`을 기준으로 spool 파일을 지웁니다.
pub fn prune(
    spool: &Spool,
    cursor: &Cursor,
    keep_days: u64,
    now: Timestamp,
) -> Result<Pruned, AgentError> {
    let mut deleted = Vec::new();
    for file in select(spool, cursor, keep_days, now)? {
        std::fs::remove_file(&file.path)
            .map_err(|err| AgentError::fs("delete spool file", &file.path, err))?;
        deleted.push(file.name);
    }
    Ok(Pruned { deleted })
}

/// 지울 파일을 고릅니다(이름 순서). 지우지 않습니다.
///
/// `today`는 `now`의 UTC 날짜입니다.
pub fn select(
    spool: &Spool,
    cursor: &Cursor,
    keep_days: u64,
    now: Timestamp,
) -> Result<Vec<SpoolFile>, AgentError> {
    if cursor.is_start() {
        // 아무것도 확인하지 않았으므로 지울 수 없습니다.
        return Ok(Vec::new());
    }
    // "N일보다 오래됨"은 날짜가 오늘보다 N일 이상 앞서는 경우입니다. 정확히 N일 전
    // 파일은 마지막 쓰기가 N일 조금 못 되었을 수 있어 남깁니다.
    let days = keep_days.min(MAX_KEEP_DAYS);
    let cutoff = now
        .as_offset_datetime()
        .date()
        .checked_sub(TimeDuration::days(i64::try_from(days).unwrap_or(i64::MAX)));
    let Some(cutoff) = cutoff else {
        return Ok(Vec::new());
    };
    let modified_before = modified_before(now, days);
    let mut doomed = Vec::new();
    for file in spool.list()? {
        if file.name >= cursor.file {
            // 커서의 파일이거나 그 뒤의 파일입니다.
            continue;
        }
        let Some(date) = file_date(&file.name) else {
            continue;
        };
        if date >= cutoff {
            continue;
        }
        if let Some(before) = modified_before
            && file.modified()? >= before
        {
            continue;
        }
        doomed.push(file);
    }
    Ok(doomed)
}

/// `keep_days`일 전의 시각입니다. 넘치면 `None`(수정 시각을 보지 않습니다).
fn modified_before(now: Timestamp, keep_days: u64) -> Option<SystemTime> {
    let secs = keep_days.checked_mul(SECS_PER_DAY)?;
    let then = u64::try_from(
        now.unix_timestamp()
            .checked_sub(i64::try_from(secs).ok()?)?,
    )
    .ok()?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(then))
}

/// 파일 이름 `YYYYMMDD.jsonl`에서 UTC 날짜를 읽습니다.
fn file_date(name: &str) -> Option<Date> {
    let stem = name.strip_suffix(".jsonl")?;
    if stem.len() != 8 || !stem.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let year: i32 = stem[0..4].parse().ok()?;
    let month: u8 = stem[4..6].parse().ok()?;
    let day: u8 = stem[6..8].parse().ok()?;
    Date::from_calendar_date(year, time::Month::try_from(month).ok()?, day).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;

    /// `YYYYMMDD` 날짜의 자정(UTC) 시각입니다.
    fn midnight(yyyymmdd: &str) -> Timestamp {
        let date = file_date(&format!("{yyyymmdd}.jsonl")).expect("a valid date");
        Timestamp::from_unix_secs(date.midnight().assume_utc().unix_timestamp()).expect("valid")
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        spool: Spool,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().expect("temp dir");
        let spool = Spool::new(dir.path().join("spool"));
        std::fs::create_dir_all(spool.dir()).expect("spool dir");
        Fixture { _dir: dir, spool }
    }

    /// spool 파일을 만들고 수정 시각을 `at`으로 둡니다. hook은 파일 이름 날짜에
    /// 마지막으로 쓰므로 보통 같은 날입니다.
    fn touch(spool: &Spool, yyyymmdd: &str, at: &str) {
        let path = spool.dir().join(format!("{yyyymmdd}.jsonl"));
        std::fs::write(&path, "x\n").expect("spool file");
        let file = File::options().write(true).open(&path).expect("open");
        let then = SystemTime::UNIX_EPOCH
            + Duration::from_secs(
                u64::try_from(midnight(at).unix_timestamp()).expect("after 1970"),
            );
        file.set_modified(then).expect("set mtime");
    }

    fn names(spool: &Spool) -> Vec<String> {
        spool
            .list()
            .expect("list")
            .into_iter()
            .map(|file| file.name)
            .collect()
    }

    #[test]
    fn deletes_only_old_files_wholly_behind_the_cursor() {
        let fx = fixture();
        for day in ["20261120", "20261127", "20261128", "20261129", "20261130"] {
            touch(&fx.spool, day, day);
        }
        let now = midnight("20261205");
        // 커서는 20261129의 안쪽입니다. 20261129와 20261130은 남아야 합니다.
        let cursor = Cursor::at("20261129.jsonl", 1);

        let pruned = prune(&fx.spool, &cursor, 7, now).expect("prune");
        assert_eq!(
            pruned.deleted,
            ["20261120.jsonl", "20261127.jsonl"],
            "8 days and older are older than 7 days"
        );
        // 정확히 7일 전(20261128)은 "7일보다 오래되지" 않았으므로 남습니다.
        assert_eq!(
            names(&fx.spool),
            ["20261128.jsonl", "20261129.jsonl", "20261130.jsonl"]
        );
    }

    #[test]
    fn the_cursor_file_is_never_deleted() {
        let fx = fixture();
        touch(&fx.spool, "20260101", "20260101");
        let now = midnight("20261205");
        // 커서가 아주 오래된 파일을 가리킵니다(끝까지 읽은 상태).
        for offset in [0, 2] {
            let cursor = Cursor::at("20260101.jsonl", offset);
            let pruned = prune(&fx.spool, &cursor, 0, now).expect("prune");
            assert!(pruned.deleted.is_empty(), "{cursor:?}");
            assert_eq!(names(&fx.spool), ["20260101.jsonl"]);
        }
    }

    #[test]
    fn unacknowledged_files_are_never_deleted() {
        let fx = fixture();
        for day in ["20260101", "20260102", "20260103"] {
            touch(&fx.spool, day, day);
        }
        let now = midnight("20261205");
        let mut remaining = vec!["20260101.jsonl", "20260102.jsonl", "20260103.jsonl"];
        let mut cursor = Cursor::start();
        loop {
            let pruned = prune(&fx.spool, &cursor, 0, now).expect("prune");
            for name in pruned.deleted {
                assert!(
                    name < cursor.file,
                    "{cursor:?}: {name} was not acknowledged"
                );
                remaining.retain(|kept| kept != &name);
            }
            assert_eq!(names(&fx.spool), remaining, "{cursor:?}");
            match cursor.file.as_str() {
                "" => cursor = Cursor::at("20260101.jsonl", 0),
                "20260101.jsonl" => cursor = Cursor::at("20260102.jsonl", 1),
                _ => break,
            }
        }
        assert_eq!(remaining, ["20260102.jsonl", "20260103.jsonl"]);
    }

    #[test]
    fn keep_days_zero_drops_everything_before_today_that_is_acked() {
        let fx = fixture();
        for day in ["20261203", "20261204", "20261205"] {
            touch(&fx.spool, day, day);
        }
        let now = midnight("20261205");
        let cursor = Cursor::at("20261205.jsonl", 0);
        let pruned = prune(&fx.spool, &cursor, 0, now).expect("prune");
        assert_eq!(pruned.deleted, ["20261203.jsonl", "20261204.jsonl"]);
        assert_eq!(names(&fx.spool), ["20261205.jsonl"]);
    }

    #[test]
    fn files_we_did_not_name_are_left_alone() {
        let fx = fixture();
        for name in [
            "notes.jsonl",
            "2026-1-1.jsonl",
            "20261301.jsonl",
            "2026113.jsonl",
            "20260230.jsonl",
        ] {
            std::fs::write(fx.spool.dir().join(name), "x\n").expect("spool file");
        }
        touch(&fx.spool, "20260101", "20260101");
        let now = midnight("20261205");
        let cursor = Cursor::at("20261205.jsonl", 0);
        let pruned = prune(&fx.spool, &cursor, 0, now).expect("prune");
        assert_eq!(pruned.deleted, ["20260101.jsonl"]);
        assert_eq!(names(&fx.spool).len(), 5);
    }

    #[test]
    fn an_old_file_that_was_recently_written_is_kept() {
        let fx = fixture();
        // 이름은 오래되었지만 방금 쓰였습니다(시계가 거꾸로 맞춰진 경우).
        touch(&fx.spool, "20260101", "20261204");
        let now = midnight("20261205");
        let cursor = Cursor::at("20261205.jsonl", 0);
        let pruned = prune(&fx.spool, &cursor, 1, now).expect("prune");
        assert!(
            pruned.deleted.is_empty(),
            "the mtime protects it: {:?}",
            pruned.deleted
        );

        // 같은 파일이 보관 기간 전에 수정되었다면 지웁니다.
        touch(&fx.spool, "20260101", "20261203");
        let pruned = prune(&fx.spool, &cursor, 1, now).expect("prune");
        assert_eq!(pruned.deleted, ["20260101.jsonl"]);
    }

    #[test]
    fn file_names_are_read_as_utc_dates() {
        let december = time::Month::December;
        assert_eq!(
            file_date("20261204.jsonl"),
            Date::from_calendar_date(2026, december, 4).ok()
        );
        assert_eq!(
            file_date("19700101.jsonl"),
            Date::from_calendar_date(1970, time::Month::January, 1).ok()
        );
        for name in [
            "20261301.jsonl",
            "20260230.jsonl",
            "20260229.jsonl",
            "20260101.txt",
            "2026124.jsonl",
            "202612044.jsonl",
            "20261204.jsonl.bak",
            "2026120a.jsonl",
            "",
        ] {
            assert_eq!(file_date(name), None, "{name}");
        }
        // 2024년은 윤년입니다.
        assert_eq!(
            file_date("20240229.jsonl"),
            Date::from_calendar_date(2024, time::Month::February, 29).ok()
        );
    }

    #[test]
    fn an_absurd_keep_days_deletes_nothing() {
        let fx = fixture();
        touch(&fx.spool, "20260101", "20260101");
        let now = midnight("20261205");
        let cursor = Cursor::at("20261205.jsonl", 0);
        for keep_days in [u64::MAX, 1 << 40, 1 << 30] {
            let pruned = prune(&fx.spool, &cursor, keep_days, now).expect("no overflow");
            assert!(pruned.deleted.is_empty(), "{keep_days}");
        }
    }
}
