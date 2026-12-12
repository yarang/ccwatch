//! nonce 기록 (`<state>/nonces.json`, docs/tasks/m3.md §7-3).
//!
//! ```json
//! { "nonces": { "<32자 16진수>": "<그 조작의 만료 시각, RFC 3339>" } }
//! ```
//!
//! 허브는 원격 조작 하나마다 한 번 쓰는 nonce를 만듭니다. 에이전트는 **실행하기
//! 전에** 그 nonce를 이 파일에 적습니다. 같은 nonce가 다시 오면(허브가 털렸거나
//! 네트워크가 요청을 되풀이했거나) 이미 실행한 것이므로 거절합니다.
//!
//! - 파일은 에이전트가 다시 시작해도 남아 있어, 다시 시작한 뒤에도 재생을 막습니다.
//! - 쓰기는 임시 파일에 쓴 뒤 이름을 바꿉니다([`crate::atomic`]). 쓰다가 멈춰도
//!   앞서 적은 nonce가 사라지지 않습니다.
//! - 만료 시각에서 [`NONCE_GRACE_SECS`] 지난 nonce는 지웁니다. 시계 차이
//!   ([`ACTION_CLOCK_SKEW_SECS`])만큼은 만료된 조작도 실행될 수 있으므로, 그보다
//!   오래 기억할 이유가 없습니다.
//!
//! # 못 읽으면 멈춥니다
//!
//! 파일이 있는데 해석할 수 없으면 [`load`]는 오류입니다. nonce를 모른 채 실행하면
//! 재생을 맡을 수 없으므로, 그때 에이전트는 조작을 거절합니다([`super::Rejection`]).
//! 파일이 없는 것은 정상입니다(아직 아무것도 실행하지 않았습니다).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

use ccwatch_core::envelope::Timestamp;
use ccwatch_core::wire::ACTION_CLOCK_SKEW_SECS;
use ccwatch_core::wire::NONCE_GRACE_SECS;
use serde::Deserialize;
use serde::Serialize;

use crate::atomic;
use crate::error::AgentError;

/// 파일에 있는 그대로의 모양입니다. 모르는 필드가 있으면 거절합니다.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NonceFile {
    nonces: BTreeMap<String, Timestamp>,
}

/// 지금까지 본 nonce와 그 만료 시각입니다.
#[derive(Debug, Clone)]
pub struct SeenNonces {
    path: PathBuf,
    entries: BTreeMap<String, Timestamp>,
}

/// nonce 기록을 읽습니다. 파일이 없으면 빈 기록입니다.
///
/// 파일이 있는데 읽거나 해석할 수 없으면 오류입니다. 조용히 빈 기록으로 넘어가면
/// 앞서 실행한 조작을 다시 실행할 수 있습니다.
pub fn load(path: &Path) -> Result<SeenNonces, AgentError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SeenNonces::empty(path));
        }
        Err(err) => return Err(AgentError::fs("read the nonce file", path, err)),
    };
    let file: NonceFile =
        serde_json::from_str(&text).map_err(|source| AgentError::json(path, source))?;
    Ok(SeenNonces::with(path, file.nonces))
}

impl SeenNonces {
    fn empty(path: &Path) -> Self {
        Self::with(path, BTreeMap::new())
    }

    fn with(path: &Path, entries: BTreeMap<String, Timestamp>) -> Self {
        Self {
            path: path.to_path_buf(),
            entries,
        }
    }

    /// 기록에 든 nonce의 수입니다(지우기 전입니다).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 기록이 비어 있는지 알려 줍니다.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 이 nonce를 본 적이 있는지 알려 줍니다.
    pub fn contains(&self, nonce: &str) -> bool {
        self.entries.contains_key(nonce)
    }

    /// nonce를 만료 시각과 함께 적고 파일에 반영합니다.
    ///
    /// 먼저 `now`를 기준으로 지난 nonce를 지웁니다(만료 시각에서
    /// [`NONCE_GRACE_SECS`] 지난 것). 반영에 실패하면 오류이고, 부르는 쪽은 조작을
    /// 실행하지 않습니다.
    pub fn insert(
        &mut self,
        nonce: &str,
        expires_at: Timestamp,
        now: Timestamp,
    ) -> Result<(), AgentError> {
        self.prune(now);
        self.entries.insert(nonce.to_owned(), expires_at);
        self.save()
    }

    /// 더는 재생을 걱정할 필요가 없는 nonce를 지웁니다.
    fn prune(&mut self, now: Timestamp) {
        let now = now.unix_timestamp();
        self.entries.retain(|_, expires_at| {
            expires_at.unix_timestamp().saturating_add(NONCE_GRACE_SECS) >= now
        });
    }

    /// 지금 기록을 파일에 반영합니다.
    fn save(&self) -> Result<(), AgentError> {
        let mut text = serde_json::to_string(&NonceFile {
            nonces: self.entries.clone(),
        })
        .map_err(|source| AgentError::json(&self.path, source))?;
        text.push('\n');
        atomic::replace_file(
            &self.path,
            text.as_bytes(),
            atomic::Labels {
                create: "create the temp nonce file",
                write: "write the temp nonce file",
                sync: "sync the temp nonce file",
                replace: "replace the nonce file with",
            },
        )
    }
}

/// 상수가 서로 맞는지 확인하는 컴파일 시점 검증입니다. 유예가 시계 차이보다 짧으면
/// 만료된 조작이 실행될 수 있는 동안 nonce가 지워집니다.
const _: () = assert!(NONCE_GRACE_SECS >= ACTION_CLOCK_SKEW_SECS);

#[cfg(test)]
mod tests {
    use super::*;
    use ccwatch_core::wire::ACTION_TTL_SECS;

    const NONCE_A: &str = "0123456789abcdef0123456789abcdef";
    const NONCE_B: &str = "fedcba9876543210fedcba9876543210";

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_unix_secs(secs).expect("valid timestamp")
    }

    fn path() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("nonces.json");
        (dir, path)
    }

    #[test]
    fn a_missing_file_is_an_empty_record_and_is_not_created_by_reading() {
        let (_dir, path) = path();
        let seen = load(&path).expect("no file yet");
        assert!(seen.is_empty());
        assert_eq!(seen.len(), 0);
        assert!(!seen.contains(NONCE_A));
        assert!(!path.exists(), "reading never creates the file");
    }

    #[test]
    fn a_nonce_is_written_before_it_can_be_executed_and_survives_a_reload() {
        let (dir, path) = path();
        let issued = at(1_000);
        let expires = Timestamp::from_unix_secs(1_000 + ACTION_TTL_SECS).expect("valid");
        let mut seen = load(&path).expect("empty");
        seen.insert(NONCE_A, expires, issued).expect("record");
        assert!(seen.contains(NONCE_A));
        assert!(!seen.contains(NONCE_B));
        // 에이전트가 다시 시작했습니다. 파일에서 되읽은 기록도 그 nonce를 압니다.
        let seen = load(&path).expect("reload");
        assert!(
            seen.contains(NONCE_A),
            "a restart must not forget a used nonce"
        );
        assert_eq!(seen.len(), 1);
        // 파일 모양은 명세대로 nonce → 만료 시각입니다.
        let text = fs::read_to_string(&path).expect("read");
        let json: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_eq!(
            json,
            serde_json::json!({ "nonces": { NONCE_A: expires.to_string() } })
        );
        assert!(text.ends_with('\n'));
        // 임시 파일은 남지 않습니다.
        let names = fs::read_dir(dir.path())
            .expect("list")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect::<Vec<_>>();
        assert_eq!(names, ["nonces.json"]);
    }

    #[test]
    fn nonces_are_pruned_sixty_seconds_after_their_expiry() {
        let (_dir, path) = path();
        let mut seen = load(&path).expect("empty");
        // A는 1000초에 만료됩니다. 만료 뒤 60초까지는 남습니다. 그동안은 시계 차이
        // (30초) 때문이라도 실행될 수 있는 조작의 nonce입니다.
        seen.insert(NONCE_A, at(1_000), at(1_000)).expect("record");
        seen.insert(NONCE_B, at(2_000), at(1_059)).expect("record");
        assert!(seen.contains(NONCE_A) && seen.contains(NONCE_B));
        // 정확히 만료 60초째도 아직 "지나지 않았"습니다.
        seen.insert("c", at(2_000), at(1_000 + NONCE_GRACE_SECS))
            .expect("record");
        assert!(
            seen.contains(NONCE_A),
            "exactly expires_at + 60 s is still kept"
        );
        // 61초째에 지웁니다.
        seen.insert("d", at(2_000), at(1_000 + NONCE_GRACE_SECS + 1))
            .expect("record");
        assert!(!seen.contains(NONCE_A));
        assert!(seen.contains(NONCE_B));
        assert_eq!(seen.len(), 3, "B, c and d");
        // 반영된 파일에도 지워진 nonce는 없습니다.
        let reloaded = load(&path).expect("reload");
        assert!(!reloaded.contains(NONCE_A));
        assert!(reloaded.contains(NONCE_B));
    }

    #[test]
    fn a_corrupt_file_is_an_error_not_an_empty_record() {
        let (_dir, path) = path();
        for text in [
            "not json",
            "",
            "{}",
            "[]",
            r#"{"nonces": ["a"]}"#,
            r#"{"nonces": {"a": "not a time"}}"#,
            r#"{"nonces": {}, "extra": 1}"#,
        ] {
            fs::write(&path, text).expect("write");
            let err = load(&path).expect_err("must fail closed");
            assert!(err.to_string().contains("nonces.json"), "{text:?} -> {err}");
        }
    }

    #[test]
    fn recording_into_a_missing_directory_fails() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("nope").join("nonces.json");
        let mut seen = load(&path).expect("reading is fine");
        assert!(seen.insert(NONCE_A, at(1_000), at(900)).is_err());
        assert!(!path.parent().expect("parent").exists());
    }
}
