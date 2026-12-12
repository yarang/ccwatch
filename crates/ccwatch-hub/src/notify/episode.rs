//! 알림의 종류와 에피소드 키 (docs/tasks/m2.md §5).
//!
//! 알림 하나는 **에피소드** 하나에 한 번만 나갑니다. 에피소드 키는
//! `종류:대상:그 상태가 시작된 시각`입니다(예: `dead:<session_id>:<state_since>`).
//! 같은 일이 다시 일어나도 키가 같아 두 번 나가지 않습니다. 키는 `notifications`표의
//! 기본 키라서, 같은 키를 다시 넣으면(`INSERT OR IGNORE`) 아무 일도 일어나지
//! 않습니다. 허브가 다시 시작해도 이미 보낸 알림은 반복되지 않는 이유입니다.

/// 알림 종류입니다. `notifications.kind`에 이 이름 그대로 들어갑니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    /// 승인 대기가 오래됐습니다.
    Approval,
    /// 세션이 오류로 끝났습니다.
    Errored,
    /// 세션의 프로세스가 사라졌습니다.
    Dead,
    /// 기기와 연락이 끊겼습니다.
    Offline,
    /// 기기가 다시 연결됐습니다(`recovery`가 켜져 있을 때만).
    Online,
    /// 속도 제한으로 생략한 알림의 수를 알리는 요약입니다.
    ///
    /// 에피소드로 세는 알림이 아니라 보내는 쪽이 만드는 한 문장입니다. 다만 허브가
    /// 다시 시작해도 빠지지 않게 다른 행과 같은 표에 `pending`으로 들어갑니다.
    Summary,
    /// 원격 조작이 거절·실패·만료됐습니다(M3, 설계 §7.3 "원격 조작이 실패했을 때").
    ///
    /// 에피소드 키는 `action_failed:<action_id>:<끝난 시각>`입니다. 조작은 한 번만
    /// 끝나므로 조작마다 알림이 한 번입니다. 성공한 조작은 알리지 않습니다.
    ActionFailed,
}

impl AlertKind {
    /// 알림 종류의 이름입니다(`notifications.kind`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Approval => "approval",
            Self::Errored => "errored",
            Self::Dead => "dead",
            Self::Offline => "offline",
            Self::Online => "online",
            Self::Summary => "summary",
            Self::ActionFailed => "action_failed",
        }
    }

    /// `notifications.kind`의 이름을 종류로 되읽습니다. 모르는 이름은 `None`입니다.
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "approval" => Self::Approval,
            "errored" => Self::Errored,
            "dead" => Self::Dead,
            "offline" => Self::Offline,
            "online" => Self::Online,
            "summary" => Self::Summary,
            "action_failed" => Self::ActionFailed,
            _ => return None,
        })
    }

    /// 임시 실행(`claude -p`, 하위 실행)의 세션에서는 `[notify] headless`를 켜야만
    /// 보내는 종류인지입니다(M9 2단계, docs/tasks/m9.md §2): 죽음·오류·승인 대기.
    ///
    /// 임시 실행은 다른 세션의 도구 호출로 수십 개씩 띄워졌다 끝나므로, 그때마다
    /// 알림이 나가면 정작 봐야 할 대화형 세션의 알림이 묻힙니다. 기기 알림·요약·
    /// 원격 조작 실패는 운영자가 직접 요청한 일의 결과라 세션의 종류와 무관하게
    /// 나갑니다.
    pub const fn muted_for_headless(self) -> bool {
        matches!(self, Self::Approval | Self::Errored | Self::Dead)
    }
}

/// 에피소드 키입니다: `종류:대상:시각`.
///
/// `at`은 저장된 열 그대로의 시각 문자열입니다. 다른 곳에서 다시 포맷하면 자릿수가
/// 어긋나 같은 순간이 다른 키가 될 수 있으므로, 넣는 쪽과 찾는 쪽이 같은 문자열을
/// 씁니다.
pub fn episode(kind: AlertKind, subject: &str, at: &str) -> String {
    format!("{}:{subject}:{at}", kind.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_names_round_trip() {
        for kind in [
            AlertKind::Approval,
            AlertKind::Errored,
            AlertKind::Dead,
            AlertKind::Offline,
            AlertKind::Online,
            AlertKind::Summary,
            AlertKind::ActionFailed,
        ] {
            assert_eq!(AlertKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(AlertKind::parse("Approval"), None);
        assert_eq!(AlertKind::parse(""), None);
    }

    #[test]
    fn episode_keys_follow_the_spec() {
        assert_eq!(
            episode(AlertKind::Approval, "s1", "2026-12-05T01:02:03.000Z"),
            "approval:s1:2026-12-05T01:02:03.000Z"
        );
        assert_eq!(
            episode(AlertKind::Offline, "mac-b", "2026-12-05T01:02:03.000Z"),
            "offline:mac-b:2026-12-05T01:02:03.000Z"
        );
        // 같은 입력은 언제나 같은 키입니다. 그래야 두 번 나가지 않습니다.
        assert_eq!(
            episode(AlertKind::Dead, "s1", "t"),
            episode(AlertKind::Dead, "s1", "t")
        );
        assert_ne!(
            episode(AlertKind::Dead, "s1", "t"),
            episode(AlertKind::Dead, "s1", "u"),
            "a new state_since is a new episode"
        );
    }

    #[test]
    fn only_death_error_and_approval_are_muted_for_headless_runs() {
        for muted in [AlertKind::Approval, AlertKind::Errored, AlertKind::Dead] {
            assert!(muted.muted_for_headless(), "{}", muted.as_str());
        }
        // 기기 알림·요약·원격 조작 실패는 세션의 종류와 무관하게 나갑니다.
        for sent in [
            AlertKind::Offline,
            AlertKind::Online,
            AlertKind::Summary,
            AlertKind::ActionFailed,
        ] {
            assert!(!sent.muted_for_headless(), "{}", sent.as_str());
        }
    }
}
