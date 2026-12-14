//! 하트비트 조립 (설계 §5.2).
//!
//! 살아 있는 `claude` 프로세스를 모두 나열하고, 세션 레지스트리가 아는 것을
//! 덧붙입니다. 허브는 이 목록으로 기기가 살았는지, 세션의 프로세스가 살았는지를
//! 판정합니다(§6.2, §6.3).

use std::ffi::OsStr;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::Capabilities;
use ccwatch_core::wire::HEARTBEAT_VERSION;
use ccwatch_core::wire::Heartbeat;
use ccwatch_core::wire::Process;
use ccwatch_proc::ProcInfo;
use ccwatch_proc::claude_exe;

use crate::registry::Registry;

/// 하트비트 본문을 만듭니다.
///
/// - `processes`: 지금 살아 있는 `claude` 프로세스입니다. 보통
///   [`ccwatch_proc::list_claude_processes`]의 결과입니다.
/// - `registry`: 세션 레지스트리입니다. `None`이면(설정 `use_session_registry =
///   false`) 레지스트리에서 오는 다섯 필드가 모두 `null`입니다.
/// - `capabilities`: 기기가 할 수 있는 일입니다. 에이전트가 시작할 때 정합니다
///   ([`crate::actions::resolve`]). `remote_actions`는 설정 `[agent] remote_actions`
///   가운데 쓸 준비가 된 것이고, `tmux`는 resume에 쓸 수 있는 tmux(3.3 이상)이
///   있다는 뜻입니다.
#[allow(clippy::too_many_arguments)]
pub fn build(
    host: &str,
    agent_version: &str,
    os: &str,
    arch: &str,
    processes: &[(i32, ProcInfo)],
    registry: Option<&Registry>,
    capabilities: &Capabilities,
    now: Timestamp,
) -> Heartbeat {
    let processes = processes
        .iter()
        .filter_map(|(pid, info)| {
            let pid = u32::try_from(*pid).ok()?;
            let entry = registry.and_then(|registry| registry.read(pid));
            Some(Process {
                pid,
                proc_start: proc_start(info),
                exe: claude_exe(info.path.as_deref()).to_owned(),
                session_id: entry.as_ref().map(|entry| entry.session_id.clone()),
                name: entry.as_ref().and_then(|entry| entry.name.clone()),
                registry_status: entry.as_ref().and_then(|entry| entry.status.clone()),
                cwd: entry.as_ref().and_then(|entry| entry.cwd.clone()),
                entrypoint: entry.as_ref().and_then(|entry| entry.entrypoint.clone()),
            })
        })
        .collect();
    Heartbeat {
        v: HEARTBEAT_VERSION,
        host: host.to_owned(),
        ts: now,
        agent_version: agent_version.to_owned(),
        os: Some(os.to_owned()),
        arch: Some(arch.to_owned()),
        capabilities: capabilities.clone(),
        processes,
    }
}

/// `proc_info`의 시작 시각(유닉스 초)을 봉투와 같은 초 단위 시각으로 바꿉니다.
fn proc_start(info: &ProcInfo) -> Option<Timestamp> {
    i64::try_from(info.start_unix_secs)
        .ok()
        .and_then(Timestamp::from_unix_secs)
}

/// `tmux`이 `PATH` 위에 실행 파일로 있는지 알려 줍니다.
///
/// 이것은 "있는가"만 봅니다. 원격 resume이 쓸 수 있는지(3.3 이상)는
/// [`crate::actions::tmux`]가 버전까지 봐서 정합니다.
pub fn tmux_on_path(path_env: Option<&OsStr>) -> bool {
    crate::exec::find_on_path("tmux", path_env).is_some()
}

/// 커널 이름이 들어 있는 파일입니다(Linux). WSL 판정에 씁니다.
const OS_RELEASE_FILE: &str = "/proc/sys/kernel/osrelease";

/// 하트비트의 `os` 값입니다: `macos`, `linux`, 또는 WSL이면 `linux-wsl`
/// (docs/tasks/m4.md §4).
///
/// WSL인지는 `/proc/sys/kernel/osrelease`로 가립니다([`is_wsl`]). 파일이 없는
/// 플랫폼(macOS)에서는 읽지 않습니다. 화면은 이 값을 그대로 보입니다.
pub fn os_name() -> &'static str {
    let os = std::env::consts::OS;
    if os != "linux" {
        return os;
    }
    let osrelease = std::fs::read_to_string(OS_RELEASE_FILE).ok();
    if is_wsl(osrelease.as_deref()) {
        WSL_OS
    } else {
        os
    }
}

/// WSL 하트비트의 `os` 값입니다.
pub const WSL_OS: &str = "linux-wsl";

/// 하트비트의 `arch` 값입니다(`std::env::consts::ARCH`: 예 `aarch64`, `x86_64`).
pub const fn arch_name() -> &'static str {
    std::env::consts::ARCH
}

/// 커널 이름(`osrelease`)이 WSL2의 것인지 알려 줍니다.
///
/// WSL2의 커널 이름에는 `microsoft`가 들어 있습니다(예:
/// `5.15.167.4-microsoft-standard-WSL2`). 대소문자는 가리지 않습니다. 파일을 읽지
/// 못했으면(`None`) WSL이 아닙니다.
pub fn is_wsl(osrelease: Option<&str>) -> bool {
    let Some(text) = osrelease else {
        return false;
    };
    let lower = text.to_ascii_lowercase();
    lower.contains("microsoft") || lower.contains("wsl")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccwatch_core::envelope::Timestamp;
    use serde_json::json;

    const NOW: &str = "2026-12-04T05:12:33.120Z";

    fn now() -> Timestamp {
        Timestamp::parse(NOW).expect("valid")
    }

    fn info(name: &str, path: Option<&str>, start: u64) -> ProcInfo {
        ProcInfo {
            ppid: 1,
            start_unix_secs: start,
            name: name.to_owned(),
            path: path.map(str::to_owned),
            uid: 501,
        }
    }

    /// 능력 목록입니다. `tmux_on`이 거짓이면 아무것도 못 하는 기기입니다.
    fn capabilities(remote_actions: &[&str], tmux_on: bool) -> Capabilities {
        Capabilities {
            remote_actions: remote_actions
                .iter()
                .map(|kind| (*kind).to_owned())
                .collect(),
            tmux: tmux_on,
        }
    }

    #[test]
    fn lists_every_process_with_its_start_time_and_exe() {
        let procs = [
            (
                22_380_i32,
                // 데스크톱 앱이 심은 Claude Code 본문입니다.
                info(
                    "claude",
                    Some(
                        "/Users/alice/Library/Application Support/Claude/claude-code/2.1.334/0a42002829ef/claude.app/Contents/MacOS/claude",
                    ),
                    1_700_000_000,
                ),
            ),
            (
                501,
                info(
                    "claude",
                    Some("/Users/alice/.local/bin/claude"),
                    1_700_000_060,
                ),
            ),
        ];
        let heartbeat = build(
            "mac-b",
            "0.1.0",
            "macos",
            "aarch64",
            &procs,
            None,
            &capabilities(&[], true),
            now(),
        );
        assert_eq!(heartbeat.v, 1);
        assert_eq!(heartbeat.host, "mac-b");
        assert_eq!(heartbeat.ts, now());
        assert_eq!(heartbeat.agent_version, "0.1.0");
        assert_eq!(heartbeat.os.as_deref(), Some("macos"));
        assert_eq!(heartbeat.arch.as_deref(), Some("aarch64"));
        assert_eq!(heartbeat.capabilities.remote_actions.len(), 0);
        assert!(heartbeat.capabilities.tmux);
        assert_eq!(heartbeat.processes.len(), 2);

        // `proc_start`는 봉투와 같은 초 단위 문자열입니다(하트비트 안에서 직렬화).
        let json = serde_json::to_value(&heartbeat).expect("serializable");
        let desktop = &json["processes"][0];
        assert_eq!(desktop["pid"], 22_380);
        assert_eq!(desktop["proc_start"], "2023-11-14T22:13:20Z");
        assert_eq!(desktop["exe"], "claude-desktop");
        assert_eq!(desktop["session_id"], serde_json::Value::Null);
        assert_eq!(desktop["entrypoint"], serde_json::Value::Null);

        let cli = &json["processes"][1];
        assert_eq!(cli["pid"], 501);
        assert_eq!(cli["proc_start"], "2023-11-14T22:14:20Z");
        assert_eq!(cli["exe"], "claude");
    }

    #[test]
    fn adds_registry_fields_and_leaves_them_null_when_unknown() {
        let dir = tempfile::tempdir().expect("temp dir");
        let registry = Registry::open(dir.path());
        std::fs::write(
            dir.path().join("22380.json"),
            r#"{"pid": 22380, "sessionId": "caafa479-2eb5-46ea-a355-7cb7625fe2e2",
                "cwd": "/Users/alice/working/apps/project-a", "entrypoint": "claude-desktop",
                "name": "project-a 기능 정리", "status": "idle"}"#,
        )
        .expect("registry file");
        // pid 501의 파일은 깨져 있습니다. 그 프로세스의 필드만 `null`이 됩니다.
        std::fs::write(dir.path().join("501.json"), "{ nope").expect("broken");
        let procs = [
            (
                22_380,
                info("claude", Some("/Applications/Claude.app/x"), 0),
            ),
            (501, info("claude", None, 0)),
        ];

        let heartbeat = build(
            "mac-b",
            "0.1.0",
            "macos",
            "aarch64",
            &procs,
            Some(&registry),
            &capabilities(&[], false),
            now(),
        );
        assert!(!heartbeat.capabilities.tmux);
        let desktop = &heartbeat.processes[0];
        assert_eq!(
            desktop.session_id.as_deref(),
            Some("caafa479-2eb5-46ea-a355-7cb7625fe2e2")
        );
        assert_eq!(desktop.name.as_deref(), Some("project-a 기능 정리"));
        assert_eq!(desktop.registry_status.as_deref(), Some("idle"));
        assert_eq!(
            desktop.cwd.as_deref(),
            Some("/Users/alice/working/apps/project-a")
        );
        assert_eq!(desktop.entrypoint.as_deref(), Some("claude-desktop"));

        let broken = &heartbeat.processes[1];
        assert_eq!(broken.pid, 501);
        assert!(broken.session_id.is_none());
        assert!(broken.entrypoint.is_none());
        assert_eq!(broken.exe, "claude");
    }

    #[test]
    fn registry_can_be_turned_off() {
        let dir = tempfile::tempdir().expect("temp dir");
        let registry = Registry::open(dir.path());
        std::fs::write(
            dir.path().join("22380.json"),
            r#"{"pid": 22380, "sessionId": "s-1", "entrypoint": "claude-desktop"}"#,
        )
        .expect("registry file");
        let procs = [(22_380, info("claude", None, 0))];
        let on = build(
            "mac-b",
            "0.1.0",
            "macos",
            "aarch64",
            &procs,
            Some(&registry),
            &capabilities(&[], false),
            now(),
        );
        assert_eq!(on.processes[0].session_id.as_deref(), Some("s-1"));
        let off = build(
            "mac-b",
            "0.1.0",
            "macos",
            "aarch64",
            &procs,
            None,
            &capabilities(&[], false),
            now(),
        );
        assert!(off.processes[0].session_id.is_none());
        assert!(off.processes[0].entrypoint.is_none());
    }

    #[test]
    fn the_capabilities_are_sent_as_the_agent_resolved_them() {
        // M3: 허락한 원격 조작과 tmux 준비 상태가 그대로 허브에 전해집니다. 허브는 이
        // 목록을 보고 어떤 단추를 보일지, 어떤 요청을 받을지 정합니다.
        let heartbeat = build(
            "mac-b",
            "0.1.0",
            "macos",
            "aarch64",
            &[],
            None,
            &capabilities(&["kill", "resume"], true),
            now(),
        );
        let json = serde_json::to_value(&heartbeat).expect("serializable");
        assert_eq!(
            json["capabilities"],
            json!({"remote_actions": ["kill", "resume"], "tmux": true})
        );
        // kill만 허락한 기기입니다. tmux가 있어도 목록에 없으면 못 합니다.
        let heartbeat = build(
            "mac-c",
            "0.1.0",
            "macos",
            "aarch64",
            &[],
            None,
            &capabilities(&["kill"], true),
            now(),
        );
        assert_eq!(heartbeat.capabilities.remote_actions, ["kill"]);
        assert!(heartbeat.capabilities.tmux);
    }

    #[test]
    fn without_processes_the_list_is_empty() {
        let heartbeat = build(
            "mac-b",
            "0.1.0",
            "macos",
            "aarch64",
            &[],
            None,
            &capabilities(&[], false),
            now(),
        );
        assert!(heartbeat.processes.is_empty());
        let json = serde_json::to_value(&heartbeat).expect("serializable");
        assert_eq!(json["processes"], json!([]));
        assert_eq!(
            json["capabilities"],
            json!({"remote_actions": [], "tmux": false})
        );
        assert_eq!(json["ts"], NOW);
    }

    #[test]
    fn the_serialized_heartbeat_matches_the_wire_shape() {
        let procs = [(7, info("claude", None, 0))];
        let heartbeat = build(
            "mac-b",
            "0.1.0",
            "macos",
            "aarch64",
            &procs,
            None,
            &capabilities(&[], true),
            now(),
        );
        let json = serde_json::to_value(&heartbeat).expect("serializable");
        assert_eq!(
            json,
            json!({
                "v": 1,
                "host": "mac-b",
                "ts": NOW,
                "agent_version": "0.1.0",
                "os": "macos",
                "arch": "aarch64",
                "capabilities": {"remote_actions": [], "tmux": true},
                "processes": [{"pid": 7, "proc_start": "1970-01-01T00:00:00Z", "exe": "claude",
                               "session_id": null, "name": null, "registry_status": null,
                               "cwd": null, "entrypoint": null}]
            })
        );
    }

    #[test]
    fn arch_name_matches_std_env_consts_arch() {
        assert_eq!(arch_name(), std::env::consts::ARCH);
        assert!(!arch_name().is_empty());
    }

    #[test]
    fn wsl_is_recognised_from_the_kernel_name() {
        // 실제 WSL2 배포에서 본 커널 이름들입니다.
        for text in [
            "5.15.167.4-microsoft-standard-WSL2",
            "6.6.87.2-microsoft-standard-WSL2",
            "4.4.0-19041-Microsoft",
            "5.10.102.1-microsoft-standard-WSL2\n",
        ] {
            assert!(is_wsl(Some(text)), "{text:?}");
        }
        for text in [
            "6.8.0-45-generic",
            "5.15.0-1020-azure",
            "6.6.58+deb12-amd64",
            "",
        ] {
            assert!(!is_wsl(Some(text)), "{text:?}");
        }
        assert!(!is_wsl(None), "no kernel name is not WSL");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_os_name_on_macos_is_macos() {
        assert_eq!(os_name(), "macos");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_os_name_on_linux_is_linux_or_linux_wsl() {
        // 이 시험이 도는 기기가 WSL인지는 커널 이름으로 스스로 가립니다.
        let osrelease = std::fs::read_to_string(OS_RELEASE_FILE).ok();
        let expected = if is_wsl(osrelease.as_deref()) {
            WSL_OS
        } else {
            "linux"
        };
        assert_eq!(os_name(), expected);
    }

    #[test]
    fn tmux_is_detected_only_as_an_executable_on_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).expect("bin dir");
        let tmux = bin.join("tmux");
        std::fs::write(&tmux, "#!/bin/sh\n").expect("tmux stand-in");
        let plain = dir.path().join("plain");
        std::fs::create_dir_all(&plain).expect("plain dir");
        std::fs::write(plain.join("tmux"), "not executable").expect("file");
        let not_tmux = dir.path().join("other");
        std::fs::create_dir_all(&not_tmux).expect("other dir");
        std::fs::write(not_tmux.join("screen"), "#!/bin/sh\n").expect("file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmux, std::fs::Permissions::from_mode(0o755)).expect("chmod");
            std::fs::set_permissions(
                not_tmux.join("screen"),
                std::fs::Permissions::from_mode(0o755),
            )
            .expect("chmod");
        }

        assert!(!tmux_on_path(None), "no PATH means no tmux");
        assert!(
            !tmux_on_path(Some(OsStr::new(""))),
            "an empty PATH means no tmux"
        );
        assert!(!tmux_on_path(Some(plain.as_os_str())));
        assert!(
            !tmux_on_path(Some(not_tmux.as_os_str())),
            "another program is not tmux"
        );
        assert!(tmux_on_path(Some(bin.as_os_str())));
        assert!(tmux_on_path(Some(
            std::env::join_paths([plain.as_path(), bin.as_path()])
                .expect("join")
                .as_os_str()
        )));
    }
}
