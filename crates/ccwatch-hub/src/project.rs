//! `cwd`에서 `project`를 뽑습니다 (설계 §5.3).
//!
//! - `~/working/<도메인>/<프로젝트>` 아래면 `~/working/<도메인>/<프로젝트>`입니다.
//!   예: `/Users/alice/working/apps/project-a/src` → `~/working/apps/project-a`
//! - 그 밖의 홈 아래 경로는 홈 뒤 두 단계까지입니다.
//!   예: `/Users/alice/Documents/Reports/2026` → `~/Documents/Reports`
//! - 홈이 아닌 경로는 앞 두 단계입니다. 예: `/opt/data/project` → `opt/data`
//!
//! 허브는 각 기기의 홈 디렉터리를 모릅니다. 그래서 홈은 경로의 모양으로 알아냅니다:
//! `/Users/<user>`, `/home/<user>`, `/root`. hook이 가림 처리로 줄인 `~/…` 꼴도
//! 그대로 받습니다(§4.1). 홈 자신이나 빈 경로는 `None`입니다.
//!
//! Mac은 홈이나 `~/working`이 다른 볼륨으로 연결되어 있을 수 있습니다. 그러면
//! `cwd`가 `/Volumes/ExtDisk2/Users/<user>/working/…`처럼 실제 경로로 옵니다. 경로
//! 어디에 나오는 `/Users/<user>`든 홈으로 보고 그 앞을 `~`로 줄입니다. Linux의
//! `/home/<user>`는 경로 맨 앞에 있을 때만 홈입니다.

/// 홈 뒤에 두는 최대 단계 수입니다.
const HOME_LEVELS: usize = 2;

/// `working` 아래에서 이름까지 더하는 단계 수입니다(도메인, 프로젝트).
const WORKING_LEVELS: usize = 3;

/// 경로를 (시작 오프셋, 조각) 목록으로 나눕니다. 빈 조각은 뺍니다.
fn components(path: &str) -> Vec<(usize, &str)> {
    path.split_inclusive('/')
        .scan(0_usize, |start, piece| {
            let at = *start;
            *start += piece.len();
            Some((at, piece))
        })
        .filter_map(|(start, piece)| {
            let name = piece.trim_end_matches('/');
            (!name.is_empty()).then_some((start, name))
        })
        .collect()
}

/// 홈 디렉터리가 끝나는 바로 뒤의 오프셋입니다. 홈이 아닌 경로면 `None`입니다.
///
/// 경로 조각으로 나누므로 `/Users2/…`나 `/homeless/…`를 홈으로 보는 일이 없습니다.
fn home_end(cwd: &str) -> Option<usize> {
    let parts = components(cwd);
    let first = *parts.first()?;
    let (start, name) = match first.1 {
        "Users" | "home" => *parts.get(1)?,
        "root" => first,
        _ => {
            // 홈이 다른 볼륨에 있으면 `/Users/<user>`가 경로 중간에 옵니다. 처음
            // 나오는 곳이 홈입니다.
            let users = parts.iter().position(|&(_, part)| part == "Users")?;
            *parts.get(users + 1)?
        }
    };
    Some(start + name.len())
}

/// 홈 접두사를 걷어내고 그 뒤의 경로를 돌려줍니다. 홈이 아닌 경로면 `None`입니다.
///
/// `~other/…`는 다른 사용자의 홈이라 `None`입니다.
fn strip_home(cwd: &str) -> Option<&str> {
    if let Some(rest) = cwd.strip_prefix('~') {
        return match rest.strip_prefix('/') {
            Some(after) => Some(after),
            // `~`는 홈 자신입니다. 뒤에 오는 경로는 비어 있습니다.
            None if rest.is_empty() => Some(""),
            None => None,
        };
    }
    Some(cwd[home_end(cwd)?..].trim_start_matches('/'))
}

/// `cwd`에서 `project`를 뽑습니다. 홈 자신이나 빈 경로면 `None`입니다.
pub fn project_of(cwd: &str) -> Option<String> {
    let home_relative = strip_home(cwd);
    let rest = home_relative.unwrap_or(cwd);
    let parts: Vec<&str> = rest.split('/').filter(|part| !part.is_empty()).collect();
    let first = *parts.first()?;
    match home_relative {
        Some(_) => {
            let levels = if first == "working" {
                parts.len().min(WORKING_LEVELS)
            } else {
                parts.len().min(HOME_LEVELS)
            };
            Some(format!("~/{}", parts[..levels].join("/")))
        }
        None => Some(parts[..parts.len().min(HOME_LEVELS)].join("/")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn working_domains_keep_three_levels() {
        for cwd in [
            "/Users/alice/working/apps/project-a",
            "/Users/alice/working/apps/project-a/src/deep",
            "/Users/alice/working/apps/project-a/",
        ] {
            assert_eq!(
                project_of(cwd).as_deref(),
                Some("~/working/apps/project-a"),
                "{cwd}"
            );
        }
        assert_eq!(
            project_of("/home/alice/working/tools/ccwatch/crates").as_deref(),
            Some("~/working/tools/ccwatch")
        );
        assert_eq!(
            project_of("/home/bob/working/a/b").as_deref(),
            Some("~/working/a/b")
        );
        assert_eq!(
            project_of("/root/working/ops/deploy.sh").as_deref(),
            Some("~/working/ops/deploy.sh")
        );
    }

    #[test]
    fn a_home_on_another_volume_is_treated_like_the_home_itself() {
        // `~/working`이 다른 볼륨으로 심볼릭 링크되었거나 홈 자체가 다른 볼륨에
        // 있으면 `cwd`가 실제 경로로 옵니다. 홈 안의 같은 자리라면 결과도 같습니다.
        let cases: &[(&str, &str, &str)] = &[
            (
                "/Volumes/ExtDisk2/Users/alice/working/apps/project-a",
                "/Users/alice/working/apps/project-a",
                "~/working/apps/project-a",
            ),
            (
                "/Volumes/ExtDisk1/Users/alice/.claude",
                "/Users/alice/.claude",
                "~/.claude",
            ),
        ];
        for (physical, home_path, want) in cases {
            assert_eq!(project_of(physical).as_deref(), Some(*want), "{physical}");
            assert_eq!(project_of(physical), project_of(home_path), "{physical}");
        }

        let cases: &[Case] = &[
            ("/Volumes/ExtDisk1/Users/alice/working", Some("~/working")),
            (
                "/Volumes/ExtDisk1/Users/alice/Documents/Reports/2026",
                Some("~/Documents/Reports"),
            ),
            // 홈 자신입니다.
            ("/Volumes/ExtDisk1/Users/alice", None),
            ("/Volumes/ExtDisk1/Users/alice/", None),
            // `Users`만 있고 사용자 이름이 없으면 홈이 아닙니다.
            ("/Volumes/Data/Users", Some("Volumes/Data")),
            // `Users`가 여러 번 나오면 처음 나오는 곳이 홈입니다.
            (
                "/Volumes/ExtDisk2/Users/alice/dev/proj/Users/bob/config",
                Some("~/dev/proj"),
            ),
        ];
        for (cwd, want) in cases {
            assert_eq!(project_of(cwd).as_deref(), *want, "{cwd}");
        }
    }

    #[test]
    fn other_home_paths_keep_two_levels() {
        let cases: &[Case] = &[
            (
                "/Users/alice/Documents/Reports/2026/q1",
                Some("~/Documents/Reports"),
            ),
            ("/Users/alice/Documents", Some("~/Documents")),
            ("/Users/alice/working", Some("~/working")),
            ("/Users/alice/working/apps", Some("~/working/apps")),
            ("/home/alice/srv", Some("~/srv")),
            ("/root", None),
        ];
        for (cwd, want) in cases {
            assert_eq!(project_of(cwd).as_deref(), *want, "{cwd}");
        }
    }

    /// (cwd, 기대하는 `project`). `None`은 `project`가 없다는 뜻입니다.
    type Case = (&'static str, Option<&'static str>);

    #[test]
    fn paths_outside_home_keep_two_levels_without_a_tilde() {
        let cases: &[Case] = &[
            ("/opt/data/project", Some("opt/data")),
            ("/opt/data", Some("opt/data")),
            ("/srv", Some("srv")),
            ("/tmp/x", Some("tmp/x")),
            (
                "/Applications/Claude.app/Contents",
                Some("Applications/Claude.app"),
            ),
            ("relative/dir/x", Some("relative/dir")),
        ];
        for (cwd, want) in cases {
            assert_eq!(project_of(cwd).as_deref(), *want, "{cwd}");
        }
    }

    #[test]
    fn a_home_prefix_is_matched_by_path_component() {
        assert_eq!(
            project_of("/Users/bob/project/x").as_deref(),
            Some("~/project/x")
        );
        assert_eq!(
            project_of("/Users2/alice/project/x").as_deref(),
            Some("Users2/alice")
        );
        assert_eq!(project_of("/homeless/x").as_deref(), Some("homeless/x"));
        // `~other`는 다른 사용자의 홈입니다.
        assert_eq!(
            project_of("~other/project").as_deref(),
            Some("~other/project")
        );
    }

    #[test]
    fn tilde_paths_from_the_hook_are_accepted() {
        // 가림 처리가 `cwd`를 `~/working/<도메인>`으로 줄인 경우(§4.1).
        let cases: &[Case] = &[
            ("~/working/client-x", Some("~/working/client-x")),
            ("~/Documents/Reports/x", Some("~/Documents/Reports")),
            ("~", None),
        ];
        for (cwd, want) in cases {
            assert_eq!(project_of(cwd).as_deref(), *want, "{cwd}");
        }
    }

    #[test]
    fn home_itself_and_empty_paths_have_no_project() {
        for cwd in [
            "",
            "~",
            "~/",
            "/Users/alice",
            "/Users/alice/",
            "/Volumes/ExtDisk1/Users/alice",
            "/Volumes/ExtDisk1/Users/alice/",
            "/home/alice",
            "/root/",
            "/",
        ] {
            assert_eq!(project_of(cwd), None, "{cwd:?}");
        }
    }

    #[test]
    fn backslashes_are_ordinary_filename_characters() {
        // Unix에서 `\`는 파일 이름에 쓸 수 있는 글자입니다. 경로 구분자로 바꾸면
        // 실제 디렉터리 이름이 훼손됩니다.
        let cases: &[Case] = &[
            ("/home/alice/a\\b/x", Some("~/a\\b/x")),
            ("/Users/alice/working/a\\b", Some("~/working/a\\b")),
        ];
        for (cwd, want) in cases {
            assert_eq!(project_of(cwd).as_deref(), *want, "{cwd}");
        }
    }

    #[test]
    fn components_keep_offsets() {
        let parts = components("/Users//alice/x/");
        assert_eq!(parts, vec![(1, "Users"), (8, "alice"), (14, "x")]);
        assert!(components("///").is_empty());
        assert_eq!(strip_home("/Users//alice/x"), Some("x"));
        assert_eq!(strip_home("/Volumes/ExtDisk2/Users//alice/x"), Some("x"));
        assert_eq!(strip_home("/Volumes/Data/Users"), None);
    }
}
