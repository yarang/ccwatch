//! 유령 세션 판정과 숨김 (docs/ghost-cleanup-state-colors-design-2026-12-14.md §1).
//!
//! 유령이란 화면에 나와 있어도 아무 정보를 주지 않는 세션입니다. 운영 허브에서
//! 세션 27개 가운데 18개가 죽은 것이었고, 타임라인은 재등록 흔적(starting·unknown
//! 반복)으로 가득했다는 데서 시작했습니다.
//!
//! # 판정 기준
//!
//! 다음 중 하나에 해당하면 유령 후보입니다. 차례대로 보고 첫 번째 것을 사유로
//! 삼습니다([`GhostReason`]).
//!
//! - [`StaleDead`]: 마지막 활동이 24시간 이전이고 상태가 `dead`/`ended`입니다.
//! - [`NeverWorked`]: `working`·`waiting_input` 구간이 한 번도 없이 `starting`만
//!   있고(전이는 같은 상태가 연달아 오면 한 행으로 합쳐지므로 "반복"은 시간으로
//!   잡습니다) 24시간 이상 조용합니다.
//! - [`PidMissing`]: 기기 하트비트는 살아 있는데 세션의 프로세스가 하트비트의 live
//!   목록에 없습니다.
//! - [`TmpPath`]: 프로젝트가 임시 경로(`/tmp` 따위)이고 1시간 이상 무활동입니다.
//!
//! # 숨김(soft)
//!
//! 숨김은 `session_hides` 표의 표시일 뿐 데이터를 지우거나 옮기지 않습니다(보관·
//! 자동 삭제는 이후 단계이고 이번에는 만들지 않습니다). 기본 목록·타임라인은
//! 숨긴 세션을 빼고, `show=ghosts`면 다시 보여 줍니다. [`Store::apply_ghost_hides`]
//! (=`ccwatch hub prune --apply`)는 판정 결과로 표를 맞춥니다: 유령이면 숨기고,
//! 다시 살아난 세션이면 숨김을 풉니다. 그래서 다시 실행해도 결과가 같습니다.

use std::collections::HashMap;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::Process;
use rusqlite::Connection;
use rusqlite::params;
use time::Duration;

use crate::error::HubError;

use super::Store;
use super::column;

/// 마지막 활동이 이 시간을 넘긴 `dead`·`ended` 세션은 유령입니다(`stale_dead`).
const STALE_AFTER: Duration = Duration::hours(24);

/// 한 번도 일한 적 없는 세션이 유령이 되려면 이 시간을 넘겨야 합니다
/// (`never_worked`). 막 시작한 세션을 잘못 잡지 않게 하는 최소 나이입니다.
const NEVER_WORKED_AFTER: Duration = Duration::hours(24);

/// 임시 경로 프로젝트가 유령이 되는 무활동 시간입니다(`tmp_path`).
const TMP_IDLE_AFTER: Duration = Duration::hours(1);

/// 임시 경로로 보는 프로젝트 경로의 앞부분들입니다. 딱 거기까지이거나 그 아래
/// 경로여야 합니다(`/tmpfoo`는 임시 경로가 아닙니다).
const TMP_PREFIXES: &[&str] = &["/tmp", "/private/tmp", "/var/tmp", "/dev/shm", "~/tmp"];

/// 유령 판정 사유입니다. 숨김 표의 `reason` 열에 같은 글자로 들어갑니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GhostReason {
    /// 마지막 활동이 24시간 이전이고 상태가 `dead`/`ended`입니다.
    StaleDead,
    /// `working`·`waiting_input` 구간이 한 번도 없이 `starting`만 있다가 24시간
    /// 이상 조용한 세션입니다. 에이전트 재등록·하트비트 흔적입니다.
    NeverWorked,
    /// 기기 하트비트는 살아 있는데 세션 프로세스가 live 목록에 없습니다.
    PidMissing,
    /// 임시 경로의 프로젝트이고 1시간 이상 무활동입니다.
    TmpPath,
}

impl GhostReason {
    /// 사유 코드입니다. 표에 들어가는 글자와 같습니다.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StaleDead => "stale_dead",
            Self::NeverWorked => "never_worked",
            Self::PidMissing => "pid_missing",
            Self::TmpPath => "tmp_path",
        }
    }

    /// 화면에 보이는 한국어 이름입니다(`ccwatch hub prune`의 출력).
    pub const fn label(self) -> &'static str {
        match self {
            Self::StaleDead => "오래된 죽음",
            Self::NeverWorked => "작업 없음",
            Self::PidMissing => "프로세스 없음",
            Self::TmpPath => "임시 경로",
        }
    }

    /// 표에 들어 있는 사유 코드를 되읽습니다.
    fn parse(text: &str) -> Option<Self> {
        match text {
            "stale_dead" => Some(Self::StaleDead),
            "never_worked" => Some(Self::NeverWorked),
            "pid_missing" => Some(Self::PidMissing),
            "tmp_path" => Some(Self::TmpPath),
            _ => None,
        }
    }
}

/// 유령 후보 한 건입니다(`ccwatch hub prune`의 한 줄).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GhostCandidate {
    /// 세션 id입니다.
    pub session_id: String,
    /// 기기 이름입니다.
    pub host: String,
    /// 프로젝트 경로입니다. 없으면 `None`입니다.
    pub project: Option<String>,
    /// 세션 이름입니다. 없으면 `None`입니다.
    pub name: Option<String>,
    /// 현재 상태 이름입니다(`sessions.state`).
    pub state: String,
    /// 마지막 활동 시각입니다. 마지막 이벤트와 `state_since` 가운데 늦은 것입니다.
    pub last_active_at: Timestamp,
    /// 사유입니다.
    pub reason: GhostReason,
}

/// [`Store::apply_ghost_hides`]의 결과입니다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HideReport {
    /// 새로 숨긴 세션의 수입니다.
    pub hidden: usize,
    /// 숨김을 유지한 세션의 수입니다.
    pub kept: usize,
    /// 다시 살아난 등의 이유로 숨김을 푼 세션의 수입니다.
    pub unhidden: usize,
}

/// 유령 후보를 찾는 문입니다. 전이 요약은 [`TRANSITION_SUMMARY`]에서 따로 읽습니다.
const SESSIONS: &str = "SELECT s.session_id, s.host_id, h.name, s.project, s.name,
       s.state, s.last_event_at, s.state_since, s.pid, s.proc_start
    FROM sessions s JOIN hosts h ON h.host_id = s.host_id
    ORDER BY s.session_id";

/// 세션별 전이 요약입니다. `others`가 0이면 `starting`만 있었던 것입니다.
const TRANSITION_SUMMARY: &str = "SELECT session_id, COUNT(*),
       COALESCE(SUM(state NOT IN ('starting', 'dead')), 0)
    FROM transitions WHERE kind = 'session' GROUP BY session_id";

/// 숨긴 세션과 사유입니다.
const HIDES: &str = "SELECT session_id, reason FROM session_hides";

impl Store {
    /// 지금 기준의 유령 후보입니다(설계 §1의 판정 기준).
    pub fn ghost_candidates(&self, now: Timestamp) -> Result<Vec<GhostCandidate>, HubError> {
        let conn = self.lock();
        candidates(&conn, now)
    }

    /// 판정 결과로 숨김 표를 맞춥니다(`ccwatch hub prune --apply`).
    ///
    /// 유령 후보는 사유와 함께 숨기고(이미 같은 사유로 숨겨져 있으면 `hidden_at`을
    /// 그대로 둡니다), 후보가 아닌 숨김은 지웁니다. 그래서 세션이 다시 살아나면
    /// 저절로 풀리고, 다시 실행해도 결과가 같습니다.
    pub fn apply_ghost_hides(&self, now: Timestamp) -> Result<HideReport, HubError> {
        let mut conn = self.lock();
        let found = candidates(&conn, now)?;
        let tx = conn.transaction()?;
        let mut report = HideReport::default();
        {
            let mut hidden_ids: Vec<String> = Vec::new();
            {
                let mut stmt = tx.prepare_cached(HIDES)?;
                let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
                for row in rows {
                    hidden_ids.push(row?);
                }
            }
            let mut insert = tx.prepare_cached(
                "INSERT INTO session_hides (session_id, reason, hidden_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(session_id) DO UPDATE SET reason = excluded.reason",
            )?;
            for candidate in &found {
                if hidden_ids.contains(&candidate.session_id) {
                    report.kept += 1;
                } else {
                    report.hidden += 1;
                }
                insert.execute(params![
                    candidate.session_id,
                    candidate.reason.as_str(),
                    column(now),
                ])?;
            }
            for id in hidden_ids {
                if !found.iter().any(|c| c.session_id == id) {
                    tx.execute("DELETE FROM session_hides WHERE session_id = ?1", [id])?;
                    report.unhidden += 1;
                }
            }
        }
        tx.commit()?;
        Ok(report)
    }
}

/// 숨긴 세션의 사유 표입니다. 읽기 경로(목록·타임라인)가 씁니다.
pub(super) fn hidden_map(conn: &Connection) -> Result<HashMap<String, GhostReason>, HubError> {
    let mut stmt = conn.prepare_cached(HIDES)?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let (id, reason) = row?;
        // 표의 검사가 사유를 네 코드로 좁히므로 못 읽는 코드는 없지만, 읽기를
        // 깨뜨리지 않게 첫 코드로 둡니다.
        out.insert(
            id,
            GhostReason::parse(&reason).unwrap_or(GhostReason::StaleDead),
        );
    }
    Ok(out)
}

/// 판정 기준입니다([`Store::ghost_candidates`]). 같은 연결 안에서 읽습니다.
fn candidates(conn: &Connection, now: Timestamp) -> Result<Vec<GhostCandidate>, HubError> {
    // 기기별 하트비트 live 목록입니다(`pid_missing` 판정).
    let mut live_by_host: HashMap<i64, Vec<Process>> = HashMap::new();
    {
        let mut stmt =
            conn.prepare_cached("SELECT host_id, status, heartbeat_processes_json FROM hosts")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?;
        for row in rows {
            let (host_id, status, processes) = row?;
            if status != "online" {
                continue;
            }
            let processes = processes
                .and_then(|text| serde_json::from_str::<Vec<Process>>(&text).ok())
                .unwrap_or_default();
            live_by_host.insert(host_id, processes);
        }
    }
    // 세션별 전이 요약입니다(`never_worked` 판정). `starting`·`dead` 밖에 없으면
    // 일한 적이 없는 것입니다(죽음은 일이 아닙니다).
    let mut worked: HashMap<String, bool> = HashMap::new();
    {
        let mut stmt = conn.prepare_cached(TRANSITION_SUMMARY)?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(2)?))
        })?;
        for row in rows {
            let (id, others) = row?;
            worked.insert(id, others > 0);
        }
    }
    let stale_before = before(now, STALE_AFTER);
    let never_before = before(now, NEVER_WORKED_AFTER);
    let tmp_before = before(now, TMP_IDLE_AFTER);
    let mut out = Vec::new();
    let mut stmt = conn.prepare_cached(SESSIONS)?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, String>(5)?,
            super::optional_timestamp(row, 6)?,
            super::optional_timestamp(row, 7)?,
            row.get::<_, Option<i64>>(8)?,
            row.get::<_, Option<String>>(9)?,
        ))
    })?;
    for row in rows {
        let (
            session_id,
            host_id,
            host,
            project,
            name,
            state,
            last_event_at,
            state_since,
            pid,
            proc_start,
        ) = row?;
        // 하트비트로만 찾은 세션의 `last_event_at`은 아직 이벤트가 없다는 표시이므로
        // 활동은 `state_since`로 봅니다. 둘 다 없는 오래된 행은 기원으로 둡니다.
        let last_active_at = last_event_at
            .max(state_since)
            .unwrap_or(Timestamp::UNIX_EPOCH);
        let reason = if matches!(state.as_str(), "dead" | "ended") && last_active_at < stale_before
        {
            Some(GhostReason::StaleDead)
        } else if !matches!(state.as_str(), "dead" | "ended")
            && !worked.get(&session_id).copied().unwrap_or(false)
            && last_active_at < never_before
        {
            Some(GhostReason::NeverWorked)
        } else if !matches!(state.as_str(), "dead" | "ended")
            && let Some(alive) = live_by_host.get(&host_id)
            && pid.is_some()
            && !alive_in(alive, &session_id, pid, proc_start.as_deref())
        {
            Some(GhostReason::PidMissing)
        } else if let Some(project) = project.as_deref()
            && is_tmp_path(project)
            && last_active_at < tmp_before
        {
            Some(GhostReason::TmpPath)
        } else {
            None
        };
        if let Some(reason) = reason {
            out.push(GhostCandidate {
                session_id,
                host,
                project,
                name,
                state,
                last_active_at,
                reason,
            });
        }
    }
    Ok(out)
}

/// `elapsed` 전의 시각입니다. 계산할 수 없는 아주 이른 시각은 계산 결과로 씁니다.
fn before(now: Timestamp, elapsed: Duration) -> Timestamp {
    now.checked_sub(elapsed).unwrap_or(Timestamp::UNIX_EPOCH)
}

/// 하트비트의 live 목록에 세션이 살아 있는지입니다. 세션 id를 보고했거나
/// `(pid, proc_start)`가 정확히 같은 프로세스가 있으면 살아 있습니다.
fn alive_in(
    processes: &[Process],
    session_id: &str,
    pid: Option<i64>,
    proc_start: Option<&str>,
) -> bool {
    let pid = pid.and_then(|pid| u32::try_from(pid).ok());
    let proc_start = proc_start.and_then(|text| Timestamp::parse(text).ok());
    processes.iter().any(|process| {
        process.session_id.as_deref() == Some(session_id)
            || (pid == Some(process.pid)
                && process.proc_start.is_some()
                && process.proc_start == proc_start)
    })
}

/// 프로젝트 경로가 임시 경로인지입니다. 앞부분이 딱 맞거나 그 아래 경로여야 합니다.
fn is_tmp_path(project: &str) -> bool {
    TMP_PREFIXES
        .iter()
        .any(|prefix| project == *prefix || project.starts_with(&format!("{prefix}/")))
}
