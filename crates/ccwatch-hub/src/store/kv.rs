//! 작은 값을 글로 보관하는 `kv` 표 (docs/tasks/m5-2.md §2).
//!
//! [`Store::kv_get`]·[`Store::kv_set`]은 키 하나에 글 값 하나를 둡니다. 세션·이벤트와
//! 달리 "설정에 딸린 작은 값"을 허브가 다시 시작한 뒤에도 기억하게 합니다. 보관 기간이
//! 없고, 바뀌어도 SSE 메시지를 내지 않습니다. 화면에 보이는 상태가 아니기 때문입니다.
//!
//! 지금은 Mattermost 고정 상태 글의 id와 채널(`mattermost::status`)이 씁니다. 키는
//! "기능.이름" 꼴로 붙여 서로 섞이지 않게 합니다.

use rusqlite::OptionalExtension;
use rusqlite::params;

use crate::error::HubError;
use crate::store::Store;

impl Store {
    /// `key`의 값을 읽습니다. 없으면 `None`입니다.
    pub fn kv_get(&self, key: &str) -> Result<Option<String>, HubError> {
        let conn = self.lock();
        let mut stmt = conn.prepare_cached("SELECT value FROM kv WHERE key = ?1")?;
        Ok(stmt.query_row([key], |row| row.get(0)).optional()?)
    }

    /// `key`의 값을 `value`로 둡니다. 이미 있으면 바꿉니다.
    pub fn kv_set(&self, key: &str, value: &str) -> Result<(), HubError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccwatch_core::envelope::Timestamp;
    use time::Duration;
    use tokio::sync::broadcast;

    /// 임시 데이터베이스를 쓰는 저장소와, 그 저장소의 메시지를 받는 수신자입니다.
    struct TestStore {
        _dir: tempfile::TempDir,
        store: Store,
        changes: broadcast::Receiver<crate::sse::SseMessage>,
    }

    fn open() -> TestStore {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("ccwatch").join("hub.db");
        let store = Store::open(&path, Duration::seconds(1_800)).expect("open");
        let changes = store.subscribe();
        TestStore {
            _dir: dir,
            store,
            changes,
        }
    }

    /// 채널에 쌓인 메시지 수입니다.
    fn pending(changes: &mut broadcast::Receiver<crate::sse::SseMessage>) -> usize {
        let mut count = 0;
        while changes.try_recv().is_ok() {
            count += 1;
        }
        count
    }

    #[test]
    fn a_missing_key_is_none_and_a_set_value_is_read_back() {
        let hub = open();
        assert_eq!(
            hub.store.kv_get("mattermost.status.post_id").expect("read"),
            None
        );
        hub.store
            .kv_set("mattermost.status.post_id", "chan01example0000000000001")
            .expect("set");
        assert_eq!(
            hub.store.kv_get("mattermost.status.post_id").expect("read"),
            Some("chan01example0000000000001".to_owned())
        );
        // 다른 키는 다른 값입니다. 키는 글자까지 같아야 합니다.
        assert_eq!(
            hub.store
                .kv_get("mattermost.status.channel_id")
                .expect("read"),
            None
        );
        assert_eq!(
            hub.store.kv_get("mattermost.status.post_i").expect("read"),
            None
        );
        assert_eq!(hub.store.kv_get("").expect("read"), None);
    }

    #[test]
    fn setting_a_key_again_replaces_its_value() {
        let hub = open();
        hub.store.kv_set("k", "first").expect("set");
        hub.store.kv_set("k", "second").expect("set again");
        assert_eq!(
            hub.store.kv_get("k").expect("read"),
            Some("second".to_owned())
        );
        // 바꾼 뒤에도 행은 하나입니다.
        let conn = hub.store.lock();
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM kv", [], |row| row.get(0))
            .expect("count");
        assert_eq!(rows, 1);
    }

    #[test]
    fn values_may_be_empty_or_unicode_and_survive_a_reopen() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("hub.db");
        let rows = [
            ("empty", ""),
            ("korean", "현재 세션 — 갱신"),
            ("multi\nline", "a\nb\r\n\tc"),
            ("quote'and\\", "it's \\ \"quoted\""),
        ];
        {
            let store = Store::open(&path, Duration::seconds(1_800)).expect("open");
            for (key, value) in rows {
                store.kv_set(key, value).expect("set");
            }
        }
        let store = Store::open(&path, Duration::seconds(1_800)).expect("open again");
        for (key, value) in rows {
            assert_eq!(
                store.kv_get(key).expect("read"),
                Some(value.to_owned()),
                "{key:?}"
            );
        }
    }

    #[test]
    fn kv_changes_publish_nothing_and_leave_the_lists_alone() {
        let mut hub = open();
        let before = hub
            .store
            .sessions_json(Timestamp::now(), true)
            .expect("sessions");
        assert_eq!(pending(&mut hub.changes), 0);
        hub.store.kv_set("k", "v").expect("set");
        hub.store.kv_set("k", "w").expect("set again");
        assert_eq!(
            pending(&mut hub.changes),
            0,
            "a stored value is not a session or host change"
        );
        assert_eq!(
            hub.store
                .sessions_json(Timestamp::now(), true)
                .expect("sessions"),
            before
        );
        assert_eq!(
            hub.store.hosts_json(Timestamp::now()).expect("hosts"),
            Vec::<serde_json::Value>::new()
        );
    }
}
