//! `setup`, and how `status`, `enable` and `logout` report the hook and the schedule.
use crate::rig;

use rig::{FakeSystem, Rig, authorize};
use serde_json::Value;
use spendbranch::cli::messages as m;
use spendbranch::contract::Source;
use spendbranch::infra::keys::{KeyFiles, KeyStore, Slot};
use spendbranch::infra::scheduler::Platform;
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

// --- setup ----------------------------------------------------------------------------

fn agents(rig: &Rig, claude: bool, codex: bool) {
    for (there, dir) in [(claude, ".claude"), (codex, ".codex")] {
        if there {
            fs::create_dir_all(rig.dir.path().join(dir)).unwrap();
        }
    }
}

#[test]
fn setup_connects_turns_collection_on_installs_both_hooks_and_the_schedule() {
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, true, true);
    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 0, "{}", out.text);
    for expected in [
        "[ok] Connect     Acme Inc.",
        "[ok] Agents      Claude Code, Codex found",
        "[ok] Reading     Claude Code · Codex",
        "    Collection on for Claude Code",
        "    Reads 33 fields from Claude Code sessions", // the list itself is `enable`'s
        "[ok] Hooks       Claude Code · Codex",
        "    Installed the Codex hook",
        "[ok] Schedule    every 30 minutes and at login (systemd user timer)",
        m::SETUP_READY,
    ] {
        assert!(
            out.text.contains(expected),
            "missing `{expected}` in:\n{}",
            out.text
        );
    }
    assert!(
        !out.text.contains("is not installed: run"),
        "setup asks for no hint:\n{}",
        out.text
    );
    assert_eq!(event_count(&claude_file(&rig), "Stop"), 1);
    assert_eq!(event_count(&codex_file(&rig), "SessionEnd"), 1);
    assert!(rig.unit_dir().join("spendbranch-sync.timer").exists());
}

#[test]
fn setup_says_what_the_schedule_will_miss_and_never_the_address_of_the_proxy() {
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, true, false);
    let out = rig.run(&["setup"]);
    assert!(!out.text.contains("a proxy is set"), "{}", out.text);
    assert!(!out.text.contains("Git was not found"), "{}", out.text);
    rig.system.missing.borrow_mut().insert("git".into());
    let proxy = [("HTTPS_PROXY", "http://me:secret@proxy.example:3128")];
    let out = rig.run_with(&["setup"], "y\n", false, &proxy);
    assert!(out.text.contains("a proxy is set"), "{}", out.text);
    assert!(out.text.contains("Git was not found"), "{}", out.text);
    assert!(!out.text.contains("secret"), "{}", out.text);
    assert!(rig.run(&["status"]).text.contains("Git was not found"));
}

#[test]
fn running_setup_again_changes_nothing() {
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, true, true);
    assert_eq!(rig.run(&["setup"]).code, 0);
    let device = rig.store().meta_get("device_id").unwrap();
    let files = [
        claude_file(&rig),
        codex_file(&rig),
        rig.unit_dir().join("spendbranch-sync.timer"),
    ];
    let before: Vec<_> = files.iter().map(|f| fs::read(f).unwrap()).collect();
    let pairings = rig
        .paths_seen()
        .iter()
        .filter(|p| p.ends_with("/device-codes"))
        .count();

    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.contains("Already connected to \"Acme Inc.\". Use"),
        "{}",
        out.text
    );
    assert!(out.text.contains("is already installed"), "{}", out.text);
    assert_eq!(
        rig.store().meta_get("device_id").unwrap(),
        device,
        "no second device"
    );
    assert_eq!(
        rig.paths_seen()
            .iter()
            .filter(|p| p.ends_with("/device-codes"))
            .count(),
        pairings
    );
    let after: Vec<_> = files.iter().map(|f| fs::read(f).unwrap()).collect();
    assert_eq!(before, after);
}

#[test]
fn setup_leaves_off_what_the_person_turned_off() {
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, true, true);
    assert_eq!(rig.run(&["setup"]).code, 0);
    assert_eq!(rig.run(&["disable", "codex"]).code, 0);

    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 0, "{}", out.text);
    let said = "Codex stays off: you turned it off. To turn it on, run `spendbranch setup --source codex`.";
    assert!(out.text.contains(said), "{}", out.text);
    let on = |source| rig.store().source_enabled(source).unwrap();
    assert!(on(Source::ClaudeCode));
    assert!(!on(Source::Codex));

    assert_eq!(rig.run(&["enable", "codex"]).code, 0);
    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(!out.text.contains("stays off"), "{}", out.text);
    assert!(on(Source::Codex));
}

#[test]
fn setup_with_every_agent_turned_off_has_nothing_to_do_and_naming_one_turns_it_on() {
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, false, true);
    assert_eq!(rig.run(&["setup"]).code, 0);
    assert_eq!(rig.run(&["disable", "codex"]).code, 0);
    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains("Codex stays off"), "{}", out.text);
    assert!(!out.text.contains(m::SETUP_READY), "{}", out.text);
    assert!(!rig.store().source_enabled(Source::Codex).unwrap());

    let out = rig.run(&["setup", "--source", "codex"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(rig.store().source_enabled(Source::Codex).unwrap());
}

#[test]
fn setup_without_any_agent_says_so_and_fails() {
    let rig = Rig::new();
    authorize(&rig);
    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 1);
    assert!(
        out.text
            .contains("[x] Agents      Claude Code, Codex not found")
            && out.text.contains(m::SETUP_NO_AGENT),
        "{}",
        out.text
    );
    assert!(
        !rig.unit_dir().exists(),
        "nothing to collect, nothing scheduled"
    );
}

/// Its command-line tool keeps no log we read: its folder alone is not something to collect.
#[test]
fn the_folder_of_the_copilot_command_line_is_not_taken_for_copilot() {
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, true, false);
    fs::create_dir_all(rig.dir.path().join(".copilot")).unwrap();
    let out = rig.run(&["setup"]);
    assert!(!out.text.contains("Copilot"), "{}", out.text);
}

#[test]
fn setup_only_does_what_was_found_and_asked() {
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, true, true);
    let out = rig.run(&["setup", "--source", "codex"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.contains("Agents      Codex found\n"),
        "{}",
        out.text
    );
    assert!(codex_file(&rig).exists() && !claude_file(&rig).exists());
}

#[test]
fn setup_is_done_when_the_company_authorized_only_one_of_the_agents_found() {
    let rig = Rig::new();
    authorize(&rig);
    rig.server
        .configure(|s| s.sources.retain(|x| x["source"] == "claude_code"));
    agents(&rig, true, true);
    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text
            .contains("The company has not authorized Codex collection"),
        "{}",
        out.text
    );
    for line in [
        "[ok] Reading     Claude Code · Codex off\n",
        "[ok] Hooks       Claude Code\n",
        m::SETUP_READY,
    ] {
        assert!(out.text.contains(line), "missing `{line}` in\n{}", out.text);
    }
    assert!(
        !codex_file(&rig).exists(),
        "no hook for a source that is not on"
    );
}

#[test]
fn setup_fails_but_still_installs_the_rest_when_the_schedule_cannot_be() {
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, true, false);
    rig.system
        .missing
        .borrow_mut()
        .extend(["systemctl".to_string(), "crontab".to_string()]);
    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(
        out.text.contains("Scheduled sync: not installed (neither"),
        "{}",
        out.text
    );
    assert!(
        out.text.contains("[ok] Hooks       Claude Code\n")
            && out.text.contains("[!] Schedule    not installed"),
        "{}",
        out.text
    );
    assert_eq!(event_count(&claude_file(&rig), "Stop"), 1);
}

#[test]
fn setup_will_not_silently_switch_to_another_server() {
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, true, false);
    assert_eq!(rig.run(&["setup"]).code, 0);
    let out = rig.run(&["setup", "--server", "http://127.0.0.1:9"]);
    assert_eq!(out.code, 1);
    assert!(
        out.text
            .contains("setup --relogin --server http://127.0.0.1:9"),
        "{}",
        out.text
    );
}

#[test]
fn setup_with_the_keychain_closed_stops_and_asks_no_new_approval() {
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, true, false);
    assert_eq!(rig.run(&["login"]).code, 0);
    // The key of this device is in a keychain, and this run finds none.
    KeyFiles::new(rig.dir.path()).delete(Slot::Active).unwrap();
    rig.store().meta_set("key_in", "keychain").unwrap();
    let pairings = |rig: &Rig| {
        let asked = |p: &String| p.contains("device-codes");
        rig.paths_seen().iter().filter(|p| asked(p)).count()
    };
    let before = pairings(&rig);
    assert!(before > 0);

    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(out.text.contains(m::KEYCHAIN_CLOSED), "{}", out.text);
    assert_eq!(pairings(&rig), before, "{}", out.text);
    assert!(!rig.key_file(Slot::Active), "no key goes to a file");

    let out = rig.run(&["setup", "--relogin"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(pairings(&rig) > before);
}

#[test]
fn setup_reconnects_when_the_device_was_revoked() {
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, true, false);
    assert_eq!(rig.run(&["setup"]).code, 0);
    rig.server.configure(|s| {
        for d in s.devices.values_mut() {
            d.active = false;
        }
    });
    let out = rig.run(&["setup"]);
    assert!(out.text.contains(m::SETUP_RECONNECT), "{}", out.text);
}

#[test]
fn setup_fails_when_the_company_authorized_none_of_the_agents_found() {
    let rig = Rig::new();
    agents(&rig, true, true);
    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(
        out.text
            .contains("[x] Reading     Claude Code off · Codex off"),
        "{}",
        out.text
    );
    assert!(out.text.contains(m::SETUP_PROBLEMS), "{}", out.text);
    assert!(!out.text.contains("Sync "), "{}", out.text);
}

#[test]
fn setup_fails_when_an_agent_is_authorized_for_other_fields() {
    let rig = Rig::new();
    authorize(&rig);
    rig.server
        .configure(|s| s.sources[1]["parserVersion"] = "codex/v1".into());
    agents(&rig, true, true);
    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(
        out.text.contains("[!] Reading     Claude Code · Codex off"),
        "{}",
        out.text
    );
}

/// A Claude Code session with one answer, an hour ago, as the agent leaves it on disk.
fn a_session(rig: &Rig) {
    let at = spendbranch::contract::Iso::from_millis(rig::now_ms() - 3_600_000)
        .unwrap()
        .to_string();
    let line = serde_json::json!({
        "type": "assistant", "sessionId": "sess-1", "requestId": "r1", "timestamp": at,
        "version": "2.1.300", "cwd": "/synthetic/work",
        "message": {"id": "m1", "model": "claude-test-1",
            "usage": {"input_tokens": 10, "output_tokens": 5,
                      "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}}
    });
    let dir = rig.dir.path().join(".claude/projects/p");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.jsonl");
    fs::write(&path, format!("{line}\n")).unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600))
        .unwrap();
}

#[test]
fn setup_sends_what_is_already_on_this_computer() {
    let rig = Rig::new();
    authorize(&rig);
    a_session(&rig);
    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.contains("[ok] Sync        1 event accepted\n"),
        "{}",
        out.text
    );
    assert_eq!(rig.server.state.lock().unwrap().stored.len(), 1);
    assert_eq!(rig.buffered(), 0);
}

#[test]
fn setup_with_no_session_yet_says_there_is_nothing_to_send() {
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, true, false);
    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.contains("[ok] Sync        nothing new\n"),
        "{}",
        out.text
    );
}

#[test]
fn a_first_sync_that_fails_is_left_to_the_schedule_and_setup_is_still_done() {
    let rig = Rig::new();
    authorize(&rig);
    a_session(&rig);
    // Longer than a run waits: deferred at once.
    rig.server.configure(|s| {
        s.ingest
            .fail_next
            .push_back((429, "RATE_LIMITED".into(), Some(600)));
    });
    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 0, "{}", out.text);
    for line in [
        "[!] Sync        not sent yet",
        m::SETUP_SYNC_LATER,
        m::SETUP_READY,
    ] {
        assert!(out.text.contains(line), "missing `{line}` in\n{}", out.text);
    }
    assert_eq!(rig.buffered(), 1, "nothing is lost");
}

#[test]
fn a_first_sync_that_fails_with_no_schedule_does_not_promise_another_try() {
    let rig = Rig::new();
    authorize(&rig);
    a_session(&rig);
    rig.system
        .missing
        .borrow_mut()
        .extend(["systemctl".to_string(), "crontab".to_string()]);
    rig.server.configure(|s| {
        s.ingest
            .fail_next
            .push_back((429, "RATE_LIMITED".into(), Some(600)));
    });
    let out = rig.run(&["setup"]);
    assert!(
        out.text.contains("Schedule    not installed"),
        "{}",
        out.text
    );
    assert!(out.text.contains(m::SETUP_SYNC_YOURSELF), "{}", out.text);
    assert!(!out.text.contains(m::SETUP_SYNC_LATER), "{}", out.text);
}

#[test]
fn status_tells_a_schedule_turned_off_from_one_that_is_missing() {
    let rig = Rig::ready();
    let schedule = |rig: &Rig| {
        let text = rig.run(&["status"]).text;
        let line = text.lines().find(|l| l.contains("Schedule ")).unwrap();
        (line.to_owned(), text.contains(m::NO_SCHEDULE))
    };
    let (line, warned) = schedule(&rig);
    assert!(line.contains("not installed") && warned, "{line}");
    rig.install_schedule(Platform::Linux, &[]).unwrap();
    let (line, warned) = schedule(&rig);
    assert!(line.contains("[ok] installed") && !warned, "{line}");
    rig.system.answer(
        "systemctl --user is-enabled spendbranch-sync.timer",
        0,
        "disabled\n",
    );
    let (line, warned) = schedule(&rig);
    assert!(line.contains("turned off") && !warned, "{line}");
}

#[test]
fn login_on_a_terminal_goes_on_to_the_steps_of_setup() {
    let rig = Rig::new();
    authorize(&rig);
    a_session(&rig);
    let out = rig.run_with(&["login"], "y\n\n", true, &[]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains(m::SETUP_READY), "{}", out.text);
    assert_eq!(event_count(&claude_file(&rig), "Stop"), 1);
    assert_eq!(rig.server.state.lock().unwrap().stored.len(), 1);
    // For scripts it only connects, as before.
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, true, false);
    assert_eq!(rig.run(&["login"]).code, 0);
    assert!(!claude_file(&rig).exists());
}

#[test]
fn enter_alone_does_not_throw_the_approved_device_away() {
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, true, false);
    let out = rig.run_with(&["setup"], "\ny\n\n", true, &[]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains("Answer y or n.\n"), "{}", out.text);
    // Never a yes: nothing typed, however many times, connects nothing.
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, true, false);
    let out = rig.run_with(&["setup"], "\n\n\n\n", true, &[]);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(!rig.store().is_connected().unwrap());
}

#[test]
fn login_on_a_terminal_renews_a_device_that_is_already_connected() {
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, true, false);
    assert_eq!(rig.run(&["setup"]).code, 0);
    let device = rig.store().meta_get("device_id").unwrap();
    let out = rig.run_with(&["login"], "y\n", true, &[]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_ne!(rig.store().meta_get("device_id").unwrap(), device);
}

/// No address given: an empty variable counts as none.
const NO_ADDRESS: [(&str, &str); 1] = [("SPENDBRANCH_SERVER", "")];

#[test]
fn setup_without_an_address_goes_back_to_the_server_whose_code_was_not_approved() {
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, true, false);
    rig.server.configure(|s| s.script.expire = true);
    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 1, "{}", out.text);
    rig.server.configure(|s| s.script.expire = false);
    let out = rig.run_with(&["setup"], "y\n", false, &NO_ADDRESS);
    assert_eq!(out.code, 0, "{}", out.text);
}

#[test]
fn an_address_that_never_answered_is_not_remembered() {
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, true, false);
    let nowhere = format!("http://127.0.0.1:{}", rig::free_port());
    assert_eq!(rig.run(&["setup", "--server", &nowhere]).code, 1);
    assert_eq!(rig.store().meta_get("last_server").unwrap(), None);
}

// --- status, enable, logout -----------------------------------------------------------

#[test]
fn enable_hints_at_the_hook_until_it_is_installed() {
    let rig = Rig::new();
    authorize(&rig);
    assert_eq!(rig.run(&["login"]).code, 0);
    let out = rig.run(&["enable", "claude-code"]);
    assert!(
        out.text
            .contains("hook is not installed: run `spendbranch hooks install claude-code`"),
        "{}",
        out.text
    );
    rig.run(&["hooks", "install", "claude-code"]);
    let out = rig.run(&["enable", "claude-code"]);
    assert!(!out.text.contains("hook is not installed"), "{}", out.text);
}

#[test]
fn status_shows_the_hook_and_the_schedule() {
    let rig = Rig::ready();
    let out = rig.run(&["status"]);
    assert!(
        out.text
            .contains("[!] Claude Code has no hook: run `spendbranch hooks install claude-code`."),
        "{}",
        out.text
    );
    assert!(
        out.text
            .contains("[!] No scheduled sync: run `spendbranch setup`."),
        "{}",
        out.text
    );
    rig.run(&["hooks", "install", "claude-code"]);
    rig.run(&["hooks", "install", "codex"]);
    rig.install_schedule(Platform::Linux, &[]).unwrap();
    let out = rig.run(&["status"]);
    assert!(out.text.contains("[ok] hook"), "{}", out.text);
    assert!(!out.text.contains("no hook"), "{}", out.text);
    assert!(
        out.text.contains("Schedule       [ok] installed"),
        "{}",
        out.text
    );
    rig.run(&["hook", "codex", "Stop"]);
    let out = rig.run(&["status"]);
    assert!(out.text.contains("hook ran "), "{}", out.text);
}

#[test]
fn status_warns_of_a_codex_hook_that_did_not_run_only_after_codex_was_used() {
    const WARNING: &str = "Codex was used and its hook did not run";
    const HOUR: i64 = 3_600_000;
    let rig = Rig::ready();
    rig.run(&["hooks", "install", "codex"]);
    let used = |ms_ago: i64| {
        let at = spendbranch::contract::Iso::from_millis(rig::now_ms() - ms_ago).unwrap();
        let mut outcome = spendbranch::sources::outcome::ReadOutcome::empty(
            spendbranch::contract::Source::Codex,
            spendbranch::contract::Iso::from_millis(rig::now_ms()).unwrap(),
        );
        outcome.seen = vec![(ms_ago as u64, at)];
        rig.store()
            .commit_read(&outcome, Default::default())
            .unwrap();
    };
    let warned = || rig.run(&["status"]).text.contains(WARNING);
    assert!(!warned(), "on, and not used yet");
    used(2 * HOUR);
    assert!(!warned(), "used before it was turned on: there was no hook");
    let on = spendbranch::contract::Iso::from_millis(rig::now_ms() - 30 * HOUR).unwrap();
    rig.store().disable_all_sources().unwrap();
    rig.store()
        .enable_source(spendbranch::contract::Source::Codex, on)
        .unwrap();
    assert!(warned(), "used since, and the hook never ran");
    rig.run(&["hook", "codex", "Stop"]);
    assert!(!warned(), "the hook ran after the last use");
}

#[test]
fn status_says_when_the_hook_points_to_another_binary() {
    let rig = Rig::ready();
    rig.run(&["hooks", "install", "claude-code"]);
    let mut elsewhere = FakeSystem::new();
    elsewhere.exe = "/new/place/spendbranch".into();
    let rig = Rig {
        system: elsewhere,
        ..rig
    };
    let out = rig.run(&["status"]);
    assert!(out.text.contains("[!] old hook"), "{}", out.text);
    assert!(
        out.text
            .contains("hook is not the line this build writes (the binary moved?)"),
        "{}",
        out.text
    );
}

#[test]
fn logout_removes_the_scheduled_sync() {
    let rig = Rig::ready();
    rig.install_schedule(Platform::Linux, &[]).unwrap();
    let out = rig.run(&["logout"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains(m::SCHEDULER_REMOVED), "{}", out.text);
    assert!(!rig.unit_dir().join("spendbranch-sync.timer").exists());
    // A second logout has nothing left to remove and says nothing about it.
    assert!(!rig.run(&["logout"]).text.contains("Scheduled"));
}

#[test]
fn a_connected_device_still_says_that_the_server_address_is_not_valid() {
    let rig = Rig::ready();
    let out = rig.run(&["setup", "--server", "not a url"]);
    assert_eq!(out.code, 2, "{}", out.text);
    assert!(out.text.contains(m::INVALID_SERVER), "{}", out.text);
}

/// Columns on screen: escape codes take none.
fn columns(line: &str) -> usize {
    let mut n = 0;
    let mut escape = false;
    for c in line.chars() {
        if escape {
            escape = c != 'm';
        } else if c == '\u{1b}' {
            escape = true;
        } else {
            n += 1;
        }
    }
    n
}

#[test]
fn on_a_terminal_setup_and_status_fit_80_columns_and_the_box_closes() {
    let rig = Rig::new();
    authorize(&rig);
    agents(&rig, true, true);
    let color = [("COLORTERM", "truecolor")];
    let setup = rig.run_with(&["setup"], "y\n", true, &color);
    assert_eq!(setup.code, 0, "{}", setup.text);
    let status = rig.run_with(&["status"], "", true, &color);
    assert_eq!(status.code, 0, "{}", status.text);
    if std::env::var_os("SHOW_SCREENS").is_some() {
        println!("{}\n{}", setup.text, status.text);
    }
    assert!(
        setup.text.contains("✓") && setup.text.contains('│'),
        "{}",
        setup.text
    );
    // The answer to [y/N] is not echoed here, so what follows the question shares its line.
    // A line drawn over itself counts once: every frame of it is measured.
    let lines = setup.text.lines().chain(status.text.lines());
    for line in lines.filter(|l| !l.contains("[y/N]")) {
        for frame in line.split('\r') {
            assert!(columns(frame) <= 80, "{} columns: {frame}", columns(frame));
        }
    }
    for line in status.text.lines().filter(|l| l.contains('│')) {
        assert_eq!(columns(line), 80, "a box line ends short: {line}");
    }
    // The login's turning line, nested under Connect, is drawn again after its border.
    // (The first sync turns on its own step's line, after the others.)
    let connecting = setup.text.split("Agents").next().unwrap();
    let redrawn: Vec<&str> = connecting
        .split('\r')
        .skip(1)
        .filter(|s| !s.trim().is_empty())
        .collect();
    assert!(
        redrawn.iter().any(|s| s.contains("Waiting")),
        "{}",
        setup.text
    );
    assert!(redrawn.iter().all(|s| s.contains('│')), "{redrawn:?}");
}

#[test]
fn the_start_screen_shows_the_agents_without_a_hook_when_they_are_read() {
    let rig = Rig::new();
    authorize(&rig);
    assert_eq!(rig.run(&["login"]).code, 0);
    let screen = |rig: &Rig| rig.run_with(&[], "", true, &[]).text;
    assert!(!screen(&rig).contains("Cursor"));
    let now = spendbranch::contract::Iso::from_millis(rig::now_ms()).unwrap();
    let store = rig.store();
    store
        .enable_source(spendbranch::contract::Source::Cursor, now)
        .unwrap();
    let text = screen(&rig);
    let line = text.lines().find(|l| l.contains("Cursor")).unwrap();
    assert!(line.contains("scheduled"), "{line}");
    assert!(
        text.contains("spendbranch status"),
        "nothing to fix: {text}"
    );
}
