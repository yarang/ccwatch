//! 통합 테스트의 공통 도구.
//!
//! 모든 테스트는 임시 디렉터리만 씁니다. 실제 `~/.local/state/ccwatch`,
//! `~/.config/ccwatch/config.toml`, `~/.claude/settings.json`은 읽지도 쓰지도
//! 않습니다.

#![allow(dead_code)]

/// M1(agent·hub·종단 간 유실) 시험이 쓰는 도구입니다. M0 시험은 쓰지 않습니다.
pub mod m1;

use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Output;

use ccwatch_core::envelope::Envelope;
use tempfile::TempDir;

/// 테스트 하나가 쓰는 임시 공간입니다.
pub struct Sandbox {
    dir: TempDir,
}

impl Sandbox {
    /// 임시 디렉터리를 만듭니다.
    pub fn new() -> Self {
        Self {
            dir: tempfile::tempdir().expect("temp dir"),
        }
    }

    /// 이 샌드박스의 임시 디렉터리입니다.
    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    /// `ccwatch hook`이 쓰는 state 디렉터리입니다.
    pub fn state(&self) -> PathBuf {
        self.root().join("state")
    }

    /// spool 디렉터리입니다.
    pub fn spool(&self) -> PathBuf {
        self.state().join("spool")
    }

    /// 설정 파일 경로입니다. 테스트가 직접 쓰지 않으면 없습니다(기본값).
    pub fn config(&self) -> PathBuf {
        self.root().join("config.toml")
    }

    /// 설정 파일을 씁니다.
    pub fn write_config(&self, src: &str) {
        std::fs::write(self.config(), src).expect("write config");
    }

    /// 실제 환경을 건드리지 않도록 환경 변수를 지정하지 않은 `ccwatch` 명령입니다.
    pub fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ccwatch"));
        command
            .env("CCWATCH_STATE_DIR", self.state())
            .env("CCWATCH_CONFIG", self.config());
        command
    }

    /// 표준출력·표준오류를 반드시 비워야 하는 `ccwatch hook` 명령입니다.
    pub fn hook(&self) -> Command {
        let mut command = self.command();
        command.arg("hook");
        command
    }

    /// spool 파일을 이름 순서로 읽어 (파일 이름, 줄) 목록으로 돌려줍니다.
    pub fn spool_lines(&self) -> Vec<(String, String)> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(self.spool())
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
                    .collect()
            })
            .unwrap_or_default();
        files.sort();
        files
            .iter()
            .flat_map(|file| {
                let text = std::fs::read_to_string(file).expect("read spool file");
                text.lines()
                    .filter(|line| !line.is_empty())
                    .map(|line| {
                        (
                            file.file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("?")
                                .to_owned(),
                            line.to_owned(),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// spool의 봉투들을 `seq` 순서로 돌려줍니다.
    pub fn envelopes(&self) -> Vec<Envelope> {
        let mut envelopes: Vec<Envelope> = self
            .spool_lines()
            .iter()
            .map(|(_, line)| serde_json::from_str(line).expect("spool line is an envelope"))
            .collect();
        envelopes.sort_by_key(|envelope| envelope.seq);
        envelopes
    }

    /// `hook-errors.log`의 내용입니다. 없으면 빈 문자열입니다.
    pub fn error_log(&self) -> String {
        std::fs::read_to_string(self.state().join("hook-errors.log")).unwrap_or_default()
    }

    /// `seq` 카운터 파일의 내용입니다. 없으면 빈 문자열입니다.
    pub fn seq_counter(&self) -> String {
        std::fs::read_to_string(self.state().join("seq")).unwrap_or_default()
    }
}

/// stdout과 stderr이 비어 있고 exit 0인지 확인합니다. hook의 핵심 약속입니다.
pub fn assert_silent(output: &Output) {
    assert!(
        output.stdout.is_empty(),
        "stdout must be empty, got {:?}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        output.stderr.is_empty(),
        "stderr must be empty, got {:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success(),
        "hook must exit 0, got {:?}",
        output.status
    );
}

/// `stdin`을 먹여 hook을 한 번 실행합니다.
pub fn run_hook(sandbox: &Sandbox, stdin: &[u8]) -> Output {
    use std::io::Write;

    let mut command = sandbox.hook();
    command.stdin(std::process::Stdio::piped());
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    let mut child = command.spawn().expect("spawn ccwatch hook");
    // 자식이 stdin을 다 읽기 전에 죽으면 BrokenPipe라도 무시합니다. 결과는 Output로 판단합니다.
    let _ = child.stdin.take().expect("piped stdin").write_all(stdin);
    child.wait_with_output().expect("wait for ccwatch hook")
}

/// 출력을 글자로 바꿉니다.
pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// 디렉터리의 항목 이름을 정렬해서 돌려줍니다.
pub fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("read dir")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}
