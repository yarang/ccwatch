//! 검증된 kill (설계 §8.2, docs/tasks/m3.md §7.1).
//!
//! ```text
//! 지금 스캔 → 여덟 가지 확인 → SIGTERM → 500ms마다 살핌(10초)
//!     ├─ 없어짐 → 성공 ("terminated by SIGTERM")
//!     └─ 살아 있음 → SIGKILL → 500ms마다 살핌(3초)
//!           ├─ 없어짐 → 성공 ("killed by SIGKILL")
//!           └─ 살아 있음 → 실패
//! ```
//!
//! # 절대 하지 않음
//!
//! - 이름, 패턴, 프로세스 그룹, 세션 id만으로 kill하기. 시그널은 확인을 통과한
//!   **pid 하나**에만 갑니다(`libc::kill`). 음수 pid(프로세스 그룹)는 쓰지 않습니다.
//! - 검증되지 않은 프로세스에 시그널 보내기. 시그널 직전에 시작 시각을 다시 봅니다.
//! - 에이전트 자신과 pid 1에 시그널 보내기.

use std::io;
use std::time::Duration;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::ActionResult;
use ccwatch_core::wire::AgentAction;
use ccwatch_proc::ProcInfo;

use super::ActionExecutor;
use super::Identity;
use super::Rejection;
use super::recent::same_start;

/// SIGTERM을 보낸 뒤 프로세스가 끝나기를 기다리는 시간들입니다.
///
/// 운영은 500밀리초마다 살피고 SIGTERM 뒤 20번(10초), SIGKILL 뒤 6번(3초)입니다.
/// 시험은 짧게 줄입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// 프로세스가 끝났는지 살피는 주기입니다.
    pub poll: Duration,
    /// SIGTERM 뒤에 살피는 횟수입니다.
    pub term_polls: u32,
    /// SIGKILL 뒤에 살피는 횟수입니다.
    pub kill_polls: u32,
}

impl Timing {
    /// 설계서의 값들입니다: 500밀리초 × 20번(10초), 그 뒤 500밀리초 × 6번(3초).
    pub const OPERATIONAL: Timing = Timing {
        poll: Duration::from_millis(500),
        term_polls: 20,
        kill_polls: 6,
    };
}

/// 끝내기의 결과입니다.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    /// 프로세스가 없어졌습니다. 어떻게 없어졌는지가 설명입니다.
    Gone(&'static str),
    /// 끝내지 못했습니다.
    Still(String),
}

/// 시그널을 보낼 대상입니다. 시그널은 이 대상 하나에만 갑니다.
///
/// 실제 구현은 [`Process`]입니다. 시험은 살아 있는지와 시그널 결과를 정할 수 있는
/// 가짜로 SIGKILL까지 가는 경우를 재현합니다. SIGTERM을 무시하는 `claude` 프로세스는
/// 시험에서 만들기 어렵기 때문입니다(대본은 프로세스 이름이 `claude`가 아닙니다).
pub(crate) trait Target {
    /// **같은 pid에 같은 시작 시각**인 프로세스가 아직 살아 있는지 알려 줍니다.
    ///
    /// pid가 재사용되어 다른 프로세스가 되었으면 거짓입니다. 그 경우 대상은 없어진
    /// 것이므로 다른 프로세스에 시그널을 보내지 않습니다.
    fn alive(&self) -> bool;

    /// 대상에 시그널을 보냅니다. 프로세스가 없으면 [`io::ErrorKind::NotFound`]입니다.
    fn signal(&self, signal: libc::c_int) -> io::Result<()>;
}

/// 살아 있는 프로세스 하나입니다.
struct Process {
    pid: i32,
    proc_start: Option<Timestamp>,
}

impl Target for Process {
    fn alive(&self) -> bool {
        ccwatch_proc::proc_info(self.pid).is_some_and(|info| {
            let started = i64::try_from(info.start_unix_secs)
                .ok()
                .and_then(Timestamp::from_unix_secs);
            same_start(started, self.proc_start)
        })
    }

    fn signal(&self, signal: libc::c_int) -> io::Result<()> {
        // SAFETY: `kill`은 pid 하나에 표준 시그널을 보내는 호출이고 그 외의 전제
        // 조건이 없습니다. `self.pid`는 양수라 프로세스 하나를 가리킵니다. 음수나 0은
        // 프로세스 그룹을 가리키는데, [`run`]이 pid가 1 미만인 조작을 거절하므로 여기
        // 올 수 없습니다.
        let status = unsafe { libc::kill(self.pid, signal) };
        if status == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

/// 조작 하나를 실행합니다. 확인을 통과하지 못하면 거절입니다.
pub(crate) async fn run(executor: &ActionExecutor, action: &AgentAction) -> ActionResult {
    let Some(pid) = action
        .pid
        .and_then(|pid| i32::try_from(pid).ok())
        .filter(|pid| *pid > 0)
    else {
        return ActionResult::rejected(Rejection::PidNotRunning.detail());
    };
    // **지금** 스캔합니다. 하트비트나 앞서 알았던 것이 아니라 지금 이 프로세스의
    // 정보로 판단합니다. pid가 없으면(끝났거나 읽을 수 없으면) 살아 있지 않습니다.
    let Some(info) = ccwatch_proc::proc_info(pid) else {
        return ActionResult::rejected(Rejection::PidNotRunning.detail());
    };
    let known_session = executor.known_session(action.pid.unwrap_or_default(), action.proc_start);
    if let Some(reason) = verify_target(
        &info,
        pid,
        action.proc_start,
        executor.identity,
        known_session.as_deref(),
        &action.session_id,
    ) {
        return ActionResult::rejected(reason.detail());
    }
    let target = Process {
        pid,
        proc_start: action.proc_start,
    };
    match terminate(&target, executor.timing.kill).await {
        Ended::Gone(detail) => ActionResult::succeeded(detail),
        Ended::Still(detail) => ActionResult::failed(detail),
    }
}

/// 스캔 결과가 kill의 확인을 모두 통과했는지 봅니다. 첫 실패를 돌려줍니다.
///
/// 확인은 설계 §8.2와 명세 §7.1의 순서입니다.
///
/// - `info`: `pid`를 **지금** 스캔한 결과입니다.
/// - `proc_start`: 요청이 말하는 프로세스 시작 시각입니다.
/// - `own`: 에이전트 자신의 pid·uid입니다.
/// - `known_session`: 그 프로세스의 세션 id입니다. 레지스트리 또는 최근 봉투에서
///   알았고, 어느 쪽도 모르면 `None`입니다.
/// - `wanted_session`: 요청의 세션 id입니다.
pub(crate) fn verify_target(
    info: &ProcInfo,
    pid: i32,
    proc_start: Option<Timestamp>,
    own: Identity,
    known_session: Option<&str>,
    wanted_session: &str,
) -> Option<Rejection> {
    if !ccwatch_proc::is_claude(info) {
        return Some(Rejection::NotClaude);
    }
    let started = i64::try_from(info.start_unix_secs)
        .ok()
        .and_then(Timestamp::from_unix_secs);
    if !same_start(started, proc_start) {
        return Some(Rejection::StartDiffers);
    }
    if info.uid != own.uid {
        return Some(Rejection::DifferentUser);
    }
    match known_session {
        Some(known) if known == wanted_session => {}
        Some(_) => return Some(Rejection::SessionDiffers),
        None => return Some(Rejection::SessionUnknown),
    }
    if pid == own.pid {
        return Some(Rejection::OwnPid);
    }
    if pid == 1 {
        return Some(Rejection::PidOne);
    }
    None
}

/// SIGTERM → 10초 → SIGKILL → 3초입니다. 시그널 직전마다 시작 시각을 다시 봅니다.
pub(crate) async fn terminate(target: &impl Target, timing: Timing) -> Ended {
    if !target.alive() {
        return Ended::Gone("process exited before SIGTERM");
    }
    match target.signal(libc::SIGTERM) {
        Ok(()) => {}
        // 확인과 시그널 사이에 끝났습니다. 원하는 결과입니다.
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ended::Gone("process exited before SIGTERM");
        }
        Err(err) => return Ended::Still(format!("SIGTERM failed: {err}")),
    }
    for _ in 0..timing.term_polls {
        tokio::time::sleep(timing.poll).await;
        if !target.alive() {
            return Ended::Gone("terminated by SIGTERM");
        }
    }
    // 아직 살아 있습니다. SIGKILL 직전에 시작 시각을 다시 봅니다(pid 재사용).
    if !target.alive() {
        return Ended::Gone("terminated by SIGTERM");
    }
    match target.signal(libc::SIGKILL) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ended::Gone("terminated by SIGTERM");
        }
        Err(err) => return Ended::Still(format!("SIGKILL failed: {err}")),
    }
    for _ in 0..timing.kill_polls {
        tokio::time::sleep(timing.poll).await;
        if !target.alive() {
            return Ended::Gone("killed by SIGKILL");
        }
    }
    Ended::Still("process still running after SIGKILL".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::cell::RefCell;

    /// 시험용 짧은 시간들입니다. 살피는 주기는 1밀리초입니다.
    const QUICK: Timing = Timing {
        poll: Duration::from_millis(1),
        term_polls: 3,
        kill_polls: 2,
    };

    /// 시그널을 받으면 정해진 대로 반응하는 가짜 프로세스입니다.
    ///
    /// [`Target`]의 메서드가 `&self`를 받으므로 안쪽 상태는 `Cell`·`RefCell`로 둡니다.
    #[derive(Debug, Default)]
    struct Fake {
        alive: Cell<bool>,
        /// 지금까지 보낸 시그널입니다.
        signals: RefCell<Vec<libc::c_int>>,
        /// 살아 있는지 살핀 횟수입니다.
        checks: Cell<u32>,
        /// SIGTERM을 무시합니다.
        ignores_term: Cell<bool>,
        /// SIGKILL을 받으면 끝납니다.
        dies_on_kill: Cell<bool>,
        /// 이 시그널을 보내려 할 때 돌려줄 오류의 종류입니다.
        fails_with: Cell<Option<(libc::c_int, io::ErrorKind)>>,
        /// 살필 때마다 시그널을 몇 개 보냈었는지 적어 둡니다("언제 없어졌나").
        checks_after_signals: RefCell<Vec<usize>>,
    }

    impl Fake {
        /// 살아 있는 프로세스입니다. SIGTERM에 바로 끝납니다.
        fn living() -> Self {
            Self {
                alive: Cell::new(true),
                dies_on_kill: Cell::new(true),
                ..Self::default()
            }
        }

        /// SIGTERM을 무시하는 프로세스입니다. SIGKILL에만 끝납니다.
        fn stubborn() -> Self {
            Self {
                alive: Cell::new(true),
                ignores_term: Cell::new(true),
                dies_on_kill: Cell::new(true),
                ..Self::default()
            }
        }

        /// 아무 시그널에도 끝나지 않는 프로세스입니다.
        fn unkillable() -> Self {
            Self {
                alive: Cell::new(true),
                ignores_term: Cell::new(true),
                dies_on_kill: Cell::new(false),
                ..Self::default()
            }
        }

        fn sent(&self) -> Vec<libc::c_int> {
            self.signals.borrow().clone()
        }
    }

    impl Target for Fake {
        fn alive(&self) -> bool {
            self.checks.set(self.checks.get() + 1);
            self.checks_after_signals
                .borrow_mut()
                .push(self.signals.borrow().len());
            self.alive.get()
        }

        fn signal(&self, signal: libc::c_int) -> io::Result<()> {
            self.signals.borrow_mut().push(signal);
            if let Some((failing, kind)) = self.fails_with.get()
                && failing == signal
            {
                self.fails_with.set(None);
                return Err(io::Error::from(kind));
            }
            if signal == libc::SIGKILL && self.dies_on_kill.get() {
                self.alive.set(false);
            }
            if signal == libc::SIGTERM && !self.ignores_term.get() {
                self.alive.set(false);
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn sigterm_is_enough_for_an_ordinary_process() {
        let target = Fake::living();
        let ended = terminate(&target, QUICK).await;
        assert_eq!(ended, Ended::Gone("terminated by SIGTERM"));
        assert_eq!(target.sent(), [libc::SIGTERM], "no SIGKILL is sent");
        // SIGTERM 직전 한 번, 그 뒤 첫 살피기에서 끝난 것을 봅니다.
        assert_eq!(*target.checks_after_signals.borrow(), [0, 1]);
    }

    #[tokio::test]
    async fn a_process_that_ignores_sigterm_is_killed_after_the_grace_period() {
        let target = Fake::stubborn();
        let ended = terminate(&target, QUICK).await;
        assert_eq!(ended, Ended::Gone("killed by SIGKILL"));
        assert_eq!(target.sent(), [libc::SIGTERM, libc::SIGKILL]);
        let checks = target.checks_after_signals.borrow().clone();
        // 1회(SIGTERM 전) + 3회(SIGTERM 뒤 10초) + 1회(SIGKILL 직전, pid 재사용 확인)
        // + 1회(SIGKILL 뒤 첫 살피기)입니다.
        assert_eq!(checks.len(), QUICK.term_polls as usize + 3, "{checks:?}");
        // SIGKILL 직전에 시작 시각을 다시 보았습니다. 그때 보낸 시그널은 아직 하나입니다.
        assert_eq!(checks[QUICK.term_polls as usize + 1], 1, "{checks:?}");
        assert_eq!(
            checks.last(),
            Some(&2),
            "the check after SIGKILL sees two signals"
        );
    }

    #[tokio::test]
    async fn a_process_that_survives_sigkill_is_a_failure() {
        let target = Fake::unkillable();
        let ended = terminate(&target, QUICK).await;
        assert_eq!(
            ended,
            Ended::Still("process still running after SIGKILL".to_owned())
        );
        assert_eq!(target.sent(), [libc::SIGTERM, libc::SIGKILL]);
        // SIGKILL 뒤에 정해진 횟수만큼만 살핍니다. 1회(SIGTERM 전) + 3회(SIGTERM 뒤)
        // + 1회(SIGKILL 직전) + 2회(SIGKILL 뒤)입니다.
        let checks = target.checks_after_signals.borrow().clone();
        assert_eq!(
            checks.len(),
            QUICK.term_polls as usize + QUICK.kill_polls as usize + 2
        );
    }

    #[tokio::test]
    async fn a_process_that_is_already_gone_gets_no_signal() {
        let target = Fake::default();
        let ended = terminate(&target, QUICK).await;
        assert_eq!(ended, Ended::Gone("process exited before SIGTERM"));
        assert!(target.sent().is_empty());
    }

    #[tokio::test]
    async fn a_vanished_process_during_a_signal_counts_as_gone() {
        // 확인과 시그널 사이에 프로세스가 끝났습니다(ESRCH). 원하는 결과입니다.
        let target = Fake::stubborn();
        target
            .fails_with
            .set(Some((libc::SIGTERM, io::ErrorKind::NotFound)));
        let ended = terminate(&target, QUICK).await;
        assert_eq!(ended, Ended::Gone("process exited before SIGTERM"));
        assert_eq!(target.sent(), [libc::SIGTERM]);

        let target = Fake::stubborn();
        target
            .fails_with
            .set(Some((libc::SIGKILL, io::ErrorKind::NotFound)));
        let ended = terminate(&target, QUICK).await;
        assert_eq!(ended, Ended::Gone("terminated by SIGTERM"));
        assert_eq!(target.sent(), [libc::SIGTERM, libc::SIGKILL]);
    }

    #[tokio::test]
    async fn a_signal_that_cannot_be_sent_is_a_failure_and_stops_there() {
        // 권한이 없습니다(EPERM). 같은 사용자라면 일어나지 않지만, 일어나면 SIGKILL로
        // 넘어가지 않고 실패로 알립니다.
        let target = Fake::stubborn();
        target
            .fails_with
            .set(Some((libc::SIGTERM, io::ErrorKind::PermissionDenied)));
        let ended = terminate(&target, QUICK).await;
        assert!(
            matches!(ended, Ended::Still(ref detail) if detail.starts_with("SIGTERM failed: ")),
            "{ended:?}"
        );
        assert_eq!(
            target.sent(),
            [libc::SIGTERM],
            "nothing follows a failed SIGTERM"
        );

        let target = Fake::stubborn();
        target
            .fails_with
            .set(Some((libc::SIGKILL, io::ErrorKind::PermissionDenied)));
        let ended = terminate(&target, QUICK).await;
        assert!(
            matches!(ended, Ended::Still(ref detail) if detail.starts_with("SIGKILL failed: ")),
            "{ended:?}"
        );
    }

    #[tokio::test]
    async fn a_target_that_disappears_right_before_sigkill_is_not_signalled_again() {
        // SIGTERM 뒤 10초를 기다린 직후에 프로세스가 끝났습니다. 그 자리에 다른
        // 프로세스가 pid를 재사용했 있어도 시작 시각이 달라 "없어짐"이므로 SIGKILL은
        // 보내지 않습니다.
        let inner = Fake::stubborn();
        struct Fade<'a>(&'a Fake);
        impl Target for Fade<'_> {
            fn alive(&self) -> bool {
                let alive = self.0.alive();
                // 살핀 횟수는 `Fake::alive`가 셉니다. SIGKILL 직전의 살피기에서 끝난
                // 것으로 둡니다(보낸 시그널이 아직 하나일 때 마지막 살피기).
                if self.0.sent().len() == 1 && self.0.checks.get() == QUICK.term_polls + 2 {
                    self.0.alive.set(false);
                    return false;
                }
                alive
            }

            fn signal(&self, signal: libc::c_int) -> io::Result<()> {
                self.0.signal(signal)
            }
        }
        let ended = terminate(&Fade(&inner), QUICK).await;
        assert_eq!(ended, Ended::Gone("terminated by SIGTERM"));
        assert_eq!(inner.sent(), [libc::SIGTERM], "no SIGKILL for a reused pid");
    }

    #[test]
    fn the_operational_timing_is_ten_seconds_then_three_seconds() {
        let timing = Timing::OPERATIONAL;
        assert_eq!(timing.poll, Duration::from_millis(500));
        assert_eq!(timing.poll * timing.term_polls, Duration::from_secs(10));
        assert_eq!(timing.poll * timing.kill_polls, Duration::from_secs(3));
    }

    // ---- 확인(`verify_target`) ----

    const SESSION: &str = "caafa479-2eb5-46ea-a355-7cb7625fe2e2";
    /// `2026-12-04T04:02:22Z`입니다.
    const START: i64 = 1_796_356_942;

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid timestamp")
    }

    fn claude() -> ProcInfo {
        ProcInfo {
            ppid: 4100,
            start_unix_secs: START as u64,
            name: "claude".to_owned(),
            path: Some("/Users/alice/.local/bin/claude".to_owned()),
            uid: 501,
        }
    }

    fn me() -> Identity {
        Identity {
            pid: 4242,
            uid: 501,
        }
    }

    #[test]
    fn a_matching_claude_process_of_the_same_user_passes_every_check() {
        assert_eq!(
            verify_target(
                &claude(),
                22_380,
                Some(at(START)),
                me(),
                Some(SESSION),
                SESSION
            ),
            None
        );
    }

    #[test]
    fn each_failed_check_names_its_reason() {
        let pid = 22_380_i32;
        let start = Some(at(START));
        // 1. `claude` 프로세스가 아닙니다. 이름도 경로의 마지막 조각도 `claude`가
        //    아닙니다.
        let mut sleep = claude();
        sleep.name = "sleep".to_owned();
        sleep.path = Some("/usr/bin/sleep".to_owned());
        assert_eq!(
            verify_target(&sleep, pid, start, me(), Some(SESSION), SESSION),
            Some(Rejection::NotClaude)
        );
        // 2. 시작 시각이 다릅니다(재사용된 pid). 1초만 달라도 다릅니다.
        assert_eq!(
            verify_target(
                &claude(),
                pid,
                Some(at(START + 1)),
                me(),
                Some(SESSION),
                SESSION
            ),
            Some(Rejection::StartDiffers)
        );
        assert_eq!(
            verify_target(
                &claude(),
                pid,
                Some(at(START - 1)),
                me(),
                Some(SESSION),
                SESSION
            ),
            Some(Rejection::StartDiffers)
        );
        // 시작 시각을 모르는 요청도 같은 프로세스라고 볼 수 없습니다.
        assert_eq!(
            verify_target(&claude(), pid, None, me(), Some(SESSION), SESSION),
            Some(Rejection::StartDiffers)
        );
        // 3. 다른 사용자의 프로세스입니다.
        let mut root = claude();
        root.uid = 0;
        assert_eq!(
            verify_target(&root, pid, start, me(), Some(SESSION), SESSION),
            Some(Rejection::DifferentUser)
        );
        // 4. 세션이 다릅니다. 어느 출처도 모르면 "session unknown"입니다.
        assert_eq!(
            verify_target(
                &claude(),
                pid,
                start,
                me(),
                Some("bbbfb000-1111-4222-8333-444444444444"),
                SESSION
            ),
            Some(Rejection::SessionDiffers)
        );
        assert_eq!(
            verify_target(&claude(), pid, start, me(), None, SESSION),
            Some(Rejection::SessionUnknown)
        );
        // 5. 에이전트 자신과 pid 1에는 시그널을 보내지 않습니다.
        assert_eq!(
            verify_target(&claude(), me().pid, start, me(), Some(SESSION), SESSION),
            Some(Rejection::OwnPid)
        );
        assert_eq!(
            verify_target(&claude(), 1, start, me(), Some(SESSION), SESSION),
            Some(Rejection::PidOne)
        );
    }

    #[test]
    fn the_first_failed_check_wins_in_the_spec_order() {
        // 여러 확인이 함께 실패하면 명세의 순서에서 앞선 것이 이유입니다.
        let sleep = ProcInfo {
            name: "sleep".to_owned(),
            path: Some("/bin/sleep".to_owned()),
            uid: 0,
            ..claude()
        };
        assert_eq!(
            verify_target(&sleep, 1, None, me(), None, SESSION),
            Some(Rejection::NotClaude),
            "not a claude process comes before start, user and session"
        );
        let root = ProcInfo { uid: 0, ..claude() };
        assert_eq!(
            verify_target(&root, 1, Some(at(1)), me(), None, SESSION),
            Some(Rejection::StartDiffers),
            "the start time comes before the user"
        );
        assert_eq!(
            verify_target(&root, 1, Some(at(START)), me(), None, SESSION),
            Some(Rejection::DifferentUser),
            "the user comes before the session"
        );
        assert_eq!(
            verify_target(&claude(), me().pid, Some(at(START)), me(), None, SESSION),
            Some(Rejection::SessionUnknown),
            "the session comes before the own-pid guard"
        );
    }

    #[test]
    fn every_rejection_has_its_short_english_detail() {
        let cases = [
            (Rejection::NotAllowed, "not allowed on this device"),
            (Rejection::Expired, "expired"),
            (Rejection::FromTheFuture, "issued_at is in the future"),
            (Rejection::NonceReused, "nonce reused"),
            (Rejection::NonceUnverifiable, "cannot record the nonce"),
            (Rejection::BadSessionId, "bad session id"),
            (Rejection::PidNotRunning, "pid not running"),
            (Rejection::NotClaude, "not a claude process"),
            (Rejection::StartDiffers, "process start differs"),
            (Rejection::DifferentUser, "different user"),
            (Rejection::SessionDiffers, "session differs"),
            (Rejection::SessionUnknown, "session unknown"),
            (
                Rejection::OwnPid,
                "refusing to signal the agent's own process",
            ),
            (Rejection::PidOne, "refusing to signal pid 1"),
            (Rejection::TmuxMissing, "tmux missing"),
            (Rejection::ClaudeNotFound, "claude not found"),
            (Rejection::SessionRunning, "session is running"),
            (Rejection::TranscriptMissing, "no transcript"),
            (Rejection::CwdMissing, "cwd missing"),
        ];
        for (reason, detail) in cases {
            assert_eq!(reason.detail(), detail, "{reason:?}");
        }
    }
}
