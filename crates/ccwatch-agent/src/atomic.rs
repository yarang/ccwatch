//! 임시 파일에 쓴 뒤 이름을 바꿔 반영하기.
//!
//! 커서(`agent-cursor.json`)와 nonce 기록(`nonces.json`)이 쓰는 방식입니다. 둘 다
//! "어디까지 했다"는 유일한 증거라, 쓰다가 멈춰도 옛 내용이 통째로 남아야 합니다.
//!
//! 1. 같은 디렉터리의 임시 파일 `.<이름>.tmp-<pid>`에 씁니다.
//! 2. 내용을 디스크에 닿게 합니다(`fsync`).
//! 3. 이름을 바꿔 대상 파일을 덮어씁니다. 같은 디렉터리 안이라 반영은 전부 되거나
//!    전부 안 되거나 둘 중 하나입니다.
//!
//! 실패하면 임시 파일을 지웁니다.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;

use crate::error::AgentError;

/// 각 단계가 실패했을 때 오류에 적을 일입니다(예: `create the temp cursor`).
///
/// [`AgentError::Fs`]의 `action`은 `&'static str`이라 글자를 조립하지 못하므로
/// 부르는 쪽이 네 단계의 이름을 미리 정해 둡니다.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Labels {
    /// 임시 파일을 만들지 못했습니다.
    pub create: &'static str,
    /// 임시 파일에 쓰지 못했습니다.
    pub write: &'static str,
    /// 임시 파일을 디스크에 닿게 하지 못했습니다.
    pub sync: &'static str,
    /// 이름을 바꾸지 못했습니다. 대상 파일의 경로와 함께 적입니다.
    pub replace: &'static str,
}

/// `path`의 내용을 `contents`로 바꿉니다. 임시 파일에 쓴 뒤 이름을 바꿉니다.
///
/// `path`의 부모 디렉터리가 있어야 합니다. 만들지는 않습니다. 대상 파일이 아직 없어도
/// 됩니다(그러면 새로 생깁니다).
pub(crate) fn replace_file(path: &Path, contents: &[u8], labels: Labels) -> Result<(), AgentError> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let mut tmp = PathBuf::from(path);
    tmp.set_file_name(format!(".{name}.tmp-{}", std::process::id()));

    let write = || -> Result<(), AgentError> {
        let mut file =
            fs::File::create(&tmp).map_err(|err| AgentError::fs(labels.create, &tmp, err))?;
        // 내용이 디스크에 닿기를 기다립니다. 이 파일이 "했다"는 유일한 증거입니다.
        file.write_all(contents)
            .map_err(|err| AgentError::fs(labels.write, &tmp, err))?;
        file.sync_all()
            .map_err(|err| AgentError::fs(labels.sync, &tmp, err))?;
        drop(file);
        // 이름을 바꾼 뒤 디렉터리 항목도 디스크에 닿게 합니다.
        fs::rename(&tmp, path).map_err(|err| AgentError::fs(labels.replace, path, err))?;
        if let Some(dir) = path.parent() {
            // 디렉터리의 fsync는 플랫폼에 따라 실패할 수 있어 최선으로만 합니다.
            if let Ok(handle) = fs::File::open(dir) {
                let _ = handle.sync_all();
            }
        }
        Ok(())
    };
    let outcome = write();
    if outcome.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    const LABELS: Labels = Labels {
        create: "create the temp probe",
        write: "write the temp probe",
        sync: "sync the temp probe",
        replace: "replace the probe with",
    };

    #[test]
    fn replaces_the_whole_file_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("probe.json");
        replace_file(&path, b"{\"n\":1}\n", LABELS).expect("create");
        assert_eq!(fs::read(&path).expect("read"), b"{\"n\":1}\n");
        // 덮어쓰면 앞선 값은 남지 않고 임시 파일도 남지 않습니다.
        replace_file(&path, b"{}", LABELS).expect("replace");
        assert_eq!(fs::read(&path).expect("read"), b"{}");
        let mut names = fs::read_dir(dir.path())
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
        assert_eq!(names, ["probe.json"]);
    }

    #[test]
    fn a_missing_directory_fails_without_leaving_a_temp_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("nope").join("probe.json");
        let err = replace_file(&path, b"{}", LABELS).expect_err("no directory");
        assert!(
            matches!(
                err,
                AgentError::Fs {
                    action: "create the temp probe",
                    ..
                }
            ),
            "{err:?}"
        );
        assert!(!path.parent().expect("parent").exists());
    }
}
