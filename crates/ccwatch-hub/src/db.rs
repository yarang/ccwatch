//! SQLite 열기와 스키마마이그레이션.
//!
//! - WAL 모드와 `busy_timeout`으로 엽니다(설계 §3.1-5). 쓰는 곳은 허브 하나뿐이지만,
//!   백업 도구나 손으로 열었을 때 멈추지 않기 위해서입니다.
//! - `synchronous`는 건드리지 않습니다. WAL의 기본값은 `FULL`이라 커밋은 디스크에
//!   닿은 뒤 돌아옵니다. 에이전트는 2xx를 받은 뒤에만 spool 커서를 옮기므로, 전원
//!   손실로 마지막 커밋이 사라지면 그 이벤트는 영영 없어집니다.
//! - 스키마는 `schema_version` 표와 번호가 붙은마이그레이션로 관리합니다. 각마이그레이션는 한
//!   트랜잭션 안에서 돌므로 절반만 적용되지 않습니다.

use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;
use rusqlite::TransactionBehavior;

use crate::error::HubError;

/// 다른 연결이 잠금을 놓기를 기다리는 최대 시간입니다.
const BUSY_TIMEOUT: Duration = Duration::from_secs(10);

/// 번호가 붙은마이그레이션입니다. `MIGRATIONS[n-1]`은 `n`번 스키마를 만듭니다.
///
/// 새 스키마 변경은 **목록 끝에** 붙입니다. 한 번 배포된 항목은 고치지 않습니다.
/// 번호는 1부터 끝까지 빈칸 없이 이어져야 합니다. 9번(M11)과 10번(유령 숨김)은 두 갈래에서
/// 따로 만들어져 합쳐졌습니다. 10번은 `IF NOT EXISTS`로 어느 쪽 DB에서도 멱등입니다.
const MIGRATIONS: &[&str] = &[
    // 1: M1 초기 스키마 (설계 §5.3).
    "
    CREATE TABLE hosts (
        host_id                  INTEGER PRIMARY KEY,
        name                     TEXT NOT NULL UNIQUE,
        display_name             TEXT,
        tailscale_ip             TEXT,
        os                       TEXT,
        agent_version            TEXT,
        capabilities_json        TEXT,
        last_heartbeat_at        TEXT,
        status                   TEXT NOT NULL DEFAULT 'offline'
                                 CHECK (status IN ('online', 'offline')),
        heartbeat_processes_json TEXT
    );

    CREATE TABLE sessions (
        session_id           TEXT PRIMARY KEY,
        host_id              INTEGER NOT NULL REFERENCES hosts(host_id),
        pid                  INTEGER,
        proc_start           TEXT,
        name                 TEXT,
        cwd                  TEXT,
        project              TEXT,
        entrypoint           TEXT,
        model                TEXT,
        permission_mode      TEXT,
        state                TEXT NOT NULL,
        state_since          TEXT NOT NULL,
        last_event_at        TEXT NOT NULL,
        last_tool            TEXT,
        last_prompt_excerpt  TEXT,
        subagents_active     INTEGER NOT NULL DEFAULT 0,
        started_at           TEXT NOT NULL,
        ended_at             TEXT,
        end_reason           TEXT,
        parent_session_id    TEXT,
        lineage_kind         TEXT,
        missing_beats        INTEGER NOT NULL DEFAULT 0,
        acked_at             TEXT,
        view_json            TEXT NOT NULL
    );
    CREATE INDEX sessions_host_pid ON sessions(host_id, pid, proc_start);
    CREATE INDEX sessions_host_state ON sessions(host_id, state);
    CREATE INDEX sessions_ended_at ON sessions(ended_at);

    CREATE TABLE events (
        host_id     INTEGER NOT NULL REFERENCES hosts(host_id),
        seq         INTEGER NOT NULL,
        session_id  TEXT NOT NULL,
        event       TEXT NOT NULL,
        ts          TEXT NOT NULL,
        received_at TEXT NOT NULL,
        data_json   TEXT NOT NULL,
        PRIMARY KEY (host_id, seq)
    ) WITHOUT ROWID;
    CREATE INDEX events_received_at ON events(received_at);
    CREATE INDEX events_session ON events(session_id);

    -- M1에서는 만들기만 하고 쓰지 않습니다. 원격 조작은 M3에서 들어옵니다(§8).
    CREATE TABLE actions (
        action_id     TEXT PRIMARY KEY,
        session_id    TEXT,
        host_id       INTEGER,
        kind          TEXT CHECK (kind IN ('kill', 'resume')),
        requested_at  TEXT,
        requested_by  TEXT,
        expires_at    TEXT,
        nonce         TEXT,
        status        TEXT CHECK (status IN
                     ('pending', 'delivered', 'succeeded', 'rejected', 'failed', 'expired')),
        result_detail TEXT,
        completed_at  TEXT
    );
    ",
    // 2: M2 — 세션의 출처(`origin`)와 알림 기록 (docs/tasks/m2.md §1, §5).
    //
    // M1 행은 `origin`을 적지 않았으므로 기본값 `events`로 읽힙니다. 알림 행은
    // 상태 변화와 **같은 트랜잭션**에서 들어오고(허브가 다시 시작해도 빠지거나
    // 반복되지 않습니다), 보내는 쪽만 `status`를 바꿉니다.
    "
    ALTER TABLE sessions ADD COLUMN origin TEXT NOT NULL DEFAULT 'events'
        CHECK (origin IN ('events', 'heartbeat'));

    CREATE TABLE notifications (
        episode    TEXT PRIMARY KEY,
        kind       TEXT NOT NULL,
        session_id TEXT,
        host_id    INTEGER REFERENCES hosts(host_id),
        created_at TEXT NOT NULL,
        sent_at    TEXT,
        status     TEXT NOT NULL DEFAULT 'pending'
                   CHECK (status IN ('pending', 'sent', 'failed', 'suppressed')),
        attempts   INTEGER NOT NULL DEFAULT 0,
        last_error TEXT
    );
    CREATE INDEX notifications_created_at ON notifications(created_at);
    CREATE INDEX notifications_status ON notifications(status);

    -- 세션 상세 화면은 한 세션의 이벤트를 `seq` 내림차순으로 읽습니다.
    -- `(session_id)`만 든 옛 색인은 그 정렬을 도와주지 못해 대체합니다.
    DROP INDEX events_session;
    CREATE INDEX events_session_seq ON events(session_id, seq);
    ",
    // 3: M3 — 원격 조작 (docs/tasks/m3.md §1, 설계 §5.3·§8).
    //
    // M1의 `actions` 표는 만들기만 하고 비어 있습니다. 기기가 검사할 값을 요청 시점의
    // 세션 행에서 베껴 적는 열(`pid`·`proc_start`·`cwd`)과, 전달·보고·만료를 따라가는
    // 열을 덧붙입니다. `tmux_session`은 성공한 resume의 결과로만 채워집니다.
    //
    // 색인은 두 읽기 경로를 위한 것입니다. 기기가 자기 `pending` 조작을 찾는 쿼리
    // (`host_id`, `status`)와, 한 세션의 진행 중인 조작과 최근 이력을 읽는 쿼리
    // (`session_id`, `requested_at`)입니다.
    "
    ALTER TABLE actions ADD COLUMN pid INTEGER;
    ALTER TABLE actions ADD COLUMN proc_start TEXT;
    ALTER TABLE actions ADD COLUMN cwd TEXT;
    ALTER TABLE actions ADD COLUMN delivered_at TEXT;
    ALTER TABLE actions ADD COLUMN tmux_session TEXT;
    CREATE INDEX actions_host_status ON actions(host_id, status);
    CREATE INDEX actions_session ON actions(session_id, requested_at);
    ",
    // 4: M4 — 세션이 마지막으로 끝난(죽은) 허브 시각 (docs/tasks/m4.md §5).
    //
    // `ended_at` 은 세션이 살아나면 비워집니다(보관 기간과 API 의 `ended_at` 를
    // 위해). 그래서 "마지막으로 끝난 때" 를 따로 남기고 지우지 않습니다. 상세
    // 화면의 tmux 붙기 명령은 성공한 resume 이 이 시각보다 나중일 때만 보입니다.
    // resume 뒤에 다시 죽었다가 다른 방법(사용자가 직접 `claude --resume`)으로
    // 살아난 세션에는 붙을 tmux 세션이 이미 없기 때문입니다.
    //
    // 이미 있는 데이터베이스에는 앞선 마이그레이션의 `ended_at` 으로 채워 둡니다.
    // 끝나지 않은 세션은 비어 있고, "끝난 적 없음" 으로 읽힙니다.
    "
    ALTER TABLE sessions ADD COLUMN last_ended_at TEXT;
    UPDATE sessions SET last_ended_at = ended_at WHERE ended_at IS NOT NULL;
    ",
    // 5: M5 2단계 — 작은 값을 글로 보관하는 `kv` 표 (docs/tasks/m5-2.md §2).
    //
    // Mattermost 고정 상태 글의 id와 그 글이 든 채널을 남기는 데 씁니다. 허브가 다시
    // 시작해도 같은 글을 고치게 하기 위해서입니다. 세션·이벤트처럼 보관 기간이 있는
    // 행이 아니라 설정에 딸린 작은 값이라, 표는 이름 없이 글 한 쌍만 듭니다.
    "
    CREATE TABLE kv (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
    ",
    // 6: M6 1단계 — 상태 전이 기록 (docs/tasks/m6.md §1.2).
    //
    // 세션 상태가 바뀐 순간과 기기의 접속·끊김을 상태 변화와 **같은 트랜잭션**에서
    // 적습니다. `dead`·기기 `offline`은 이벤트가 아니어서 이벤트를 다시 접어도
    // 되살아나지 않으므로 따로 둡니다. `idle`·`unknown`은 읽을 때 계산하므로 적지
    // 않습니다. 보관 기간은 `events`와 같은 30일입니다(`Store::retain`).
    //
    // 색인은 세 읽기 경로를 위한 것입니다. 시점을 정해 읽는 쿼리(`at`), 한 세션의
    // 전이를 시각순으로 읽는 쿼리(`session_id`, `at`), 한 기기의 접속·끊김을 읽는
    // 쿼리(`host_id`, `at`)입니다.
    //
    // 이미 있는 데이터베이스에는 **현재** 모습으로 한 행씩 채웁니다. 지난 이력은
    // 되살리지 않습니다(이 표는 배포 시점부터 쌓입니다). 세션은 지금 상태에 들어간
    // 시각(`state_since`)부터 지금까지 같은 상태였으므로 그 사실만 적습니다. 기기는
    // 마지막 하트비트 시각(없으면 지금)의 상태입니다.
    "
    CREATE TABLE transitions (
        id          INTEGER PRIMARY KEY,
        at          TEXT NOT NULL,
        kind        TEXT NOT NULL CHECK (kind IN ('session', 'host')),
        session_id  TEXT,
        host_id     INTEGER NOT NULL REFERENCES hosts(host_id),
        state       TEXT NOT NULL,
        tool        TEXT
    );
    CREATE INDEX transitions_at ON transitions(at);
    CREATE INDEX transitions_session ON transitions(session_id, at);
    CREATE INDEX transitions_host ON transitions(host_id, at);

    INSERT INTO transitions (at, kind, session_id, host_id, state, tool)
    SELECT s.state_since, 'session', s.session_id, s.host_id, s.state,
           CASE WHEN s.state = 'working' THEN s.last_tool END
    FROM sessions s;

    INSERT INTO transitions (at, kind, session_id, host_id, state, tool)
    SELECT COALESCE(h.last_heartbeat_at, strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
           'host', NULL, h.host_id, h.status, NULL
    FROM hosts h;
    ",
    // 7: M8 1단계 — 토큰 사용량 누계 표 (docs/tasks/m8.md §1.4).
    //
    // 기기가 세션·모델·출처·1시간 묶음마다 **누계**를 보내고 허브는 덮어씁니다. 같은
    // 행을 다시 보내도 결과가 같습니다(멱등). 묶음 시각 `bucket`은 UTC 정시의 고정 길이
    // RFC 3339 글자(`2026-12-11T03:00:00.000Z`)라 글자순 정렬이 시각순서입니다.
    //
    // `host`는 기기 이름입니다. `hosts`를 가리키는 외래 키가 아닙니다. 설정에서 빠진
    // 기기의 행도 보관 기간까지는 보여야 하기 때문입니다.
    //
    // 색인은 세 읽기 경로를 위한 것입니다. 기간으로 읽는 쿼리(`bucket`), 한 기기의
    // 기간(`host`, `bucket`), 그리고 세션 목록·상세가 세션 id로 읽는 쿼리
    // (`session_id`). 기본 키는 `host`로 시작해 세션 id만으로는 기본 키 색인을 쓸
    // 수 없습니다.
    //
    // 보관 기간은 이벤트(30일)와 별도로 400일이고(`Store::retain`) 기준은 허브가 받은
    // 시각(`updated_at`)입니다. 이 표에는 채우기(`ccwatch usage backfill`)로 과거의
    // 묶음이 들어올 수 있어 묶음 시각이 아니라 받은 시각으로 셉니다. 다른 표와 같이
    // 기기 시계가 틀려도 보관 기간이 틀리지 않게 하기 위해서입니다.
    "
    CREATE TABLE usage (
        host           TEXT NOT NULL,
        session_id     TEXT NOT NULL,
        model          TEXT NOT NULL,
        source         TEXT NOT NULL CHECK (source IN ('main', 'subagent')),
        bucket         TEXT NOT NULL,
        input          INTEGER NOT NULL CHECK (input >= 0),
        output         INTEGER NOT NULL CHECK (output >= 0),
        cache_creation INTEGER NOT NULL CHECK (cache_creation >= 0),
        cache_read     INTEGER NOT NULL CHECK (cache_read >= 0),
        thinking       INTEGER NOT NULL CHECK (thinking >= 0),
        messages       INTEGER NOT NULL CHECK (messages >= 0),
        updated_at     TEXT NOT NULL,
        PRIMARY KEY (host, session_id, model, source, bucket)
    ) WITHOUT ROWID;
    CREATE INDEX usage_bucket ON usage(bucket);
    CREATE INDEX usage_host_bucket ON usage(host, bucket);
    CREATE INDEX usage_session ON usage(session_id);
    ",
    // 8: M9 1단계 — 세션 사이 메시지 경로 표 `session_links` (docs/tasks/m9.md §1).
    //
    // `events`의 기본 키가 `(host_id, seq)`라 `seq`만으로는 기기 사이에서 유일하지 않습니다.
    // 그래서 받는 이벤트를 `(receiver_host_id, receiver_event_seq)` 쌍의 `UNIQUE` 제약으로
    // 식별합니다. 초기 채우기나 재실행 때 `INSERT OR IGNORE`로 같은 이벤트가 두 번 들어가지
    // 않습니다.
    //
    // 보관 기간은 `events`와 같은 30일입니다(`Store::retain`). 세션 행이 지워져도 링크 읽기에
    // 문제가 없도록 세션 id에는 외래 키를 두지 않고 `receiver_host_id`만 `hosts`를 가리킵니다.
    "
    CREATE TABLE session_links (
        id                 INTEGER PRIMARY KEY,
        ts                 TEXT NOT NULL,
        receiver_session   TEXT NOT NULL,
        sender_session     TEXT,
        sender_label       TEXT NOT NULL,
        sender_kind        TEXT NOT NULL CHECK (sender_kind IN ('session', 'local', 'bridge')),
        sender_ref         TEXT NOT NULL,
        matched_by         TEXT NOT NULL CHECK (matched_by IN ('name+tool', 'name', 'tool', 'none')),
        receiver_host_id   INTEGER NOT NULL REFERENCES hosts(host_id),
        receiver_event_seq INTEGER NOT NULL,
        UNIQUE (receiver_host_id, receiver_event_seq)
    );
    CREATE INDEX session_links_ts ON session_links(ts);
    CREATE INDEX session_links_receiver ON session_links(receiver_session, ts);
    CREATE INDEX session_links_sender ON session_links(sender_session, ts);
    ",
    // 9: M11 1단계 — 기기의 CPU 아키텍처(`arch`)와 최초 관측 시각(`first_seen_at`)
    // (docs/tasks/m11.md 1단계).
    //
    // - `arch`는 최신 하트비트가 보낸 `std::env::consts::ARCH` 값입니다(`aarch64`, `x86_64`).
    //   옛 에이전트나 하트비트를 아직 보낸 적 없는 기기는 `NULL`입니다.
    // - `first_seen_at`은 허브가 그 기기의 통신을 처음 본 시각(RFC 3339)입니다. 기존 행은
    //   `last_heartbeat_at`·세션의 `started_at`·이벤트의 `received_at`·기기의 `online` 전이
    //   시각 가운데 가장 이른 값으로 채워 두고, 이력이 전혀 없는 행은 `NULL`로 둡니다.
    //   보관 정리로 오래된 이벤트·세션·전이가 지워져도 이 열은 남습니다.
    "
    ALTER TABLE hosts ADD COLUMN arch TEXT;
    ALTER TABLE hosts ADD COLUMN first_seen_at TEXT;

    UPDATE hosts SET first_seen_at = NULLIF(
        MIN(
            COALESCE(last_heartbeat_at, '9999-12-31T23:59:59.999Z'),
            COALESCE((SELECT MIN(started_at) FROM sessions WHERE sessions.host_id = hosts.host_id), '9999-12-31T23:59:59.999Z'),
            COALESCE((SELECT MIN(received_at) FROM events WHERE events.host_id = hosts.host_id), '9999-12-31T23:59:59.999Z'),
            COALESCE((SELECT MIN(at) FROM transitions WHERE transitions.host_id = hosts.host_id AND kind = 'host' AND state = 'online'), '9999-12-31T23:59:59.999Z')
        ),
        '9999-12-31T23:59:59.999Z'
    );
    ",
    // 10: 유령 세션 숨김 표 `session_hides` (docs/ghost-cleanup-state-colors-design-2026-12-14.md §1).
    //
    // 숨김은 되돌릴 수 있는 표시일 뿐 데이터를 지우거나 옮기지 않습니다(보관·삭제는
    // 이후 단계). 사유 코드로 왜 숨겼는지 추적합니다. `ccwatch hub prune`이 쓰고,
    // 읽기(목록·타임라인)가 `show=ghosts`일 때만 숨긴 행을 돌려줍니다.
    //
    // `IF NOT EXISTS`: 운영 데이터베이스에는 복구하면서 손으로 만든 표가 이미
    // 있습니다. 이 마이그레이션은 그 위에서도, 9번 창에 새로 만든 데이터베이스에서도
    // 멱등입니다(표가 있으면 만들지 않고 버전만 기록합니다).
    "
    CREATE TABLE IF NOT EXISTS session_hides (
        session_id TEXT PRIMARY KEY,
        reason     TEXT NOT NULL CHECK (reason IN
                     ('stale_dead', 'never_worked', 'pid_missing', 'tmp_path')),
        hidden_at  TEXT NOT NULL
    );
    ",
];

/// 데이터베이스를 열고 스키마를 최신으로 맞춥니다.
///
/// `path`의 부모 디렉터리가 없으면 만듭니다(`systemd`의 `StateDirectory=`가 보통
/// 이미 만들어 두지만, 손으로 띄울 때도 되게 합니다).
pub fn open(path: &Path) -> Result<Connection, HubError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        std::fs::create_dir_all(parent).map_err(|source| HubError::DbDir {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let mut conn = Connection::open(path)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    // WAL은 데이터베이스 파일에 영구 저장되는 설정이라 한 번만 정하면 됩니다.
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    migrate(&mut conn)?;
    Ok(conn)
}

/// 적용되지 않은마이그레이션를 차례로 적용합니다.
///
/// `schema_version` 표에 적용한 버전을 한 줄씩 남깁니다. 이미 최신이면 아무것도
/// 하지 않습니다.
fn migrate(conn: &mut Connection) -> Result<(), HubError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_version (
            version    INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL
        );",
    )?;
    let current: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_version",
        [],
        |row| row.get(0),
    )?;
    for (index, sql) in MIGRATIONS.iter().enumerate() {
        let version = i64::try_from(index).unwrap_or(i64::MAX) + 1;
        if version <= current {
            continue;
        }
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(sql)?;
        if version == 8 {
            // M9 1단계: 마이그레이션 직후 같은 트랜잭션 안에서 기존 `events`를 한 번 훑어
            // `session_links`를 채웁니다. 실패하면 마이그레이션 전체가 되돌려지고, 성공하면
            // 이후 재시작에서는 다시 훑지 않습니다.
            crate::store::links::backfill(&tx)?;
        }
        tx.execute(
            "INSERT INTO schema_version (version, applied_at) VALUES (?1, ?2)",
            rusqlite::params![
                version,
                ccwatch_core::envelope::Timestamp::now().to_string()
            ],
        )?;
        tx.commit()?;
        tracing::info!(version, "applied a database migration");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tables(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .expect("prepare");
        stmt.query_map([], |row| row.get(0))
            .expect("query")
            .map(|name| name.expect("row"))
            .collect()
    }

    fn columns(conn: &Connection, table: &str) -> Vec<String> {
        let mut stmt = conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .expect("prepare");
        stmt.query_map([], |row| row.get::<_, String>(1))
            .expect("query")
            .map(|name| name.expect("row"))
            .collect()
    }

    #[test]
    fn migrations_build_the_design_section_5_3_tables() {
        let dir = tempfile::tempdir().expect("temp dir");
        let conn = open(&dir.path().join("hub.db")).expect("open");
        for table in [
            "actions",
            "events",
            "hosts",
            "kv",
            "notifications",
            "schema_version",
            "sessions",
            // M6 1단계가 더한 표입니다(docs/tasks/m6.md §1.2).
            "transitions",
            // M8 1단계가 더한 표입니다(docs/tasks/m8.md §1.4).
            "usage",
            // M9 1단계가 더한 표입니다(docs/tasks/m9.md §1).
            "session_links",
            // 유령 세션 숨김 표입니다(2026-12-14 설계 §1).
            "session_hides",
        ] {
            assert!(
                tables(&conn).contains(&table.to_owned()),
                "{table} is missing"
            );
        }
        // M1 명세가 더하라고 한 두 열이 있습니다.
        let session_columns = columns(&conn, "sessions");
        let host_columns = columns(&conn, "hosts");
        assert!(session_columns.contains(&"view_json".to_owned()));
        assert!(host_columns.contains(&"heartbeat_processes_json".to_owned()));
        // M11 1단계가 더한 열입니다(docs/tasks/m11.md 1단계).
        assert!(host_columns.contains(&"arch".to_owned()));
        assert!(host_columns.contains(&"first_seen_at".to_owned()));
        // M2가 더한 열과 표입니다(docs/tasks/m2.md §1, §5).
        assert!(session_columns.contains(&"origin".to_owned()));
        for column in [
            "episode",
            "kind",
            "session_id",
            "host_id",
            "created_at",
            "sent_at",
            "status",
            "attempts",
            "last_error",
        ] {
            assert!(
                columns(&conn, "notifications").contains(&column.to_owned()),
                "notifications.{column} is missing"
            );
        }
        // 설계 §5.3의 열이 빠짐없이 있습니다.
        for column in [
            "session_id",
            "host_id",
            "pid",
            "proc_start",
            "name",
            "cwd",
            "project",
            "entrypoint",
            "model",
            "permission_mode",
            "state",
            "state_since",
            "last_event_at",
            "last_tool",
            "last_prompt_excerpt",
            "subagents_active",
            "started_at",
            "ended_at",
            "end_reason",
            "parent_session_id",
            "lineage_kind",
            "missing_beats",
            "acked_at",
        ] {
            assert!(
                session_columns.contains(&column.to_owned()),
                "{column} is missing"
            );
        }
        for column in [
            "action_id",
            "session_id",
            "host_id",
            "kind",
            "requested_at",
            "requested_by",
            "expires_at",
            "nonce",
            "status",
            "result_detail",
            "completed_at",
            // M3가 더한 열입니다(docs/tasks/m3.md §1).
            "pid",
            "proc_start",
            "cwd",
            "delivered_at",
            "tmux_session",
        ] {
            assert!(
                columns(&conn, "actions").contains(&column.to_owned()),
                "{column}"
            );
        }
        // M4가 더한 열입니다(docs/tasks/m4.md §5).
        assert!(session_columns.contains(&"last_ended_at".to_owned()));
        // M5 2단계가 더한 표입니다. 글 한 쌍만 듭니다(docs/tasks/m5-2.md §2).
        assert_eq!(columns(&conn, "kv"), ["key", "value"]);
        // M6 1단계의 전이 표입니다. 열과 색인은 명세 그대로에 기기별 읽기 색인 하나가
        // 더 있습니다.
        assert_eq!(
            columns(&conn, "transitions"),
            ["id", "at", "kind", "session_id", "host_id", "state", "tool"]
        );
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'transitions'",
            )
            .expect("prepare");
        let mut indexes: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .expect("query")
            .map(|name| name.expect("row"))
            .collect();
        indexes.sort();
        assert_eq!(
            indexes,
            ["transitions_at", "transitions_host", "transitions_session"]
        );
        // 표의 검사가 종류를 두 값으로 좁힙니다.
        assert!(
            conn.execute(
                "INSERT INTO transitions (at, kind, host_id, state) VALUES ('t', 'other', 1, 'online')",
                [],
            )
            .is_err(),
            "an unknown kind is rejected"
        );
        assert_eq!(tables(&conn).len(), 11);
        // 숨김 표는 세 열입니다. 사유는 네 코드만 받습니다.
        assert_eq!(
            columns(&conn, "session_hides"),
            ["session_id", "reason", "hidden_at"]
        );
        assert!(
            conn.execute(
                "INSERT INTO session_hides (session_id, reason, hidden_at)
                 VALUES ('s', 'vanished', 't')",
                [],
            )
            .is_err(),
            "an unknown reason is rejected"
        );
        assert_eq!(
            conn.execute(
                "INSERT INTO session_hides (session_id, reason, hidden_at)
                 VALUES ('s', 'stale_dead', 't')",
                [],
            )
            .expect("a row"),
            1
        );
        assert!(
            conn.execute(
                "INSERT INTO session_hides (session_id, reason, hidden_at)
                 VALUES ('s', 'tmp_path', 't')",
                [],
            )
            .is_err(),
            "the session id is the primary key"
        );
        // M8 1단계의 사용량 표입니다(docs/tasks/m8.md §1.4). 다섯 열이 기본 키이고
        // 누계 여섯 열과 받은 시각이 따라옵니다.
        assert_eq!(
            columns(&conn, "usage"),
            [
                "host",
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
                "updated_at",
            ]
        );
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'usage'")
            .expect("prepare");
        let mut indexes: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .expect("query")
            .map(|name| name.expect("row"))
            .collect();
        indexes.sort();
        assert_eq!(
            indexes,
            ["usage_bucket", "usage_host_bucket", "usage_session"]
        );
        let (primary_keys, not_null): (i64, i64) = conn
            .query_row(
                "SELECT SUM([pk]), SUM([notnull]) FROM pragma_table_info('usage')",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("pragma");
        assert_eq!(
            (primary_keys, not_null),
            (15, 12),
            "five key columns, all NOT NULL"
        );
        // 표의 검사가 출처를 두 값으로, 누계를 음수가 아닌 정수로 좁힙니다.
        let insert = "INSERT INTO usage (host, session_id, model, source, bucket, input, output,
            cache_creation, cache_read, thinking, messages, updated_at)
            VALUES ('mac-b', 's', 'm', ?1, '2026-12-11T03:00:00.000Z', ?2, 0, 0, 0, 0, 0, 't')";
        assert!(
            conn.execute(insert, rusqlite::params!["agent", 0]).is_err(),
            "an unknown source is rejected"
        );
        assert!(
            conn.execute(insert, rusqlite::params!["main", -1]).is_err(),
            "a negative counter is rejected"
        );
        assert_eq!(
            conn.execute(insert, rusqlite::params!["main", 0])
                .expect("a row"),
            1
        );
        // M3의 색인이 두 개 있습니다.
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'actions'")
            .expect("prepare");
        let mut indexes: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .expect("query")
            .map(|name| name.expect("row"))
            .filter(|name: &String| !name.starts_with("sqlite_autoindex"))
            .collect();
        indexes.sort();
        assert_eq!(indexes, ["actions_host_status", "actions_session"]);
        // 이벤트를 지울 때 조작 이력은 남습니다(외래 키가 아닙니다). 감사 기록입니다.
        let foreign_keys: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_foreign_key_list('actions')",
                [],
                |row| row.get(0),
            )
            .expect("pragma");
        assert_eq!(foreign_keys, 0);
    }

    #[test]
    fn events_are_unique_per_host_and_seq() {
        let dir = tempfile::tempdir().expect("temp dir");
        let conn = open(&dir.path().join("hub.db")).expect("open");
        conn.execute("INSERT INTO hosts (name) VALUES ('mac-b')", [])
            .expect("host");
        let insert = "INSERT OR IGNORE INTO events (host_id, seq, session_id, event, ts, received_at, data_json)
                      VALUES (1, ?1, 's', 'Stop', 't', 'r', '{}')";
        assert_eq!(conn.execute(insert, [7]).expect("insert"), 1);
        assert_eq!(
            conn.execute(insert, [7]).expect("insert"),
            0,
            "the same seq is ignored"
        );
        assert_eq!(conn.execute(insert, [8]).expect("insert"), 1);
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM events", [], |row| row.get(0))
            .expect("count");
        assert_eq!(count, 2);
    }

    #[test]
    fn opening_twice_is_idempotent() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("nested").join("ccwatch").join("hub.db");
        let first = open(&path).expect("open (creates the directories)");
        first
            .execute("INSERT INTO hosts (name) VALUES ('mac-b')", [])
            .expect("host");
        let versions: Vec<i64> = {
            let mut stmt = first
                .prepare("SELECT version FROM schema_version")
                .expect("prepare");
            stmt.query_map([], |row| row.get(0))
                .expect("query")
                .map(|version| version.expect("row"))
                .collect()
        };
        // 번호가 붙은 마이그레이션이 빠짐없이 한 번씩 적용됐습니다.
        let latest = i64::try_from(MIGRATIONS.len()).expect("a small number of migrations");
        assert_eq!(versions, (1..=latest).collect::<Vec<i64>>());
        assert!(path.exists());

        let second = open(&path).expect("open again");
        let hosts: i64 = second
            .query_row("SELECT COUNT(*) FROM hosts", [], |row| row.get(0))
            .expect("count");
        assert_eq!(hosts, 1, "existing data survives a reopen");
        let versions: i64 = second
            .query_row("SELECT COUNT(*) FROM schema_version", [], |row| row.get(0))
            .expect("count");
        assert_eq!(
            versions as usize,
            MIGRATIONS.len(),
            "no migration runs twice"
        );
        let mode: String = second
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("pragma");
        assert_eq!(mode.to_lowercase(), "wal");
        let foreign_keys: i64 = second
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .expect("pragma");
        assert_eq!(foreign_keys, 1);
    }

    /// M1 스키마(버전 1)로 만든 데이터베이스를 돌려줍니다. 행에는 `origin`이 없습니다.
    fn open_v1(path: &Path) -> Connection {
        let mut conn = Connection::open(path).expect("open");
        conn.pragma_update(None, "foreign_keys", "ON")
            .expect("pragma");
        let tx = conn.transaction().expect("tx");
        tx.execute_batch(
            "CREATE TABLE schema_version (
                version    INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );",
        )
        .expect("the version table");
        tx.execute_batch(MIGRATIONS[0]).expect("the M1 schema");
        tx.execute(
            "INSERT INTO schema_version (version, applied_at) VALUES (1, '2026-12-05T00:00:00.000Z')",
            [],
        )
        .expect("version 1");
        tx.execute("INSERT INTO hosts (host_id, name) VALUES (1, 'mac-b')", [])
            .expect("host");
        tx.execute(
            "INSERT INTO sessions (session_id, host_id, pid, proc_start, state, state_since,
                                   last_event_at, started_at, view_json)
             VALUES ('m1-session', 1, 22380, '2024-12-01T16:24:02Z', 'working',
                     '2024-12-01T16:25:00.000Z', '2024-12-01T16:25:00.000Z',
                     '2024-12-01T16:25:00.000Z', '{}')",
            [],
        )
        .expect("an M1 session row");
        tx.commit().expect("commit");
        conn
    }

    #[test]
    fn an_m1_database_upgrades_in_place_and_its_rows_keep_the_events_origin() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("hub.db");
        drop(open_v1(&path));

        // M2 바이너리로 같은 파일을 엽니다. 2번 마이그레이션이 붙습니다.
        let conn = open(&path).expect("upgrade");
        let versions: Vec<i64> = {
            let mut stmt = conn
                .prepare("SELECT version FROM schema_version ORDER BY version")
                .expect("prepare");
            stmt.query_map([], |row| row.get(0))
                .expect("query")
                .map(|version| version.expect("row"))
                .collect()
        };
        // 아직 적용되지 않은 마이그레이션이 차례로 붙습니다(지금은 2번과 3번).
        assert_eq!(
            versions,
            (1..=i64::try_from(MIGRATIONS.len()).expect("small")).collect::<Vec<i64>>()
        );
        assert_eq!(
            versions.last().copied(),
            Some(i64::try_from(MIGRATIONS.len()).expect("small"))
        );

        // M1 행은 그대로 남고 `origin`은 기본값 `events`입니다.
        let (origin, state): (String, String) = conn
            .query_row(
                "SELECT origin, state FROM sessions WHERE session_id = 'm1-session'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("the M1 row survived");
        assert_eq!(origin, "events");
        assert_eq!(state, "working");

        // 알림 표가 쓸 수 있고, `origin`은 두 값만 받습니다.
        conn.execute(
            "INSERT INTO notifications (episode, kind, created_at) VALUES ('dead:s:1', 'dead', 't')",
            [],
        )
        .expect("a notification row");
        assert!(
            conn.execute(
                "UPDATE sessions SET origin = 'guess' WHERE session_id = 'm1-session'",
                [],
            )
            .is_err(),
            "an unknown origin is rejected"
        );
        assert!(
            conn.execute(
                "INSERT INTO notifications (episode, kind, created_at, status)
                 VALUES ('dead:s:2', 'dead', 't', 'maybe')",
                [],
            )
            .is_err(),
            "an unknown status is rejected"
        );

        // 이벤트는 `(session_id, seq)` 색인으로 읽습니다.
        let plan: String = conn
            .query_row(
                "EXPLAIN QUERY PLAN SELECT seq FROM events WHERE session_id = 's' ORDER BY seq DESC",
                [],
                |row| row.get(3),
            )
            .expect("plan");
        assert!(plan.contains("events_session_seq"), "{plan}");
    }

    /// M3 스키마(버전 3까지)로 만든 데이터베이스입니다. M4 바이너리가 처음 여는
    /// 데이터베이스의 모습입니다. 끝난 세션 하나와 살아 있는 세션 하나가 있습니다.
    fn open_v3(path: &Path) -> Connection {
        let mut conn = Connection::open(path).expect("open");
        conn.pragma_update(None, "foreign_keys", "ON")
            .expect("pragma");
        let tx = conn.transaction().expect("tx");
        tx.execute_batch(
            "CREATE TABLE schema_version (
                version    INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );",
        )
        .expect("the version table");
        for (index, sql) in MIGRATIONS.iter().take(3).enumerate() {
            tx.execute_batch(sql).expect("a migration");
            let version = i64::try_from(index).expect("small") + 1;
            tx.execute(
                "INSERT INTO schema_version (version, applied_at) VALUES (?1, '2026-12-05T00:00:00.000Z')",
                [version],
            )
            .expect("a version row");
        }
        tx.execute("INSERT INTO hosts (host_id, name) VALUES (1, 'mac-b')", [])
            .expect("host");
        // (세션 id, 상태, `ended_at`). 바인딩하는 값이라 따옴표를 붙이지 않습니다.
        let rows: [(&str, &str, Option<&str>); 2] = [
            ("m3-dead", "dead", Some("2024-12-05T00:30:00.000Z")),
            ("m3-live", "working", None),
        ];
        for (session, state, ended_at) in rows {
            tx.execute(
                "INSERT INTO sessions (session_id, host_id, pid, proc_start, state, state_since,
                                       last_event_at, started_at, ended_at, view_json)
                 VALUES (?1, 1, 22380, '2024-12-01T16:24:02Z', ?2, '2024-12-05T00:00:00.000Z',
                         '2024-12-05T00:00:00.000Z', '2024-12-05T00:00:00.000Z', ?3, '{}')",
                rusqlite::params![session, state, ended_at],
            )
            .expect("an M3 session row");
        }
        tx.commit().expect("commit");
        conn
    }

    #[test]
    fn an_m3_database_upgrades_in_place_and_backfills_the_last_end() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("hub.db");
        drop(open_v3(&path));

        let conn = open(&path).expect("upgrade");
        let last: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |row| {
                row.get(0)
            })
            .expect("the highest version");
        assert_eq!(
            usize::try_from(last).expect("small"),
            MIGRATIONS.len(),
            "the M4 migration was appended"
        );

        // 이미 끝난 세션은 `ended_at` 으로 채워집니다. 살아 있는 세션은 비어 있습니다
        // ("끝난 적 없음"). 그래서 옛 데이터베이스에서도 붙기 명령 규칙이 맞습니다.
        let last_end = |session: &str| -> Option<Option<String>> {
            conn.query_row(
                "SELECT last_ended_at FROM sessions WHERE session_id = ?1",
                [session],
                |row| row.get(0),
            )
            .ok()
        };
        assert_eq!(
            last_end("m3-dead").expect("the dead row"),
            Some("2024-12-05T00:30:00.000Z".to_owned())
        );
        assert_eq!(last_end("m3-live").expect("the live row"), None);
        assert_eq!(
            last_end("m3-nope"),
            None,
            "a missing row is not confused with a NULL column"
        );

        // 다시 열어도 4번을 되풀이하지 않습니다(되풀이하면 열이 둘이 됩니다).
        drop(conn);
        assert!(open(&path).is_ok(), "opening twice is fine");
    }

    /// M4 스키마(버전 4까지)로 만든 데이터베이스입니다. M5 2단계 바이너리가 처음
    /// 여는 데이터베이스의 모습입니다. 끝난 세션 하나와 살아 있는 세션 하나가 있고
    /// `kv` 표는 아직 없습니다.
    fn open_v4(path: &Path) -> Connection {
        let mut conn = Connection::open(path).expect("open");
        conn.pragma_update(None, "foreign_keys", "ON")
            .expect("pragma");
        let tx = conn.transaction().expect("tx");
        tx.execute_batch(
            "CREATE TABLE schema_version (
                version    INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );",
        )
        .expect("the version table");
        for (index, sql) in MIGRATIONS.iter().take(4).enumerate() {
            tx.execute_batch(sql).expect("a migration");
            let version = i64::try_from(index).expect("small") + 1;
            tx.execute(
                "INSERT INTO schema_version (version, applied_at) VALUES (?1, '2026-12-09T00:00:00.000Z')",
                [version],
            )
            .expect("a version row");
        }
        tx.execute("INSERT INTO hosts (host_id, name) VALUES (1, 'mac-b')", [])
            .expect("host");
        for (session, state, ended_at) in [
            ("m4-dead", "dead", Some("2026-12-06T00:30:00.000Z")),
            ("m4-live", "working", None),
        ] {
            tx.execute(
                "INSERT INTO sessions (session_id, host_id, pid, proc_start, state, state_since,
                                       last_event_at, started_at, ended_at, last_ended_at, view_json)
                 VALUES (?1, 1, 22380, '2024-12-01T16:24:02Z', ?2, '2026-12-06T00:00:00.000Z',
                         '2026-12-06T00:00:00.000Z', '2026-12-06T00:00:00.000Z', ?3, ?3, '{}')",
                rusqlite::params![session, state, ended_at],
            )
            .expect("an M4 session row");
        }
        tx.commit().expect("commit");
        conn
    }

    #[test]
    fn an_m4_database_upgrades_in_place_and_kv_starts_empty() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("hub.db");
        let old = open_v4(&path);
        // 올리기 전에는 `kv` 표가 없습니다. 있는 표를 새로 만들지 않는지 확인하려는 것입니다.
        assert!(!tables(&old).contains(&"kv".to_owned()));
        drop(old);

        let conn = open(&path).expect("upgrade");
        let last: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |row| {
                row.get(0)
            })
            .expect("the highest version");
        assert_eq!(
            usize::try_from(last).expect("small"),
            MIGRATIONS.len(),
            "the M5-2 migration was appended"
        );

        // 새 표는 비어 있습니다. 앞선 표의 행은 그대로입니다.
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM kv", [], |row| row.get(0))
            .expect("kv is readable");
        assert_eq!(rows, 0);
        let sessions: i64 = conn
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
            .expect("count");
        assert_eq!(sessions, 2);
        assert_eq!(columns(&conn, "kv"), ["key", "value"]);

        // 같은 키는 두 번 들어가지 않고 값은 비어도 됩니다(NOT NULL일 뿐입니다).
        conn.execute("INSERT INTO kv (key, value) VALUES ('k', 'v')", [])
            .expect("a kv row");
        assert!(
            conn.execute("INSERT INTO kv (key, value) VALUES ('k', 'other')", [])
                .is_err(),
            "the key is the primary key"
        );
        conn.execute("INSERT INTO kv (key, value) VALUES ('empty', '')", [])
            .expect("an empty value");
        // 열의 제약은 명세의 DDL 그대로입니다. `key`가 기본 키이고 `value`는 NOT NULL입니다.
        // (SQLite는 `TEXT PRIMARY KEY`에 NOT NULL을 덧붙이지 않습니다. `kv_get`·`kv_set`은
        // 글만 다루므로 `NULL` 키가 들어올 경로가 없습니다.)
        let (primary_keys, not_null): (i64, i64) = conn
            .query_row(
                "SELECT SUM([pk]), SUM([notnull]) FROM pragma_table_info('kv')",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("pragma");
        assert_eq!((primary_keys, not_null), (1, 1));
        assert!(
            conn.execute(
                "INSERT INTO kv (key, value) VALUES (\"it's null\", NULL)",
                []
            )
            .is_err(),
            "a value is NOT NULL"
        );

        // 다시 열어도 5번을 되풀이하지 않습니다(되풀이하면 표가 둘 됩니다).
        drop(conn);
        assert!(open(&path).is_ok(), "opening twice is fine");
        let again = open(&path).expect("open once more");
        let kept: String = again
            .query_row("SELECT value FROM kv WHERE key = 'k'", [], |row| row.get(0))
            .expect("the row survived");
        assert_eq!(kept, "v");
    }

    /// M5 스키마(버전 5까지)로 만든 데이터베이스입니다. M6 1단계 바이너리가 처음
    /// 여는 데이터베이스의 모습입니다. 전이 표는 아직 없습니다.
    ///
    /// 기기는 셋입니다: 하트비트가 있는 `mac-b`, 끊긴 지 오래된 `mac-c`, 그리고 아직
    /// 하트비트를 보낸 적 없는 `linux-a`. 세션은 넷입니다.
    fn open_v5(path: &Path) -> Connection {
        let mut conn = Connection::open(path).expect("open");
        conn.pragma_update(None, "foreign_keys", "ON")
            .expect("pragma");
        let tx = conn.transaction().expect("tx");
        tx.execute_batch(
            "CREATE TABLE schema_version (
                version    INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );",
        )
        .expect("the version table");
        for (index, sql) in MIGRATIONS.iter().take(5).enumerate() {
            tx.execute_batch(sql).expect("a migration");
            let version = i64::try_from(index).expect("small") + 1;
            tx.execute(
                "INSERT INTO schema_version (version, applied_at) VALUES (?1, '2026-12-09T00:00:00.000Z')",
                [version],
            )
            .expect("a version row");
        }
        // (기기 id, 이름, 마지막 하트비트, 상태)
        let hosts: [(i64, &str, Option<&str>, &str); 3] = [
            (1, "mac-b", Some("2026-12-10T00:00:10.000Z"), "online"),
            (2, "mac-c", Some("2026-12-09T23:00:00.000Z"), "offline"),
            (3, "linux-a", None, "offline"),
        ];
        for (host_id, name, beat, status) in hosts {
            tx.execute(
                "INSERT INTO hosts (host_id, name, last_heartbeat_at, status) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![host_id, name, beat, status],
            )
            .expect("a host row");
        }
        // (세션 id, 기기, 상태, state_since, last_tool)
        let sessions: [(&str, i64, &str, &str, Option<&str>); 4] = [
            (
                "s-working",
                1,
                "working",
                "2026-12-10T00:00:05.000Z",
                Some("Bash"),
            ),
            ("s-dead", 1, "dead", "2026-12-09T22:30:00.000Z", None),
            (
                "s-waiting",
                2,
                "waiting_input",
                "2026-12-09T20:00:00.000Z",
                Some("Edit"),
            ),
            ("s-ended", 2, "ended", "2026-12-08T10:00:00.000Z", None),
        ];
        for (session, host_id, state, since, tool) in sessions {
            tx.execute(
                "INSERT INTO sessions (session_id, host_id, state, state_since, last_event_at,
                                       last_tool, started_at, view_json)
                 VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?4, '{}')",
                rusqlite::params![session, host_id, state, since, tool],
            )
            .expect("a session row");
        }
        tx.commit().expect("commit");
        conn
    }

    #[test]
    fn an_m5_database_upgrades_in_place_and_backfills_the_transitions() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("hub.db");
        let old = open_v5(&path);
        // 올리기 전에는 전이 표가 없습니다.
        assert!(!tables(&old).contains(&"transitions".to_owned()));
        let before = ccwatch_core::envelope::Timestamp::now();
        drop(old);

        let conn = open(&path).expect("upgrade");
        let last: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |row| {
                row.get(0)
            })
            .expect("the highest version");
        assert_eq!(
            usize::try_from(last).expect("small"),
            MIGRATIONS.len(),
            "the M6 migration was appended"
        );

        // 세션마다 (들어간 시각, 상태) 한 행씩입니다. `working`에는 마지막 도구가
        // 함께 있고 다른 상태에는 비어 있습니다.
        // (시각, 세션 id, 기기 id, 상태, 도구)
        type Row = (String, Option<String>, i64, String, Option<String>);
        let rows = |sql: &str| -> Vec<Row> {
            let mut stmt = conn.prepare(sql).expect("prepare");
            stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get(2)?,
                    row.get::<_, String>(3)?,
                    row.get(4)?,
                ))
            })
            .expect("query")
            .map(|row| row.expect("a row"))
            .collect()
        };
        let sessions = rows(
            "SELECT at, session_id, host_id, state, tool FROM transitions
             WHERE kind = 'session' ORDER BY session_id",
        );
        assert_eq!(
            sessions,
            [
                (
                    "2026-12-09T22:30:00.000Z".to_owned(),
                    Some("s-dead".to_owned()),
                    1,
                    "dead".to_owned(),
                    None
                ),
                (
                    "2026-12-08T10:00:00.000Z".to_owned(),
                    Some("s-ended".to_owned()),
                    2,
                    "ended".to_owned(),
                    None
                ),
                (
                    "2026-12-09T20:00:00.000Z".to_owned(),
                    Some("s-waiting".to_owned()),
                    2,
                    "waiting_input".to_owned(),
                    None
                ),
                (
                    "2026-12-10T00:00:05.000Z".to_owned(),
                    Some("s-working".to_owned()),
                    1,
                    "working".to_owned(),
                    Some("Bash".to_owned())
                ),
            ]
        );

        // 기기는 (마지막 하트비트 또는 지금, 상태) 한 행씩입니다. 하트비트가 없던
        // `linux-a`은 올리는 순간의 시각을 받습니다. 다른 두 기기의 행은 그대로입니다.
        let hosts = rows(
            "SELECT at, session_id, host_id, state, tool FROM transitions
             WHERE kind = 'host' ORDER BY host_id",
        );
        assert_eq!(hosts.len(), 3);
        assert_eq!(hosts[0].0, "2026-12-10T00:00:10.000Z");
        assert_eq!(hosts[0].2, 1);
        assert_eq!(hosts[0].3, "online");
        assert_eq!(hosts[1].0, "2026-12-09T23:00:00.000Z");
        assert_eq!(hosts[1].3, "offline");
        assert_eq!(hosts[2].2, 3);
        assert_eq!(hosts[2].3, "offline");
        let filled = ccwatch_core::envelope::Timestamp::parse(&hosts[2].0)
            .expect("the filled time is an RFC 3339 time");
        assert!(
            filled >= before,
            "the hub clock at the upgrade: {}",
            hosts[2].0
        );
        for row in hosts {
            assert_eq!(row.1, None, "a host row has no session");
            assert_eq!(row.4, None, "a host row has no tool");
        }

        // 앞선 표의 행은 그대로입니다.
        let kept: i64 = conn
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
            .expect("count");
        assert_eq!(kept, 4);

        // 전이는 기기를 가리켜야 합니다.
        assert!(
            conn.execute(
                "INSERT INTO transitions (at, kind, session_id, host_id, state)
                 VALUES ('t', 'session', 'x', 99, 'working')",
                [],
            )
            .is_err(),
            "foreign keys are enforced"
        );

        // 다시 열어도 6번을 되풀이하지 않습니다(되풀이하면 행이 두 배가 됩니다).
        drop(conn);
        let again = open(&path).expect("open twice");
        let count: i64 = again
            .query_row("SELECT COUNT(*) FROM transitions", [], |row| row.get(0))
            .expect("count");
        assert_eq!(count, 7);
    }

    /// M6 스키마(버전 6까지)로 만든 데이터베이스입니다. M8 1단계 바이너리가 처음
    /// 여는 데이터베이스의 모습입니다. 사용량 표는 아직 없습니다.
    fn open_v6(path: &Path) -> Connection {
        let mut conn = Connection::open(path).expect("open");
        conn.pragma_update(None, "foreign_keys", "ON")
            .expect("pragma");
        let tx = conn.transaction().expect("tx");
        tx.execute_batch(
            "CREATE TABLE schema_version (
                version    INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );",
        )
        .expect("the version table");
        for (index, sql) in MIGRATIONS.iter().take(6).enumerate() {
            tx.execute_batch(sql).expect("a migration");
            let version = i64::try_from(index).expect("small") + 1;
            tx.execute(
                "INSERT INTO schema_version (version, applied_at) VALUES (?1, '2026-12-11T00:00:00.000Z')",
                [version],
            )
            .expect("a version row");
        }
        tx.execute("INSERT INTO hosts (host_id, name) VALUES (1, 'mac-b')", [])
            .expect("host");
        tx.execute(
            "INSERT INTO sessions (session_id, host_id, state, state_since, last_event_at,
                                   started_at, view_json)
             VALUES ('m6-session', 1, 'working', '2026-12-10T00:00:00.000Z',
                     '2026-12-10T00:00:00.000Z', '2026-12-10T00:00:00.000Z', '{}')",
            [],
        )
        .expect("a session row");
        tx.commit().expect("commit");
        conn
    }

    #[test]
    fn an_m6_database_upgrades_in_place_and_usage_starts_empty() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("hub.db");
        let old = open_v6(&path);
        // 올리기 전에는 사용량 표가 없습니다. 있는 표를 새로 만들지 않는지 확인하려는 것입니다.
        assert!(!tables(&old).contains(&"usage".to_owned()));
        drop(old);

        let conn = open(&path).expect("upgrade");
        assert_eq!(
            versions(&conn),
            (1..=i64::try_from(MIGRATIONS.len()).expect("small")).collect::<Vec<i64>>(),
            "the M8 migration was appended and nothing runs twice"
        );
        // 새 표는 비어 있습니다. 앞선 표의 행은 그대로입니다.
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM usage", [], |row| row.get(0))
            .expect("usage is readable");
        assert_eq!(rows, 0);
        let sessions: i64 = conn
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
            .expect("count");
        assert_eq!(sessions, 1);
        assert_eq!(columns(&conn, "usage").len(), 12);

        // 다시 열어도 7번을 되풀이하지 않습니다(되풀이하면 표가 둘 됩니다).
        drop(conn);
        let again = open(&path).expect("open twice");
        let applied: i64 = again
            .query_row("SELECT COUNT(*) FROM schema_version", [], |row| row.get(0))
            .expect("count");
        assert_eq!(applied as usize, MIGRATIONS.len());
        // 세 읽기 경로가 색인을 씁니다.
        for (sql, index) in [
            (
                "SELECT COUNT(*) FROM usage WHERE bucket >= 'a' AND bucket < 'b'",
                "usage_bucket",
            ),
            (
                "SELECT COUNT(*) FROM usage WHERE host = 'mac-b' AND bucket >= 'a' AND bucket < 'b'",
                "usage_host_bucket",
            ),
            (
                "SELECT COUNT(*) FROM usage WHERE session_id = 's'",
                "usage_session",
            ),
        ] {
            let plan: String = again
                .query_row(&format!("EXPLAIN QUERY PLAN {sql}"), [], |row| row.get(3))
                .expect("plan");
            assert!(plan.contains(index), "{sql}: {plan}");
        }
    }

    /// `schema_version`에 적힌 버전 목록입니다.
    fn versions(conn: &Connection) -> Vec<i64> {
        let mut stmt = conn
            .prepare("SELECT version FROM schema_version ORDER BY version")
            .expect("prepare");
        stmt.query_map([], |row| row.get(0))
            .expect("query")
            .map(|version| version.expect("row"))
            .collect()
    }

    #[test]
    fn a_session_cannot_point_at_a_missing_host() {
        let dir = tempfile::tempdir().expect("temp dir");
        let conn = open(&dir.path().join("hub.db")).expect("open");
        let err = conn
            .execute(
                "INSERT INTO sessions (session_id, host_id, state, state_since, last_event_at, started_at, view_json)
                 VALUES ('s', 99, 'working', 'a', 'a', 'a', '{}')",
                [],
            )
            .expect_err("foreign keys are enforced");
        assert!(err.to_string().contains("FOREIGN KEY"), "{err}");
    }

    /// M2 스키마(버전 2까지)로 만든 데이터베이스입니다. M3 바이너리로 처음 여는
    /// 데이터베이스의 모습입니다. M1 모양의 `actions` 행(새 열이 없는)과 알림 행이
    /// 든 데이터가 이미 있습니다.
    fn open_v2(path: &Path) -> Connection {
        let mut conn = Connection::open(path).expect("open");
        conn.pragma_update(None, "foreign_keys", "ON")
            .expect("pragma");
        let tx = conn.transaction().expect("tx");
        tx.execute_batch(
            "CREATE TABLE schema_version (
                version    INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );",
        )
        .expect("the version table");
        for (index, sql) in MIGRATIONS.iter().take(2).enumerate() {
            tx.execute_batch(sql).expect("a migration");
            let version = i64::try_from(index).expect("small") + 1;
            tx.execute(
                "INSERT INTO schema_version (version, applied_at) VALUES (?1, '2026-12-05T00:00:00.000Z')",
                [version],
            )
            .expect("a version row");
        }
        tx.execute("INSERT INTO hosts (host_id, name) VALUES (1, 'mac-b')", [])
            .expect("host");
        tx.execute(
            "INSERT INTO sessions (session_id, host_id, pid, proc_start, cwd, state, state_since,
                                   last_event_at, started_at, view_json)
             VALUES ('m2-session', 1, 22380, '2024-12-01T16:24:02Z', '/Users/alice/work', 'working',
                     '2024-12-01T16:25:00.000Z', '2024-12-01T16:25:00.000Z',
                     '2024-12-01T16:25:00.000Z', '{}')",
            [],
        )
        .expect("an M2 session row");
        // M1 모양의 조작 행입니다. M3의 열은 아직 없습니다.
        tx.execute(
            "INSERT INTO actions (action_id, session_id, host_id, kind, requested_at, requested_by,
                                  expires_at, nonce, status)
             VALUES ('m2-action', 'm2-session', 1, 'kill', '2026-12-05T00:00:00.000Z', 'ui@100.64.0.11',
                     '2026-12-05T00:01:00.000Z', '0123456789abcdef0123456789abcdef', 'delivered')",
            [],
        )
        .expect("an M1-shaped action row");
        tx.execute(
            "INSERT INTO notifications (episode, kind, created_at) VALUES ('dead:s:1', 'dead', 't')",
            [],
        )
        .expect("an M2 notification row");
        tx.commit().expect("commit");
        conn
    }

    #[test]
    fn an_m2_database_upgrades_in_place_and_keeps_its_rows() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("hub.db");
        drop(open_v2(&path));

        // M3 바이너리로 같은 파일을 엽니다. 3번 마이그레이션만 붙습니다.
        let conn = open(&path).expect("upgrade");
        let versions: Vec<i64> = {
            let mut stmt = conn
                .prepare("SELECT version FROM schema_version ORDER BY version")
                .expect("prepare");
            stmt.query_map([], |row| row.get(0))
                .expect("query")
                .map(|version| version.expect("row"))
                .collect()
        };
        assert_eq!(
            versions,
            (1..=i64::try_from(MIGRATIONS.len()).expect("small")).collect::<Vec<i64>>()
        );
        assert_eq!(
            MIGRATIONS.len(),
            10,
            "M1, M2, M3, M4, M5-2, M6, M8, M9, M11 and ghosts"
        );

        // 앞선 두 표의 행은 그대로입니다.
        let (status, pid, proc_start, cwd): (String, Option<i64>, Option<String>, Option<String>) =
            conn.query_row(
                "SELECT state, pid, proc_start, cwd FROM sessions WHERE session_id = 'm2-session'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .expect("the M2 session row survived");
        assert_eq!(status, "working");
        assert_eq!(pid, Some(22_380));
        assert_eq!(proc_start.as_deref(), Some("2024-12-01T16:24:02Z"));
        assert_eq!(cwd.as_deref(), Some("/Users/alice/work"));
        let notifications: i64 = conn
            .query_row("SELECT COUNT(*) FROM notifications", [], |row| row.get(0))
            .expect("count");
        assert_eq!(notifications, 1);

        // M1 모양의 조작 행도 그대로이고, M3가 더한 열은 비어 있습니다.
        let one = |column: &str| -> Option<String> {
            conn.query_row(
                &format!("SELECT {column} FROM actions WHERE action_id = 'm2-action'"),
                [],
                |row| row.get(0),
            )
            .expect("the M1-shaped action row survived")
        };
        assert_eq!(one("status").as_deref(), Some("delivered"));
        let pid: i64 = conn
            .query_row(
                "SELECT COALESCE(pid, -1) FROM actions WHERE action_id = 'm2-action'",
                [],
                |row| row.get(0),
            )
            .expect("the pid column is readable");
        assert_eq!(pid, -1, "pid is NULL");
        for column in ["proc_start", "cwd", "delivered_at", "tmux_session"] {
            assert_eq!(
                one(column),
                None,
                "the column M3 added starts out empty: {column}"
            );
        }

        // 더한 열은 쓸 수 있고, 표의 제약(종류·상태의 검사)은 그대로 지켜집니다.
        conn.execute(
            "UPDATE actions SET pid = 22380, proc_start = '2024-12-01T16:24:02Z',
                                cwd = '/Users/alice/work', delivered_at = '2026-12-05T00:00:05.000Z'
             WHERE action_id = 'm2-action'",
            [],
        )
        .expect("the new columns are writable");
        assert!(
            conn.execute(
                "UPDATE actions SET status = 'maybe' WHERE action_id = 'm2-action'",
                []
            )
            .is_err(),
            "an unknown status is still rejected"
        );
        assert!(
            conn.execute(
                "INSERT INTO actions (action_id, kind) VALUES ('x', 'restart')",
                [],
            )
            .is_err(),
            "an unknown kind is still rejected"
        );

        // M3의 색인이 두 읽기 경로에 쓰입니다.
        let plan: String = conn
            .query_row(
                "EXPLAIN QUERY PLAN SELECT action_id FROM actions
                 WHERE host_id = 1 AND status = 'pending' AND expires_at > '0' ORDER BY requested_at",
                [],
                |row| row.get(3),
            )
            .expect("plan");
        assert!(plan.contains("actions_host_status"), "{plan}");
        let plan: String = conn
            .query_row(
                "EXPLAIN QUERY PLAN SELECT action_id FROM actions
                 WHERE session_id = 's' ORDER BY requested_at DESC",
                [],
                |row| row.get(3),
            )
            .expect("plan");
        assert!(plan.contains("actions_session"), "{plan}");

        // 다시 열어도 3번을 되풀이하지 않습니다.
        drop(conn);
        let again = open(&path).expect("open again");
        let applied: i64 = again
            .query_row("SELECT COUNT(*) FROM schema_version", [], |row| row.get(0))
            .expect("count");
        assert_eq!(
            applied as usize,
            MIGRATIONS.len(),
            "each migration runs once"
        );
        let delivered: Option<String> = again
            .query_row(
                "SELECT delivered_at FROM actions WHERE action_id = 'm2-action'",
                [],
                |row| row.get(0),
            )
            .expect("the row");
        assert_eq!(delivered.as_deref(), Some("2026-12-05T00:00:05.000Z"));
    }

    /// M8 스키마(버전 7까지)로 만든 데이터베이스입니다. 보낸 세션과 받는 세션의 이벤트가
    /// 이미 들어 있고 `session_links` 표는 아직 없습니다.
    fn open_v7(path: &Path) -> Connection {
        let mut conn = Connection::open(path).expect("open");
        conn.pragma_update(None, "foreign_keys", "ON")
            .expect("pragma");
        let tx = conn.transaction().expect("tx");
        tx.execute_batch(
            "CREATE TABLE schema_version (
                version    INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );",
        )
        .expect("the version table");
        for (index, sql) in MIGRATIONS.iter().take(7).enumerate() {
            tx.execute_batch(sql).expect("a migration");
            let version = i64::try_from(index).expect("small") + 1;
            tx.execute(
                "INSERT INTO schema_version (version, applied_at) VALUES (?1, '2026-12-11T00:00:00.000Z')",
                [version],
            )
            .expect("a version row");
        }
        tx.execute("INSERT INTO hosts (host_id, name) VALUES (1, 'mac-b')", [])
            .expect("host");
        tx.execute(
            "INSERT INTO sessions (session_id, host_id, name, state, state_since, last_event_at,
                                   started_at, view_json)
             VALUES ('tx-s1', 1, '시스템 분석 및 진행 파일 검토', 'working',
                     '2026-12-04T23:30:00.000Z', '2026-12-04T23:34:43.187Z',
                     '2026-12-04T23:30:00.000Z', '{}')",
            [],
        )
        .expect("sender session");
        tx.execute(
            "INSERT INTO sessions (session_id, host_id, name, state, state_since, last_event_at,
                                   started_at, view_json)
             VALUES ('rx-s2', 1, '받는 세션', 'working',
                     '2026-12-04T23:30:00.000Z', '2026-12-04T23:34:43.371Z',
                     '2026-12-04T23:30:00.000Z', '{}')",
            [],
        )
        .expect("receiver session");
        tx.execute(
            "INSERT INTO events (host_id, seq, session_id, event, ts, received_at, data_json)
             VALUES (1, 10, 'tx-s1', 'PreToolUse', '2026-12-04T23:34:43.187Z',
                     '2026-12-04T23:34:44.000Z', '{\"tool_name\":\"SendMessage\"}')",
            [],
        )
        .expect("send event");
        tx.execute(
            "INSERT INTO events (host_id, seq, session_id, event, ts, received_at, data_json)
             VALUES (1, 11, 'rx-s2', 'UserPromptSubmit', '2026-12-04T23:34:43.371Z',
                     '2026-12-04T23:34:44.000Z',
                     '{\"prompt_excerpt\":\"<cross-session-message from=\\\"local_abc\\\" from-name=\\\"시스템 분석 및 진행 파일 검토\\\">\\n비밀 본문\"}')",
            [],
        )
        .expect("recv event");
        // 잘린 머리글 이벤트는 채우기에서 건너뜁니다.
        tx.execute(
            "INSERT INTO events (host_id, seq, session_id, event, ts, received_at, data_json)
             VALUES (1, 12, 'rx-s2', 'UserPromptSubmit', '2026-12-04T23:35:00.000Z',
                     '2026-12-04T23:35:01.000Z',
                     '{\"prompt_excerpt\":\"<cross-session-message from=\\\"local_cut\\\" from-name=\\\"잘림\"}')",
            [],
        )
        .expect("cut event");
        tx.commit().expect("commit");
        conn
    }

    #[test]
    fn an_m8_database_upgrades_in_place_and_backfills_session_links() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("hub.db");
        let old = open_v7(&path);
        assert!(!tables(&old).contains(&"session_links".to_owned()));
        drop(old);

        let conn = open(&path).expect("upgrade");
        assert_eq!(
            versions(&conn),
            (1..=i64::try_from(MIGRATIONS.len()).expect("small")).collect::<Vec<i64>>()
        );
        assert_eq!(
            columns(&conn, "session_links"),
            [
                "id",
                "ts",
                "receiver_session",
                "sender_session",
                "sender_label",
                "sender_kind",
                "sender_ref",
                "matched_by",
                "receiver_host_id",
                "receiver_event_seq",
            ]
        );
        // 세 색인이 만들어졌습니다.
        let mut indexes: Vec<String> = {
            let mut stmt = conn
                .prepare(
                    "SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'session_links'",
                )
                .expect("prepare");
            stmt.query_map([], |row| row.get(0))
                .expect("query")
                .map(|name| name.expect("row"))
                .filter(|name: &String| !name.starts_with("sqlite_autoindex"))
                .collect()
        };
        indexes.sort();
        assert_eq!(
            indexes,
            [
                "session_links_receiver",
                "session_links_sender",
                "session_links_ts",
            ]
        );

        // 8번 마이그레이션 직후 초기 채우기가 1건을 짝지었고 잘린 머리글은 건너뛰었습니다.
        let (ts, rx, tx_sid, label, kind, matched_by): (
            String,
            String,
            Option<String>,
            String,
            String,
            String,
        ) = conn
            .query_row(
                "SELECT ts, receiver_session, sender_session, sender_label, sender_kind, matched_by
                 FROM session_links",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .expect("one backfilled link");
        assert_eq!(ts, "2026-12-04T23:34:43.371Z");
        assert_eq!(rx, "rx-s2");
        assert_eq!(tx_sid.as_deref(), Some("tx-s1"));
        assert_eq!(label, "시스템 분석 및 진행 파일 검토");
        assert_eq!(kind, "session");
        assert_eq!(matched_by, "name+tool");

        // CHECK·UNIQUE 제약이 작동합니다.
        assert!(
            conn.execute(
                "INSERT INTO session_links (ts, receiver_session, sender_label, sender_kind,
                                            sender_ref, matched_by, receiver_host_id, receiver_event_seq)
                 VALUES ('t', 'rx', 'lbl', 'invalid', 'ref', 'none', 1, 99)",
                [],
            )
            .is_err(),
            "unknown sender_kind is rejected"
        );
        assert!(
            conn.execute(
                "INSERT INTO session_links (ts, receiver_session, sender_label, sender_kind,
                                            sender_ref, matched_by, receiver_host_id, receiver_event_seq)
                 VALUES ('t', 'rx', 'lbl', 'local', 'ref', 'guess', 1, 99)",
                [],
            )
            .is_err(),
            "unknown matched_by is rejected"
        );
        assert!(
            conn.execute(
                "INSERT INTO session_links (ts, receiver_session, sender_label, sender_kind,
                                            sender_ref, matched_by, receiver_host_id, receiver_event_seq)
                 VALUES ('t', 'rx', 'lbl', 'local', 'ref', 'none', 1, 11)",
                [],
            )
            .is_err(),
            "duplicate (receiver_host_id, receiver_event_seq) is rejected"
        );

        // backfill을 다시 실행해도 행이 늘어나지 않습니다(멱등).
        let report = crate::store::links::backfill(&conn).expect("re-run backfill");
        assert_eq!(report.scanned, 2);
        assert_eq!(report.linked, 0);
        assert_eq!(report.skipped, 2);
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM session_links", [], |row| row.get(0))
            .expect("count");
        assert_eq!(count, 1);

        // 다시 열어도 8번이 되풀이되지 않습니다.
        drop(conn);
        let again = open(&path).expect("open again");
        let count: i64 = again
            .query_row("SELECT COUNT(*) FROM session_links", [], |row| row.get(0))
            .expect("count");
        assert_eq!(count, 1);
    }

    /// M9 스키마(버전 8까지)로 만든 데이터베이스입니다. `hosts`에 아직 `arch`·`first_seen_at`이
    /// 없고, 여러 기기의 하트비트·세션·이벤트·전이 이력이 섞여 있습니다.
    fn open_v8(path: &Path) -> Connection {
        let mut conn = Connection::open(path).expect("open");
        conn.pragma_update(None, "foreign_keys", "ON")
            .expect("pragma");
        let tx = conn.transaction().expect("tx");
        tx.execute_batch(
            "CREATE TABLE schema_version (
                version    INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );",
        )
        .expect("the version table");
        for (index, sql) in MIGRATIONS.iter().take(8).enumerate() {
            tx.execute_batch(sql).expect("a migration");
            let version = i64::try_from(index).expect("small") + 1;
            tx.execute(
                "INSERT INTO schema_version (version, applied_at) VALUES (?1, '2026-12-12T00:00:00.000Z')",
                [version],
            )
            .expect("a version row");
        }
        // 1: 하트비트만 있음 → last_heartbeat_at
        tx.execute(
            "INSERT INTO hosts (host_id, name, last_heartbeat_at, status)
             VALUES (1, 'mac-a', '2026-12-10T05:00:00.000Z', 'online')",
            [],
        )
        .expect("host 1");
        // 2: 세션 시작이 하트비트보다 이름 → sessions.started_at
        tx.execute(
            "INSERT INTO hosts (host_id, name, last_heartbeat_at, status)
             VALUES (2, 'mac-b', '2026-12-11T05:00:00.000Z', 'online')",
            [],
        )
        .expect("host 2");
        tx.execute(
            "INSERT INTO sessions (session_id, host_id, state, state_since, last_event_at,
                                   started_at, view_json)
             VALUES ('s-old', 2, 'ended', '2026-12-08T01:00:00.000Z',
                     '2026-12-08T01:00:00.000Z', '2026-12-08T00:30:00.000Z', '{}')",
            [],
        )
        .expect("session");
        // 3: 이벤트 수신이 가장 이름 → events.received_at
        tx.execute(
            "INSERT INTO hosts (host_id, name, last_heartbeat_at, status)
             VALUES (3, 'linux-a', '2026-12-11T10:00:00.000Z', 'offline')",
            [],
        )
        .expect("host 3");
        tx.execute(
            "INSERT INTO events (host_id, seq, session_id, event, ts, received_at, data_json)
             VALUES (3, 1, 's-ev', 'SessionStart', '2026-12-07T02:00:00.000Z',
                     '2026-12-07T02:00:01.000Z', '{}')",
            [],
        )
        .expect("event");
        // 4: online 전이가 가장 이름 → transitions.at (offline 전이는 제외)
        tx.execute(
            "INSERT INTO hosts (host_id, name, last_heartbeat_at, status)
             VALUES (4, 'linux-b', '2026-12-11T12:00:00.000Z', 'offline')",
            [],
        )
        .expect("host 4");
        tx.execute(
            "INSERT INTO transitions (at, kind, host_id, state)
             VALUES ('2026-12-05T00:00:00.000Z', 'host', 4, 'offline')",
            [],
        )
        .expect("offline transition");
        tx.execute(
            "INSERT INTO transitions (at, kind, host_id, state)
             VALUES ('2026-12-06T03:00:00.000Z', 'host', 4, 'online')",
            [],
        )
        .expect("online transition");
        // 5: 아무 이력도 없음(offline 전이만 있더라도) → NULL
        tx.execute(
            "INSERT INTO hosts (host_id, name, last_heartbeat_at, status)
             VALUES (5, 'linux-c', NULL, 'offline')",
            [],
        )
        .expect("host 5");
        tx.execute(
            "INSERT INTO transitions (at, kind, host_id, state)
             VALUES ('2026-12-09T00:00:00.000Z', 'host', 5, 'offline')",
            [],
        )
        .expect("offline only transition");
        tx.commit().expect("commit");
        conn
    }

    #[test]
    fn an_m9_database_upgrades_in_place_and_backfills_host_arch_and_first_seen() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("hub.db");
        let old = open_v8(&path);
        assert!(!columns(&old, "hosts").contains(&"arch".to_owned()));
        assert!(!columns(&old, "hosts").contains(&"first_seen_at".to_owned()));
        drop(old);

        let conn = open(&path).expect("upgrade");
        assert_eq!(
            versions(&conn),
            (1..=i64::try_from(MIGRATIONS.len()).expect("small")).collect::<Vec<i64>>()
        );
        assert!(columns(&conn, "hosts").contains(&"arch".to_owned()));
        assert!(columns(&conn, "hosts").contains(&"first_seen_at".to_owned()));

        let rows: Vec<(String, Option<String>, Option<String>)> = {
            let mut stmt = conn
                .prepare("SELECT name, arch, first_seen_at FROM hosts ORDER BY host_id")
                .expect("prepare");
            stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .expect("query")
                .map(|row| row.expect("row"))
                .collect()
        };
        assert_eq!(
            rows,
            vec![
                (
                    "mac-a".to_owned(),
                    None,
                    Some("2026-12-10T05:00:00.000Z".to_owned())
                ),
                (
                    "mac-b".to_owned(),
                    None,
                    Some("2026-12-08T00:30:00.000Z".to_owned())
                ),
                (
                    "linux-a".to_owned(),
                    None,
                    Some("2026-12-07T02:00:01.000Z".to_owned())
                ),
                (
                    "linux-b".to_owned(),
                    None,
                    Some("2026-12-06T03:00:00.000Z".to_owned())
                ),
                ("linux-c".to_owned(), None, None),
            ]
        );

        // 다시 열어도 9번이 되풀이되지 않습니다.
        drop(conn);
        let again = open(&path).expect("open again");
        assert_eq!(
            versions(&again),
            (1..=i64::try_from(MIGRATIONS.len()).expect("small")).collect::<Vec<i64>>()
        );
    }

    /// 운영 사고를 재현한 데이터베이스입니다. `schema_version`에는 다른 9번을 내보낸
    /// 공개 빌드(3fd0ab7 이전)가 9번만 기록하고, `recovered`이면 사고 복구로 손으로 만든
    /// `session_hides` 표가 행 하나와 함께 있습니다.
    fn open_v9_recovered(path: &Path, recovered: bool) -> Connection {
        let mut conn = Connection::open(path).expect("open");
        conn.pragma_update(None, "foreign_keys", "ON")
            .expect("pragma");
        let tx = conn.transaction().expect("tx");
        tx.execute_batch(
            "CREATE TABLE schema_version (
                version    INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );",
        )
        .expect("the version table");
        for (index, sql) in MIGRATIONS.iter().take(8).enumerate() {
            tx.execute_batch(sql).expect("a migration");
            let version = i64::try_from(index).expect("small") + 1;
            tx.execute(
                "INSERT INTO schema_version (version, applied_at) VALUES (?1, '2026-12-13T00:00:00.000Z')",
                [version],
            )
            .expect("a version row");
        }
        // 앞선 배포의 9번입니다. 무엇을 했는지는 이 자리에서 중요하지 않고, 번호가
        // 이미 기록되어 있다는 점만 재현합니다.
        tx.execute(
            "INSERT INTO schema_version (version, applied_at) VALUES (9, '2026-12-13T00:00:00.000Z')",
            [],
        )
        .expect("the foreign version 9");
        if recovered {
            // 운영에서 복구하며 손으로 만든 표입니다. 이미 숨긴 유령이 하나 있습니다.
            tx.execute_batch(
                "CREATE TABLE session_hides (
                    session_id TEXT PRIMARY KEY,
                    reason     TEXT NOT NULL CHECK (reason IN
                                 ('stale_dead', 'never_worked', 'pid_missing', 'tmp_path')),
                    hidden_at  TEXT NOT NULL
                );
                INSERT INTO session_hides (session_id, reason, hidden_at)
                VALUES ('ghost-1', 'stale_dead', '2026-12-14T00:00:00.000Z');",
            )
            .expect("the manually recovered table");
        }
        tx.commit().expect("commit");
        conn
    }

    #[test]
    fn a_recovered_v9_database_applies_the_renumbered_hide_migration() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("hub.db");
        drop(open_v9_recovered(&path, true));

        let conn = open(&path).expect("upgrade over the recovered database");
        assert_eq!(versions(&conn), (1..=10).collect::<Vec<i64>>());
        // 손으로 만든 표와 그 행은 그대로입니다. 10번은 표가 이미 있으면 만들지
        // 않고 버전만 기록합니다.
        let (reason, hidden_at): (String, String) = conn
            .query_row(
                "SELECT reason, hidden_at FROM session_hides WHERE session_id = 'ghost-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("the manual row survived");
        assert_eq!(reason, "stale_dead");
        assert_eq!(hidden_at, "2026-12-14T00:00:00.000Z");
        assert!(
            conn.execute(
                "INSERT INTO session_hides (session_id, reason, hidden_at)
                 VALUES ('ghost-2', 'never_worked', 't')",
                [],
            )
            .is_ok(),
            "the recovered table still accepts rows"
        );

        // 다시 열어도 멱등입니다.
        drop(conn);
        let again = open(&path).expect("open twice");
        let applied: i64 = again
            .query_row("SELECT COUNT(*) FROM schema_version", [], |row| row.get(0))
            .expect("count");
        assert_eq!(applied, 10);
        let hides: i64 = again
            .query_row("SELECT COUNT(*) FROM session_hides", [], |row| row.get(0))
            .expect("count");
        assert_eq!(hides, 2);
    }

    #[test]
    fn a_v9_database_without_the_hide_table_gets_it_created() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("hub.db");
        let old = open_v9_recovered(&path, false);
        // 손으로 복구하지 못한 환경입니다. 표가 없는 채로 9번까지만 기록되어 있습니다.
        assert!(!tables(&old).contains(&"session_hides".to_owned()));
        drop(old);

        let conn = open(&path).expect("upgrade");
        assert_eq!(versions(&conn), (1..=10).collect::<Vec<i64>>());
        assert_eq!(
            columns(&conn, "session_hides"),
            ["session_id", "reason", "hidden_at"]
        );
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM session_hides", [], |row| row.get(0))
            .expect("count");
        assert_eq!(rows, 0, "the new table starts empty");
    }
}
