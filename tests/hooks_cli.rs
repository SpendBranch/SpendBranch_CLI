//! `hooks install|uninstall` and the hook the agents run, against a fake `System` (no process
//! is ever started).
use crate::rig;

use rig::{EXE, Rig};
use serde_json::{Value, json};
use spendbranch::cli::messages as m;
use std::{fs, path::Path};

fn claude_file(rig: &Rig) -> std::path::PathBuf {
    rig.dir.path().join(".claude/settings.json")
}

fn codex_file(rig: &Rig) -> std::path::PathBuf {
    rig.dir.path().join(".codex/hooks.json")
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn event_count(file: &Path, event: &str) -> usize {
    read_json(file)["hooks"][event]
        .as_array()
        .map_or(0, Vec::len)
}

// --- hooks install / uninstall --------------------------------------------------------

#[test]
fn hooks_install_creates_the_file_owner_only_and_a_second_run_changes_nothing() {
    let rig = Rig::new();
    let out = rig.run(&["hooks", "install", "claude-code"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.contains("Installed the Claude Code hook"),
        "{}",
        out.text
    );
    let file = claude_file(&rig);
    let first = fs::read(&file).unwrap();
    assert!(
        String::from_utf8_lossy(&first)
            .contains("'/opt/spend branch/spendbranch' hook claude-code")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let again = rig.run(&["hooks", "install", "claude-code"]);
    assert_eq!(
        (again.code, again.text.as_str()),
        (0, "The Claude Code hook is already installed.\n")
    );
    assert_eq!(fs::read(&file).unwrap(), first);
    assert!(
        !file
            .with_file_name("settings.json.spendbranch.bak")
            .exists(),
        "no change, no backup"
    );
}

#[test]
fn an_existing_file_is_backed_up_keeps_its_mode_and_its_other_content() {
    let rig = Rig::new();
    let file = claude_file(&rig);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let original = "{\n  \"model\": \"opus\"\n}\n";
    fs::write(&file, original).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    }
    assert_eq!(rig.run(&["hooks", "install", "claude-code"]).code, 0);
    let backup = file.with_file_name("settings.json.spendbranch.bak");
    assert_eq!(fs::read_to_string(&backup).unwrap(), original);
    assert_eq!(read_json(&file)["model"], "opus");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }
    // Uninstalling gives the original file back, byte for byte.
    let out = rig.run(&["hooks", "uninstall", "claude-code"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
}

#[test]
fn a_homebrew_install_writes_the_path_that_survives_an_upgrade() {
    let mut rig = Rig::new();
    rig.system.exe = "/opt/homebrew/Cellar/spendbranch/0.2.0/bin/spendbranch".into();
    let out = rig.run(&["hooks", "install", "claude-code"]);
    assert_eq!(out.code, 0, "{}", out.text);
    let text = fs::read_to_string(claude_file(&rig)).unwrap();
    assert!(
        text.contains("'/opt/homebrew/opt/spendbranch/bin/spendbranch' hook claude-code"),
        "{text}"
    );
    assert!(!text.contains("Cellar"), "{text}");
    // After the upgrade the same stable path is found: nothing to change.
    rig.system.exe = "/opt/homebrew/Cellar/spendbranch/0.3.0/bin/spendbranch".into();
    let again = rig.run(&["hooks", "install", "claude-code"]);
    assert_eq!(
        (again.code, again.text.as_str()),
        (0, "The Claude Code hook is already installed.\n")
    );
}

#[test]
fn a_file_that_is_not_valid_json_is_never_touched() {
    let rig = Rig::new();
    let file = codex_file(&rig);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    // Each one names the program: a hook may be in there, so removing it is not said to be done.
    for content in [
        &b"{ spendbranch"[..],
        b"[\"spendbranch\"]",
        b"\xff\xfe\x00spendbranch",
    ] {
        fs::write(&file, content).unwrap();
        for action in ["install", "uninstall"] {
            let out = rig.run(&["hooks", action, "codex"]);
            assert_eq!(out.code, 1, "{action}");
            assert!(
                out.text.contains("is not valid JSON; nothing was changed."),
                "{}",
                out.text
            );
            assert_eq!(fs::read(&file).unwrap(), content);
        }
    }
    assert!(!file.with_file_name("hooks.json.spendbranch.bak").exists());
    assert!(!file.with_file_name("hooks.json.spendbranch.tmp").exists());
}

#[test]
fn a_hooks_value_of_another_shape_is_refused_with_its_own_message() {
    let rig = Rig::new();
    let file = claude_file(&rig);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, r#"{"hooks": []}"#).unwrap();
    let out = rig.run(&["hooks", "install", "claude-code"]);
    assert_eq!(out.code, 1);
    assert!(
        out.text.contains("does not have the layout"),
        "{}",
        out.text
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), r#"{"hooks": []}"#);
}

#[test]
fn codex_asks_the_person_to_trust_the_new_hook() {
    let rig = Rig::new();
    let out = rig.run(&["hooks", "install", "codex"]);
    assert_eq!(out.code, 0);
    assert!(out.text.contains(m::CODEX_TRUST), "{}", out.text);
    assert_eq!(event_count(&codex_file(&rig), "Stop"), 1);
    assert_eq!(event_count(&codex_file(&rig), "SessionEnd"), 1);
    let claude = rig.run(&["hooks", "install", "claude-code"]);
    assert!(!claude.text.contains("trust"), "{}", claude.text);
}

#[cfg(unix)]
#[test]
fn a_symlinked_settings_file_stays_a_symlink() {
    let rig = Rig::new();
    let real = rig.dir.path().join("dotfiles/settings.json");
    fs::create_dir_all(real.parent().unwrap()).unwrap();
    fs::write(&real, "{}\n").unwrap();
    let link = claude_file(&rig);
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert_eq!(rig.run(&["hooks", "install", "claude-code"]).code, 0);
    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        fs::read_to_string(&real)
            .unwrap()
            .contains("hook claude-code")
    );
}

#[test]
fn the_line_of_an_older_version_is_replaced_when_installing() {
    let rig = Rig::new();
    let file = claude_file(&rig);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let old = "node '/x/spendbranch/dist/cli.js' hook claude-code";
    fs::write(
        &file,
        json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": old}]}]}}).to_string(),
    )
    .unwrap();
    assert_eq!(rig.run(&["hooks", "install", "claude-code"]).code, 0);
    let text = fs::read_to_string(&file).unwrap();
    assert!(!text.contains("node '"), "{text}");
    assert_eq!(event_count(&file, "Stop"), 1);
}

#[test]
fn the_hook_does_not_carry_a_custom_data_folder_and_says_so() {
    let rig = Rig::new();
    let out = rig.run(&["hooks", "install", "claude-code"]); // the rig sets SPENDBRANCH_HOME
    assert!(out.text.contains(m::HOME_NOT_CARRIED), "{}", out.text);
}

// --- the hook -------------------------------------------------------------------------

fn spawned(rig: &Rig) -> usize {
    rig.system.spawned.borrow().len()
}

#[test]
fn the_end_of_a_session_starts_a_detached_sync_and_logs_only_the_event() {
    let rig = Rig::ready();
    rig.claude_event("SessionEnd");
    let out = rig.run(&["hook", "claude-code"]);
    assert_eq!(
        (out.code, out.text.as_str()),
        (0, ""),
        "the hook says nothing"
    );
    let spawned_now = rig.system.spawned.borrow();
    assert_eq!(spawned_now.len(), 1);
    let (exe, args, log) = &spawned_now[0];
    assert_eq!(
        (exe.to_str().unwrap(), args.as_slice()),
        (EXE, ["sync".to_string()].as_slice())
    );
    assert_eq!(log, &rig.dir.path().join("hook.log"));
    let text = fs::read_to_string(log).unwrap();
    assert!(
        text.contains(r#""event":"SessionEnd""#) && text.contains(r#""session":"sess-1""#),
        "{text}"
    );
    assert!(
        !text.contains("PRIVATE"),
        "nothing the agent said reaches the log: {text}"
    );
}

#[test]
fn a_stop_waits_ten_minutes_after_the_last_sync_and_a_session_end_two() {
    let rig = Rig::ready();
    let ago = |ms: i64| {
        spendbranch::contract::Iso::from_millis(rig::now_ms() - ms)
            .unwrap()
            .to_string()
    };
    let min = 60_000;
    rig.store().sync_set("lastSyncAt", &ago(2 * min)).unwrap();
    rig.claude_event("Stop");
    assert_eq!(rig.run(&["hook", "claude-code"]).code, 0);
    assert_eq!(spawned(&rig), 0, "synced two minutes ago");
    rig.claude_event("SessionEnd");
    rig.run(&["hook", "claude-code"]);
    assert_eq!(
        spawned(&rig),
        1,
        "two minutes is enough for the end of a session"
    );
    rig.store().sync_set("lastSyncAt", &ago(min)).unwrap();
    rig.run(&["hook", "claude-code"]);
    assert_eq!(spawned(&rig), 1, "but not one");
    rig.store().sync_set("lastSyncAt", &ago(11 * min)).unwrap();
    rig.claude_event("Stop");
    rig.run(&["hook", "claude-code"]);
    assert_eq!(spawned(&rig), 2);
}

#[test]
fn a_sync_that_ended_early_still_holds_the_next_stop_back() {
    let rig = Rig::ready();
    let at = spendbranch::contract::Iso::from_millis(rig::now_ms())
        .unwrap()
        .to_string();
    rig.buffer(
        rig::now_ms(),
        vec![rig::observation("claude_code", "s", "e1", &at)],
    );
    rig.server.configure(|s| {
        s.ingest
            .fail_next
            .push_back((429, "RATE_LIMITED".into(), Some(600)))
    });
    assert_eq!(rig.run(&["sync"]).code, 1, "deferred: no sync finished");
    rig.claude_event("Stop");
    rig.run(&["hook", "claude-code"]);
    assert_eq!(spawned(&rig), 0, "a sync was tried a moment ago");
}

#[test]
fn the_hook_reads_the_time_of_the_last_sync_from_a_small_file_beside_the_log() {
    let rig = Rig::ready();
    assert_eq!(rig.run(&["sync"]).code, 0);
    let stamp = rig.dir.path().join("last-sync-attempt");
    assert!(stamp.exists(), "sync leaves the time of its attempt");
    // The database says an hour ago; the file says a moment ago, and the hook goes by the file
    // without opening the database.
    let hour_ago = spendbranch::contract::Iso::from_millis(rig::now_ms() - 3_600_000)
        .unwrap()
        .to_string();
    rig.store()
        .sync_set("lastSyncAttemptAt", &hour_ago)
        .unwrap();
    rig.claude_event("Stop");
    rig.run(&["hook", "claude-code"]);
    assert_eq!(spawned(&rig), 0);
    // Without the file, the database decides.
    fs::remove_file(&stamp).unwrap();
    rig.run(&["hook", "claude-code"]);
    assert_eq!(spawned(&rig), 1);
}

#[test]
fn codex_never_reads_stdin_and_logs_its_event() {
    let rig = Rig::ready();
    *rig.system.stdin.borrow_mut() = Some(b"{\"last_assistant_message\":\"PRIVATE\"}".to_vec());
    let out = rig.run(&["hook", "codex", "SessionEnd"]);
    assert_eq!((out.code, out.text.as_str()), (0, ""));
    assert_eq!(
        rig.system.stdin_reads.get(),
        0,
        "Codex's stdin carries the assistant's answer"
    );
    assert_eq!(spawned(&rig), 1);
    let log = fs::read_to_string(rig.dir.path().join("hook.log")).unwrap();
    assert!(log.contains(r#""event":"codex:SessionEnd""#), "{log}");
    assert!(!log.contains("PRIVATE"));
    // A Codex Stop obeys the interval too.
    rig.store()
        .sync_set(
            "lastSyncAt",
            &spendbranch::contract::Iso::from_millis(rig::now_ms())
                .unwrap()
                .to_string(),
        )
        .unwrap();
    rig.run(&["hook", "codex", "Stop"]);
    assert_eq!(spawned(&rig), 1);
    // An event name with odd characters is not logged as it came.
    rig.run(&["hook", "codex", "Stop;rm -rf"]);
    let log = fs::read_to_string(rig.dir.path().join("hook.log")).unwrap();
    assert!(
        log.contains(r#""event":"codex:?""#) && !log.contains("rm -rf"),
        "{log}"
    );
}

#[test]
fn a_device_that_is_not_connected_starts_nothing_and_creates_no_database() {
    let rig = Rig::new();
    rig.claude_event("SessionEnd");
    assert_eq!(rig.run(&["hook", "claude-code"]).code, 0);
    assert_eq!(spawned(&rig), 0);
    assert!(!rig.dir.path().join("state.db").exists());
}

#[test]
fn a_database_without_a_pairing_starts_nothing() {
    let rig = Rig::new();
    rig.run(&["status"]); // opens the database, creating it, but nobody logged in
    assert!(rig.dir.path().join("state.db").exists());
    rig.claude_event("SessionEnd");
    assert_eq!(rig.run(&["hook", "claude-code"]).code, 0);
    assert_eq!(spawned(&rig), 0);
}

#[test]
fn a_leftover_temporary_file_does_not_leak_into_the_new_one() {
    let rig = Rig::new();
    let file = claude_file(&rig);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(
        file.with_file_name("settings.json.spendbranch.tmp"),
        "x".repeat(10_000),
    )
    .unwrap();
    assert_eq!(rig.run(&["hooks", "install", "claude-code"]).code, 0);
    assert_eq!(event_count(&file, "Stop"), 1, "still valid JSON");
}

#[test]
fn systemd_quoting_survives_percent_dollar_quote_and_backslash() {
    use spendbranch::scheduler::{Job, systemd_service};
    let service = systemd_service(&Job {
        exe: "/opt/100%/a$b \"q\"/spendbranch",
        env: &[("SPENDBRANCH_HOME", "/d/50%".into())],
    });
    assert!(
        service.contains("ExecStart=\"/opt/100%%/a$b \\\"q\\\"/spendbranch\" sync\n"),
        "{service}"
    );
    assert!(
        service.contains("Environment=\"SPENDBRANCH_HOME=/d/50%%\"\n"),
        "{service}"
    );
}

#[test]
fn the_hook_exits_0_even_when_everything_fails() {
    let rig = Rig::ready();
    // The data folder is a file: the log and the database cannot be used.
    let blocker = rig.dir.path().join("a-file");
    fs::write(&blocker, "x").unwrap();
    rig.claude_event("SessionEnd");
    let out = rig.run_with(
        &["hook", "claude-code"],
        "",
        false,
        &[("SPENDBRANCH_HOME", blocker.to_str().unwrap())],
    );
    assert_eq!((out.code, out.text.as_str()), (0, ""));
    // A relative data folder too.
    let out = rig.run_with(
        &["hook", "codex", "Stop"],
        "",
        false,
        &[("SPENDBRANCH_HOME", "relative")],
    );
    assert_eq!((out.code, out.text.as_str()), (0, ""));
    assert_eq!(rig.run(&["hook", "gemini"]).code, 2);
}

#[test]
fn on_windows_claude_code_runs_the_program_without_a_shell() {
    // Without Git for Windows the shell is PowerShell, where a quoted path is only a text.
    let mut rig = Rig::new();
    rig.system.platform = spendbranch::infra::system::Platform::Windows;
    let file = claude_file(&rig);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    // The line older versions wrote is replaced, not kept beside the new one.
    fs::write(
        &file,
        r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"\"/opt/spend branch/spendbranch\" hook claude-code"}]}]}}"#,
    )
    .unwrap();
    for _ in 0..2 {
        assert_eq!(rig.run(&["hooks", "install", "claude-code"]).code, 0);
        let value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        let program = "/opt/spend branch/spendbranch";
        let args = ["hook", "claude-code"];
        assert_eq!(
            value["hooks"],
            serde_json::json!({
                "Stop": [{"hooks": [{
                    "type": "command", "command": program, "args": args, "async": true, "timeout": 10,
                }]}],
                "SessionEnd": [{"hooks": [{
                    "type": "command", "command": program, "args": args, "timeout": 3,
                }]}],
            })
        );
    }
    assert_eq!(rig.run(&["hooks", "uninstall", "claude-code"]).code, 0);
    assert!(!fs::read_to_string(&file).unwrap().contains("spendbranch"));
}

#[test]
fn an_entry_with_arguments_of_its_own_is_ours_only_with_exactly_our_arguments() {
    use spendbranch::{
        contract::Source,
        hooks::{Plan, uninstall},
    };
    for (args, ours) in [
        (r#"["hook","claude-code"]"#, true),
        (r#"["status"]"#, false),
        (r#"["hook",1]"#, false),
        ("[]", false),
    ] {
        let text = format!(
            r#"{{"hooks":{{"Stop":[{{"hooks":[{{"type":"command","command":"C:\\x\\spendbranch.exe","args":{args}}}]}}]}}}}"#
        );
        let plan = uninstall(Source::ClaudeCode, Some(&text)).unwrap();
        assert_eq!(plan != Plan::Unchanged, ours, "{args}");
    }
}

#[test]
fn on_windows_the_codex_line_is_quoted_for_windows_whatever_runs_the_test() {
    let mut rig = Rig::new();
    rig.system.platform = spendbranch::infra::system::Platform::Windows;
    assert_eq!(rig.run(&["hooks", "install", "codex"]).code, 0);
    let text = fs::read_to_string(rig.dir.path().join(".codex/hooks.json")).unwrap();
    assert!(
        text.contains(r#"\"/opt/spend branch/spendbranch\" hook codex Stop"#),
        "{text}"
    );
}

#[test]
fn a_path_cmd_would_cut_gets_no_codex_hook_and_says_why() {
    for (exe, code) in [
        (r"C:\Users\R&D\spendbranch.exe", 1),
        (r"C:\Users\a^b\spendbranch.exe", 1),
        (r"C:\Users\me@corp\spendbranch.exe", 1),
        (r"C:\Users\Joe (Work)\spendbranch.exe", 1),
        (r"C:\Users\Joe Work\spendbranch.exe", 0),
    ] {
        let mut rig = Rig::new();
        rig.system.exe = exe.into();
        rig.system.platform = spendbranch::infra::system::Platform::Windows;
        for dir in [".claude", ".codex"] {
            fs::create_dir_all(rig.dir.path().join(dir)).unwrap();
        }
        let out = rig.run(&["hooks", "install", "codex"]);
        assert_eq!(out.code, code, "{exe}: {}", out.text);
        let file = rig.dir.path().join(".codex/hooks.json");
        assert_eq!(file.exists(), code == 0, "{exe}");
        assert_eq!(out.text.contains("SPENDBRANCH_INSTALL_DIR"), code == 1);
        // Claude Code gets the program apart, with no shell.
        assert_eq!(rig.run(&["hooks", "install", "claude-code"]).code, 0);
    }
}

#[test]
fn a_program_path_that_would_add_a_command_is_not_written_into_a_hook() {
    for (exe, windows) in [
        ("/opt/x\n/bin/evil", false),
        (r"C:/Users/$(calc)/spendbranch.exe", true),
        (r"C:/Users/%APPDATA%/spendbranch.exe", true),
    ] {
        let mut rig = Rig::new();
        rig.system.exe = exe.into();
        if windows {
            rig.system.platform = spendbranch::infra::system::Platform::Windows;
        }
        fs::create_dir_all(rig.dir.path().join(".claude")).unwrap();
        let out = rig.run(&["hooks", "install", "claude-code"]);
        assert_eq!(out.code, 1, "{exe}: {}", out.text);
        assert!(out.text.contains("Move it to a plain path"), "{}", out.text);
        assert!(
            !rig.dir.path().join(".claude/settings.json").exists(),
            "{exe}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_link_to_a_settings_file_that_does_not_exist_yet_stays_a_link() {
    let rig = Rig::new();
    let link = claude_file(&rig);
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("../dotfiles/settings.json", &link).unwrap();
    assert_eq!(rig.run(&["hooks", "install", "claude-code"]).code, 0);
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    let real = rig.dir.path().join("dotfiles/settings.json");
    assert!(
        fs::read_to_string(real)
            .unwrap()
            .contains("hook claude-code")
    );
}

#[test]
fn a_long_last_answer_does_not_hide_the_folder_of_the_session() {
    let input = json!({
        "last_assistant_message": "x".repeat(300_000), "cwd": "/work/portal",
        "hook_event_name": "Stop", "session_id": "s1",
    })
    .to_string();
    assert_eq!(
        spendbranch::hooks::Input::parse(input.as_bytes())
            .folder
            .as_deref(),
        Some("/work/portal")
    );
}

/// What is in the folder of `file` besides it.
fn beside(file: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(file.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|name| file.file_name().unwrap() != name.as_str())
        .collect();
    names.sort();
    names
}

#[test]
fn a_file_changed_since_it_was_read_is_not_written_over() {
    use spendbranch::infra::agent_files::{Written, write};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.json");
    fs::write(&file, "what the agent just saved").unwrap();
    for read in [Some("what was read"), None] {
        assert_eq!(write(&file, read, "ours").unwrap(), Written::Changed);
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "what the agent just saved"
        );
        assert!(beside(&file).is_empty(), "{:?}", beside(&file));
    }
    let read = Some("what the agent just saved");
    assert_eq!(write(&file, read, "ours").unwrap(), Written::Done);
    assert_eq!(fs::read_to_string(&file).unwrap(), "ours");
    fs::remove_file(&file).unwrap();
    assert_eq!(write(&file, read, "ours").unwrap(), Written::Changed);
    assert!(!file.exists());
}

#[test]
fn a_write_that_fails_leaves_no_temporary_file() {
    use spendbranch::infra::agent_files::write_with;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.json");
    let refused = |new: &std::path::Path, _: &std::path::Path| {
        assert_eq!(fs::read_to_string(new).unwrap(), "ours");
        Err(std::io::Error::other("the swap fails"))
    };
    assert!(write_with(&file, None, "ours", &refused).is_err());
    assert!(beside(&file).is_empty(), "{:?}", beside(&file));
}
