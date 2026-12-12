//! 세션별로 기록 파일을 따라 읽고 바뀐 묶음을 모읍니다 (docs/tasks/m8.md §1.2).
//!
//! hook이 `<state>/usage/paths/<세션 id>`에 적은 경로의 기록 파일을 읽습니다. 세션의
//! 기록 파일은 둘입니다.
//!
//! - **본문**: hook이 적은 파일(`<…>/<세션 id>.jsonl`)입니다. 응답은 `main` 묶음입니다.
//!   줄에 `isSidechain: true`가 있으면 서브에이전트의 응답이라 `subagent` 묶음입니다.
//! - **서브에이전트**: 본문 파일 옆의 `<세션 id>/subagents/*.jsonl`입니다(실측
//!   2026-12-11: `agent-<agentId>.jsonl`, 줄에 `isSidechain: true`). 모두 부모 세션의
//!   `subagent` 묶음입니다. 그 아래의 디렉터리(`model-calls/` 따위)와 `.jsonl`이 아닌
//!   파일은 보지 않습니다.
//!
//! # 읽는 규칙
//!
//! - 파일마다 **다음에 읽을 바이트 위치**를 기억하고 그 뒤만 읽습니다. 개행으로 끝난
//!   줄만 셉니다. 마지막 줄이 줄바꿈으로 끝나지 않으면 쓰는 중인 줄이므로 위치를
//!   그 앞에 둡니다.
//! - 길이와 수정 시각이 지난차례와 같으면 파일을 열지 않습니다.
//! - 파일이 줄어들었거나(잘림·교체) 저장한 위치가 줄 가운데면 **세션을 처음부터 다시
//!   읽습니다.** 모든 파일을 0부터 다시 읽어 묶음을 다시 계산합니다. 다시 계산했더니
//!   사라진 묶음은 0인 행으로 돌려주어 허브의 행도 지워지게 합니다.
//!
//! # 상태 파일
//!
//! 세션의 상태(파일마다 읽기 위치, 최근 응답 id 꼬리, 묶음별 누계)는
//! `<state>/usage/cursor/<세션 id>.json` 한 파일에 통째로 저장됩니다. 누계와 읽기
//! 위치는 **함께** 저장되므로 쓰다가 멈춰도 옛 상태 통째로 남습니다. 다시 읽는
//! 일은 안전합니다(같은 응답은 `message.id`로 한 번만 셉니다).
//!
//! 상태 파일에는 기록 파일의 경로와 서브에이전트 파일의 이름이 들어 있습니다.
//! **기기 안에만 있습니다.** 로그와 `ccwatch usage backfill --dry-run`의 출력에는
//! 경로를 적지 않습니다.
//!
//! # 정리
//!
//! 끝난 세션의 상태는 [`Collector::prune`]가 지웁니다(`paths/`와 `cursor/` 파일 둘
//! 다). 상태를 지워도 잃는 것은 없습니다. hook이 다시 경로를 적으면 처음부터 다시
//! 읽어 같은 누계를 만듭니다.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;
use std::time::SystemTime;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::UsageCounters;
use ccwatch_core::wire::is_uuid_form;
use serde::Deserialize;
use serde::Serialize;
use time::Duration;

use super::paths;
use super::tally::Bucket;
use super::tally::Tally;
use super::transcript;
use crate::atomic;
use crate::error::AgentError;
use crate::layout;

/// 끝난 세션의 상태를 남기는 기간입니다(§1.2: 7일).
pub const ENDED_KEEP: Duration = Duration::days(7);

/// SessionEnd 뒤에 바로 기록 파일이 조금 더 쓰이는 것은 끝난 뒤의 일로 치는 폭입니다.
///
/// SessionEnd hook이 나간 뒤에도 마지막 줄이 더해질 수 있습니다. 그 정도는 "더
/// 바뀜"으로 보지 않습니다. 이 폭을 넘겨 파일이 커지면 세션이 이어지고 있다는
/// 뜻이라 끝난 표시를 지웁니다(다음 SessionEnd가 다시 적습니다).
pub const END_GRACE: Duration = Duration::hours(1);

/// SessionEnd가 한 번도 없는 세션의 상태를 남기는 기간입니다.
///
/// 죽거나(kill) 비정상적으로 끝난 세션은 SessionEnd를 보내지 않습니다. 명세의 규칙
/// (끝난 뒤 7일)만으로는 이런 세션의 `paths/`·`cursor/` 파일이 영영 남으므로, 바뀐
/// 지 30일이 지난 세션도 지웁니다. 지워도 잃는 것이 없습니다([모듈 문서](self)).
pub const IDLE_KEEP: Duration = Duration::days(30);

/// 상태 파일의 형식 버전입니다.
const STATE_VERSION: u32 = 1;

/// 원자적 쓰기의 각 단계가 실패했을 때 오류에 적을 일입니다.
const LABELS: atomic::Labels = atomic::Labels {
    create: "create the temp usage cursor",
    write: "write the temp usage cursor",
    sync: "sync the temp cursor",
    replace: "replace the usage cursor with",
};

/// 기록 파일 하나의 읽기 위치입니다.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCursor {
    /// 다음에 읽을 바이트 위치입니다. 온전한 줄의 끝이거나 쓰는 중인 줄의 앞입니다.
    pub offset: u64,
    /// 지난차례에 본 파일의 길이입니다.
    pub len: u64,
    /// 지난차례에 본 파일의 수정 시각(유닉스 초)입니다.
    pub modified: Option<i64>,
}

/// 추적하는 세션 하나의 상태입니다(`usage/cursor/<세션 id>.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionState {
    /// 형식 버전입니다([`STATE_VERSION`]).
    pub v: u32,
    /// 본문 기록 파일의 경로입니다. 기기 안에만 있습니다.
    pub path: String,
    /// 파일마다 읽기 위치입니다. `main`이 본문이고 나머지는 서브에이전트 파일의
    /// 이름입니다(이름순).
    pub files: BTreeMap<String, FileCursor>,
    /// 최근 응답 id의 꼬리와 묶음별 누계입니다.
    pub tally: Tally,
    /// 마지막으로 보낸 SessionEnd의 시각입니다. 없으면 `None`입니다.
    pub ended_at: Option<Timestamp>,
    /// 기록 파일에서 새 줄을 읽은 마지막 시각입니다.
    pub changed_at: Option<Timestamp>,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            v: STATE_VERSION,
            path: String::new(),
            files: BTreeMap::new(),
            tally: Tally::default(),
            ended_at: None,
            changed_at: None,
        }
    }
}

/// 바뀐 묶음 하나와 그 누계입니다. 허브로 보낼 행의 재료입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// 묶음입니다.
    pub bucket: Bucket,
    /// 묶음의 누계입니다. 다시 계산하다가 사라진 묶음은 0입니다.
    pub counters: UsageCounters,
}

/// 한 차례 살핀 결과입니다.
#[derive(Debug, Default, Clone)]
pub struct Scan {
    /// 살핀 세션의 id입니다. 행을 만들 때 들어갑니다.
    pub session_id: String,
    /// 바뀐 묶음입니다(열쇠 순서). 누계가 0인 묶음도 들어 있습니다(허브의 행을 지우는
    /// 뜻).
    pub rows: Vec<Row>,
    /// 다시 계산했는지입니다(기록 파일이 줄었거나 바뀌었습니다).
    pub recounted: bool,
    /// 저장한 상태가 바뀌었는지입니다.
    pub state_changed: bool,
}

/// 읽어 들인 상태입니다.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Loaded {
    /// 상태 파일이 없습니다.
    Missing,
    /// 읽은 상태입니다.
    Saved(SessionState),
}

/// 기록 파일을 따라 읽는 수집기입니다.
///
/// 파일을 읽고 쓰는 일만 합니다(동기). 네트워크는 [`super::ship`]이 씁니다.
#[derive(Debug, Clone)]
pub struct Collector {
    state_dir: PathBuf,
}

impl Collector {
    /// `state_dir` 아래의 `usage/`를 보는 수집기입니다.
    pub fn new(state_dir: impl Into<PathBuf>) -> Self {
        Self {
            state_dir: state_dir.into(),
        }
    }

    /// hook이 경로를 적어 둔 세션 id들입니다(이름순).
    ///
    /// 이름이 세션 id 모양(`is_uuid_form`)인 보통 파일만입니다. 그 밖의 것은
    /// 우리가 만든 것이 아니므로 건드리지 않습니다.
    pub fn sessions(&self) -> Result<Vec<String>, AgentError> {
        let dir = layout::usage_paths_dir(&self.state_dir);
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(AgentError::fs("list the usage paths dir", &dir, err));
            }
        };
        let mut sessions = Vec::new();
        for entry in entries {
            let entry =
                entry.map_err(|err| AgentError::fs("list the usage paths dir", &dir, err))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if is_uuid_form(name) && entry.file_type().is_ok_and(|kind| kind.is_file()) {
                sessions.push(name.to_owned());
            }
        }
        sessions.sort();
        Ok(sessions)
    }

    /// 세션의 기록 파일에서 새 줄을 읽습니다.
    ///
    /// - `now`: `timestamp`가 없는 줄의 묶음에 쓰는 시각입니다.
    /// - `ended_at`: 이 살피기가 SessionEnd 때문이라면 그 봉투의 시각입니다. 상태에
    ///   끝난 표시로 적습니다.
    /// - `everything`: 참이면 바뀐 묶음이 아니라 세션의 **모든** 묶음을 돌려줍니다.
    ///   에이전트가 시작할 때 허브와 맞추는 데 씁니다.
    ///
    /// hook이 경로를 적어 두지 않은 세션이면 빈 결과입니다.
    pub fn scan(
        &self,
        session_id: &str,
        now: Timestamp,
        ended_at: Option<Timestamp>,
        everything: bool,
    ) -> Result<Scan, AgentError> {
        let mut scan = Scan {
            session_id: session_id.to_owned(),
            ..Scan::default()
        };
        let Some(path) = paths::recorded(&self.state_dir, session_id) else {
            return Ok(scan);
        };
        let loaded = self.load(session_id)?;
        let saved = loaded.clone();
        // 다른 경로로 만들어진 상태는 쓸 수 없습니다. 없는 것과 같습니다.
        let saved = match saved {
            Loaded::Saved(ref old) if old.path != path => Loaded::Missing,
            other => other,
        };
        let mut state = match &saved {
            Loaded::Saved(state) => state.clone(),
            Loaded::Missing => SessionState {
                path: path.clone(),
                changed_at: Some(now),
                ..SessionState::default()
            },
        };
        let mut recount = matches!(saved, Loaded::Missing);
        let files = transcript_files(Path::new(&path))?;
        let metas: Vec<Option<Meta>> = files
            .iter()
            .map(|(_, file)| stat(file))
            .collect::<Result<_, _>>()?;

        if !recount {
            // 저장한 위치가 여전히 줄 경계인지, 파일이 줄지 않았는지 봅니다. 바뀌지
            // 않은 파일(길이·수정 시각이 같음)은 열지 않습니다.
            for ((name, file), meta) in files.iter().zip(&metas) {
                let (Some(cursor), Some(meta)) = (state.files.get(name), meta) else {
                    continue;
                };
                let unchanged = cursor.offset == meta.len
                    && cursor.len == meta.len
                    && cursor.modified == meta.modified;
                if unchanged {
                    continue;
                }
                let mid_line =
                    cursor.offset > 0 && !transcript::preceded_by_newline(file, cursor.offset)?;
                if meta.len < cursor.offset || mid_line {
                    recount = true;
                    break;
                }
            }
        }
        if recount {
            // 다시 셉니다. 앞서 보냸던 묶음 가운데 다시 세어 보니 없는 것은 0으로
            // 돌려주어야 허브의 행도 비워집니다.
            state = SessionState {
                path: path.clone(),
                ended_at: state.ended_at,
                changed_at: state.changed_at,
                ..SessionState::default()
            };
        }
        let vanished: Vec<Bucket> = match &saved {
            _ if !recount => Vec::new(),
            Loaded::Saved(old) => old.tally.iter().map(|(bucket, _)| bucket.clone()).collect(),
            Loaded::Missing => Vec::new(),
        };
        scan.recounted = recount;

        let mut dirty: BTreeSet<Bucket> = vanished.into_iter().collect();
        let mut grew = recount;
        for ((name, file), meta) in files.iter().zip(&metas) {
            let Some(meta) = meta else {
                continue;
            };
            let cursor = state.files.entry(name.clone()).or_default();
            let unchanged = cursor.offset == meta.len
                && cursor.len == meta.len
                && cursor.modified == meta.modified;
            if unchanged {
                continue;
            }
            if cursor.offset < meta.len {
                let read = transcript::read(file, cursor.offset, now, &mut state.tally)?;
                if read.end < cursor.offset {
                    // 여는 사이에 파일이 줄었습니다. 위치를 건드리지 않습니다. 다음
                    // 차례에 줄어든 것으로 보고 처음부터 다시 셉니다.
                    continue;
                }
                dirty.extend(read.changed);
                grew |= read.position > cursor.offset;
                cursor.offset = read.position;
                cursor.len = read.end;
            } else {
                cursor.len = meta.len;
            }
            cursor.modified = meta.modified;
        }
        // 없어진 파일의 위치는 버립니다. 그 파일이 더했던 누계는 그대로 둡니다.
        state
            .files
            .retain(|name, _| files.iter().any(|(kept, _)| kept == name));

        if grew {
            state.changed_at = Some(now);
            let still_writing = state
                .ended_at
                .and_then(|ended| ended.checked_add(END_GRACE))
                .is_some_and(|limit| now > limit);
            if still_writing {
                state.ended_at = None;
            }
        }
        if ended_at.is_some() {
            state.ended_at = ended_at;
        }
        // 돌려줄 묶음: 바뀐 묶음(다시 계산했으면 사라진 묶음도 들어 있습니다)입니다.
        // 맞추기용(`everything`)에는 세션의 모든 묶음을 더합니다.
        let mut keys: BTreeSet<Bucket> = dirty;
        if everything {
            keys.extend(state.tally.iter().map(|(bucket, _)| bucket.clone()));
        }
        scan.rows = keys
            .into_iter()
            .map(|bucket| {
                let counters = state.tally.get(&bucket);
                Row { bucket, counters }
            })
            .collect();
        if !matches!(saved, Loaded::Saved(ref old) if *old == state) {
            self.save(session_id, &state)?;
            scan.state_changed = true;
        }
        Ok(scan)
    }

    /// 끝난 세션의 상태를 지웁니다. 지운 세션 id를 돌려줍니다.
    ///
    /// - SessionEnd가 [`ENDED_KEEP`]일 전에 있었고, 그 뒤 [`END_GRACE`] 안에만 기록
    ///   파일이 바뀌었습니다(§1.2).
    /// - SessionEnd가 없고 [`IDLE_KEEP`]일 동안 바뀌지 않았습니다.
    ///
    /// `cursor/<세션 id>.json`과 `paths/<세션 id>`를 함께 지웁니다. 이름이 세션 id
    /// 모양이 아닌 파일은 건드리지 않습니다.
    pub fn prune(&self, now: Timestamp) -> Result<Vec<String>, AgentError> {
        let dir = layout::usage_cursors_dir(&self.state_dir);
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(AgentError::fs("list the usage cursor dir", &dir, err));
            }
        };
        let mut pruned = Vec::new();
        for entry in entries {
            let entry =
                entry.map_err(|err| AgentError::fs("list the usage cursor dir", &dir, err))?;
            let name = entry.file_name();
            let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".json")) else {
                continue;
            };
            if !is_uuid_form(id) || !entry.file_type().is_ok_and(|kind| kind.is_file()) {
                continue;
            }
            let Loaded::Saved(state) = self.load(id)? else {
                continue;
            };
            if !stale(&state, now) {
                continue;
            }
            remove_if_present(&layout::usage_cursor_path(&self.state_dir, id))?;
            remove_if_present(&layout::usage_path_file(&self.state_dir, id))?;
            pruned.push(id.to_owned());
        }
        Ok(pruned)
    }

    /// 세션의 저장된 상태입니다. 파일이 없으면 [`Loaded::Missing`]입니다.
    fn load(&self, session_id: &str) -> Result<Loaded, AgentError> {
        let path = layout::usage_cursor_path(&self.state_dir, session_id);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Loaded::Missing),
            Err(err) => return Err(AgentError::fs("read the usage cursor", &path, err)),
        };
        // 읽을 수 없는 상태는 없는 것과 같습니다. 다음 살피기가 처음부터 다시 셉니다.
        let state = serde_json::from_str(&text).ok();
        match state {
            Some(state) => Ok(Loaded::Saved(state)),
            None => {
                tracing::warn!(
                    "a usage cursor file is not readable; the session is counted again from the start"
                );
                Ok(Loaded::Missing)
            }
        }
    }

    /// 세션의 상태를 한 파일에 원자적으로 저장합니다.
    fn save(&self, session_id: &str, state: &SessionState) -> Result<(), AgentError> {
        let dir = layout::usage_cursors_dir(&self.state_dir);
        std::fs::create_dir_all(&dir)
            .map_err(|err| AgentError::fs("create the usage cursor dir", &dir, err))?;
        let path = layout::usage_cursor_path(&self.state_dir, session_id);
        let mut text =
            serde_json::to_string(state).map_err(|source| AgentError::json(&path, source))?;
        text.push('\n');
        atomic::replace_file(&path, text.as_bytes(), LABELS)
    }
}

/// 세션의 기록 파일들입니다: 본문(`main`)과 서브에이전트 파일(이름순).
pub(super) fn transcript_files(main: &Path) -> Result<Vec<(String, PathBuf)>, AgentError> {
    let mut files = vec![(MAIN.to_owned(), main.to_path_buf())];
    let Some(stem) = main.file_stem().and_then(|stem| stem.to_str()) else {
        return Ok(files);
    };
    let dir = main
        .parent()
        .unwrap_or(Path::new(""))
        .join(stem)
        .join(paths::SUBAGENTS_DIR);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(files),
        Err(err) => {
            return Err(AgentError::fs("list the subagent transcripts", &dir, err));
        }
    };
    let mut agents = Vec::new();
    for entry in entries {
        let entry =
            entry.map_err(|err| AgentError::fs("list the subagent transcripts", &dir, err))?;
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "jsonl") || !path.is_file() {
            continue;
        }
        if let Ok(name) = entry.file_name().into_string() {
            agents.push((name, path));
        }
    }
    agents.sort_by(|a, b| a.0.cmp(&b.0));
    files.extend(agents);
    Ok(files)
}

/// 본문 기록 파일의 상태 파일 안에서의 이름입니다.
const MAIN: &str = "main";

/// 파일의 길이와 수정 시각입니다. 파일이 없으면 `None`입니다.
struct Meta {
    len: u64,
    modified: Option<i64>,
}

fn stat(path: &Path) -> Result<Option<Meta>, AgentError> {
    match std::fs::metadata(path) {
        Ok(meta) => Ok(Some(Meta {
            len: meta.len(),
            modified: meta
                .modified()
                .ok()
                .and_then(|at| at.duration_since(SystemTime::UNIX_EPOCH).ok())
                .and_then(|since| i64::try_from(since.as_secs()).ok()),
        })),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(AgentError::fs("read the size of", path, err)),
    }
}

/// `now`이 `since + keep`을 지났는지입니다. 더할 수 없을 만큼 먼 시각이면 거짓입니다.
fn elapsed(now: Timestamp, since: Timestamp, keep: Duration) -> bool {
    since.checked_add(keep).is_some_and(|limit| now >= limit)
}

/// 상태가 지워도 되는 오래된 것인지입니다([`Collector::prune`]).
fn stale(state: &SessionState, now: Timestamp) -> bool {
    match state.ended_at {
        Some(ended) => {
            elapsed(now, ended, ENDED_KEEP)
                && state
                    .changed_at
                    .is_none_or(|changed| !after(changed, ended, END_GRACE))
        }
        None => state
            .changed_at
            .is_some_and(|changed| elapsed(now, changed, IDLE_KEEP)),
    }
}

/// `at`이 `since + grace`보다 늦은지입니다.
fn after(at: Timestamp, since: Timestamp, grace: Duration) -> bool {
    since.checked_add(grace).is_some_and(|limit| at > limit)
}

/// 파일이 있으면 지웁니다. 없으면 그냥 지나갑니다.
fn remove_if_present(path: &Path) -> Result<(), AgentError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(AgentError::fs("delete", path, err)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = "caafa479-2eb5-46ea-a355-7cb7625fe2e2";

    #[test]
    fn a_fresh_state_carries_the_version_and_nothing_else() {
        let state = SessionState::default();
        assert_eq!(state.v, STATE_VERSION);
        assert!(state.path.is_empty() && state.files.is_empty() && state.tally.is_empty());
        assert_eq!((state.ended_at, state.changed_at), (None, None));
        assert!(
            serde_json::to_string(&state)
                .expect("serializable")
                .contains("\"v\":1")
        );
    }

    #[test]
    fn nothing_is_listed_or_pruned_before_the_hook_writes_anything() {
        let dir = tempfile::tempdir().expect("temp dir");
        let collector = Collector::new(dir.path().join("state"));
        assert!(collector.sessions().expect("none").is_empty());
        assert!(
            collector
                .prune(Timestamp::UNIX_EPOCH)
                .expect("none")
                .is_empty()
        );
        let scan = collector
            .scan(SESSION, Timestamp::UNIX_EPOCH, None, false)
            .expect("nothing to do");
        assert!(scan.rows.is_empty() && !scan.state_changed);
        assert!(!dir.path().join("state").exists(), "nothing is created");
    }

    #[test]
    fn stale_states_are_the_ended_and_the_long_idle_ones() {
        let at = |secs: i64| Timestamp::from_unix_secs(secs).expect("valid");
        let state = |ended: Option<i64>, changed: Option<i64>| SessionState {
            ended_at: ended.map(at),
            changed_at: changed.map(at),
            ..SessionState::default()
        };
        let day = 86_400;
        // 끝난 지 7일이 지났고, 끝난 뒤 1시간 안에만 바뀌었습니다.
        assert!(stale(&state(Some(0), Some(3_000)), at(7 * day)));
        assert!(!stale(&state(Some(0), Some(3_000)), at(7 * day - 1)));
        // 끝난 지 오래됐지만 그 뒤 늦게 바뀌었습니다(이어진 세션). 남깁니다.
        assert!(!stale(&state(Some(0), Some(7_200)), at(7 * day)));
        assert!(!stale(&state(Some(0), Some(3_601)), at(7 * day)));
        // 아직 안 끝났습니다.
        assert!(!stale(&state(None, Some(0)), at(7 * day)));
        // SessionEnd가 없고 30일 동안 바뀌지 않았습니다.
        assert!(stale(&state(None, Some(0)), at(30 * day)));
        assert!(!stale(&state(None, Some(0)), at(30 * day - 1)));
        // 한 번도 못 읽은 상태는 끝난 표시 없이는 지우지 않습니다.
        assert!(!stale(&state(None, None), at(400 * day)));
        assert!(stale(&state(Some(0), None), at(7 * day)));
        assert_eq!(ENDED_KEEP, Duration::seconds(7 * 86_400));
        assert_eq!(END_GRACE, Duration::seconds(3_600));
        assert_eq!(IDLE_KEEP, Duration::seconds(30 * 86_400));
    }

    #[test]
    fn a_writable_directory_is_left_alone_by_the_listing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let state = dir.path().join("state");
        let paths = layout::usage_paths_dir(&state);
        std::fs::create_dir_all(paths.join(SESSION)).expect("a directory with a session id name");
        std::fs::write(paths.join("notes.txt"), "x").expect("a file that is not ours");
        std::fs::write(paths.join("s-1"), "/tmp/a.jsonl").expect("not a session id shape");
        let collector = Collector::new(&state);
        assert_eq!(collector.sessions().expect("list"), Vec::<String>::new());
        assert!(
            collector
                .prune(Timestamp::UNIX_EPOCH)
                .expect("prune")
                .is_empty()
        );
        // 정리도 이름이 세션 id 모양인 파일만 봅니다.
        let cursors = layout::usage_cursors_dir(&state);
        std::fs::create_dir_all(&cursors).expect("cursors");
        std::fs::write(cursors.join("notes.json"), "x").expect("not ours");
        std::fs::write(cursors.join("m2-session.json"), "x").expect("not a session id shape");
        std::fs::create_dir_all(cursors.join(SESSION)).expect("a directory, not a file");
        assert!(
            collector
                .prune(Timestamp::UNIX_EPOCH)
                .expect("prune")
                .is_empty()
        );
        assert_eq!(
            std::fs::read_to_string(cursors.join("notes.json")).expect("kept"),
            "x"
        );
        assert_eq!(
            std::fs::read_to_string(cursors.join("m2-session.json")).expect("kept"),
            "x"
        );
        assert!(cursors.join(SESSION).is_dir());
    }
}
