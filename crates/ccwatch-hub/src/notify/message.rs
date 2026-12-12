//! 알림 글 (docs/tasks/m2.md §5 "Message text").
//!
//! 첫 줄이 제목입니다(예: `⚠ 승인 대기 6분 — mac-b`). 그 아래에 세션을 알아볼 수
//! 있는 이름, 알고 있다면 도구 이름, 상세 화면 링크가 차례로 옵니다.
//!
//! 비밀값과 프롬프트 앞부분은 넣지 않습니다. 알림은 휴대폰 잠금 화면에도 뜨는 글이라
//! 세션의 이름·프로젝트·기기 이름까지만 씁니다.

use ccwatch_core::envelope::Timestamp;

use crate::notify::episode::AlertKind;
use crate::notify::sink::Priority;

/// 알림 글 한 건입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// 첫 줄입니다. ntfy의 `Title` 헤더로도 씁니다.
    pub title: String,
    /// 제목을 포함한 글 전체입니다.
    pub text: String,
    /// ntfy의 `Priority`입니다.
    pub priority: Priority,
    /// ntfy의 `Tags`입니다. 없으면 헤더도 없습니다.
    pub tags: Option<&'static str>,
    /// 상세 화면 링크입니다. ntfy의 `Click` 헤더로 쓰고 글의 마지막 줄에도 둡니다.
    pub link: Option<String>,
}

/// 알림 글을 쓰는 데 필요한 사실입니다. 저장소가 데이터베이스에서 읽어 채웁니다.
#[derive(Debug, Clone, Copy, Default)]
pub struct Facts<'a> {
    /// 알림 종류입니다.
    pub kind: Option<AlertKind>,
    /// 기기 이름입니다.
    pub host: Option<&'a str>,
    /// 세션 이름입니다(없을 수 있습니다).
    pub name: Option<&'a str>,
    /// 프로젝트입니다(없을 수 있습니다).
    pub project: Option<&'a str>,
    /// 작업 디렉터리입니다.
    pub cwd: &'a str,
    /// 마지막으로 쓴 도구 이름입니다.
    pub last_tool: Option<&'a str>,
    /// 지금 상태에 들어간 시각입니다. 승인 대기 시간을 세는 데 씁니다.
    pub state_since: Option<Timestamp>,
    /// 요약 알림에서는 생략한 알림의 건수입니다.
    pub suppressed: u32,
    /// 상세 화면 링크입니다. `ui_base_url`이 없으면 `None`입니다.
    pub link: Option<&'a str>,
    /// 원격 조작 실패 알림(`action_failed`)의 사실입니다. 그 밖의 종류에는 `None`입니다.
    pub action: Option<ActionFacts<'a>>,
}

/// 원격 조작 실패 알림 한 건의 사실입니다(docs/tasks/m3.md §4).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ActionFacts<'a> {
    /// `kill` 또는 `resume`입니다.
    pub kind: &'a str,
    /// 끝 상태의 이름입니다(`rejected`·`failed`·`expired`).
    pub status: &'a str,
    /// 결과 설명입니다. 비어 있을 수 있습니다.
    pub detail: &'a str,
    /// 세션 이름입니다. 이름이 없으면 세션 id의 앞 8자입니다.
    pub subject: &'a str,
}

/// 알림 글에 넣는 원격 조작 설명의 상한(글자 수)입니다.
pub const ACTION_DETAIL_CHARS: usize = 120;

/// 설명의 첫 줄을 한 줄로 접어 앞 `ACTION_DETAIL_CHARS`자만 남깁니다.
///
/// tmux의 stderr처럼 줄이 바뀌는 설명이라도 제목(첫 줄) 안에 들어가야 합니다. 줄바꿈·탭은
/// 공백으로 바꿉니다. 제목에 줄바꿈이 들어가면 알림의 제목 줄이 깨집니다.
pub fn action_detail_head(detail: &str) -> String {
    let folded: String = detail
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(ACTION_DETAIL_CHARS)
        .collect();
    folded.trim().to_owned()
}

/// 원격 조작 실패의 제목입니다(M3 §4).
///
/// `⚠ 원격 조작 실패 — <host>: <kill|resume> <이름 또는 짧은 id> (<상태>: <설명 앞 120자>)`
/// 설명이 비어 있으면 `(<상태>)`까지만 씁니다.
pub fn action_title(host: &str, action: &ActionFacts<'_>) -> String {
    let head = action_detail_head(action.detail);
    let outcome = if head.is_empty() {
        format!("({})", action.status)
    } else {
        format!("({}: {head})", action.status)
    };
    // 대상을 모르면(세션 행도 id도 없으면) 종류만 씁니다. 빈 칸 두 개를 남기지 않습니다.
    let mut target = action.kind.to_owned();
    if !action.subject.is_empty() {
        target.push(' ');
        target.push_str(action.subject);
    }
    format!("⚠ 원격 조작 실패 — {host}: {target} {outcome}")
}

/// 사실을 알림 글로 씁니다. `now`는 허브의 시각입니다.
pub fn compose(facts: &Facts<'_>, now: Timestamp) -> Message {
    let Some(kind) = facts.kind else {
        // 저장소는 항상 종류를 넣습니다. 모르는 종류의 행은 보내지 않습니다.
        return Message {
            title: String::from("ccwatch 알림"),
            text: String::from("ccwatch 알림"),
            priority: Priority::Default,
            tags: None,
            link: None,
        };
    };
    let host = facts.host.unwrap_or("?");
    let (priority, tags) = match kind {
        AlertKind::Approval => (Priority::High, Some("warning")),
        AlertKind::Errored => (Priority::High, Some("x")),
        AlertKind::Dead => (Priority::High, Some("skull")),
        AlertKind::Offline => (Priority::Default, Some("electric_plug")),
        AlertKind::Online => (Priority::Low, Some("white_check_mark")),
        AlertKind::Summary => (Priority::Default, None),
        AlertKind::ActionFailed => (Priority::High, Some("warning")),
    };
    let title = match kind {
        AlertKind::Approval => format!("⚠ 승인 대기 {} — {host}", waited(facts, now)),
        AlertKind::Errored => format!("✖ 오류 — {host}"),
        AlertKind::Dead => format!("☠ 죽음 — {host}"),
        AlertKind::Offline => format!("기기 끊김 — {host}"),
        AlertKind::Online => format!("기기 다시 연결됨 — {host}"),
        AlertKind::Summary => format!("알림 {}건을 생략했습니다", facts.suppressed),
        // 사실은 조작 행에서 읽어 옵니다. 못 읽으면 제목만 보냅니다.
        AlertKind::ActionFailed => facts
            .action
            .map(|action| action_title(host, &action))
            .unwrap_or_else(|| format!("⚠ 원격 조작 실패 — {host}")),
    };

    let mut lines = vec![title.clone()];
    match kind {
        AlertKind::Approval | AlertKind::Errored | AlertKind::Dead => {
            if let Some(subject) = subject(facts) {
                lines.push(subject.to_owned());
            }
            if let Some(tool) = non_empty(facts.last_tool) {
                lines.push(tool.to_owned());
            }
            if let Some(link) = facts.link {
                lines.push(link.to_owned());
            }
        }
        // 대상과 결과는 제목에 이미 있습니다. 상세 화면 링크만 덧붙입니다.
        AlertKind::ActionFailed => {
            if let Some(link) = facts.link {
                lines.push(link.to_owned());
            }
        }
        // 기기 알림과 요약에는 덧붙일 세션이 없습니다.
        AlertKind::Offline | AlertKind::Online | AlertKind::Summary => {}
    }
    Message {
        title,
        text: lines.join("\n"),
        priority,
        tags,
        link: facts.link.map(str::to_owned),
    }
}

/// 세션 알림에서 세션을 나타내는 이름입니다: 이름, 없으면 프로젝트, 그것도 없으면
/// `cwd`의 마지막 조각입니다. 셋 다 없으면 `None`입니다.
fn subject<'a>(facts: &Facts<'a>) -> Option<&'a str> {
    if let Some(name) = non_empty(facts.name) {
        return Some(name);
    }
    if let Some(project) = non_empty(facts.project) {
        return Some(project);
    }
    let cwd = facts.cwd.trim_end_matches('/');
    let last = match cwd.rsplit_once('/') {
        Some((_, last)) => last,
        None => cwd,
    };
    (!last.is_empty()).then_some(last)
}

fn non_empty(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

/// `state_since`부터 `now`까지 지난 시간입니다.
fn waited(facts: &Facts<'_>, now: Timestamp) -> String {
    let secs = facts
        .state_since
        .map(|since| (now.as_offset_datetime() - since.as_offset_datetime()).whole_seconds())
        .unwrap_or(0)
        .max(0);
    format_wait(secs)
}

/// 지난 시간을 한국어로 씁니다. 가장 큰 단위 하나만 쓰고 내립니다.
pub fn format_wait(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        format!("{secs}초")
    } else if secs < 3_600 {
        format!("{}분", secs / 60)
    } else if secs < 86_400 {
        format!("{}시간", secs / 3_600)
    } else {
        format!("{}일", secs / 86_400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid")
    }

    #[test]
    fn approval_names_the_wait_and_the_host() {
        let now = at(1_000_000);
        let facts = Facts {
            kind: Some(AlertKind::Approval),
            host: Some("mac-b"),
            name: Some("project-a 기능 정리"),
            project: Some("~/working/apps/project-a"),
            cwd: "/Users/alice/working/apps/project-a",
            last_tool: Some("Bash"),
            state_since: Some(at(1_000_000 - 6 * 60 - 20)),
            suppressed: 0,
            action: None,
            link: Some("http://100.64.0.10:7878/#/s/s1"),
        };
        let message = compose(&facts, now);
        assert_eq!(message.title, "⚠ 승인 대기 6분 — mac-b");
        assert_eq!(message.priority, Priority::High);
        assert_eq!(message.tags, Some("warning"));
        assert_eq!(
            message.text,
            "⚠ 승인 대기 6분 — mac-b\n\
             project-a 기능 정리\n\
             Bash\n\
             http://100.64.0.10:7878/#/s/s1"
        );
        // 첫 줄이 제목입니다.
        assert!(message.text.starts_with(&message.title));
    }

    #[test]
    fn the_subject_falls_back_to_the_project_then_the_cwd_basename() {
        let now = at(1_000_000);
        let base = Facts {
            kind: Some(AlertKind::Dead),
            host: Some("mac-c"),
            name: None,
            project: None,
            cwd: "",
            last_tool: None,
            state_since: None,
            suppressed: 0,
            action: None,
            link: None,
        };
        let named_project = Facts {
            project: Some("~/working/apps/project-b"),
            cwd: "/x/project-b/src",
            ..base
        };
        assert_eq!(
            compose(&named_project, now).text,
            "☠ 죽음 — mac-c\n~/working/apps/project-b"
        );
        let only_cwd = Facts {
            cwd: "/Users/alice/working/apps/project-b/",
            ..base
        };
        assert_eq!(
            compose(&only_cwd, now).text,
            "☠ 죽음 — mac-c\nproject-b",
            "a trailing slash is ignored"
        );
        let bare = Facts {
            cwd: "relative",
            ..base
        };
        assert_eq!(compose(&bare, now).text, "☠ 죽음 — mac-c\nrelative");
        // 이름이 공백뿐이면 없는 것으로 봅니다.
        let blank = Facts {
            name: Some("  "),
            project: Some("~/p"),
            ..base
        };
        assert_eq!(compose(&blank, now).text, "☠ 죽음 — mac-c\n~/p");
        // 셋 다 없으면 이름 줄 자체를 빼고, 빈 줄을 남기지 않습니다.
        for cwd in ["/", "", "///"] {
            let nothing = Facts { cwd, ..base };
            assert_eq!(compose(&nothing, now).text, "☠ 죽음 — mac-c", "{cwd:?}");
        }
    }

    #[test]
    fn every_kind_has_its_title_priority_and_tag() {
        let now = at(1_000_000);
        let cases = [
            (
                AlertKind::Approval,
                "⚠ 승인 대기 0초 — h",
                Priority::High,
                Some("warning"),
            ),
            (AlertKind::Errored, "✖ 오류 — h", Priority::High, Some("x")),
            (AlertKind::Dead, "☠ 죽음 — h", Priority::High, Some("skull")),
            (
                AlertKind::Offline,
                "기기 끊김 — h",
                Priority::Default,
                Some("electric_plug"),
            ),
            (
                AlertKind::Online,
                "기기 다시 연결됨 — h",
                Priority::Low,
                Some("white_check_mark"),
            ),
        ];
        for (kind, title, priority, tags) in cases {
            let facts = Facts {
                kind: Some(kind),
                host: Some("h"),
                ..Facts::default()
            };
            let message = compose(&facts, now);
            assert_eq!(message.title, title, "{kind:?}");
            assert_eq!(message.priority, priority, "{kind:?}");
            assert_eq!(message.tags, tags, "{kind:?}");
            // 세션을 모르는 세션 알림은 빈 이름 줄을 쓰지 않습니다. 제목만 남습니다.
            assert_eq!(message.text, message.title, "{kind:?}");
        }
    }

    #[test]
    fn a_failed_remote_action_names_the_host_the_target_and_the_outcome() {
        let now = at(1_000_000);
        let base = Facts {
            kind: Some(AlertKind::ActionFailed),
            host: Some("mac-b"),
            link: Some("http://hub/#/s/s1"),
            ..Facts::default()
        };
        let rejected = Facts {
            action: Some(ActionFacts {
                kind: "kill",
                status: "rejected",
                detail: "pid not running",
                subject: "project-a 기능 정리",
            }),
            ..base
        };
        let message = compose(&rejected, now);
        assert_eq!(
            message.title,
            "⚠ 원격 조작 실패 — mac-b: kill project-a 기능 정리 (rejected: pid not running)"
        );
        // 대상과 결과는 제목에 있습니다. 덧붙는 것은 상세 화면 링크뿐입니다.
        assert_eq!(
            message.text,
            "⚠ 원격 조작 실패 — mac-b: kill project-a 기능 정리 (rejected: pid not running)\n\
             http://hub/#/s/s1"
        );
        assert_eq!(message.priority, Priority::High);
        assert_eq!(message.tags, Some("warning"));
        assert_eq!(message.link.as_deref(), Some("http://hub/#/s/s1"));

        // 만료된 조작은 설명이 없습니다. 상태만 쓰고, 이름이 없으면 짧은 id입니다.
        let expired = Facts {
            action: Some(ActionFacts {
                kind: "resume",
                status: "expired",
                detail: "",
                subject: "caafa479",
            }),
            ..base
        };
        assert_eq!(
            compose(&expired, now).title,
            "⚠ 원격 조작 실패 — mac-b: resume caafa479 (expired)"
        );
        let without_link = Facts {
            link: None,
            ..expired
        };
        let message = compose(&without_link, now);
        assert_eq!(message.text, message.title, "nothing to add without a link");
        assert_eq!(message.link, None);

        // 설명은 한 줄로 접어 앞 120자만입니다. tmux의 stderr는 줄이 바뀝니다.
        let long = Facts {
            action: Some(ActionFacts {
                kind: "resume",
                status: "failed",
                detail: "first line\nsecond\tline 그리고 아주 긴 설명입니다. ",
                subject: "project-c 설계 검토",
            }),
            ..base
        };
        let title = compose(&long, now).title;
        assert!(
            title.starts_with(
                "⚠ 원격 조작 실패 — mac-b: resume project-c 설계 검토 (failed: first line second line 그리고"
            ),
            "{title}"
        );
        assert!(!title.contains('\n'), "{title}");
        assert_eq!(
            compose(&long, now).text.lines().count(),
            2,
            "title and link"
        );
        let head = action_detail_head(&"x".repeat(500));
        assert_eq!(head.chars().count(), ACTION_DETAIL_CHARS);
        assert_eq!(action_detail_head("  spaced  "), "spaced");
        assert_eq!(ACTION_DETAIL_CHARS, 120);

        // 대상을 모르면(세션 행도 id도 없으면) 종류만 씁니다. 빈 칸을 남기지 않습니다.
        let anonymous = Facts {
            action: Some(ActionFacts {
                kind: "kill",
                status: "failed",
                detail: "agent did not report a result",
                subject: "",
            }),
            ..base
        };
        assert_eq!(
            compose(&anonymous, now).title,
            "⚠ 원격 조작 실패 — mac-b: kill (failed: agent did not report a result)"
        );

        // 조작 행을 읽지 못하면(오래된 알림) 제목만 보냅니다.
        let bare = compose(&Facts { link: None, ..base }, now);
        assert_eq!(bare.title, "⚠ 원격 조작 실패 — mac-b");
        assert_eq!(bare.text, bare.title, "no link is added without the facts");
        assert_eq!(bare.priority, Priority::High);
    }

    #[test]
    fn the_summary_counts_the_suppressed_alerts() {
        let now = at(1_000_000);
        let facts = Facts {
            kind: Some(AlertKind::Summary),
            suppressed: 7,
            ..Facts::default()
        };
        let message = compose(&facts, now);
        assert_eq!(message.title, "알림 7건을 생략했습니다");
        assert_eq!(message.text, message.title);
        assert_eq!(message.priority, Priority::Default);
        assert_eq!(message.tags, None);
    }

    #[test]
    fn a_missing_host_is_a_question_mark() {
        let now = at(1_000_000);
        let facts = Facts {
            kind: Some(AlertKind::Offline),
            host: None,
            ..Facts::default()
        };
        assert_eq!(compose(&facts, now).title, "기기 끊김 — ?");
    }

    #[test]
    fn an_unknown_kind_falls_back_to_a_plain_message() {
        let now = at(1_000_000);
        let facts = Facts::default();
        let message = compose(&facts, now);
        assert_eq!(message.title, "ccwatch 알림");
        assert_eq!(message.priority, Priority::Default);
        assert_eq!(message.tags, None);
    }

    #[test]
    fn the_tool_line_and_the_link_are_optional() {
        let now = at(1_000_000);
        let neither = Facts {
            kind: Some(AlertKind::Errored),
            host: Some("mac-b"),
            name: Some("project-c 설계 검토"),
            ..Facts::default()
        };
        assert_eq!(
            compose(&neither, now).text,
            "✖ 오류 — mac-b\nproject-c 설계 검토"
        );
        let both = Facts {
            last_tool: Some("Edit"),
            link: Some("http://hub/#/s/s2"),
            ..neither
        };
        assert_eq!(
            compose(&both, now).text,
            "✖ 오류 — mac-b\nproject-c 설계 검토\nEdit\nhttp://hub/#/s/s2"
        );
    }

    #[test]
    fn wait_uses_the_largest_unit_and_never_goes_negative() {
        assert_eq!(format_wait(0), "0초");
        assert_eq!(format_wait(59), "59초");
        assert_eq!(format_wait(60), "1분");
        assert_eq!(format_wait(6 * 60 + 20), "6분");
        assert_eq!(format_wait(3_599), "59분");
        assert_eq!(format_wait(3_600), "1시간");
        assert_eq!(format_wait(86_399), "23시간");
        assert_eq!(format_wait(86_400), "1일");
        assert_eq!(format_wait(-5), "0초");
        // 상태가 시작된 시각을 모르면 0초입니다. 시계가 거꾸로 가도 음수가 아닙니다.
        let now = at(1_000);
        let facts = Facts {
            kind: Some(AlertKind::Approval),
            host: Some("h"),
            state_since: Some(at(2_000)),
            ..Facts::default()
        };
        assert_eq!(compose(&facts, now).title, "⚠ 승인 대기 0초 — h");
    }
}
