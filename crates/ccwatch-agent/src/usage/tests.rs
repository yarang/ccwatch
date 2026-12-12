//! `usage` 모듈의 단위 시험 (docs/tasks/m8.md §1.5).
//!
//! 기록 파일 조각은 모두 손으로 만든 것입니다. 실제 기록 파일을 저장소에 넣지
//! 않습니다. 조각에는 대화 글과 경로가 **일부러** 심어 있습니다. 허브로 가는 본문과
//! 숫자 보고에 그 글자가 없는지 확인하기 위해서입니다.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::SystemTime;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::MAX_USAGE_BYTES;
use ccwatch_core::wire::MAX_USAGE_ROWS;
use ccwatch_core::wire::UsageCounters;
use ccwatch_core::wire::UsageRow;
use ccwatch_core::wire::UsageSource;
use ccwatch_core::wire::usage_batch_len;
use ccwatch_core::wire::usage_body;
use serde_json::Value;
use serde_json::json;

use super::Trigger;
use super::backfill;
use super::collect::Collector;
use super::collect::Scan;
use super::paths;
use crate::layout;

/// 세션 id입니다. 실제 Claude Code의 세션 id와 같은 UUID 모양의 글자입니다.
const SESSION: &str = "caafa479-2eb5-46ea-a355-7cb7625fe2e2";
/// 다른 세션 id 둘입니다(글자순으로 `OTHER`이 먼저입니다).
const OTHER: &str = "0f0f0f0f-1111-4222-8333-444444444444";
const THIRD: &str = "11111111-2222-4333-8444-555555555555";
/// Claude Code가 작업 디렉터리를 인코딩해 만드는 프로젝트 디렉터리 이름 비슷한
/// 글자입니다.
const PROJECT: &str = "-Users-me-secret-project";
const MODEL: &str = "claude-opus-5-5";

/// 심어 둔 글자들입니다. 허브로 가는 본문과 숫자 보고에 없어야 합니다.
const SECRETS: [&str; 5] = [
    "SECRET-CONVERSATION-TEXT",
    "secret-project",
    "secret_file.rs",
    "/Users/alice",
    "agent-a1.jsonl",
];

/// 기준 시각입니다: 2026-12-11T00:00:00Z.
const T0: i64 = 1_796_947_200;
const MINUTE: i64 = 60;
const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;

fn at(secs: i64) -> Timestamp {
    Timestamp::from_unix_secs(secs).expect("valid")
}

/// 응답 한 번의 토큰 수입니다(입력 `input`, 출력 `output`).
fn one(input: u64, output: u64) -> UsageCounters {
    UsageCounters {
        input,
        output,
        cache_creation: 49_033,
        cache_read: 41_736,
        thinking: 284,
        messages: 1,
    }
}

/// 응답 줄 조각입니다. 대화 글과 파일 경로가 내용 블록에 심어져 있습니다.
fn assistant(id: &str, at: &str, input: u64, output: u64, sidechain: bool) -> String {
    json!({
        "parentUuid": "p",
        "isSidechain": sidechain,
        "userType": "external",
        "cwd": "/Users/alice/secret-project",
        "sessionId": SESSION,
        "version": "2.1.329",
        "type": "assistant",
        "message": {
            "id": id,
            "model": MODEL,
            "role": "assistant",
            "content": [{
                "type": "tool_use",
                "id": "toolu_1",
                "name": "Edit",
                "input": {
                    "file_path": "/Users/alice/secret-project/src/secret_file.rs",
                    "old_string": "SECRET-CONVERSATION-TEXT",
                },
            }],
            "usage": {
                "input_tokens": input,
                "cache_creation_input_tokens": 49033,
                "cache_read_input_tokens": 41736,
                "output_tokens": output,
                "output_tokens_details": {"thinking_tokens": 284},
                "service_tier": "standard",
            },
        },
        "uuid": format!("u-{id}"),
        "timestamp": at,
    })
    .to_string()
}

/// 사용자 줄 조각입니다(응답이 아닙니다).
fn user(text: &str, at: &str) -> String {
    json!({
        "type": "user",
        "isSidechain": false,
        "cwd": "/Users/alice/secret-project",
        "sessionId": SESSION,
        "message": {"role": "user", "content": text},
        "timestamp": at,
    })
    .to_string()
}

/// 줄들을 개행으로 이어 붙입니다.
fn joined(lines: &[String]) -> String {
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent dirs");
    }
    std::fs::write(path, text).expect("write a transcript snippet");
}

fn append(path: &Path, text: &str) {
    use std::io::Write as _;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .expect("open a transcript snippet");
    file.write_all(text.as_bytes())
        .expect("append a transcript snippet");
}

/// 파일의 수정 시각을 둡니다.
fn touch(path: &Path, at: SystemTime) {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open to set the mtime");
    file.set_modified(at).expect("set the mtime");
}

/// 지금으로부터 `days`일 전입니다.
fn days_ago(days: u64) -> SystemTime {
    SystemTime::now() - Duration::from_secs(days * 86_400)
}

/// 기록 파일과 state 디렉터리가 든 임시 공간입니다.
struct Fixture {
    _dir: tempfile::TempDir,
    /// Claude Code의 `projects` 디렉터리입니다.
    projects: PathBuf,
    /// 에이전트의 state 디렉터리입니다.
    state: PathBuf,
    /// 프로젝트 디렉터리입니다.
    project: PathBuf,
    /// 세션의 본문 기록 파일입니다.
    main: PathBuf,
    /// 세션의 서브에이전트 디렉터리입니다.
    subagents: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let project = dir.path().join("home/.claude/projects").join(PROJECT);
        let main = project.join(format!("{SESSION}.jsonl"));
        let subagents = project.join(SESSION).join("subagents");
        std::fs::create_dir_all(subagents.join("model-calls")).expect("subagent dirs");
        Self {
            projects: dir.path().join("home/.claude/projects"),
            state: dir.path().join("state"),
            project,
            main,
            subagents,
            _dir: dir,
        }
    }

    /// hook이 세션의 경로를 적은 것으로 만듭니다.
    fn hooked(&self) -> &Self {
        assert!(
            paths::record(&self.state, SESSION, &self.main.display().to_string())
                .expect("record the path"),
            "the first record writes the file"
        );
        self
    }

    /// 이 프로젝트의 다른 세션의 본문 기록 파일 경로입니다.
    fn session_file(&self, session: &str) -> PathBuf {
        self.project.join(format!("{session}.jsonl"))
    }

    /// `name`의 서브에이전트 기록 파일 경로입니다.
    fn agent(&self, name: &str) -> PathBuf {
        self.subagents.join(name)
    }

    fn cursor(&self) -> PathBuf {
        layout::usage_cursor_path(&self.state, SESSION)
    }

    fn collector(&self) -> Collector {
        Collector::new(&self.state)
    }

    /// 본문 세션을 살핀 결과입니다.
    fn scan(&self, now: Timestamp, ended_at: Option<Timestamp>, everything: bool) -> Scan {
        self.collector()
            .scan(SESSION, now, ended_at, everything)
            .expect("a scan")
    }
}

/// 행의 열쇠입니다: (출처, 모델, 묶음 시각).
type Key = (UsageSource, String, String);

fn rows_of(scan: &Scan) -> BTreeMap<Key, UsageCounters> {
    scan.rows
        .iter()
        .map(|row| {
            (
                (
                    row.bucket.source,
                    row.bucket.model.clone(),
                    row.bucket.bucket.clone(),
                ),
                row.counters,
            )
        })
        .collect()
}

/// 2026-12-11의 `hour`시 묶음의 열쇠입니다.
fn key(source: UsageSource, hour: i64) -> Key {
    (
        source,
        MODEL.to_owned(),
        ccwatch_core::wire::usage_bucket(at(T0 + hour)),
    )
}

fn count(counters: &[(u64, u64)]) -> UsageCounters {
    counters
        .iter()
        .fold(UsageCounters::default(), |sum, (input, output)| {
            sum.saturating_add(one(*input, *output))
        })
}

/// 트리 안의 모든 키와 글자 값이 허용 목록 안에 있는지 확인합니다.
fn assert_only_allowed(node: &Value, keys: &[&str], texts: &[&str], where_: &str) {
    match node {
        Value::Object(map) => {
            for (name, value) in map {
                assert!(keys.contains(&name.as_str()), "{where_}: key {name:?}");
                assert_only_allowed(value, keys, texts, where_);
            }
        }
        Value::Array(items) => {
            for item in items {
                assert_only_allowed(item, keys, texts, where_);
            }
        }
        Value::String(text) => {
            assert!(texts.contains(&text.as_str()), "{where_}: text {text:?}");
        }
        Value::Number(_) | Value::Bool(_) | Value::Null => {}
    }
}

/// 심어 둔 글자가 글 어디에도 없는지 확인합니다.
fn assert_no_secrets(text: &str, what: &str) {
    for secret in SECRETS {
        assert!(
            !text.contains(secret),
            "{secret:?} leaked into {what}: {text}"
        );
    }
}

#[test]
fn a_scan_counts_main_and_subagent_transcripts_into_the_parent_session() {
    let fx = Fixture::new();
    // 본문: 같은 응답의 반복 줄 세 개(내용 블록마다 한 줄), 다른 응답 둘, 응답이 아닌
    // 줄(사용자, 깨진 줄, usage 없는 줄), 본문 파일에 든 서브에이전트 응답 하나.
    write(
        &fx.main,
        &joined(&[
            user(
                "SECRET-CONVERSATION-TEXT: 이 파일을 고쳐 줘",
                "2026-12-11T03:05:00.000Z",
            ),
            "{\"type\":\"assistant\",\"broken\"".to_owned(),
            assistant("msg_1", "2026-12-11T03:10:00.000Z", 2, 341, false),
            assistant("msg_1", "2026-12-11T03:10:01.000Z", 2, 341, false),
            assistant("msg_1", "2026-12-11T03:10:02.000Z", 2, 341, false),
            format!(
                "{{\"type\":\"assistant\",\"timestamp\":\"2026-12-11T03:12:00Z\",\"message\":{{\"id\":\"no_usage\",\"model\":\"{MODEL}\",\"content\":[]}}}}"
            ),
            assistant("msg_2", "2026-12-11T03:20:00.000Z", 3, 10, false),
            assistant("sub_9", "2026-12-11T03:30:00.000Z", 4, 20, true),
            assistant("msg_3", "2026-12-11T04:20:00.000Z", 5, 30, false),
        ]),
    );
    // 서브에이전트 파일 둘. 그 아래의 `model-calls/` 디렉터리와 `.jsonl`이 아닌 파일은
    // 보지 않습니다.
    write(
        &fx.agent("agent-a1.jsonl"),
        &joined(&[
            assistant("agent_a1", "2026-12-11T03:40:00.000Z", 6, 40, true),
            assistant("agent_a1", "2026-12-11T03:40:01.000Z", 6, 40, true),
            assistant("agent_a2", "2026-12-11T04:10:00.000Z", 7, 50, true),
        ]),
    );
    write(
        &fx.agent("agent-b2.jsonl"),
        &joined(&[assistant(
            "agent_b1",
            "2026-12-11T03:50:00.000Z",
            8,
            60,
            true,
        )]),
    );
    write(
        &fx.subagents
            .join("model-calls")
            .join(SESSION)
            .join("meta.jsonl"),
        &joined(&[assistant(
            "not_counted",
            "2026-12-11T03:55:00.000Z",
            999,
            999,
            true,
        )]),
    );
    write(
        &fx.subagents.join("notes.txt"),
        &joined(&[assistant(
            "not_counted_either",
            "2026-12-11T03:55:00.000Z",
            999,
            999,
            true,
        )]),
    );
    fx.hooked();

    let scan = fx.scan(at(T0), None, false);
    assert_eq!(scan.session_id, SESSION);
    assert!(scan.recounted && scan.state_changed);
    assert_eq!(
        rows_of(&scan),
        BTreeMap::from([
            (
                key(UsageSource::Main, 3 * HOUR),
                count(&[(2, 341), (3, 10)])
            ),
            (key(UsageSource::Main, 4 * HOUR), count(&[(5, 30)])),
            (
                key(UsageSource::Subagent, 3 * HOUR),
                count(&[(4, 20), (6, 40), (8, 60)])
            ),
            (key(UsageSource::Subagent, 4 * HOUR), count(&[(7, 50)])),
        ]),
        "서브에이전트 응답은 부모 세션의 subagent 묶음입니다"
    );

    // 상태 파일이 하나 생깁니다. 파일마다 읽기 위치가 들어 있고 이름순입니다.
    let text = std::fs::read_to_string(fx.cursor()).expect("a cursor file");
    let state: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(state["v"], 1);
    let files: Vec<&str> = state["files"]
        .as_object()
        .expect("files")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(files, ["agent-a1.jsonl", "agent-b2.jsonl", "main"]);
    for (name, file) in state["files"].as_object().expect("files") {
        let path = if name == "main" {
            fx.main.clone()
        } else {
            fx.agent(name)
        };
        assert_eq!(
            file["offset"].as_u64().expect("an offset"),
            std::fs::metadata(&path).expect("meta").len(),
            "{name}: the whole file was read"
        );
    }
    assert_eq!(state["changed_at"], "2026-12-11T00:00:00.000Z");
    assert!(state["ended_at"].is_null());
    // 상태 파일에는 기록 파일의 경로가 들어 있습니다. 기기 안의 파일이라 그렇습니다.
    assert!(text.contains(&fx.main.display().to_string()));
    // 상태 파일은 한 디렉터리 안에 하나이고 임시 파일은 남지 않습니다.
    let mut names = std::fs::read_dir(layout::usage_cursors_dir(&fx.state))
        .expect("list")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(names, [format!("{SESSION}.json")]);
}

#[test]
fn only_new_lines_are_read_and_only_changed_buckets_come_back() {
    let fx = Fixture::new();
    write(
        &fx.main,
        &joined(&[
            assistant("msg_1", "2026-12-11T03:10:00.000Z", 2, 10, false),
            assistant("msg_3", "2026-12-11T04:20:00.000Z", 5, 30, false),
        ]),
    );
    fx.hooked();
    let first = fx.scan(at(T0), None, false);
    assert_eq!(rows_of(&first).len(), 2);
    let saved = std::fs::read_to_string(fx.cursor()).expect("a cursor file");

    // 바뀐 것이 없으면 아무것도 돌아오지 않고 상태 파일도 다시 쓰지 않습니다.
    let idle = fx.scan(at(T0 + MINUTE), None, false);
    assert!(idle.rows.is_empty() && !idle.state_changed && !idle.recounted);
    assert_eq!(
        std::fs::read_to_string(fx.cursor()).expect("the cursor file"),
        saved
    );

    // 03시 묶음에 응답이 하나 더해졌습니다. 그 묶음의 누계만 돌아옵니다.
    append(
        &fx.main,
        &joined(&[assistant("msg_4", "2026-12-11T03:55:00.000Z", 1, 1, false)]),
    );
    let second = fx.scan(at(T0 + 2 * MINUTE), None, false);
    assert!(!second.recounted && second.state_changed);
    assert_eq!(
        rows_of(&second),
        BTreeMap::from([(key(UsageSource::Main, 3 * HOUR), count(&[(2, 10), (1, 1)]))])
    );

    // 응답이 아닌 줄만 더해지면 돌아오는 행은 없지만 읽기 위치는 앞으로 갑니다.
    append(
        &fx.main,
        &joined(&[user("다음 부탁", "2026-12-11T03:59:00.000Z")]),
    );
    let third = fx.scan(at(T0 + 3 * MINUTE), None, false);
    assert!(third.rows.is_empty());
    assert!(third.state_changed, "the offset moved");

    // 서브에이전트 파일이 새로 생기면 그 파일부터 읽습니다. 본문은 다시 읽지 않습니다.
    write(
        &fx.agent("agent-a1.jsonl"),
        &joined(&[assistant(
            "agent_a1",
            "2026-12-11T04:30:00.000Z",
            7,
            7,
            true,
        )]),
    );
    let fourth = fx.scan(at(T0 + 4 * MINUTE), None, false);
    assert_eq!(
        rows_of(&fourth),
        BTreeMap::from([(key(UsageSource::Subagent, 4 * HOUR), count(&[(7, 7)]))])
    );

    // 맞추기용 살피기(`everything`)는 세션의 모든 묶음을 돌려줍니다.
    let all = fx.scan(at(T0 + 5 * MINUTE), None, true);
    assert_eq!(rows_of(&all).len(), 3);
}

#[test]
fn a_torn_last_line_waits_for_its_newline() {
    let fx = Fixture::new();
    let whole = joined(&[assistant("msg_1", "2026-12-11T03:10:00.000Z", 2, 10, false)]);
    let torn = assistant("msg_2", "2026-12-11T03:20:00.000Z", 3, 20, false);
    write(&fx.main, &format!("{whole}{}", &torn[..torn.len() / 2]));
    fx.hooked();
    let scan = fx.scan(at(T0), None, false);
    assert_eq!(
        rows_of(&scan),
        BTreeMap::from([(key(UsageSource::Main, 3 * HOUR), count(&[(2, 10)]))]),
        "쓰는 중인 마지막 줄은 세지 않습니다"
    );
    // 줄이 완성되면 그때 셉니다.
    append(&fx.main, &format!("{}\n", &torn[torn.len() / 2..]));
    let scan = fx.scan(at(T0 + MINUTE), None, false);
    assert_eq!(
        rows_of(&scan),
        BTreeMap::from([(key(UsageSource::Main, 3 * HOUR), count(&[(2, 10), (3, 20)]))])
    );
}

#[test]
fn a_shrunken_or_rewritten_transcript_is_counted_again_from_the_start() {
    let fx = Fixture::new();
    write(
        &fx.main,
        &joined(&[
            assistant("msg_1", "2026-12-11T03:10:00.000Z", 2, 10, false),
            assistant("msg_2", "2026-12-11T04:20:00.000Z", 5, 30, false),
        ]),
    );
    write(
        &fx.agent("agent-a1.jsonl"),
        &joined(&[assistant(
            "agent_a1",
            "2026-12-11T04:30:00.000Z",
            7,
            7,
            true,
        )]),
    );
    fx.hooked();
    assert_eq!(fx.scan(at(T0), None, false).rows.len(), 3);

    // 본문 기록 파일이 잘렸습니다(줄어듦). 세션을 처음부터 다시 셉니다. 다시 세어
    // 보니 없는 묶음(04시의 본문)은 0인 행으로 돌아옵니다. 허브의 행도 그 0으로
    // 비워집니다.
    write(
        &fx.main,
        &joined(&[assistant("msg_1", "2026-12-11T03:10:00.000Z", 2, 10, false)]),
    );
    let scan = fx.scan(at(T0 + MINUTE), None, false);
    assert!(scan.recounted);
    assert_eq!(
        rows_of(&scan),
        BTreeMap::from([
            (key(UsageSource::Main, 3 * HOUR), count(&[(2, 10)])),
            (key(UsageSource::Main, 4 * HOUR), UsageCounters::default()),
            (key(UsageSource::Subagent, 4 * HOUR), count(&[(7, 7)])),
        ])
    );

    // 서브에이전트 파일이 줄어들어도 세션 전체를 다시 셉니다. 누계는 파일을 더한
    // 값이라 하나가 바뀌면 모두 다시 읽어야 합니다.
    write(&fx.agent("agent-a1.jsonl"), "");
    let scan = fx.scan(at(T0 + 2 * MINUTE), None, false);
    assert!(scan.recounted);
    assert_eq!(
        rows_of(&scan),
        BTreeMap::from([
            (key(UsageSource::Main, 3 * HOUR), count(&[(2, 10)])),
            (
                key(UsageSource::Subagent, 4 * HOUR),
                UsageCounters::default()
            ),
        ])
    );

    // 크기는 커졌지만 내용이 바뀌어 저장한 위치가 줄 가운데인 경우입니다.
    let whole = joined(&[
        assistant("msg_1", "2026-12-11T03:10:00.000Z", 2, 10, false),
        assistant("msg_2", "2026-12-11T04:20:00.000Z", 5, 30, false),
    ]);
    write(&fx.main, &whole);
    fx.scan(at(T0 + 3 * MINUTE), None, false);
    let offset = whole.len();
    let mut rewritten = "x".repeat(offset + 50);
    rewritten.push('\n');
    rewritten.push_str(&joined(&[assistant(
        "msg_9",
        "2026-12-11T05:20:00.000Z",
        9,
        90,
        false,
    )]));
    // 바뀐 파일의 `offset - 1`번째 바이트는 개행이 아닙니다(저장한 위치가 줄 가운데).
    assert_eq!(rewritten.as_bytes()[offset - 1], b'x');
    write(&fx.main, &rewritten);
    let scan = fx.scan(at(T0 + 4 * MINUTE), None, false);
    assert!(scan.recounted);
    assert_eq!(
        rows_of(&scan),
        BTreeMap::from([
            (key(UsageSource::Main, 3 * HOUR), UsageCounters::default()),
            (key(UsageSource::Main, 4 * HOUR), UsageCounters::default()),
            (key(UsageSource::Main, 5 * HOUR), count(&[(9, 90)])),
        ])
    );
}

#[test]
fn the_cursor_survives_a_restart_and_a_corrupt_one_is_rebuilt() {
    let fx = Fixture::new();
    let lines = joined(&[
        assistant("msg_1", "2026-12-11T03:10:00.000Z", 2, 10, false),
        assistant("msg_2", "2026-12-11T03:20:00.000Z", 3, 20, false),
    ]);
    write(&fx.main, &lines);
    fx.hooked();
    fx.scan(at(T0), None, false);

    // 다시 시작한 뒤(상태 파일에서 이어 읽기) 반복 줄이 더해지면 한 번만 셉니다.
    // 꼬리에 든 id라서입니다.
    append(
        &fx.main,
        &joined(&[
            assistant("msg_2", "2026-12-11T03:20:05.000Z", 3, 20, false),
            assistant("msg_3", "2026-12-11T03:30:00.000Z", 4, 30, false),
        ]),
    );
    let scan = fx.scan(at(T0 + MINUTE), None, false);
    assert_eq!(
        rows_of(&scan),
        BTreeMap::from([(
            key(UsageSource::Main, 3 * HOUR),
            count(&[(2, 10), (3, 20), (4, 30)])
        )]),
        "msg_2의 반복은 다시 세지 않습니다"
    );

    // 상태 파일이 깨지면 없는 것과 같습니다. 처음부터 다시 세어 같은 누계를 냅니다.
    write(&fx.cursor(), "not json{");
    let scan = fx.scan(at(T0 + 2 * MINUTE), None, false);
    assert!(scan.recounted);
    assert_eq!(
        rows_of(&scan),
        rows_of(&fx.scan(at(T0 + 3 * MINUTE), None, true))
    );
    let state: Value =
        serde_json::from_str(&std::fs::read_to_string(fx.cursor()).expect("a cursor file"))
            .expect("the cursor file is whole again");
    // 묶음은 글자가 아닌 열쇠라 JSON에서는 짝의 목록입니다.
    assert_eq!(
        state["tally"]["buckets"].as_array().expect("buckets").len(),
        1
    );

    // 기록 파일이 없어져도 오류가 아닙니다. 할 일이 없을 뿐입니다.
    std::fs::remove_file(&fx.main).expect("remove the transcript");
    let scan = fx.scan(at(T0 + 4 * MINUTE), None, false);
    assert!(scan.rows.is_empty() && !scan.state_changed && !scan.recounted);
    assert!(
        std::fs::read_to_string(fx.cursor())
            .expect("kept")
            .contains("tally")
    );
}

#[test]
fn a_new_path_for_the_same_session_starts_over() {
    let fx = Fixture::new();
    write(
        &fx.main,
        &joined(&[assistant("msg_1", "2026-12-11T03:10:00.000Z", 2, 10, false)]),
    );
    fx.hooked();
    fx.scan(at(T0), None, false);
    // hook이 같은 세션에 다른 경로를 적었습니다. 그 파일을 처음부터 셉니다.
    let moved = fx.main.with_file_name("moved.jsonl");
    write(
        &moved,
        &joined(&[
            assistant("msg_1", "2026-12-11T03:10:00.000Z", 2, 10, false),
            assistant("msg_7", "2026-12-11T06:10:00.000Z", 7, 70, false),
        ]),
    );
    assert!(paths::record(&fx.state, SESSION, &moved.display().to_string()).expect("record"));
    let scan = fx.scan(at(T0 + MINUTE), None, false);
    assert!(scan.recounted);
    assert_eq!(
        rows_of(&scan),
        BTreeMap::from([
            (key(UsageSource::Main, 3 * HOUR), count(&[(2, 10)])),
            (key(UsageSource::Main, 6 * HOUR), count(&[(7, 70)])),
        ])
    );
}

#[test]
fn a_hook_path_that_is_not_usable_is_ignored() {
    let fx = Fixture::new();
    write(
        &fx.main,
        &joined(&[assistant("msg_1", "2026-12-11T03:10:00.000Z", 2, 10, false)]),
    );
    // hook이 쓰지 않는 모양입니다. 수집기도 없는 것으로 봅니다.
    write(
        &layout::usage_path_file(&fx.state, SESSION),
        "relative/secret-project/caafa479.jsonl\n",
    );
    let scan = fx.scan(at(T0), None, false);
    assert!(scan.rows.is_empty() && !scan.state_changed);
    assert!(!fx.cursor().exists());
    // 이름이 세션 id 모양인 파일은 목록에 나옵니다. 세션 id 모양이 아닌 것은
    // 우리가 만든 것이 아니라 나오지 않습니다.
    assert_eq!(
        fx.collector().sessions().expect("list"),
        [SESSION.to_owned()]
    );
    std::fs::write(
        layout::usage_paths_dir(&fx.state).join("s-1"),
        "/tmp/a.jsonl\n",
    )
    .expect("not ours");
    assert_eq!(
        fx.collector().sessions().expect("list"),
        [SESSION.to_owned()]
    );
    fx.hooked();
    assert_eq!(fx.scan(at(T0), None, false).rows.len(), 1);
}

#[test]
fn ended_sessions_are_pruned_after_a_week_and_idle_ones_after_a_month() {
    let fx = Fixture::new();
    let scan = |session: &str, now: Timestamp, ended_at: Option<Timestamp>| {
        Collector::new(&fx.state)
            .scan(session, now, ended_at, false)
            .expect("a scan")
    };
    // 세 개의 세션을 hook이 적은 것으로 만듭니다.
    for session in [SESSION, OTHER, THIRD] {
        let file = fx.session_file(session);
        write(
            &file,
            &joined(&[assistant("msg_1", "2026-12-11T03:10:00.000Z", 2, 10, false)]),
        );
        assert!(paths::record(&fx.state, session, &file.display().to_string()).expect("record"));
    }
    assert_eq!(fx.collector().sessions().expect("list").len(), 3);

    // `SESSION`: SessionEnd 뒤 2시간 뒤에 다시 커졌습니다(이어진 세션). 끝난 표시가
    // 지워집니다.
    scan(SESSION, at(T0), Some(at(T0)));
    append(
        &fx.session_file(SESSION),
        &joined(&[assistant("msg_2", "2026-12-11T05:10:00.000Z", 3, 20, false)]),
    );
    scan(SESSION, at(T0 + 2 * HOUR), None);
    let state = |session: &str| -> Value {
        serde_json::from_str(
            &std::fs::read_to_string(layout::usage_cursor_path(&fx.state, session))
                .expect("a cursor file"),
        )
        .expect("json")
    };
    assert_eq!(
        state(SESSION)["ended_at"],
        Value::Null,
        "the stale end is forgotten"
    );
    assert_eq!(state(SESSION)["changed_at"], "2026-12-11T02:00:00.000Z");

    // `OTHER`: SessionEnd 뒤 10분 만에 마지막 줄이 하나 더해졌습니다. 끝난 뒤의
    // 일이라 끝난 표시는 그대로입니다.
    scan(OTHER, at(T0), Some(at(T0)));
    assert_eq!(state(OTHER)["ended_at"], "2026-12-11T00:00:00.000Z");
    append(
        &fx.session_file(OTHER),
        &joined(&[assistant("msg_2", "2026-12-11T03:40:00.000Z", 3, 20, false)]),
    );
    scan(OTHER, at(T0 + 10 * MINUTE), None);
    assert_eq!(state(OTHER)["ended_at"], "2026-12-11T00:00:00.000Z");

    // `THIRD`: 한 번도 끝나지 않았습니다(SessionEnd 없음).
    scan(THIRD, at(T0 + MINUTE), None);

    let collector = fx.collector();
    assert!(collector.prune(at(T0)).expect("prune").is_empty());
    assert!(
        collector
            .prune(at(T0 + 7 * DAY - 1))
            .expect("prune")
            .is_empty()
    );
    // 7일: 끝난 채로 둔 세션만 지워집니다. `paths/`와 `cursor/` 파일이 함께 사라집니다.
    assert_eq!(
        collector.prune(at(T0 + 7 * DAY)).expect("prune"),
        [OTHER.to_owned()]
    );
    assert!(!layout::usage_path_file(&fx.state, OTHER).exists());
    assert!(!layout::usage_cursor_path(&fx.state, OTHER).exists());
    assert_eq!(fx.collector().sessions().expect("list").len(), 2);
    // 끝난 적 없는 세션은 마지막 변경부터 30일입니다.
    assert!(
        collector
            .prune(at(T0 + 30 * DAY))
            .expect("prune")
            .is_empty()
    );
    assert_eq!(
        collector.prune(at(T0 + 30 * DAY + MINUTE)).expect("prune"),
        [THIRD.to_owned()],
        "SessionEnd 없이 30일 동안 바뀌지 않은 세션"
    );
    assert_eq!(
        collector
            .prune(at(T0 + 30 * DAY + 2 * HOUR))
            .expect("prune"),
        [SESSION.to_owned()],
        "이어지던 세션도 끝난 뒤 30일이면 지워집니다"
    );
    assert!(
        collector
            .prune(at(T0 + 400 * DAY))
            .expect("prune")
            .is_empty()
    );
    // 기록 파일은 건드리지 않습니다. 상태를 지운 뒤 hook이 경로를 다시 적으면 처음부터
    // 다시 읽어 같은 누계를 냅니다.
    for session in [SESSION, OTHER, THIRD] {
        assert!(fx.session_file(session).exists(), "{session}");
    }
    assert!(paths::record(&fx.state, SESSION, &fx.main.display().to_string()).expect("record"));
    let again = fx.scan(at(T0), None, false);
    assert!(again.recounted);
    assert_eq!(
        rows_of(&again),
        BTreeMap::from([
            (key(UsageSource::Main, 3 * HOUR), count(&[(2, 10)])),
            (key(UsageSource::Main, 5 * HOUR), count(&[(3, 20)])),
        ])
    );
}

#[test]
fn the_request_body_carries_only_ids_models_and_integers() {
    let fx = Fixture::new();
    write(
        &fx.main,
        &joined(&[
            user("SECRET-CONVERSATION-TEXT", "2026-12-11T03:05:00.000Z"),
            assistant("msg_1", "2026-12-11T03:10:00.000Z", 2, 341, false),
            assistant("msg_2", "2026-12-11T03:59:59.999Z", 3, 10, true),
        ]),
    );
    write(
        &fx.agent("agent-a1.jsonl"),
        &joined(&[assistant(
            "agent_a1",
            "2026-12-11T03:40:00.000Z",
            6,
            40,
            true,
        )]),
    );
    fx.hooked();
    let scan = fx.scan(at(T0), None, false);
    // 보내는 쪽(`ship`)과 같은 방식으로 행과 본문을 만듭니다.
    let rows: Vec<UsageRow> = scan
        .rows
        .iter()
        .map(|row| {
            UsageRow::new(
                scan.session_id.as_str(),
                &row.bucket.model,
                row.bucket.source,
                &row.bucket.bucket,
                row.counters,
            )
            .expect("a valid row")
        })
        .collect();
    let body = usage_body("mac-a", &rows).expect("fits");

    // 대화 글, 파일 경로, 파일 이름, 작업 디렉터리는 본문 어디에도 없습니다.
    assert_no_secrets(&body, "the usage request body");
    for word in [
        ".jsonl",
        "\"message\"",
        "\"content\"",
        "\"prompt\"",
        "\"cwd\"",
        "\"path\"",
        "\"transcript\"",
    ] {
        assert!(!body.contains(word), "{word:?} leaked: {body}");
    }
    // 트리의 모든 키와 글자 값이 허용 목록 안에 있습니다.
    let tree: Value = serde_json::from_str(&body).expect("json");
    assert_only_allowed(
        &tree,
        &[
            "host",
            "rows",
            "session_id",
            "model",
            "source",
            "bucket",
            "input",
            "output",
            "cache_creation",
            "cache_read",
            "thinking",
            "messages",
        ],
        &[
            "mac-a",
            SESSION,
            MODEL,
            "main",
            "subagent",
            "2026-12-11T03:00:00Z",
        ],
        "the usage request body",
    );
    assert_eq!(
        tree,
        json!({
            "host": "mac-a",
            "rows": [
                {
                    "session_id": SESSION,
                    "model": MODEL,
                    "source": "main",
                    "bucket": "2026-12-11T03:00:00Z",
                    "input": 2,
                    "output": 341,
                    "cache_creation": 49033,
                    "cache_read": 41736,
                    "thinking": 284,
                    "messages": 1,
                },
                {
                    "session_id": SESSION,
                    "model": MODEL,
                    "source": "subagent",
                    "bucket": "2026-12-11T03:00:00Z",
                    "input": 9,
                    "output": 50,
                    "cache_creation": 98066,
                    "cache_read": 83472,
                    "thinking": 568,
                    "messages": 2,
                },
            ],
        })
    );
    // 상태 파일(기기 안)에는 경로가 있지만 허브로 가는 것은 위 본문뿐입니다.
    assert!(
        std::fs::read_to_string(fx.cursor())
            .expect("cursor")
            .contains("secret-project")
    );
}

#[test]
fn backfill_reads_recent_transcripts_and_reports_numbers_only() {
    let fx = Fixture::new();
    // `SESSION`: 모든 파일이 방금 바뀌었습니다.
    write(
        &fx.main,
        &joined(&[
            user("SECRET-CONVERSATION-TEXT", "2026-12-11T03:05:00.000Z"),
            assistant("msg_1", "2026-12-11T03:10:00.000Z", 2, 10, false),
            assistant("msg_1", "2026-12-11T03:10:01.000Z", 2, 10, false),
        ]),
    );
    write(
        &fx.agent("agent-a1.jsonl"),
        &joined(&[assistant(
            "agent_a1",
            "2026-12-11T04:10:00.000Z",
            7,
            7,
            true,
        )]),
    );
    // `OTHER`: 본문과 서브에이전트 파일 모두 40일 전에 바뀌었습니다.
    let old = fx.session_file(OTHER);
    write(
        &old,
        &joined(&[assistant("old_1", "2026-11-01T03:10:00.000Z", 1, 1, false)]),
    );
    let old_dir = fx.project.join(OTHER).join("subagents");
    let old_agent = old_dir.join("agent-old.jsonl");
    write(
        &old_agent,
        &joined(&[assistant("old_a", "2026-11-01T04:10:00.000Z", 5, 5, true)]),
    );
    // 지금(실제 시계)을 기준으로 40일 전입니다. 시험이 언제 돌아도 30일 안팎입니다.
    let forty_days_ago = days_ago(40);
    touch(&old, forty_days_ago);
    touch(&old_agent, forty_days_ago);
    // `THIRD`: 본문은 40일 전, 서브에이전트 파일은 방금 바뀌었습니다.
    let third = fx.session_file(THIRD);
    write(
        &third,
        &joined(&[assistant("old_1", "2026-11-02T03:10:00.000Z", 1, 1, false)]),
    );
    let third_agent = fx
        .project
        .join(THIRD)
        .join("subagents")
        .join("agent-new.jsonl");
    write(
        &third_agent,
        &joined(&[assistant("new_a", "2026-12-10T04:10:00.000Z", 5, 5, true)]),
    );
    touch(&third, forty_days_ago);
    // 세션 id 모양이 아닌 파일과 디렉터리는 보지 않습니다.
    write(
        &fx.project.join("notes.jsonl"),
        &joined(&[assistant("n", "2026-12-11T03:10:00.000Z", 999, 9, false)]),
    );
    std::fs::create_dir_all(fx.project.join(format!("{OTHER}.jsonl.bak")))
        .expect("a directory that is not a transcript");

    let options = |days: i64| backfill::Options {
        projects_dir: fx.projects.clone(),
        since: time::Duration::days(days),
    };
    let shape = |gathered: &backfill::Gathered| -> BTreeSet<(String, String, String)> {
        gathered
            .rows
            .iter()
            .map(|row| {
                (
                    row.session_id.clone(),
                    row.source.clone(),
                    row.bucket.clone(),
                )
            })
            .collect()
    };
    let shape_at = |day: &str, hour: u32| format!("{day}T{hour:02}:00:00Z");

    // 기본 30일: 40일 전에만 바뀐 `OTHER`는 빠집니다. `THIRD`는 서브에이전트 파일이
    // 방금 바뀌어 들어갑니다(본문 파일도 함께 읽습니다).
    let gathered = backfill::scan(options(30)).expect("scan");
    assert_eq!(
        gathered.report,
        backfill::Report {
            sessions: 2,
            files: 4,
            rows: 4,
            responses: 5,
            skipped: 1,
            unreadable: 0,
            batches: 0,
            sent: false,
            counters: count(&[(2, 10), (7, 7), (1, 1), (5, 5)]),
        }
    );
    assert_eq!(
        shape(&gathered),
        BTreeSet::from([
            (
                THIRD.to_owned(),
                "main".to_owned(),
                shape_at("2026-11-02", 3)
            ),
            (
                THIRD.to_owned(),
                "subagent".to_owned(),
                shape_at("2026-12-10", 4)
            ),
            (
                SESSION.to_owned(),
                "main".to_owned(),
                shape_at("2026-12-11", 3)
            ),
            (
                SESSION.to_owned(),
                "subagent".to_owned(),
                shape_at("2026-12-11", 4)
            ),
        ])
    );
    // 다시 읽어도 같습니다.
    assert_eq!(backfill::scan(options(30)).expect("scan"), gathered);
    // 60일: `OTHER`도 읽습니다(본문과 서브에이전트 파일).
    let wider = backfill::scan(options(60)).expect("scan");
    assert_eq!(shape(&wider).len(), 6);
    assert_eq!(
        (wider.report.sessions, wider.report.files, wider.report.rows),
        (3, 6, 6)
    );
    // 1일: 방금 바뀐 것만 있습니다(30일과 같은 두 세션).
    assert_eq!(backfill::scan(options(1)).expect("scan"), gathered);
    // 숫자 보고에 경로나 내용이 들어 있지 않습니다.
    assert_no_secrets(&format!("{:?}", wider.report), "the backfill report");
    assert_no_secrets(&format!("{gathered:?}"), "the gathered rows");
    // `projects/`가 없으면 조용히 끝납니다.
    let none = backfill::Options {
        projects_dir: fx.state.join("nowhere"),
        since: time::Duration::days(30),
    };
    let empty = backfill::scan(none).expect("scan");
    assert!(empty.rows.is_empty());
    assert_eq!(empty.report, backfill::Report::default());
}

#[cfg(unix)]
#[test]
fn backfill_skips_a_file_it_cannot_read_and_counts_it() {
    use std::os::unix::fs::PermissionsExt;
    // SAFETY: `geteuid`는 프로세스의 유효 사용자 id를 읽기만 합니다.
    if unsafe { libc::geteuid() } == 0 {
        // root는 권한 비트를 거스르고 읽습니다. 이 시험은 root에서는 뜻이 없습니다.
        return;
    }
    let fx = Fixture::new();
    write(
        &fx.main,
        &joined(&[assistant("msg_1", "2026-12-11T03:10:00.000Z", 2, 10, false)]),
    );
    let locked = fx.agent("agent-a1.jsonl");
    write(
        &locked,
        &joined(&[assistant(
            "agent_a1",
            "2026-12-11T04:10:00.000Z",
            7,
            7,
            true,
        )]),
    );
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod 000");
    let gathered = backfill::scan(backfill::Options {
        projects_dir: fx.projects.clone(),
        since: time::Duration::days(30),
    })
    .expect("scan");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).expect("chmod 600");
    assert_eq!((gathered.report.files, gathered.report.unreadable), (1, 1));
    assert_eq!(gathered.rows.len(), 1);
    assert_eq!(gathered.rows[0].source, "main");
}

#[test]
fn batches_are_capped_by_rows_and_by_bytes() {
    let bucket = |index: usize| {
        ccwatch_core::wire::usage_bucket(at(i64::try_from(index).expect("small") * HOUR))
    };
    let row = |index: usize| {
        UsageRow::new(SESSION, MODEL, UsageSource::Main, bucket(index), one(1, 1))
            .expect("a valid row")
    };
    let rows: Vec<UsageRow> = (0..MAX_USAGE_ROWS + 5).map(row).collect();
    assert_eq!(usage_batch_len(&rows), MAX_USAGE_ROWS);
    assert_eq!(usage_batch_len(&rows[..MAX_USAGE_ROWS]), MAX_USAGE_ROWS);
    assert_eq!(usage_batch_len(&rows[..3]), 3);
    assert_eq!(usage_batch_len(&[]), 0);
    // 잘라 낸 차례로 모으면 원래 목록입니다.
    let mut rest = rows.as_slice();
    let mut batches = Vec::new();
    while !rest.is_empty() {
        let len = usage_batch_len(rest);
        let body = usage_body("mac-b", &rest[..len]).expect("a valid body");
        assert!(body.len() <= MAX_USAGE_BYTES);
        batches.push(len);
        rest = &rest[len..];
    }
    assert_eq!(batches, [MAX_USAGE_ROWS, 5]);

    // 긴 이름과 큰 수 때문에 바이트 상한이 먼저 걸리면 행 수 상한 전에 멈춥니다.
    let fat = |index: usize| {
        UsageRow::new(
            "s".repeat(100),
            "모".repeat(100),
            UsageSource::Subagent,
            bucket(index),
            UsageCounters {
                input: i64::MAX as u64,
                output: i64::MAX as u64,
                cache_creation: i64::MAX as u64,
                cache_read: i64::MAX as u64,
                thinking: i64::MAX as u64,
                messages: i64::MAX as u64,
            },
        )
        .expect("a valid row")
    };
    let fat: Vec<UsageRow> = (0..MAX_USAGE_ROWS).map(fat).collect();
    assert!(usage_batch_len(&fat) < MAX_USAGE_ROWS);
    let mut rest = fat.as_slice();
    let mut bodies = 0_usize;
    while !rest.is_empty() {
        let len = usage_batch_len(rest);
        assert!(len > 0, "the first row always fits on its own");
        let body = usage_body("mac-b", &rest[..len]).expect("a valid body");
        assert!(body.len() <= MAX_USAGE_BYTES, "{}", body.len());
        bodies += 1;
        rest = &rest[len..];
    }
    assert!(bodies >= 2, "fat rows need more than one request: {bodies}");
}

#[test]
fn triggers_come_only_from_the_four_events() {
    let envelope = |event: &str| {
        serde_json::from_value(json!({
            "v": 1, "provider": "claude", "host": "mac-b", "seq": 1,
            "ts": "2026-12-11T03:00:00.000Z", "claude_pid": null, "proc_start": null,
            "event": event, "session_id": SESSION, "cwd": "/work", "data": {}
        }))
        .expect("an envelope")
    };
    assert_eq!(
        Trigger::of(&envelope("SessionEnd")),
        Some(Trigger {
            session_id: SESSION.to_owned(),
            ended_at: Timestamp::parse("2026-12-11T03:00:00.000Z").ok(),
        })
    );
    for event in ["Stop", "SubagentStop", "PreCompact"] {
        assert_eq!(
            Trigger::of(&envelope(event)),
            Some(Trigger {
                session_id: SESSION.to_owned(),
                ended_at: None
            }),
            "{event}"
        );
    }
    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "Notification",
        "PostCompact",
        "SubagentStart",
        "StopFailure",
    ] {
        assert_eq!(Trigger::of(&envelope(event)), None, "{event}");
    }
    assert_eq!(super::DEFAULT_SCAN_INTERVAL, Duration::from_secs(60));
    assert_eq!(super::ID_TAIL, 200);
    assert_eq!(super::ENDED_KEEP.whole_seconds(), 7 * 86_400);
    assert_eq!(super::IDLE_KEEP.whole_seconds(), 30 * 86_400);
    assert_eq!(super::END_GRACE.whole_seconds(), 3_600);
}
