//! `ccwatch install-hooks`·`uninstall-hooks` 통합 테스트.
//!
//! 실제 `~/.claude/settings.json`은 읽지도 쓰지도 않습니다. 모든 실행이 `--settings`로
//! 임시 파일을 가리킵니다. 기본 경로(`~/.claude/settings.json`)로 실행하는 테스트는
//! 없습니다.

mod common;

use std::path::PathBuf;

use ccwatch_core::hooks::EVENTS;
use common::Sandbox;
use common::text;
use serde_json::Value;
use serde_json::json;

const BIN: &str = "/Users/alice/.local/bin/ccwatch";

/// 16 이벤트 모두에 cc-status hook이 있고 관계없는 키가 섞인 settings입니다.
fn fixture() -> Value {
    let mut hooks = serde_json::Map::new();
    for event in EVENTS {
        hooks.insert(
            event.to_owned(),
            json!([
                {"matcher": "Bash", "hooks": [{"type": "command", "command": "cc-status"}]},
                {"hooks": [{"type": "command", "command": "cc-status --all"}]}
            ]),
        );
    }
    json!({
        "model": "claude-sonnet-5-5",
        "permissions": {"allow": ["Bash(git diff:*)"]},
        "env": {"DISABLE_AUTOUPDATER": "1"},
        "hooks": Value::Object(hooks),
        "statusLine": {"type": "command", "command": "cc-status"},
    })
}

/// 파일에 쓰는 것과 같은 꼴입니다.
fn pretty(value: &Value) -> String {
    format!(
        "{}\n",
        serde_json::to_string_pretty(value).expect("serializable")
    )
}

struct Fixture {
    sandbox: Sandbox,
    path: PathBuf,
    original: String,
}

/// 임시 `~/.claude/settings.json` 구조를 만들고 fixture를 씁니다.
fn fixture_file(src: &str) -> Fixture {
    let sandbox = Sandbox::new();
    let path = sandbox.root().join("claude").join("settings.json");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("claude dir");
    std::fs::write(&path, src).expect("write fixture");
    let original = src.to_owned();
    Fixture {
        sandbox,
        path,
        original,
    }
}

/// 원본 fixture(정상 JSON)를 씁니다.
fn standard_fixture() -> Fixture {
    fixture_file(&pretty(&fixture()))
}

impl Fixture {
    fn read_text(&self) -> String {
        std::fs::read_to_string(&self.path).expect("settings file")
    }

    fn read_json(&self) -> Value {
        serde_json::from_str(&self.read_text()).expect("valid JSON")
    }

    /// `ccwatch`를 실행하고 (stdout, stderr, 성공 여부)를 돌려줍니다.
    fn run(&self, args: &[&str]) -> (String, String, bool) {
        let output = self
            .sandbox
            .command()
            .args(args)
            .arg("--settings")
            .arg(&self.path)
            .output()
            .expect("run ccwatch");
        (
            text(&output.stdout),
            text(&output.stderr),
            output.status.success(),
        )
    }

    fn install(&self, extra: &[&str]) -> (String, String, bool) {
        let mut args = vec!["install-hooks"];
        args.extend_from_slice(extra);
        args.push("--bin");
        args.push(BIN);
        self.run(&args)
    }

    fn uninstall(&self, extra: &[&str]) -> (String, String, bool) {
        let mut args = vec!["uninstall-hooks"];
        args.extend_from_slice(extra);
        self.run(&args)
    }

    /// 지금까지 만들어진 백업 파일의 경로입니다.
    fn backups(&self) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(self.path.parent().expect("parent"))
            .expect("list dir")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.to_string_lossy().contains(".bak-"))
            .collect();
        files.sort();
        files
    }

    /// 남아 있으면 안 되는 임시 파일입니다.
    fn leftovers(&self) -> Vec<String> {
        std::fs::read_dir(self.path.parent().expect("parent"))
            .expect("list dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains("ccwatch-tmp"))
            .collect()
    }
}

fn keys_at(value: &Value, pointer: &str) -> Vec<String> {
    value
        .pointer(pointer)
        .and_then(Value::as_object)
        .expect("object")
        .keys()
        .cloned()
        .collect()
}

/// 파일에서 ccwatch의 hook 명령들을 모읍니다.
fn ccwatch_commands(settings: &Value) -> Vec<String> {
    settings["hooks"]
        .as_object()
        .expect("hooks object")
        .values()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(|entry| entry.get("hooks"))
        .filter_map(Value::as_array)
        .flatten()
        .filter(|hook| hook["type"] == "command")
        .filter_map(|hook| hook["command"].as_str())
        .filter(|command| command.ends_with(" hook") && command.contains("ccwatch"))
        .map(str::to_owned)
        .collect()
}

#[test]
fn install_appends_16_entries_after_cc_status_and_backs_up() {
    let fx = standard_fixture();
    let original = fx.read_json();

    let (stdout, stderr, ok) = fx.install(&[]);
    assert!(ok, "{stdout}{stderr}");
    assert_eq!(stderr, "");
    assert!(
        stdout.contains("16") && stdout.contains("installed"),
        "{stdout}"
    );

    let after = fx.read_json();
    assert_eq!(
        keys_at(&after, ""),
        keys_at(&original, ""),
        "top-level key order"
    );
    assert_eq!(
        keys_at(&after, "/hooks"),
        keys_at(&original, "/hooks"),
        "event order"
    );
    for event in EVENTS {
        let entries = after["hooks"][event].as_array().expect("entry array");
        let before = original["hooks"][event].as_array().expect("entry array");
        assert_eq!(entries.len(), before.len() + 1, "{event}");
        assert_eq!(
            entries[..before.len()],
            before[..],
            "{event}: existing entries stay first"
        );
        assert_eq!(
            entries[before.len()],
            json!({"hooks": [{"type": "command", "command": format!("{BIN} hook")}]})
        );
    }
    assert_eq!(after["permissions"], original["permissions"]);
    assert_eq!(after["env"], original["env"]);
    assert_eq!(after["statusLine"], original["statusLine"]);
    assert_eq!(after["model"], original["model"]);

    // 원본은 `<settings>.bak-<시각>`으로 보존되고 임시 파일은 남지 않습니다.
    let backups = fx.backups();
    assert_eq!(backups.len(), 1, "{backups:?}");
    assert_eq!(
        std::fs::read_to_string(&backups[0]).expect("backup"),
        fx.original
    );
    assert!(fx.leftovers().is_empty(), "{:?}", fx.leftovers());
    assert!(
        stdout.contains(backups[0].to_string_lossy().as_ref()),
        "{stdout}"
    );
}

#[test]
fn second_install_is_a_noop() {
    let fx = standard_fixture();
    assert!(fx.install(&[]).2);
    let once = fx.read_text();

    let (stdout, stderr, ok) = fx.install(&[]);
    assert!(ok, "{stdout}{stderr}");
    assert!(stdout.contains("nothing to do"), "{stdout}");
    assert_eq!(fx.read_text(), once, "file is untouched");
    assert_eq!(fx.backups().len(), 1, "no extra backup");
}

#[test]
fn uninstall_restores_the_original_file_exactly() {
    let fx = standard_fixture();
    assert!(fx.install(&[]).2);

    let (stdout, stderr, ok) = fx.uninstall(&[]);
    assert!(ok, "{stdout}{stderr}");
    assert!(stdout.contains("removed 16 hook(s)"), "{stdout}");
    assert_eq!(fx.read_text(), fx.original, "byte-for-byte restore");
    assert!(fx.leftovers().is_empty());
    assert_eq!(fx.backups().len(), 2);
    // 백업은 설치 전 원본과 제거 전 상태 둘입니다.
    assert_eq!(
        std::fs::read_to_string(&fx.backups()[0]).expect("backup"),
        fx.original
    );
}

#[test]
fn dry_runs_print_a_diff_and_write_nothing() {
    let fx = standard_fixture();

    let (stdout, stderr, ok) = fx.install(&["--dry-run"]);
    assert!(ok, "{stdout}{stderr}");
    assert!(stdout.contains("nothing written"), "{stdout}");
    assert_eq!(fx.read_text(), fx.original, "dry run leaves the file alone");
    assert!(fx.backups().is_empty(), "dry run makes no backup");
    let added: Vec<&str> = stdout
        .lines()
        .filter(|line| line.starts_with('+'))
        .collect();
    let new_commands: Vec<&str> = added
        .iter()
        .copied()
        .filter(|line| line.contains(&format!("{BIN} hook")))
        .collect();
    assert_eq!(
        new_commands.len(),
        16,
        "one new command per event: {stdout}"
    );
    // 앞의 항목에 쉼표가 붙는 줄만 바뀌고, cc-status 줄은 문맥으로 그대로 보입니다.
    let removed: Vec<&str> = stdout
        .lines()
        .filter(|line| line.starts_with('-'))
        .collect();
    assert!(
        removed.iter().all(|line| line.trim() == "-}"),
        "only closing braces change: {removed:?}"
    );
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with(' ')
                && line.trim_end().ends_with("\"command\": \"cc-status\"")),
        "cc-status lines are shown as context: {stdout}"
    );

    assert!(fx.install(&[]).2);
    let installed = fx.read_text();
    let (stdout, _, ok) = fx.uninstall(&["--dry-run"]);
    assert!(ok);
    assert!(stdout.contains("nothing written"), "{stdout}");
    let removed: Vec<&str> = stdout
        .lines()
        .filter(|line| line.starts_with('-') && line.contains(&format!("{BIN} hook")))
        .collect();
    assert_eq!(removed.len(), 16, "{stdout}");
    assert_eq!(fx.read_text(), installed, "dry run leaves the file alone");
    assert_eq!(fx.backups().len(), 1);
}

#[test]
fn install_on_a_missing_file_creates_it_without_backup() {
    let sandbox = Sandbox::new();
    let path = sandbox.root().join("claude").join("settings.json");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    let fx = Fixture {
        sandbox,
        path,
        original: String::new(),
    };

    let (stdout, _, ok) = fx.install(&[]);
    assert!(ok, "{stdout}");
    let after = fx.read_json();
    assert_eq!(keys_at(&after, ""), ["hooks"]);
    assert_eq!(
        keys_at(&after, "/hooks"),
        EVENTS.iter().map(|e| (*e).to_owned()).collect::<Vec<_>>()
    );
    assert!(fx.backups().is_empty(), "nothing to back up");

    // 아무것도 없던 파일에서 제거하면 `hooks` 키까지 사라집니다.
    assert!(fx.uninstall(&[]).2);
    assert_eq!(fx.read_text(), "{}\n");
}

#[test]
fn empty_file_is_treated_as_an_empty_object() {
    let fx = fixture_file("   \n");
    let (stdout, stderr, ok) = fx.install(&[]);
    assert!(ok, "{stdout}{stderr}");
    assert_eq!(ccwatch_commands(&fx.read_json()).len(), 16);
    assert_eq!(fx.backups().len(), 1);
}

#[test]
fn default_bin_is_the_absolute_path_of_the_running_executable() {
    let fx = standard_fixture();
    let output = fx
        .sandbox
        .command()
        .args(["install-hooks", "--settings"])
        .arg(&fx.path)
        .output()
        .expect("run");
    assert!(output.status.success(), "{}", text(&output.stderr));

    let commands = ccwatch_commands(&fx.read_json());
    assert_eq!(commands.len(), 16);
    let (command, rest) = commands[0].split_once(' ').expect("program + hook");
    assert_eq!(rest, "hook");
    assert!(command.starts_with('/'), "absolute: {command}");
    assert!(command.ends_with("/ccwatch"), "{command}");
    assert!(std::path::Path::new(command).is_file(), "{command}");
}

#[test]
fn install_rejects_unsafe_bin_and_leaves_the_file_alone() {
    let fx = standard_fixture();
    for bad in [
        "ccwatch",
        "./ccwatch",
        "relative/dir/ccwatch",
        "/bin/cc watch",
        "/bin/cc$watch",
    ] {
        let (stdout, stderr, ok) = fx.install(&["--bin", bad]);
        assert!(!ok, "{bad:?} must be rejected: {stdout}");
        assert!(!stderr.is_empty(), "{bad:?}");
    }
    assert_eq!(fx.read_text(), fx.original);
    assert!(fx.backups().is_empty());
}

#[test]
fn install_refuses_a_file_it_cannot_parse() {
    let fx = fixture_file("{ not json");
    let (stdout, stderr, ok) = fx.install(&[]);
    assert!(!ok, "{stdout}");
    assert!(stderr.contains("not valid JSON"), "{stderr}");
    assert_eq!(fx.read_text(), "{ not json");
    assert!(fx.backups().is_empty());

    // 최상위가 객체가 아니어도 거절합니다.
    let fx = fixture_file("[1, 2]\n");
    assert!(!fx.install(&[]).2);
    assert_eq!(fx.read_text(), "[1, 2]\n");
}

#[test]
fn install_refuses_a_missing_parent_directory() {
    let sandbox = Sandbox::new();
    let missing = sandbox.root().join("nope").join("settings.json");
    let output = sandbox
        .command()
        .args(["install-hooks", "--bin", BIN, "--settings"])
        .arg(&missing)
        .output()
        .expect("run");
    assert!(!output.status.success());
    assert!(
        text(&output.stderr).contains("does not exist"),
        "{}",
        text(&output.stderr)
    );
    assert!(!missing.exists(), "no directory or file is created");
}

#[test]
fn uninstall_on_a_missing_file_has_nothing_to_do() {
    let sandbox = Sandbox::new();
    let missing = sandbox.root().join("settings.json");
    let output = sandbox
        .command()
        .args(["uninstall-hooks", "--settings"])
        .arg(&missing)
        .output()
        .expect("run");
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(text(&output.stdout).contains("nothing to do"));
}

#[test]
fn uninstall_keeps_everything_that_is_not_ours() {
    let fx = fixture_file(&pretty(&json!({
        "hooks": {
            "PreToolUse": [
                {"matcher": "Bash", "hooks": [
                    {"type": "command", "command": "cc-status"},
                    {"type": "command", "command": "/old/ccwatch hook"}
                ]}
            ],
            "Stop": [{"hooks": [{"type": "command", "command": "/old/ccwatch hook"}]}],
            "SessionEnd": [{"hooks": [
                {"type": "command", "command": "othertool hook"},
                {"type": "command", "command": "/bin/ccwatch"},
                {"type": "command", "command": "/bin/ccwatch hook --verbose"}
            ]}]
        },
        "model": "m"
    })));

    let (stdout, _, ok) = fx.uninstall(&[]);
    assert!(ok, "{stdout}");
    assert!(stdout.contains("removed 2 hook(s)"), "{stdout}");
    assert_eq!(
        fx.read_json(),
        json!({
            "hooks": {
                "PreToolUse": [{"matcher": "Bash", "hooks": [
                    {"type": "command", "command": "cc-status"}
                ]}],
                "SessionEnd": [{"hooks": [
                    {"type": "command", "command": "othertool hook"},
                    {"type": "command", "command": "/bin/ccwatch"},
                    {"type": "command", "command": "/bin/ccwatch hook --verbose"}
                ]}]
            },
            "model": "m"
        })
    );
    assert_eq!(fx.backups().len(), 1);
}

#[test]
fn install_does_not_duplicate_a_different_ccwatch_path() {
    let fx = fixture_file(&pretty(&json!({
        "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "/old/path/ccwatch hook"}]}]}
    })));

    let (stdout, stderr, ok) = fx.install(&[]);
    assert!(ok, "{stdout}{stderr}");
    assert!(
        stderr.contains("/old/path/ccwatch") && stderr.contains("uninstall-hooks"),
        "{stderr}"
    );
    let after = fx.read_json();
    assert_eq!(ccwatch_commands(&after).len(), 16, "{after}");
    assert_eq!(
        after["hooks"]["Stop"].as_array().expect("array").len(),
        1,
        "not duplicated"
    );
}

#[test]
fn help_lists_all_four_subcommands() {
    let sandbox = Sandbox::new();
    let output = sandbox.command().arg("--help").output().expect("run");
    let help = text(&output.stdout);
    assert!(output.status.success());
    for name in ["hook", "ls", "install-hooks", "uninstall-hooks"] {
        assert!(help.contains(name), "{name} missing from help: {help}");
    }
}
