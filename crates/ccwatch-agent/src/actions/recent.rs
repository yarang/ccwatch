//! 최근에 보낸 봉투가 말하는 "프로세스 → 세션"의 작은 표 (docs/tasks/m3.md §7.1).
//!
//! 원격 kill은 "그 프로세스의 세션 id가 요청과 같은가"를 확인해야 합니다. 첫 출처는
//! 세션 레지스트리(`~/.claude/sessions/<pid>.json`)이고, 레지스트리를 끄거나 그
//! pid의 파일이 없으면 배송 경로가 이 표에 남긴 것을 봅니다.
//!
//! - [`RecentEnvelopes::record`]: spool에서 보낸 봉투마다 배송 경로가 부릅니다.
//! - [`RecentEnvelopes::session_of`]: 그 프로세스(pid와 시작 시각이 같은)가 마지막으로
//!   보낸 봉투의 세션 id입니다.
//! - [`RecentEnvelopes::pids_of_session`]: 그 세션 id를 마지막으로 보낸 프로세스들입니다.
//!
//! 표는 에이전트가 다시 시작하면 비어 있습니다. 비어 있어도 안전합니다. 출처를
//! 모르는 kill은 "session unknown"으로 거절합니다(§8.2).

use std::collections::HashMap;
use std::collections::VecDeque;

use ccwatch_core::envelope::Timestamp;

/// 이 표가 기억하는 pid의 수입니다. 그보다 많이 들어오면 가장 오래된 것을 잊습니다.
pub const RECENT_PIDS: usize = 512;

/// pid 하나에 대한 기록입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    /// 그 프로세스의 시작 시각입니다. 모르면 `None`입니다.
    proc_start: Option<Timestamp>,
    /// 그 프로세스가 **마지막으로** 보낸 봉투의 세션 id입니다.
    session_id: String,
}

/// 최근에 보낸 봉투의 프로세스 목록입니다.
///
/// 안쪽은 `HashMap`이라 여러 작업이 함께 쓰지 못합니다. 배송 경로(쓰기)와 원격
/// 조작(읽기)이 다른 작업에서 돌므로, 에이전트는 이 표를 `Arc<Mutex<…>>`로 나눕니다.
#[derive(Debug)]
pub struct RecentEnvelopes {
    capacity: usize,
    /// 들어온 순서입니다. 앞이 가장 오래된 pid입니다.
    order: VecDeque<u32>,
    entries: HashMap<u32, Entry>,
}

impl RecentEnvelopes {
    /// 마지막 `capacity`개의 pid를 기억하는 표를 만듭니다. 0이면 아무것도 기억하지
    /// 않습니다.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            order: VecDeque::new(),
            entries: HashMap::new(),
        }
    }

    /// [`RECENT_PIDS`]개를 기억하는 표입니다(운영용).
    pub fn operational() -> Self {
        Self::new(RECENT_PIDS)
    }

    /// 프로세스가 보낸 봉투를 하나 적습니다.
    ///
    /// 같은 pid가 다시 오면 그 프로세스의 최신 봉투로 덮어쓰고 "가장 최근" 자리로
    /// 옮깁니다. pid가 재사용되어
    /// 다른 프로세스가 되었면(시작 시각이 다름) 그 프로세스의 세션을 가리키게 됩니다.
    pub fn record(&mut self, pid: u32, proc_start: Option<Timestamp>, session_id: &str) {
        if self.capacity == 0 {
            return;
        }
        let entry = Entry {
            proc_start,
            session_id: session_id.to_owned(),
        };
        if self.entries.contains_key(&pid) {
            // 다시 보낸 프로세스는 "가장 최근" 자리로 옮깁니다. 먼저 들어 왔다는 이유만으로
            // 먼저 잊히지 않게 합니다.
            if let Some(position) = self.order.iter().position(|seen| *seen == pid) {
                self.order.remove(position);
            }
            self.order.push_back(pid);
            self.entries.insert(pid, entry);
            return;
        }
        while self.entries.len() >= self.capacity {
            match self.order.pop_front() {
                Some(oldest) => {
                    self.entries.remove(&oldest);
                }
                None => break,
            }
        }
        self.order.push_back(pid);
        self.entries.insert(pid, entry);
    }

    /// 기억하는 pid의 수입니다.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 기억하는 것이 없는지 알려 줍니다.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// `pid`·`proc_start` 프로세스가 마지막으로 보낸 봉투의 세션 id입니다.
    ///
    /// 시작 시각이 다르면(pid 재사용) 그 프로세스에 대해 아는 것이 없습니다.
    /// 둘 다 모르는 시작 시각(`None`)은 같은 것으로 보지 않습니다. 프로세스가 같다는
    /// 확신이 없으면 세션도 확신할 수 없습니다.
    pub fn session_of(&self, pid: u32, proc_start: Option<Timestamp>) -> Option<&str> {
        let entry = self.entries.get(&pid)?;
        (same_start(entry.proc_start, proc_start)).then_some(entry.session_id.as_str())
    }

    /// `session_id`를 마지막으로 보낸 프로세스들의 `(pid, 시작 시각)`입니다.
    pub fn pids_of_session(&self, session_id: &str) -> Vec<(u32, Option<Timestamp>)> {
        self.entries
            .iter()
            .filter(|(_, entry)| entry.session_id == session_id)
            .map(|(pid, entry)| (*pid, entry.proc_start))
            .collect()
    }
}

/// 두 시작 시각이 같은지 알려 줍니다. 하나라도 모르면(`None`) 다른 것으로 봅니다.
pub(crate) fn same_start(a: Option<Timestamp>, b: Option<Timestamp>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.unix_timestamp() == b.unix_timestamp(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid timestamp")
    }

    #[test]
    fn the_newest_envelope_of_a_pid_wins() {
        let mut recent = RecentEnvelopes::new(8);
        assert!(recent.is_empty());
        assert_eq!(
            recent.session_of(22_380, Some(at(10))),
            None,
            "nothing is known yet"
        );
        // 같은 프로세스가 `/clear`로 새 세션을 시작했습니다. 마지막 봉투가 이깁니다.
        recent.record(22_380, Some(at(10)), "caafa479-1111-4222-8333-444444444444");
        recent.record(22_380, Some(at(10)), "bbbfb000-1111-4222-8333-444444444444");
        assert_eq!(
            recent.session_of(22_380, Some(at(10))),
            Some("bbbfb000-1111-4222-8333-444444444444")
        );
        assert_eq!(recent.len(), 1, "updating does not take a second slot");
        // pid가 재사용되어 다른 프로세스가 되었습니다. 표는 그 프로세스를 따라갑니다.
        recent.record(
            22_380,
            Some(at(900)),
            "cccc0000-1111-4222-8333-444444444444",
        );
        assert_eq!(
            recent.session_of(22_380, Some(at(900))),
            Some("cccc0000-1111-4222-8333-444444444444")
        );
    }

    #[test]
    fn a_reused_pid_with_another_start_time_is_a_stranger() {
        let mut recent = RecentEnvelopes::new(8);
        recent.record(501, Some(at(10)), "s-1");
        assert_eq!(recent.session_of(501, Some(at(10))), Some("s-1"));
        // 시작 시각이 1초만 달라도 다른 프로세스입니다.
        assert_eq!(recent.session_of(501, Some(at(11))), None);
        assert_eq!(recent.session_of(501, Some(at(9))), None);
        assert_eq!(recent.session_of(501, None), None);
        // 시작 시각을 모르는 봉투는 아무도 확신하지 못합니다.
        recent.record(502, None, "s-2");
        assert_eq!(
            recent.session_of(502, None),
            None,
            "None is never equal to None"
        );
        assert_eq!(recent.session_of(502, Some(at(1))), None);
        // 모르는 pid입니다.
        assert_eq!(recent.session_of(999, Some(at(10))), None);
    }

    #[test]
    fn only_the_last_pids_are_kept() {
        let mut recent = RecentEnvelopes::new(3);
        for pid in 1..=3 {
            recent.record(pid, Some(at(0)), "s");
        }
        assert_eq!(recent.len(), 3);
        recent.record(4, Some(at(0)), "s");
        assert_eq!(recent.len(), 3, "the cap holds");
        assert_eq!(
            recent.session_of(1, Some(at(0))),
            None,
            "the oldest is forgotten"
        );
        for pid in [2, 3, 4] {
            assert_eq!(recent.session_of(pid, Some(at(0))), Some("s"), "pid {pid}");
        }
        // 있는 pid를 다시 적는 것은 자리를 덜 쓰지 않습니다. 그래도 넘치면 가장 오래된
        // 것이 나갑니다.
        recent.record(2, Some(at(0)), "s");
        recent.record(5, Some(at(0)), "s");
        assert_eq!(recent.session_of(2, Some(at(0))), Some("s"));
        assert_eq!(recent.session_of(3, Some(at(0))), None, "2 kept its place");
        assert_eq!(recent.len(), 3);
        // 용량 0은 아무것도 기억하지 않습니다.
        let mut nothing = RecentEnvelopes::new(0);
        nothing.record(1, Some(at(0)), "s");
        assert!(nothing.is_empty());
        assert_eq!(nothing.session_of(1, Some(at(0))), None);
        // 운영용은 512개입니다.
        let mut operational = RecentEnvelopes::operational();
        for pid in 1..=600 {
            operational.record(pid, Some(at(0)), "s");
        }
        assert_eq!(operational.len(), RECENT_PIDS);
        assert_eq!(RECENT_PIDS, 512);
        assert_eq!(operational.session_of(88, Some(at(0))), None);
        assert_eq!(operational.session_of(89, Some(at(0))), Some("s"));
    }

    #[test]
    fn the_pids_of_a_session_list_every_process_that_last_sent_it() {
        let mut recent = RecentEnvelopes::new(8);
        recent.record(1, Some(at(1)), "s-1");
        recent.record(2, Some(at(2)), "s-1");
        recent.record(3, Some(at(3)), "s-2");
        recent.record(4, None, "s-1");
        // pid 1이 다른 세션으로 옮겨갔습니다. 더는 s-1의 프로세스가 아닙니다.
        recent.record(1, Some(at(1)), "s-3");
        let mut holders = recent.pids_of_session("s-1");
        holders.sort_by_key(|(pid, _)| *pid);
        assert_eq!(holders, [(2, Some(at(2))), (4, None)]);
        assert!(recent.pids_of_session("s-9").is_empty());
        assert!(RecentEnvelopes::new(8).pids_of_session("s-1").is_empty());
    }
}
