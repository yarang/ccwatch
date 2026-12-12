//! 프로세스 정보: `proc_info(pid)`와 `claude` 프로세스 찾기.
//!
//! hook(`ccwatch hook`), 로컬 보기(`ccwatch ls`), 에이전트(`ccwatch agent`)가 같은
//! 규칙을 씁니다. 규칙을 복사하면 셋이 서로 다른 프로세스를 `claude`로 보게 되므로
//! 여기 한 곳에만 둡니다.
//!
//! - macOS: `proc_pidinfo(PROC_PIDTBSDINFO)` + `proc_pidpath`, 전수 열거는 `proc_listallpids`
//! - Linux: `/proc/<pid>/stat`(starttime ticks ÷ `sysconf(_SC_CLK_TCK)` + `/proc/stat`의
//!   `btime`)과 `/proc/<pid>/exe`·`/proc/<pid>/status`, 전수 열거는 `/proc/*`
//!
//! - [`proc_info`]: pid 하나의 정보(부모 pid, 시작 시각, 이름, 실행 파일 경로, uid)
//! - [`is_claude`]: Claude Code `claude` 프로세스 판정 규칙
//! - [`claude_exe`]: 하트비트의 `exe` 값(`claude-desktop` 또는 `claude`)
//! - [`claude_chain`]: 부모 사슬을 올라가 가장 가까운 `claude`와 그 위의 다음 `claude`를
//!   찾는 순수 함수입니다(조회를 주입받아 합성 사슬로 시험합니다)
//! - [`find_claude_process`]: hook 입장에서 부모 사슬의 가장 가까운 `claude`
//! - [`find_claude_chain`]: hook 입장에서 가장 가까운 `claude`와 **그 위의** 다음 `claude`
//!   (M9 2단계, 하위 실행의 부모 찾기)
//! - [`list_claude_processes`]: 에이전트 입장에서 기기의 모든 `claude` 프로세스
//!
//! 프로세스를 못 찾으면 `None`입니다. 호출자는 그것을 `claude_pid`·`proc_start`의
//! `null`로 바꿉니다.

#![deny(unsafe_op_in_unsafe_fn)]

use std::io;

/// hook에서 자기 `claude` 프로세스를 찾을 때 부모 사슬을 거슬러 올라가는 최대 단계 수입니다.
pub const MAX_PARENT_LEVELS: usize = 8;

/// 자기 `claude` 프로세스를 찾은 뒤 그 위에서 부모 `claude` 프로세스를 찾을 때
/// 추가로 거슬러 올라가는 최대 단계 수입니다(M9 2단계).
pub const MAX_SPAWN_LEVELS: usize = 16;

/// 프로세스 하나의 정보입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    /// 부모 pid입니다.
    pub ppid: i32,
    /// 프로세스 시작 시각(유닉스 초)입니다. pid 재사용을 가리는 데 씁니다.
    pub start_unix_secs: u64,
    /// 실행 파일 이름입니다. macOS는 `pbi_name`, Linux는 `comm`입니다.
    pub name: String,
    /// 실행 파일의 실제 경로입니다. 읽을 수 없으면 `None`입니다.
    pub path: Option<String>,
    /// 프로세스를 돌리는 사용자의 실제 uid입니다.
    ///
    /// 원격 kill은 이 값이 에이전트 자신의 uid와 같을 때만 그 프로세스에 시그널을
    /// 보냅니다(설계 §8.2). macOS는 `pbi_uid`, Linux는 `/proc/<pid>/status`의
    /// `Uid:` 첫 값입니다.
    pub uid: u32,
}

/// 경로의 마지막 이름 조각입니다.
fn base_name(path: &str) -> &str {
    match path.rsplit('/').next() {
        Some("") | None => path,
        Some(name) => name,
    }
}

/// 이 프로세스가 Claude Code의 `claude` 프로세스인지 알려 줍니다.
///
/// 셋 중 하나라도 맞으면 됩니다(작업 명세). 비교는 모두 대소문자를 구분합니다.
///
/// - 프로세스 이름이 정확히 `claude`입니다.
/// - 실행 파일 경로의 마지막 이름 조각이 정확히 `claude`입니다.
/// - 실행 파일 경로가 `…/claude/versions/<버전>`입니다(`is_native_install_path`).
///
/// 세 번째 규칙은 네이티브 설치용입니다. `~/.local/bin/claude`는
/// `~/.local/share/claude/versions/<버전>`의 심볼릭 링크라 본문은 버전 파일로
/// 실행되는데, 이때 커널의 프로세스 이름(`pbi_name`·`comm`)은 실행 파일 이름인
/// 버전(`2.1.325`)이고 `claude`는 `argv[0]`에만 있습니다. ccwatch는 `argv`를 읽지
/// 않으므로 앞의 두 규칙으로는 받을 수 없습니다.
///
/// 경로를 소문자로 바꾸거나 `/claude.app/`이 있는지로 가리면 안 됩니다. 그러면 Claude
/// 데스크톱 앱(`/Applications/Claude.app/Contents/MacOS/Claude`)과 그 Helper들까지
/// `claude`가 되어, 실제 배포에서 기기마다 하트비트에 36~39개가 올라왔습니다.
/// 데스크톱 앱이 심은 Claude Code 본문은 경로의 마지막 조각이 `claude`라 이 규칙으로
/// 받아집니다([`claude_exe`] 참고).
pub fn is_claude(info: &ProcInfo) -> bool {
    if info.name == "claude" {
        return true;
    }
    info.path
        .as_deref()
        .is_some_and(|path| base_name(path) == "claude" || is_native_install_path(path))
}

/// 네이티브 설치 본문의 경로인지 알려 줍니다: `…/claude/versions/<버전>`.
///
/// 부모 디렉터리가 `/claude/versions`로 끝나고 마지막 이름 조각이 버전 문자열이어야
/// 합니다. 비교는 대소문자를 구분합니다.
fn is_native_install_path(path: &str) -> bool {
    let path = strip_deleted_mark(path);
    match path.rsplit_once('/') {
        Some((parent, name)) => parent.ends_with("/claude/versions") && is_version_string(name),
        None => false,
    }
}

/// 버전 문자열인지 알려 줍니다: `2`, `2.1.325`, `2.2.0-beta.1`, `2.2.0+build.1`.
///
/// 점으로 이어 붙인 ASCII 숫자 묶음이 하나 이상 있고, 그 뒤에 선택으로 `-`나 `+`와
/// `[A-Za-z0-9.-]` 한 글자 이상이 옵니다.
fn is_version_string(text: &str) -> bool {
    let digit_groups = |part: &str| {
        part.split('.')
            .all(|group| !group.is_empty() && group.bytes().all(|byte| byte.is_ascii_digit()))
    };
    match text.split_once(['-', '+']) {
        None => digit_groups(text),
        // `-`·`+` 뒤가 비어 있으면 버전이 아닙니다.
        Some((_, "")) => false,
        Some((core, suffix)) => {
            digit_groups(core)
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
        }
    }
}

/// 실행 파일 경로를 보고 하트비트의 `exe` 값을 정합니다(설계 §5.2).
///
/// 경로에 `/claude.app/Contents/MacOS/claude`가 있으면 `claude-desktop`, 아니면
/// `claude`입니다. 비교는 대소문자를 구분합니다. 이 조각은 데스크톱 앱이 심은 Claude
/// Code 본문의 경로
/// `~/Library/Application Support/Claude/claude-code/<버전>/<해시>/claude.app/Contents/MacOS/claude`에서
/// 온 것입니다. 데스크톱 앱 본체(`/Applications/Claude.app/Contents/MacOS/Claude`)는
/// 대문자 `C`라 걸리지 않습니다.
pub fn claude_exe(path: Option<&str>) -> &'static str {
    let desktop = path.is_some_and(|path| path.contains("/claude.app/Contents/MacOS/claude"));
    if desktop { "claude-desktop" } else { "claude" }
}

/// 부모 사슬에서 찾은 `claude` 프로세스입니다([`claude_chain`]의 결과).
///
/// hook은 `own`으로 봉투의 `claude_pid`·`proc_start`를, `parent`로
/// `parent_claude_pid`·`parent_proc_start`를 채웁니다(M9 2단계). 허브는 그 둘로
/// "어느 세션이 이 세션을 띄웠는가"를 같은 기기 안에서 찾습니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeChain {
    /// 이 hook을 실행하게 한 가장 가까운 `claude` 프로세스와 그 pid입니다.
    pub own: (i32, ProcInfo),
    /// `own`에서 더 올라가 다음으로 만난 `claude` 프로세스와 그 pid입니다. 없으면
    /// `None`입니다(대화형 세션을 사용자가 직접 시작한 경우, 사슬이 그 앞에서
    /// 끊긴 경우, 상한 단계 안에 없는 경우).
    pub parent: Option<(i32, ProcInfo)>,
}

/// `start`에서 [`MAX_PARENT_LEVELS`]단계까지 올라가 처음 만난 `claude` 프로세스를 찾습니다.
fn find_own(
    start: i32,
    lookup: &mut impl FnMut(i32) -> Option<ProcInfo>,
) -> Option<(i32, ProcInfo)> {
    let mut pid = start;
    for _ in 0..MAX_PARENT_LEVELS {
        let info = lookup(pid)?;
        let ppid = info.ppid;
        if is_claude(&info) {
            return Some((pid, info));
        }
        if ppid <= 1 || ppid == pid {
            break;
        }
        pid = ppid;
    }
    None
}

/// `start`에서 부모 사슬을 올라가 `claude` 프로세스를 찾습니다.
///
/// 먼저 [`MAX_PARENT_LEVELS`]단계까지 올라가 처음 만난 `claude`를 `own`으로 찾고
/// (`own`이 없으면 `None`), 찾았으면 `own`의 부모에서 시작해 별도 상한
/// [`MAX_SPAWN_LEVELS`]단계까지 더 올라가 다음으로 만난 `claude`를 `parent`로
/// 돌려줍니다. 자기 `claude` 찾기 상한은 M0 그대로이고, 래퍼·스크립트·셸이 여러 겹
/// 낀 하위 실행(`hook → sh → claude -p → env → wrapper → runner → zsh → claude`)도
/// 부모를 놓치지 않게 그 위 걷기만 넉넉히 잡습니다.
///
/// - `lookup`은 pid로 프로세스를 읽습니다. 운영은 [`proc_info`]이고 시험은 합성
///   사슬을 넣습니다. 사슬 도중에 읽을 수 없는 프로세스가 있으면 거기서 멈춥니다
///   (`own`을 찾기 전이면 `None`, `own`을 찾은 뒤면 `parent: None` — 건너뛰고 더
///   올라가지 않습니다. 그 위의 프로세스가 실제로 조상인지 알 수 없기 때문입니다).
/// - 부모 pid가 1 이하이거나(`launchd`·`systemd`, 고아가 된 프로세스) 자기 자신
///   또는 `own`으로 되돌아가면 거기서 멈춥니다. 그 밖의 순환(A → B → A)은 단계
///   상한이 끝냅니다.
///
/// [`find_claude_process`]·[`find_claude_chain`]이 같은 `own` 규칙을 씁니다.
pub fn claude_chain(
    start: i32,
    mut lookup: impl FnMut(i32) -> Option<ProcInfo>,
) -> Option<ClaudeChain> {
    let own = find_own(start, &mut lookup)?;
    let mut pid = own.1.ppid;
    let mut parent = None;
    if pid > 1 && pid != own.0 {
        for _ in 0..MAX_SPAWN_LEVELS {
            let Some(info) = lookup(pid) else {
                break;
            };
            let ppid = info.ppid;
            if is_claude(&info) {
                parent = Some((pid, info));
                break;
            }
            if ppid <= 1 || ppid == pid || ppid == own.0 {
                break;
            }
            pid = ppid;
        }
    }
    Some(ClaudeChain { own, parent })
}

/// 이 hook을 실행하게 한 가장 가까운 `claude` 프로세스를 찾습니다.
///
/// 부모 프로세스에서 시작해 [`MAX_PARENT_LEVELS`]단계까지 올라가며 처음 만난
/// `claude` 프로세스와 그 정보를 돌려줍니다([`claude_chain`]의 `own`과 같은 규칙).
/// 없으면 `None`입니다.
///
/// 동작은 M0부터 그대로입니다. 부모 `claude`까지 찾는 hook은 [`find_claude_chain`]을
/// 씁니다.
pub fn find_claude_process() -> Option<(i32, ProcInfo)> {
    // SAFETY: `getppid`는 인자가 없고 전제 조건도 없습니다.
    let parent = unsafe { libc::getppid() };
    find_own(parent, &mut proc_info)
}

/// 이 hook을 실행하게 한 가장 가까운 `claude` 프로세스와 그 위의 다음 `claude`
/// 프로세스를 찾습니다(M9 2단계).
///
/// [`claude_chain`]을 hook의 부모 프로세스에서 시작해 돌립니다. 부모 `claude`는
/// "이 세션을 띄운 세션"의 프로세스입니다(예: 다른 Claude Code 세션의 Bash 도구가
/// `claude -p`를 실행한 경우). 가장 가까운 `claude`가 없으면 `None`입니다.
pub fn find_claude_chain() -> Option<ClaudeChain> {
    // SAFETY: `getppid`는 인자가 없고 전제 조건도 없습니다.
    let parent = unsafe { libc::getppid() };
    claude_chain(parent, proc_info)
}

/// 기기에 살아 있는 모든 `claude` 프로세스를 `(pid, 정보)` 목록으로 돌려줍니다.
///
/// 에이전트가 하트비트마다 부릅니다. 도중에 끝난 프로세스는 빠지고, 도중에 시작된
/// 프로세스는 다음 하트비트에 잡힙니다.
pub fn list_claude_processes() -> io::Result<Vec<(i32, ProcInfo)>> {
    let mut found = Vec::new();
    for pid in list_pids()? {
        if let Some(info) = proc_info(pid)
            && is_claude(&info)
        {
            found.push((pid, info));
        }
    }
    Ok(found)
}

#[cfg(target_os = "macos")]
mod platform {
    use super::ProcInfo;
    use std::io;
    use std::mem::size_of;

    /// NUL로 끝나는 고정 길이 C 문자 배열을 `&str`로 읽습니다.
    fn c_string(bytes: &[libc::c_char]) -> Option<&str> {
        // SAFETY: `c_char`와 `u8`은 크기·정렬이 같은 1바이트 정수이고 `bytes`는
        // 호출 동안 유효합니다.
        let raw = unsafe { std::slice::from_raw_parts(bytes.as_ptr().cast::<u8>(), bytes.len()) };
        let end = raw.iter().position(|&byte| byte == 0).unwrap_or(raw.len());
        let text = std::str::from_utf8(&raw[..end]).ok()?;
        (!text.is_empty()).then_some(text)
    }

    /// 실행 파일의 실제 경로입니다. 다른 사용자의 프로세스처럼 읽을 수 없으면 `None`입니다.
    fn executable_path(pid: i32) -> Option<String> {
        let mut buffer = [0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: `buffer`는 유효한 쓰기 가능 영역이고 크기도 그대로 넘깁니다.
        let len = unsafe {
            libc::proc_pidpath(
                pid,
                buffer.as_mut_ptr().cast::<libc::c_void>(),
                buffer.len() as u32,
            )
        };
        if len <= 0 {
            return None;
        }
        let end = usize::try_from(len).ok()?;
        Some(String::from_utf8_lossy(&buffer[..end]).into_owned())
    }

    /// `proc_bsdinfo`를 [`ProcInfo`]로 바꿉니다.
    ///
    /// 이미 끝난 좀비(`SZOMB`)이거나 이름이 비어 있으면 살아 있는 프로세스가 아니므로
    /// `None`입니다.
    pub(super) fn from_bsdinfo(
        info: &libc::proc_bsdinfo,
        path: impl FnOnce() -> Option<String>,
    ) -> Option<ProcInfo> {
        if info.pbi_status == libc::SZOMB {
            return None;
        }
        let name = c_string(&info.pbi_name).or_else(|| c_string(&info.pbi_comm))?;
        Some(ProcInfo {
            ppid: i32::try_from(info.pbi_ppid).ok()?,
            start_unix_secs: info.pbi_start_tvsec,
            name: name.to_owned(),
            path: path(),
            // `pbi_uid`는 실제 uid입니다. 다른 사용자의 프로세스도 이 값은 읽힙니다.
            uid: info.pbi_uid,
        })
    }

    /// `proc_pidinfo(PROC_PIDTBSDINFO)`와 `proc_pidpath`로 프로세스를 읽습니다.
    ///
    /// 프로세스가 없으면 `proc_pidinfo`가 0을 돌려줍니다(`ESRCH`). 이미 끝난
    /// 좀비(`SZOMB`)도 살아 있지 않으므로 `None`입니다.
    pub fn proc_info(pid: i32) -> Option<ProcInfo> {
        if pid <= 0 {
            return None;
        }
        let size = i32::try_from(size_of::<libc::proc_bsdinfo>()).ok()?;
        // SAFETY: `proc_bsdinfo`는 정수만 든 C 구조체라 0이 유효한 비트 패턴입니다.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        // SAFETY: `info`는 `size`바이트 짜리 유효한 버퍼이고 flavor·버퍼 크기가 맞습니다.
        let filled = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdinfo).cast::<libc::c_void>(),
                size,
            )
        };
        if filled != size {
            return None;
        }
        from_bsdinfo(&info, || executable_path(pid))
    }

    /// 버퍼가 가득 찼다고 보는 횟수의 상한입니다. 그 전에 성공하지 못하면 오류입니다.
    const MAX_GROWTH_ROUNDS: usize = 6;

    /// 기기의 모든 pid를 돌려줍니다(`proc_listallpids`).
    ///
    /// `proc_listallpids`의 돌려값은 SDK 머리글마다 pid **개수**로 적혀 있고 실제로는
    /// 바이트 수인 경우가 있어서, 둘 중 어느 쪽이어도 같은 결과가 나게끔 씁니다.
    ///
    /// 1. 빈 버퍼로 물어 필요한 크기를 추정한 뒤, 어느 해석에도 모자라지 않게 넉넉히
    ///    잡습니다(최소 1024칸).
    /// 2. 돌려값을 개수로 보고 그만큼만 가져옵니다. 돌려값이 바이트 수였다면 실제 pid
    ///    뒤에 영으로 초기화된 칸이 이어지고, 호출자의 `pid > 0` 걸러내기로 빠집니다.
    /// 3. 돌려값이 버퍼 칸 수를 넘으면(= 개수 해석에서 버퍼가 모자라면) 버퍼를 두 배로
    ///    늘려 다시 묻습니다.
    pub fn list_pids() -> io::Result<Vec<i32>> {
        let mut slots = 0usize;
        for _ in 0..MAX_GROWTH_ROUNDS {
            if slots == 0 {
                // SAFETY: 버퍼 없이 크기 0으로 부르면 필요한 크기만 물어습니다.
                let estimate = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
                if estimate < 0 {
                    return Err(io::Error::last_os_error());
                }
                let estimate = usize::try_from(estimate).unwrap_or(0);
                slots = (estimate / size_of::<libc::pid_t>() + 256).max(1024);
            }
            let mut buffer = vec![0 as libc::pid_t; slots];
            let bytes = i32::try_from(buffer.len() * size_of::<libc::pid_t>())
                .map_err(|_| io::Error::other("pid buffer is too large"))?;
            // SAFETY: `buffer`는 `bytes`바이트 짜리 유효한 쓰기 가능 영역입니다.
            let filled = unsafe { libc::proc_listallpids(buffer.as_mut_ptr().cast(), bytes) };
            if filled < 0 {
                return Err(io::Error::last_os_error());
            }
            match usize::try_from(filled) {
                Ok(count) if count < buffer.len() => {
                    // 돌려값이 바이트 수였다면 실제 pid 뒤에 영인 칸이 이어집니다.
                    buffer.retain(|pid| *pid > 0);
                    return Ok(buffer);
                }
                _ => slots = slots.saturating_mul(2),
            }
        }
        Err(io::Error::other("the process table keeps growing"))
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::ProcInfo;
    use super::parse_btime;
    use super::parse_proc_stat;
    use super::parse_uid;
    use std::io;
    use std::sync::LazyLock;

    /// 부팅 시각(유닉스 초)입니다. 부팅 중에는 바뀌지 않으므로 한 번만 읽습니다.
    static BOOT_TIME: LazyLock<Option<u64>> = LazyLock::new(|| {
        std::fs::read_to_string("/proc/stat")
            .ok()
            .and_then(|text| parse_btime(&text))
    });

    /// `sysconf`에 넘기는 `_SC_CLK_TCK`의 값입니다.
    ///
    /// glibc와 musl에서 모두 2입니다. `libc` 크레이트 0.2.191에는 이 상수가
    /// Linux gnu/musl용으로 정의되어 있지 않아서 직접 둡니다.
    const SC_CLK_TCK: libc::c_int = 2;

    /// 초당 clock tick 수(`sysconf(_SC_CLK_TCK)`)입니다.
    fn clock_ticks() -> Option<u64> {
        // SAFETY: `sysconf`는 이름 인자 하나만 받고 전제 조건이 없습니다.
        let ticks = unsafe { libc::sysconf(SC_CLK_TCK) };
        u64::try_from(ticks).ok().filter(|ticks| *ticks > 0)
    }

    /// `/proc/<pid>/stat`·`/proc/<pid>/exe`·`/proc/<pid>/status`로 프로세스를 읽습니다.
    ///
    /// 프로세스가 없거나 상태가 `Z`(좀비)·`X`·`x`(사망)이면 `None`입니다.
    pub fn proc_info(pid: i32) -> Option<ProcInfo> {
        if pid <= 0 {
            return None;
        }
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let (ppid, name, starttime_ticks) = parse_proc_stat(&stat)?;
        let start_unix_secs = (*BOOT_TIME)? + starttime_ticks / clock_ticks()?;
        let path = std::fs::read_link(format!("/proc/{pid}/exe"))
            .ok()
            .map(|path| path.to_string_lossy().into_owned());
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        Some(ProcInfo {
            ppid,
            start_unix_secs,
            name,
            path,
            uid: parse_uid(&status)?,
        })
    }

    /// 기기의 모든 pid를 돌려냅니다(`/proc`의 숫자 이름 디렉터리).
    ///
    /// 이 분기는 Linux 전용이라 macOS에서는 컴파일되지 않습니다. WSL2 기기를
    /// 붙일 때(M4) 처음 빌드됩니다.
    pub fn list_pids() -> io::Result<Vec<i32>> {
        let mut pids = Vec::new();
        for entry in std::fs::read_dir("/proc")? {
            let entry = match entry {
                Ok(entry) => entry,
                // 열거 사이에 사라진 항목은 그냥 건너뜁니다.
                Err(_) => continue,
            };
            let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
            let Some(pid) = super::pid_dir_name(&entry.file_name(), is_dir) else {
                continue;
            };
            pids.push(pid);
        }
        Ok(pids)
    }
}

/// `/proc` 항목의 이름이 pid 디렉터리의 것인지 알려 줍니다. 맞으면 그 pid입니다.
///
/// pid 디렉터리는 이름이 숫자로만 된 디렉터리입니다(`/proc/1`, `/proc/4242`).
/// Linux 전용 `list_pids`가 쓰지만, macOS에서도 컴파일되고 시험되도록 바깥에
/// 둡니다.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn pid_dir_name(name: &std::ffi::OsStr, is_dir: bool) -> Option<i32> {
    if !is_dir {
        return None;
    }
    let name = name.to_str()?;
    if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    name.parse().ok()
}

/// 지원하지 않는 플랫폼에서는 프로세스를 알 수 없습니다.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod platform {
    use super::ProcInfo;
    use std::io;

    pub fn proc_info(_pid: i32) -> Option<ProcInfo> {
        None
    }

    pub fn list_pids() -> io::Result<Vec<i32>> {
        Ok(Vec::new())
    }
}

pub use platform::list_pids;
pub use platform::proc_info;

/// 이 프로세스 자신의 실제 uid입니다.
///
/// 원격 kill이 "같은 사용자인가"를 가릴 때 씁니다. 이 함수는 `getuid`가 항상
/// 성공하는 플랫폼(macOS·Linux)에서만 의미가 있습니다.
pub fn own_uid() -> u32 {
    // SAFETY: `getuid`는 인자가 없고 전제 조건도 없으며 실패하지 않습니다.
    unsafe { libc::getuid() }
}

/// `/proc/<pid>/stat` 한 줄에서 (ppid, comm, starttime ticks)를 읽습니다.
///
/// `comm`은 공백과 괄호를 가질 수 있으므로 **마지막** `)` 뒤부터 셉니다.
/// `)` 뒤의 토큰은 `state ppid pgrp … starttime …` 순서입니다.
/// 상태가 `Z`(좀비) 또는 `X`·`x`(사망)이면 이미 끝난 프로세스이므로 `None`입니다.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_proc_stat(line: &str) -> Option<(i32, String, u64)> {
    let open = line.find('(')?;
    let close = line.rfind(')')?;
    if close < open {
        return None;
    }
    let name = line.get(open + 1..close)?.to_owned();
    let after: Vec<&str> = line.get(close + 1..)?.split_whitespace().collect();
    // `)` 바로 뒤가 3번째 필드(`state`)입니다. 4번은 `ppid`(after[1]), 22번은 `starttime`(after[19])입니다.
    let state = *after.first()?;
    if matches!(state, "Z" | "X" | "x") {
        return None;
    }
    let ppid = after.get(1)?.parse().ok()?;
    let starttime = after.get(19)?.parse().ok()?;
    Some((ppid, name, starttime))
}

/// `/proc/stat` 내용에서 `btime`(부팅 시각, 유닉스 초)을 읽습니다.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_btime(stat: &str) -> Option<u64> {
    let line = stat.lines().find(|line| line.starts_with("btime "))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// `/proc/<pid>/status` 내용에서 실제 uid를 읽습니다.
///
/// `Uid:` 줄은 `Uid:\t1000\t1000\t1000\t1000` 꼴입니다(실제·유효·저장·파일 시스템
/// uid 순). 원격 kill은 프로세스를 **누가** 돌리는지가 궁금하므로 첫 값(실제 uid)을
/// 씁니다. 줄이 없거나 숫자가 아니면 `None`입니다. Linux 전용 코드가 쓰지만
/// macOS에서도 컴파일되고 시험되도록 바깥에 둡니다.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_uid(status: &str) -> Option<u32> {
    let line = status.lines().find(|line| line.starts_with("Uid:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// Linux 의 `/proc/<pid>/exe` 가 지워진 파일을 가리킬 때 커널이 경로 뒤에 붙이는
/// 글자입니다.
const DELETED_MARK: &str = " (deleted)";

/// Linux 가 지워진 실행 파일의 경로 뒤에 붙인 ` (deleted)` 를 뗍니다(M4 §4).
///
/// Claude Code 가 올라오면서 옛 버전 파일을 지우면, 그 버전으로 돌던 세션의
/// `/proc/<pid>/exe` 는 `…/claude/versions/2.1.335 (deleted)` 로 보입니다. 살아
/// 있는 Claude Code 프로세스라서 경로 규칙([`is_native_install_path`])으로
/// 받아야 합니다. 알아보지 못하면 하트비트에서 빠지고, 허브는 그 세션들을 죽은
/// 것으로 표시합니다. macOS 에는 이 꼬리가 없습니다.
fn strip_deleted_mark(path: &str) -> &str {
    path.strip_suffix(DELETED_MARK).unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(name: &str, path: Option<&str>) -> ProcInfo {
        ProcInfo {
            ppid: 1,
            start_unix_secs: 0,
            name: name.to_owned(),
            path: path.map(str::to_owned),
            uid: 501,
        }
    }

    /// 데스크톱 앱이 심은 Claude Code 본문의 경로입니다.
    const DESKTOP_CLAUDE: &str = "/Users/alice/Library/Application Support/Claude/claude-code/2.1.334/0a42002829ef/claude.app/Contents/MacOS/claude";

    #[test]
    fn recognises_claude_processes_by_name() {
        for candidate in [
            // 이름이 `claude`면 충분합니다. 다른 사용자의 프로세스는 경로를 읽을 수 없습니다.
            info("claude", None),
            // 이름이 `claude`면 경로가 무엇이든 받습니다.
            info(
                "claude",
                Some("/Users/alice/.local/share/claude/versions/2.1.335"),
            ),
            info("claude", Some("/Users/alice/.local/bin/claude")),
            // 데스크톱 앱이 심은 Claude Code 본문입니다.
            info("claude", Some(DESKTOP_CLAUDE)),
        ] {
            assert!(is_claude(&candidate), "{candidate:?}");
        }
    }

    #[test]
    fn recognises_claude_processes_by_executable_path() {
        // 이름이 `claude`가 아니어도 실행 파일의 마지막 이름 조각이 정확히 `claude`면
        // 받습니다.
        for candidate in [
            info("x", Some("/Users/alice/.local/bin/claude")),
            info("x", Some("claude")),
            info("x", Some(DESKTOP_CLAUDE)),
        ] {
            assert!(is_claude(&candidate), "{candidate:?}");
        }
    }

    #[test]
    fn recognises_native_install_whose_process_name_is_the_version() {
        // 네이티브 설치 본문(`~/.local/bin/claude`가 가리키는 파일)은 이름도 버전이고
        // 경로의 마지막 조각도 버전이라 이름 규칙과 `claude` 경로 규칙에는 걸리지
        // 않습니다. 부모 디렉터리 `…/claude/versions`로 받습니다.
        for candidate in [
            // 실제 Mac에서 측정한 모양입니다.
            info(
                "2.1.325",
                Some("/Users/alice/.local/share/claude/versions/2.1.325"),
            ),
            info(
                "2.2.0-beta.1",
                Some("/home/bob/.local/share/claude/versions/2.2.0-beta.1"),
            ),
        ] {
            assert!(is_claude(&candidate), "{candidate:?}");
        }
    }

    #[test]
    fn linux_native_install_paths_are_recognised() {
        // Linux(WSL2)에서 `~/.local/bin/claude` 는 버전 파일의 심볼릭 링크입니다.
        // `/proc/<pid>/exe` 는 실제 경로를 보여 주고, `comm` 는 실행 파일 이름인
        // 버전입니다(M4 §4). 두 번째 글자가 긴 홈 경로여도 같은 규칙입니다.
        for candidate in [
            info(
                "2.1.335",
                Some("/home/alice/.local/share/claude/versions/2.1.335"),
            ),
            info(
                "2.2.0-beta.1",
                Some("/home/bob/.local/share/claude/versions/2.2.0-beta.1"),
            ),
            info(
                "2.1.329",
                Some("/root/.local/share/claude/versions/2.1.329"),
            ),
        ] {
            assert!(is_claude(&candidate), "{candidate:?}");
            assert_eq!(claude_exe(candidate.path.as_deref()), "claude");
        }
    }

    #[test]
    fn a_deleted_native_binary_is_still_a_claude_process_on_linux() {
        for candidate in [
            info(
                "2.1.335",
                Some("/home/bob/.local/share/claude/versions/2.1.335 (deleted)"),
            ),
            info(
                "2.2.0-beta.1",
                Some("/home/bob/.local/share/claude/versions/2.2.0-beta.1 (deleted)"),
            ),
        ] {
            assert!(is_claude(&candidate), "{candidate:?}");
        }
        // 꼬리만으로 claude 가 되지는 않습니다. 앞 부분이 네이티브 설치 경로여야 합니다.
        for candidate in [
            info(
                "notes.txt",
                Some("/home/bob/.local/share/claude/versions/notes.txt (deleted)"),
            ),
            info("2.1.335", Some("/opt/other/versions/2.1.335 (deleted)")),
            info(
                "2.1.335",
                Some("/home/bob/claude/versions/2.1.335/extra (deleted)"),
            ),
            info(
                "2.1.335",
                Some("/home/bob/.local/share/claude/versions/2.1.335x (deleted)"),
            ),
        ] {
            assert!(!is_claude(&candidate), "{candidate:?}");
        }
        // macOS 등에서는 꼬리가 없는 경로가 그대로입니다.
        assert_eq!(
            strip_deleted_mark("/Users/alice/.local/share/claude/versions/2.1.335"),
            "/Users/alice/.local/share/claude/versions/2.1.335"
        );
    }

    #[test]
    fn rejects_lookalikes_of_the_native_install_path() {
        for candidate in [
            // `claude/versions` 안이지만 버전 문자열이 아닙니다.
            info(
                "notes.txt",
                Some("/Users/alice/.local/share/claude/versions/notes.txt"),
            ),
            // 부모 디렉터리가 `claude/versions`로 끝나지 않습니다.
            info("2.1.325", Some("/opt/other/versions/2.1.325")),
            // 버전 파일보다 한 단계 더 안에 있습니다.
            info("extra", Some("/Users/alice/claude/versions/2.1.325/extra")),
            // 부모 디렉터리 비교도 대소문자를 구분합니다.
            info(
                "2.1.325",
                Some("/Users/alice/.local/share/Claude/versions/2.1.325"),
            ),
        ] {
            assert!(!is_claude(&candidate), "{candidate:?}");
        }
    }

    #[test]
    fn rejects_other_processes() {
        for candidate in [
            info("node", Some("/usr/local/bin/node")),
            info("ccwatch", Some("/bin/ccwatch")),
            info("zsh", None),
            info("", None),
            info("x", Some("/opt/claude-code/bin/cli")),
            info("x", Some("/opt/claude.app")),
            // 이름이 `claude`로 시작해도 정확히 `claude`는 아닙니다.
            info("claude-zai", Some("/opt/homebrew/bin/claude-zai")),
        ] {
            assert!(!is_claude(&candidate), "{candidate:?}");
        }
    }

    #[test]
    fn rejects_the_claude_desktop_app_and_its_helpers() {
        // Claude 데스크톱 앱 본체와 Helper들입니다. 경로를 소문자로 바꿔 `/claude.app/`을
        // 찾던 옛 규칙이 이들을 받아서 기기마다 36~39개가 올라왔습니다.
        for candidate in [
            info(
                "Claude",
                Some("/Applications/Claude.app/Contents/MacOS/Claude"),
            ),
            info(
                "Claude Helper",
                Some(
                    "/Applications/Claude.app/Contents/Frameworks/Claude Helper.app/Contents/MacOS/Claude Helper",
                ),
            ),
            info(
                "Claude Helper (Renderer)",
                Some(
                    "/Applications/Claude.app/Contents/Frameworks/Claude Helper (Renderer).app/Contents/MacOS/Claude Helper (Renderer)",
                ),
            ),
            info(
                "Claude Helper (GPU)",
                Some(
                    "/Applications/Claude.app/Contents/Frameworks/Claude Helper (GPU).app/Contents/MacOS/Claude Helper (GPU)",
                ),
            ),
        ] {
            assert!(!is_claude(&candidate), "{candidate:?}");
        }
    }

    #[test]
    fn exe_is_desktop_only_for_the_binary_embedded_by_the_desktop_app() {
        assert_eq!(claude_exe(Some(DESKTOP_CLAUDE)), "claude-desktop");
        for path in [
            "/Users/alice/.local/share/claude/versions/2.1.335",
            "/Users/alice/.local/bin/claude",
            "/usr/local/bin/claude",
            // 대소문자를 구분합니다. 데스크톱 앱 본체는 Claude Code가 아닙니다.
            "/Applications/Claude.app/Contents/MacOS/Claude",
            // `/claude.app/` 하나로는 데스크톱이 아닙니다.
            "/apps/claude.app/x/Helper",
        ] {
            assert_eq!(claude_exe(Some(path)), "claude", "{path}");
        }
        assert_eq!(claude_exe(None), "claude");
    }

    #[test]
    fn version_strings_are_digit_groups_with_an_optional_suffix() {
        for text in [
            "2",
            "2.1",
            "2.1.325",
            "2.2.0-beta.1",
            "2.2.0+build.1",
            "2.2.0-rc-1",
        ] {
            assert!(is_version_string(text), "{text:?}");
        }
        for text in [
            "",
            "2.",
            ".2",
            "2..3",
            "v2.1.325",
            "notes.txt",
            "２.１.３",
            // `-`·`+` 뒤가 비어 있습니다.
            "2.1.325-",
            "2.1.325+",
            // `-`·`+` 뒤에는 `[A-Za-z0-9.-]`만 올 수 있습니다.
            "2.2.0-beta+1",
            "2.2.0-beta_1",
            "2.2.0-beta 1",
        ] {
            assert!(!is_version_string(text), "{text:?}");
        }
    }

    #[test]
    fn pid_directory_names_are_numeric_directories() {
        use std::ffi::OsStr;
        assert_eq!(pid_dir_name(OsStr::new("1"), true), Some(1));
        assert_eq!(pid_dir_name(OsStr::new("4242"), true), Some(4242));
        // `/proc`의 다른 항목들입니다(`stat`, `cpuinfo`, `sys`, `self`).
        for name in [
            "stat", "cpuinfo", "sys", "self", "", "12a", "-5", " 1", "tty",
        ] {
            assert_eq!(pid_dir_name(OsStr::new(name), true), None, "{name:?}");
        }
        // 같은 숫자 이름이라도 디렉터리가 아니면 아닙니다.
        assert_eq!(pid_dir_name(OsStr::new("4242"), false), None);
        // pid 범위를 넘는 숫자는 버립니다.
        assert_eq!(pid_dir_name(OsStr::new("99999999999"), true), None);
    }

    #[test]
    fn proc_info_of_this_process_is_consistent() {
        let pid = i32::try_from(std::process::id()).expect("pid fits in i32");
        let me = proc_info(pid).expect("the running process is readable");
        // SAFETY: `getppid`에는 전제 조건이 없습니다.
        let ppid = unsafe { libc::getppid() };
        assert_eq!(me.ppid, ppid);
        assert!(me.start_unix_secs > 1_500_000_000, "{me:?}");
        assert!(me.start_unix_secs < 4_100_000_000, "{me:?}");
        assert!(!me.name.is_empty());
        // 이 프로세스는 지금 이 시험을 돌리는 사용자의 것입니다.
        assert_eq!(me.uid, own_uid(), "{me:?}");
    }

    #[test]
    fn proc_info_names_a_uid_for_every_process_it_can_read() {
        // 읽히는 프로세스는 모두 uid를 가집니다. uid를 모르는 프로세스는 `None`이라
        // 원격 kill이 "pid not running"으로 거절하므로, uid 없이 시그널을 보내는 일은
        // 생기지 않습니다.
        //
        // 다른 사용자의 프로세스까지 읽을 수 있는지는 실행 환경에 달려 있습니다. 이
        // 시험을 샌드박스에서 돌리면 다른 사용자의 프로세스는 `proc_pidinfo`가 거절하여
        // 전부 `None`입니다. 그래서 다른 사용자 프로세스의 uid는 개수만 적어 둡니다.
        // "다른 사용자" 거절 자체는 에이전트가 `ProcInfo`를 받아 시험합니다
        // (`ccwatch-agent`의 `actions` 시험).
        let mine = own_uid();
        let mut readable = 0_usize;
        let mut others = 0_usize;
        for pid in list_pids().expect("the process table is readable") {
            let Some(info) = proc_info(pid) else {
                continue;
            };
            readable += 1;
            if info.uid != mine {
                others += 1;
            }
        }
        eprintln!("proc listing: {readable} processes are readable, {others} of other users");
        assert!(readable > 0);
        // 이 시험 프로세스 자신은 늘 읽히고, 내 uid입니다.
        let me_pid = i32::try_from(std::process::id()).expect("pid fits in i32");
        assert_eq!(proc_info(me_pid).expect("readable").uid, mine);
    }

    #[test]
    fn proc_info_of_missing_process_is_none() {
        for pid in [0, -1, i32::MAX - 1, i32::MAX] {
            assert_eq!(proc_info(pid), None, "pid {pid}");
        }
    }

    #[test]
    fn parent_chain_walk_returns_only_claude_processes() {
        // 실행 환경에 따라 부모 사슬에 claude가 있을 수도 있으니 모양만 확인합니다.
        if let Some((pid, info)) = find_claude_process() {
            assert!(is_claude(&info));
            assert_eq!(proc_info(pid).as_ref(), Some(&info));
        }
        // 가장 가까운 `claude`는 두 함수가 같은 프로세스를 가리킵니다. 사슬이 도중에
        // 바뀌지 않는 한 같은 걷기에서 나옵니다.
        let chain = find_claude_chain();
        assert_eq!(
            chain.as_ref().map(|chain| chain.own.clone()),
            find_claude_process()
        );
        if let Some((pid, info)) = chain.and_then(|chain| chain.parent) {
            assert!(is_claude(&info));
            assert_eq!(proc_info(pid).as_ref(), Some(&info));
        }
    }

    // ---- 부모 `claude`까지 찾는 걷기 (M9 2단계) ----

    /// 합성 사슬의 프로세스 하나입니다. 시작 시각은 pid와 같아 결과에서 구별됩니다.
    fn proc(ppid: i32, name: &str) -> ProcInfo {
        ProcInfo {
            ppid,
            start_unix_secs: u64::try_from(ppid.max(0)).expect("non-negative"),
            name: name.to_owned(),
            path: None,
            uid: 501,
        }
    }

    /// `procs`의 프로세스를 읽는 조회입니다. 목록에 없는 pid는 읽을 수 없습니다.
    fn lookup_in(procs: &[(i32, ProcInfo)]) -> impl FnMut(i32) -> Option<ProcInfo> {
        move |pid| {
            procs
                .iter()
                .find(|(known, _)| *known == pid)
                .map(|(_, info)| info.clone())
        }
    }

    #[test]
    fn a_chain_without_claude_finds_nothing() {
        // hook ← sh ← zsh(터미널에서 직접 실행) ← 셸 ← launchd.
        let chain = claude_chain(
            30,
            lookup_in(&[
                (30, proc(20, "sh")),
                (20, proc(10, "zsh")),
                (10, proc(1, "login")),
            ]),
        );
        assert_eq!(chain, None);
        // 읽을 수 없는 프로세스에서 멈춥니다. 그 위에 claude가 있어도 올라가지 않습니다.
        assert_eq!(claude_chain(30, lookup_in(&[(30, proc(20, "sh"))])), None);
        // pid 0 이하 등 사슬 시작점이 읽히지 않아도 `None`입니다.
        assert_eq!(claude_chain(0, lookup_in(&[])), None);
    }

    #[test]
    fn a_chain_with_one_claude_has_no_parent() {
        // hook ← sh ← claude(대화형, 사용자가 터미널에서 직접 시작) ← zsh ← launchd.
        let chain = claude_chain(
            30,
            lookup_in(&[
                (30, proc(20, "sh")),
                (20, proc(10, "claude")),
                (10, proc(1, "zsh")),
            ]),
        )
        .expect("the nearest claude");
        assert_eq!(chain.own, (20, proc(10, "claude")));
        assert_eq!(chain.parent, None);
        // claude가 사슬의 끝(ppid 1)이어도 자기 프로세스는 찾습니다.
        let chain = claude_chain(
            30,
            lookup_in(&[(30, proc(20, "sh")), (20, proc(1, "claude"))]),
        )
        .expect("the nearest claude");
        assert_eq!(chain.own.0, 20);
        assert_eq!(chain.parent, None);
        // 시작점이 바로 claude면 한 단계 만에 찾습니다.
        let chain = claude_chain(20, lookup_in(&[(20, proc(1, "claude"))])).expect("itself");
        assert_eq!(chain.own.0, 20);
        assert_eq!(chain.parent, None);
    }

    #[test]
    fn a_claude_spawned_by_another_claude_finds_its_parent() {
        // hook ← sh ← claude -p ← zsh(Bash 도구) ← env ← claude(부모 세션) ← zsh ← launchd.
        // `claude`는 네이티브 설치라 프로세스 이름이 버전이고 경로로만 알아봅니다.
        let native = |ppid: i32| ProcInfo {
            path: Some("/Users/alice/.local/share/claude/versions/2.1.325".to_owned()),
            ..proc(ppid, "2.1.325")
        };
        let chain = claude_chain(
            100,
            lookup_in(&[
                (100, proc(200, "sh")),
                (200, native(300)),
                (300, proc(400, "zsh")),
                (400, proc(500, "env")),
                (500, native(600)),
                (600, proc(1, "zsh")),
            ]),
        )
        .expect("two claude processes");
        assert_eq!(
            chain.own,
            (200, native(300)),
            "the nearest one is the session itself"
        );
        assert_eq!(
            chain.parent,
            Some((500, native(600))),
            "the next one above is the spawning session"
        );
        // 자기 프로세스 위의 첫 `claude`가 부모입니다. 그 위의 세 번째 `claude`는 보지
        // 않습니다(두 번째에서 돌아옵니다).
        let procs = [
            (100, proc(200, "sh")),
            (200, proc(300, "claude")),
            (300, proc(400, "claude")),
            (400, proc(500, "claude")),
        ];
        let mut reads = 0;
        let mut lookup = lookup_in(&procs);
        let chain = claude_chain(100, |pid| {
            reads += 1;
            lookup(pid)
        })
        .expect("two claude processes");
        assert_eq!(chain.own.0, 200);
        assert_eq!(chain.parent.map(|(pid, _)| pid), Some(300));
        assert_eq!(reads, 3, "the walk stops at the parent claude");
    }

    #[test]
    fn a_chain_that_loops_terminates() {
        // ppid가 자기 자신을 가리킵니다(깨진 프로세스 표). 한 번 읽고 멈춥니다.
        assert_eq!(claude_chain(20, lookup_in(&[(20, proc(20, "sh"))])), None);
        assert_eq!(
            claude_chain(20, lookup_in(&[(20, proc(20, "claude"))]))
                .map(|chain| (chain.own.0, chain.parent.is_none())),
            Some((20, true))
        );
        // 두 프로세스가 서로를 부모로 가리킵니다. claude가 없으니 `None`이고, 단계 상한이
        // 걷기를 끝냅니다.
        assert_eq!(
            claude_chain(
                20,
                lookup_in(&[(20, proc(30, "sh")), (30, proc(20, "zsh"))])
            ),
            None
        );
        // 자기 프로세스 위에서 순환이면 자기 프로세스만 찾습니다.
        let chain = claude_chain(
            100,
            lookup_in(&[
                (100, proc(200, "sh")),
                (200, proc(300, "claude")),
                (300, proc(400, "zsh")),
                (400, proc(300, "env")),
            ]),
        )
        .expect("the nearest claude");
        assert_eq!(chain.own.0, 200);
        assert_eq!(chain.parent, None);
        // 순환 안에 다른 claude가 있으면(실제로는 일어날 수 없는 모습) 그것이 부모입니다.
        // 무한히 도는 일은 없습니다.
        let chain = claude_chain(
            100,
            lookup_in(&[
                (100, proc(200, "sh")),
                (200, proc(300, "claude")),
                (300, proc(200, "claude")),
            ]),
        )
        .expect("the nearest claude");
        assert_eq!(chain.own.0, 200);
        assert_eq!(chain.parent.map(|(pid, _)| pid), Some(300));
        // 순환이 자기 프로세스(`own`)로 되돌아가면 자기를 부모로 삼지 않고 멈춥니다.
        let chain = claude_chain(
            100,
            lookup_in(&[
                (100, proc(200, "sh")),
                (200, proc(300, "claude")),
                (300, proc(200, "zsh")),
            ]),
        )
        .expect("the nearest claude");
        assert_eq!(chain.own.0, 200);
        assert_eq!(chain.parent, None);
    }

    #[test]
    fn unreadable_process_above_own_still_keeps_own() {
        // 자기 프로세스 위의 조상을 읽을 수 없어도 자기 프로세스는 잃지 않습니다.
        // 읽을 수 없는 프로세스 너머의 `claude`는 건너뛰어 찾지 않습니다.
        let chain = claude_chain(
            100,
            lookup_in(&[
                (100, proc(200, "sh")),
                (200, proc(300, "claude")),
                // pid 300이 빠져 있어 읽을 수 없습니다.
                (400, proc(1, "claude")),
            ]),
        )
        .expect("the nearest claude");
        assert_eq!(chain.own.0, 200);
        assert_eq!(chain.parent, None);
    }

    #[test]
    fn own_and_parent_walks_have_separate_level_limits() {
        // 사슬은 `sh`… → `claude`(자기 프로세스, `own_level`) → `sh`… → `claude`(부모,
        // `own_level + levels_above`)입니다. pid는 깊이(1부터)와 같고 시작점은 1입니다.
        fn chain_at(own_level: usize, levels_above: usize) -> Option<ClaudeChain> {
            let parent_level = own_level + levels_above;
            let mut procs: Vec<(i32, ProcInfo)> = Vec::new();
            for level in 1..=parent_level {
                let is_claude = level == own_level || level == parent_level;
                let last = level == parent_level;
                let ppid = if last {
                    1
                } else {
                    i32::try_from(level + 1).expect("small")
                };
                procs.push((
                    i32::try_from(level).expect("small"),
                    proc(ppid, if is_claude { "claude" } else { "sh" }),
                ));
            }
            claude_chain(1, lookup_in(&procs))
        }

        // 현실적인 깊은 사슬(hook → sh → claude -p → … → claude):
        // 자기 프로세스(깊이 2)에서 7단계 위(전체 9단계)에 있는 부모를 찾습니다.
        let seven_above = chain_at(2, 7).expect("the nearest claude");
        assert_eq!(seven_above.own.0, 2);
        assert_eq!(seven_above.parent.map(|(pid, _)| pid), Some(9));

        // 자기 프로세스 위 정확히 `MAX_SPAWN_LEVELS`(16)단계에 있는 부모도 찾습니다.
        let at_spawn_limit = chain_at(2, MAX_SPAWN_LEVELS).expect("the nearest claude");
        assert_eq!(at_spawn_limit.own.0, 2);
        assert_eq!(
            at_spawn_limit.parent.map(|(pid, _)| pid),
            Some(i32::try_from(2 + MAX_SPAWN_LEVELS).expect("small"))
        );

        // 17단계 위면 부모는 보지 못합니다. 자기 프로세스는 그대로 찾습니다.
        let beyond_spawn = chain_at(2, MAX_SPAWN_LEVELS + 1).expect("the nearest claude");
        assert_eq!(beyond_spawn.own.0, 2);
        assert_eq!(beyond_spawn.parent, None);

        // 자기 프로세스가 `MAX_PARENT_LEVELS`(8)에 있어도 그 위 16단계는 온전히 씁니다.
        let deep_own_at_limit =
            chain_at(MAX_PARENT_LEVELS, MAX_SPAWN_LEVELS).expect("the nearest claude");
        assert_eq!(
            deep_own_at_limit.own.0,
            i32::try_from(MAX_PARENT_LEVELS).expect("small")
        );
        assert_eq!(
            deep_own_at_limit.parent.map(|(pid, _)| pid),
            Some(i32::try_from(MAX_PARENT_LEVELS + MAX_SPAWN_LEVELS).expect("small"))
        );
        let deep_own_beyond =
            chain_at(MAX_PARENT_LEVELS, MAX_SPAWN_LEVELS + 1).expect("the nearest claude");
        assert_eq!(
            deep_own_beyond.own.0,
            i32::try_from(MAX_PARENT_LEVELS).expect("small")
        );
        assert_eq!(deep_own_beyond.parent, None);

        // 자기 프로세스가 `MAX_PARENT_LEVELS`를 넘으면 없습니다(`find_claude_process`와 동일).
        let own_beyond = {
            let depth = MAX_PARENT_LEVELS + 1;
            let mut procs: Vec<(i32, ProcInfo)> = Vec::new();
            for level in 1..=depth {
                let is_claude = level == depth;
                let ppid = if is_claude {
                    1
                } else {
                    i32::try_from(level + 1).expect("small")
                };
                procs.push((
                    i32::try_from(level).expect("small"),
                    proc(ppid, if is_claude { "claude" } else { "sh" }),
                ));
            }
            claude_chain(1, lookup_in(&procs))
        };
        assert_eq!(own_beyond, None);
        assert_eq!(MAX_PARENT_LEVELS, 8, "the M0 limit is unchanged");
        assert_eq!(MAX_SPAWN_LEVELS, 16);
    }

    #[test]
    fn listing_covers_every_readable_process() {
        let pids = list_pids().expect("the process table is readable");
        assert!(!pids.is_empty());
        assert!(pids.contains(&(i32::try_from(std::process::id()).expect("pid fits"))));
        // 돌려값을 바이트 수로 잘못 해석했더라도 영인 칸은 걸러졌어야 합니다.
        assert!(
            pids.iter().all(|pid| *pid > 0),
            "zero padding in the pid list"
        );
        // 같은 pid가 두 번 나오거나, 실제 pid가 아닌 값이 섞이면 안 됩니다.
        let mut sorted = pids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), pids.len(), "duplicate pids");
        // 다른 사용자나 시스템 프로세스는 읽지 못할 수 있으니 비율은 널널히 봅니다.
        let readable = pids.iter().filter(|pid| proc_info(**pid).is_some()).count();
        eprintln!(
            "proc listing: {readable} of {} pids are readable; max pid {}",
            pids.len(),
            pids.iter().max().unwrap_or(&0)
        );
        assert!(readable * 2 >= pids.len(), "{readable} of {}", pids.len());
    }

    #[test]
    fn listing_claude_processes_agrees_with_the_parent_chain() {
        // 이 테스트가 Claude Code 안에서 돌면 부모 사슬에 `claude`가 있습니다. 전수
        // 열거가 그 프로세스를 빠뜨리면 하트비트가 살아 있는 세션을 죽은 것으로
        // 판정하므로 반드시 잡혀야 합니다.
        let listed = list_claude_processes().expect("listing works");
        for (pid, info) in &listed {
            assert!(is_claude(info), "{info:?}");
            assert_eq!(proc_info(*pid).as_ref(), Some(info));
        }
        if let Some((pid, info)) = find_claude_process() {
            assert!(
                listed.iter().any(|(listed_pid, _)| listed_pid == &pid),
                "claude process {pid} ({info:?}) is missing from the listing"
            );
        }
    }

    #[test]
    fn parses_proc_stat() {
        // 실제 `/proc/<pid>/stat`과 같은 순서입니다. starttime은 22번째 필드입니다.
        let line = "4242 (claude) S 4100 4100 4100 0 -1 4194304 100 0 0 0 12 5 0 0 20 0 3 0 123456789 987654 100 11 0 0 0 0 0 0 0\n";
        assert_eq!(
            parse_proc_stat(line),
            Some((4100, "claude".to_owned(), 123_456_789))
        );

        // comm에 공백과 괄호가 있어도 마지막 `)` 뒤부터 셉니다.
        let line =
            "7 (Claude (Helper)) R 1 7 7 0 -1 4194304 0 0 0 0 1 2 0 0 20 0 1 0 42 0 0 0 0 0 0 0";
        assert_eq!(
            parse_proc_stat(line),
            Some((1, "Claude (Helper)".to_owned(), 42))
        );

        assert_eq!(parse_proc_stat("garbage"), None);
        assert_eq!(parse_proc_stat("1 () S 1"), None);
        assert_eq!(parse_proc_stat(""), None);
    }

    #[test]
    fn parse_proc_stat_rejects_zombie_and_dead_states() {
        for dead in ["Z", "X", "x"] {
            let line = format!(
                "4242 (claude) {dead} 4100 4100 4100 0 -1 4194304 100 0 0 0 12 5 0 0 20 0 3 0 123456789 987654 100 11 0 0 0 0 0 0 0\n"
            );
            assert_eq!(
                parse_proc_stat(&line),
                None,
                "state {dead} must count as not running"
            );
            let nested = format!(
                "7 (Claude (Helper)) {dead} 1 7 7 0 -1 4194304 0 0 0 0 1 2 0 0 20 0 1 0 42 0 0 0 0 0 0 0"
            );
            assert_eq!(
                parse_proc_stat(&nested),
                None,
                "nested comm with state {dead} must count as not running"
            );
        }
        for alive in ["R", "S", "D", "T", "t", "I"] {
            let line = format!(
                "4242 (claude) {alive} 4100 4100 4100 0 -1 4194304 100 0 0 0 12 5 0 0 20 0 3 0 123456789 987654 100 11 0 0 0 0 0 0 0\n"
            );
            assert_eq!(
                parse_proc_stat(&line),
                Some((4100, "claude".to_owned(), 123_456_789)),
                "state {alive} must still be readable"
            );
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    struct ReapGuard(Option<std::process::Child>);

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    impl ReapGuard {
        fn spawn_exiting_child() -> Self {
            use std::process::Command;
            use std::process::Stdio;
            let child = Command::new("/bin/sh")
                .args(["-c", "exit 0"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn exiting child");
            Self(Some(child))
        }

        fn pid(&self) -> u32 {
            self.0.as_ref().expect("child").id()
        }

        /// 자식이 종료해 좀비 상태가 될 때까지 기다리되 거두지 않습니다(`WNOWAIT`).
        fn wait_until_zombie(&self) {
            let id = libc::id_t::from(self.pid());
            loop {
                // SAFETY: `siginfo_t`는 C 구조체라 0으로 초기화한 버퍼를 `waitid`에 넘길 수 있습니다.
                let mut siginfo: libc::siginfo_t = unsafe { std::mem::zeroed() };
                // SAFETY: `P_PID`와 유효한 `siginfo` 포인터를 넘깁니다. `WNOWAIT`로
                // 자식을 거두지 않고 종료 완료(좀비 진입)만 기다립니다.
                let rc = unsafe {
                    libc::waitid(libc::P_PID, id, &mut siginfo, libc::WEXITED | libc::WNOWAIT)
                };
                if rc == 0 {
                    return;
                }
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                panic!(
                    "waitid(WEXITED | WNOWAIT) failed for pid {}: {err}",
                    self.pid()
                );
            }
        }

        fn reap(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.wait();
            }
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    impl Drop for ReapGuard {
        fn drop(&mut self) {
            self.reap();
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_zombie_process_is_not_running() {
        let mut child = ReapGuard::spawn_exiting_child();
        let pid = i32::try_from(child.pid()).expect("pid fits");
        child.wait_until_zombie();

        // 거두지 않은 좀비이므로 `/proc/<pid>/stat` 자체는 여전히 상태 `Z`로 남아 있습니다.
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .expect("unreaped zombie still has /proc/<pid>/stat");
        assert!(stat.contains(") Z "), "expected zombie state in {stat:?}");
        assert_eq!(
            proc_info(pid),
            None,
            "an unreaped zombie must count as not running"
        );
        child.reap();
        assert_eq!(proc_info(pid), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_bsdinfo_treats_szomb_as_not_running() {
        // SAFETY: `proc_bsdinfo`는 정수만 든 C 구조체라 0이 유효한 비트 패턴입니다.
        let mut raw: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        raw.pbi_ppid = 1;
        raw.pbi_start_tvsec = 1_700_000_000;
        raw.pbi_uid = 501;
        for (slot, byte) in raw.pbi_name.iter_mut().zip(b"claude".iter()) {
            *slot = libc::c_char::try_from(*byte).expect("ascii fits in c_char");
        }

        raw.pbi_status = libc::SZOMB;
        assert_eq!(
            platform::from_bsdinfo(&raw, || Some("/usr/local/bin/claude".to_owned())),
            None,
            "SZOMB must count as not running"
        );

        for status in [libc::SIDL, libc::SRUN, libc::SSLEEP, libc::SSTOP] {
            raw.pbi_status = status;
            let parsed = platform::from_bsdinfo(&raw, || Some("/usr/local/bin/claude".to_owned()))
                .unwrap_or_else(|| panic!("status {status} should be readable"));
            assert_eq!(parsed.name, "claude");
            assert_eq!(parsed.ppid, 1);
            assert_eq!(parsed.start_unix_secs, 1_700_000_000);
            assert_eq!(parsed.uid, 501);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_zombie_process_is_not_running() {
        let mut child = ReapGuard::spawn_exiting_child();
        let pid = i32::try_from(child.pid()).expect("pid fits");
        child.wait_until_zombie();

        assert_eq!(
            proc_info(pid),
            None,
            "an unreaped zombie must count as not running"
        );
        child.reap();
        assert_eq!(proc_info(pid), None);
    }

    #[test]
    fn parses_btime_from_proc_stat() {
        let stat = "cpu  123 456 789 1000 0 0 0 0 0 0\ncpu0 1 2 3 4 0 0 0 0 0 0\nintr 1 2 3\nbtime 1733082245\nprocesses 4242\n";
        assert_eq!(parse_btime(stat), Some(1_733_082_245));
        assert_eq!(parse_btime("cpu 1 2 3\n"), None);
        assert_eq!(parse_btime(""), None);
    }

    #[test]
    fn parses_the_real_uid_from_proc_status() {
        // 실제·유효·저장·파일 시스템 uid 순입니다. setuid로 유효 uid만 바뀐 프로세스도
        // "누가" 돌리는지는 실제 uid로 가립니다.
        let status = "Name:\tclaude\nUmask:\t0022\nState:\tS (sleeping)\nTgid:\t4242\nNgid:\t0\nPid:\t4242\nPPid:\t4100\nUid:\t1000\t1001\t1000\t1000\nGid:\t1000\t1000\t1000\t1000\n";
        assert_eq!(parse_uid(status), Some(1_000));
        // root의 프로세스입니다.
        assert_eq!(parse_uid("Name:\tlaunchd\nUid:\t0\t0\t0\t0\n"), Some(0));
        assert_eq!(parse_uid("Uid:\t1000\n"), Some(1_000));
        // 줄이 없거나 값이 숫자가 아닙니다.
        assert_eq!(parse_uid(""), None);
        assert_eq!(parse_uid("Name:\tclaude\nGid:\t1000\t1000\n"), None);
        assert_eq!(parse_uid("Uid:\n"), None);
        assert_eq!(parse_uid("Uid:\tnobody\t1000\n"), None);
        assert_eq!(parse_uid("Uid:\t-1\t0\t0\t0\n"), None);
        // `Uid:`로 시작하는 다른 줄은 없지만, 대소문자가 다른 것은 받지 않습니다.
        assert_eq!(parse_uid("uid:\t1000\t1000\n"), None);
    }
}
