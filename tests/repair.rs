//! What a `sync` nobody is looking at puts back: the schedule and the hooks this program
//! installed, and nothing the person took out or never asked for.
use crate::rig;

use rig::{EXE, Rig, authorize};
use spendbranch::{cli::VERSION, infra::system::Platform};
use std::{fs, path::PathBuf};

fn claude(rig: &Rig) -> PathBuf {
    rig.dir.path().join(".claude/settings.json")
}

fn codex(rig: &Rig) -> PathBuf {
    rig.dir.path().join(".codex/hooks.json")
}

fn timer(rig: &Rig) -> PathBuf {
    rig.unit_dir().join("spendbranch-sync.timer")
}

/// `setup` done with both agents on this machine.
fn set_up() -> Rig {
    let rig = Rig::new();
    authorize(&rig);
    for dir in [".claude", ".codex"] {
        fs::create_dir_all(rig.dir.path().join(dir)).unwrap();
    }
    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 0, "{}", out.text);
    rig.system.ran.borrow_mut().clear();
    rig
}

fn lose_everything(rig: &Rig) {
    fs::remove_file(claude(rig)).unwrap();
    fs::remove_file(codex(rig)).unwrap();
    fs::remove_dir_all(rig.unit_dir()).unwrap();
}

fn sync(rig: &Rig) -> String {
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    out.text
}

#[test]
fn what_went_missing_comes_back_without_a_word() {
    let rig = set_up();
    let said = sync(&rig);
    let before = [claude(&rig), codex(&rig), timer(&rig)].map(|f| fs::read(f).unwrap());
    lose_everything(&rig);
    assert_eq!(sync(&rig), said);
    assert_eq!(
        [claude(&rig), codex(&rig), timer(&rig)].map(|f| fs::read(f).unwrap()),
        before
    );
}

#[cfg(unix)] // The folders are paths of the pretend system.
#[test]
fn the_schedule_put_back_keeps_the_agent_folder_that_only_the_terminal_of_setup_knew() {
    let rig = Rig::new();
    authorize(&rig);
    let moved = rig.dir.path().join("work/claude");
    fs::create_dir_all(&moved).unwrap();
    let moved = moved.to_str().unwrap();
    let out = rig.run_with(&["setup"], "y\n", false, &[("CLAUDE_CONFIG_DIR", moved)]);
    assert_eq!(out.code, 0, "{}", out.text);
    let unit = rig.unit_dir().join("spendbranch-sync.service");
    let before = fs::read_to_string(&unit).unwrap();
    assert!(
        before.contains(&format!("CLAUDE_CONFIG_DIR={moved}")),
        "{before}"
    );
    // Neither a run that does not know the folder nor one of another profile changes it.
    let other = rig.dir.path().join("other");
    let other = other.to_str().unwrap();
    for env in [
        vec![],
        vec![("CLAUDE_CONFIG_DIR", other), ("CODEX_HOME", other)],
    ] {
        fs::remove_dir_all(rig.unit_dir()).unwrap();
        assert_eq!(rig.run_with(&["sync"], "", false, &env).code, 0);
        assert_eq!(fs::read_to_string(&unit).unwrap(), before);
    }
}

#[test]
fn with_nothing_wrong_nothing_is_written() {
    let rig = set_up();
    sync(&rig);
    assert!(rig.system.ran.borrow().is_empty());
    for file in [claude(&rig), codex(&rig)] {
        let mut backup = file.into_os_string();
        backup.push(".spendbranch.bak");
        assert!(!PathBuf::from(backup).exists());
    }
}

#[test]
fn a_hook_another_version_wrote_is_written_again_and_the_rest_of_the_file_stays() {
    let rig = set_up();
    let file = claude(&rig);
    let good = fs::read_to_string(&file).unwrap();
    let old = good
        .replacen('{', "{\n  \"model\": \"opus\",", 1)
        .replace("\"timeout\": 10", "\"timeout\": 99");
    assert!(old.contains("99"), "{old}");
    fs::write(&file, &old).unwrap();
    sync(&rig);
    let now = fs::read_to_string(&file).unwrap();
    assert!(now.contains("\"opus\"") && !now.contains("99"), "{now}");
}

#[test]
fn a_hook_the_person_took_out_stays_out_until_it_is_installed_again() {
    let rig = set_up();
    assert_eq!(rig.run(&["hooks", "uninstall", "claude-code"]).code, 0);
    let without = fs::read_to_string(claude(&rig)).unwrap_or_default();
    fs::remove_file(codex(&rig)).unwrap();
    sync(&rig);
    assert_eq!(
        fs::read_to_string(claude(&rig)).unwrap_or_default(),
        without
    );
    assert!(codex(&rig).exists(), "the other agent's is still repaired");
    assert_eq!(rig.run(&["hooks", "install", "claude-code"]).code, 0);
    fs::remove_file(claude(&rig)).unwrap();
    sync(&rig);
    assert!(claude(&rig).exists());
}

#[test]
fn an_agent_that_is_off_is_left_alone_and_with_none_on_so_is_the_schedule() {
    let rig = set_up();
    assert_eq!(rig.run(&["disable", "codex"]).code, 0);
    lose_everything(&rig);
    rig.run(&["sync"]);
    assert!(claude(&rig).exists() && !codex(&rig).exists() && timer(&rig).exists());
    assert_eq!(rig.run(&["disable", "claude-code"]).code, 0);
    fs::remove_file(claude(&rig)).unwrap();
    fs::remove_dir_all(rig.unit_dir()).unwrap();
    rig.run(&["sync"]);
    assert!(!claude(&rig).exists() && !timer(&rig).exists());
}

#[test]
fn after_a_logout_a_plain_login_does_not_bring_the_schedule_back() {
    let rig = set_up();
    assert_eq!(rig.run(&["logout"]).code, 0);
    assert_eq!(rig.run(&["login"]).code, 0);
    assert_eq!(rig.run(&["enable", "claude-code"]).code, 0);
    sync(&rig);
    assert!(!timer(&rig).exists());
}

#[test]
fn what_was_never_installed_is_not_installed() {
    let rig = Rig::ready();
    sync(&rig);
    assert!(!claude(&rig).exists() && !codex(&rig).exists() && !timer(&rig).exists());
}

#[test]
fn another_copy_of_the_program_takes_nothing_over() {
    let mut rig = set_up();
    rig.system.exe = "/home/me/build/spendbranch".into();
    let before = fs::read(claude(&rig)).unwrap();
    fs::remove_dir_all(rig.unit_dir()).unwrap();
    sync(&rig);
    assert_eq!(fs::read(claude(&rig)).unwrap(), before);
    assert!(!timer(&rig).exists());
}

#[test]
fn a_hook_is_only_put_back_where_it_was_installed() {
    // The folder came from a variable of the person's terminal, which the schedule does not have.
    let rig = Rig::new();
    authorize(&rig);
    let work = rig.dir.path().join("work-claude");
    for dir in [&work, &rig.dir.path().join(".claude")] {
        fs::create_dir_all(dir).unwrap();
    }
    let var = [("CLAUDE_CONFIG_DIR", work.to_str().unwrap())];
    let out = rig.run_with(&["setup"], "y\n", false, &var);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(work.join("settings.json").exists());
    sync(&rig);
    assert!(!claude(&rig).exists());
}

#[test]
fn the_folder_of_an_agent_that_was_removed_does_not_come_back() {
    let rig = set_up();
    fs::remove_dir_all(rig.dir.path().join(".codex")).unwrap();
    sync(&rig);
    assert!(!rig.dir.path().join(".codex").exists());
}

#[test]
fn on_a_terminal_a_sync_repairs_nothing() {
    let rig = set_up();
    lose_everything(&rig);
    let tty = [("COLORTERM", "truecolor"), ("TERM", "xterm-256color")];
    assert_eq!(rig.run_with(&["sync"], "", true, &tty).code, 0);
    assert!(!claude(&rig).exists() && !timer(&rig).exists());
}

/// The note `setup` leaves, as another version would have left it.
fn installed_by(rig: &Rig, version: &str) {
    rig.store()
        .meta_set("installed_schedule", &format!("{version} {EXE}"))
        .unwrap();
}

#[test]
fn the_schedule_of_another_version_is_installed_again_once() {
    let rig = set_up();
    installed_by(&rig, "0.0.9");
    fs::write(timer(&rig), "old").unwrap();
    sync(&rig);
    assert!(
        fs::read_to_string(timer(&rig))
            .unwrap()
            .contains("OnUnitActiveSec=30min")
    );
    assert_eq!(
        rig.store().meta_get("installed_schedule").unwrap(),
        Some(format!("{VERSION} {EXE}"))
    );
    rig.system.ran.borrow_mut().clear();
    sync(&rig);
    assert!(rig.system.ran.borrow().is_empty());
}

#[test]
fn a_repair_that_fails_leaves_the_sync_alone_and_is_tried_again() {
    let rig = set_up();
    let said = sync(&rig);
    installed_by(&rig, "0.0.9");
    rig.system.answer("systemctl --user enable", 1, "");
    fs::write(claude(&rig), "{ nope").unwrap();
    assert_eq!(sync(&rig), said);
    assert_eq!(fs::read_to_string(claude(&rig)).unwrap(), "{ nope");
    rig.system.answer("systemctl --user enable", 0, "");
    sync(&rig);
    assert_eq!(
        rig.store().meta_get("installed_schedule").unwrap(),
        Some(format!("{VERSION} {EXE}"))
    );
}

#[test]
fn where_systemd_does_not_answer_the_crontab_is_not_a_second_schedule() {
    let rig = set_up();
    installed_by(&rig, "0.0.9");
    rig.system.answer("systemctl --user", 1, "");
    sync(&rig);
    assert!(rig.system.tool_calls("crontab").is_empty());
    assert!(timer(&rig).exists());
}

#[test]
fn on_macos_the_running_agent_is_never_unloaded_by_its_own_sync() {
    let mut rig = Rig::new();
    rig.system.platform = Platform::MacOs;
    authorize(&rig);
    fs::create_dir_all(rig.dir.path().join(".claude")).unwrap();
    assert_eq!(rig.run(&["setup"]).code, 0);
    let plist = rig
        .dir
        .path()
        .join("Library/LaunchAgents/com.spendbranch.sync.plist");
    let before = fs::read(&plist).unwrap();
    fs::remove_file(&plist).unwrap();
    rig.system.ran.borrow_mut().clear();
    // Already loaded: `load` fails, and that is fine.
    rig.system.answer("launchctl load", 1, "");
    sync(&rig);
    assert_eq!(fs::read(&plist).unwrap(), before);
    let calls = rig.system.tool_calls("launchctl");
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0][0], "load");
}

#[test]
fn on_windows_a_task_that_is_gone_is_created_again() {
    let mut rig = Rig::new();
    rig.system.platform = Platform::Windows;
    authorize(&rig);
    fs::create_dir_all(rig.dir.path().join(".claude")).unwrap();
    assert_eq!(rig.run(&["setup"]).code, 0);
    for (there, created) in [(0, false), (1, true)] {
        rig.system.ran.borrow_mut().clear();
        rig.system.answer("schtasks /Query", there, "");
        sync(&rig);
        let calls = rig.system.tool_calls("schtasks");
        assert_eq!(
            calls.iter().any(|c| c[0] == "/Create"),
            created,
            "{calls:?}"
        );
    }
}

#[test]
fn a_schedule_the_person_turned_off_stays_off_after_an_update_until_it_is_on_again() {
    let rig = set_up();
    installed_by(&rig, "0.0.9");
    let state = "systemctl --user is-enabled spendbranch-sync.timer";
    for off in ["disabled\n", "masked\n"] {
        rig.system.answer(state, 0, off);
        sync(&rig);
        let calls = rig.system.tool_calls("systemctl");
        assert!(calls.iter().all(|c| c[1] != "enable"), "{calls:?}");
    }
    rig.system.answer(state, 0, "enabled\n");
    sync(&rig);
    let calls = rig.system.tool_calls("systemctl");
    assert!(calls.iter().any(|c| c[1] == "enable"), "{calls:?}");
}

#[test]
fn crontab_lines_the_person_commented_out_stay_that_way_after_an_update() {
    let rig = set_up();
    installed_by(&rig, "0.0.9");
    fs::remove_dir_all(rig.unit_dir()).unwrap();
    rig.system.answer("systemctl --user", 1, "");
    let line = "*/30 * * * * '/old/spendbranch' sync # spendbranch-sync\n";
    for (crontab, written) in [(format!("#{line}"), false), (line.to_owned(), true)] {
        rig.system.ran.borrow_mut().clear();
        rig.system.answer("crontab -l", 0, &crontab);
        sync(&rig);
        let calls = rig.system.tool_calls("crontab");
        assert_eq!(calls.iter().any(|c| c[0] == "-"), written, "{calls:?}");
    }
}

#[test]
fn on_windows_a_task_the_person_disabled_stays_disabled_after_an_update() {
    let mut rig = Rig::new();
    rig.system.platform = Platform::Windows;
    authorize(&rig);
    fs::create_dir_all(rig.dir.path().join(".claude")).unwrap();
    assert_eq!(rig.run(&["setup"]).code, 0);
    installed_by(&rig, "0.0.9");
    for (enabled, created) in [("false", false), ("true", true)] {
        rig.system.ran.borrow_mut().clear();
        rig.system.answer(
            "schtasks /Query /TN SpendBranchSync /XML",
            0,
            &format!("<Task><Settings><Enabled>{enabled}</Enabled></Settings></Task>"),
        );
        sync(&rig);
        let calls = rig.system.tool_calls("schtasks");
        assert_eq!(
            calls.iter().any(|c| c[0] == "/Create"),
            created,
            "{calls:?}"
        );
    }
}

#[test]
fn on_macos_an_agent_the_person_disabled_is_not_loaded_after_an_update() {
    let mut rig = Rig::new();
    rig.system.platform = Platform::MacOs;
    authorize(&rig);
    fs::create_dir_all(rig.dir.path().join(".claude")).unwrap();
    assert_eq!(rig.run(&["setup"]).code, 0);
    installed_by(&rig, "0.0.9");
    rig.system.answer("id -u", 0, "501\n");
    for (state, loaded) in [("disabled", false), ("true", false), ("enabled", true)] {
        rig.system.ran.borrow_mut().clear();
        rig.system.answer(
            "launchctl print-disabled gui/501",
            0,
            &format!("disabled services = {{\n\t\"com.spendbranch.sync\" => {state}\n}}\n"),
        );
        sync(&rig);
        let calls = rig.system.tool_calls("launchctl");
        assert_eq!(calls.iter().any(|c| c[0] == "load"), loaded, "{calls:?}");
    }
}

#[cfg(unix)] // The folders are paths of the pretend system.
#[test]
fn the_schedule_put_back_still_knows_where_git_is() {
    let rig = Rig::new();
    authorize(&rig);
    fs::create_dir_all(rig.dir.path().join(".claude")).unwrap();
    let bin = rig.dir.path().join("brew/bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("git"), "").unwrap();
    let runs = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(bin.join("git"), runs).unwrap();
    let bin = bin.to_str().unwrap();
    let out = rig.run_with(&["setup"], "y\n", false, &[("PATH", bin)]);
    assert_eq!(out.code, 0, "{}", out.text);
    let unit = rig.unit_dir().join("spendbranch-sync.service");
    let before = fs::read_to_string(&unit).unwrap();
    assert!(before.contains(&format!("PATH={bin}:")), "{before}");

    fs::remove_dir_all(rig.unit_dir()).unwrap();
    sync(&rig);
    assert_eq!(fs::read_to_string(&unit).unwrap(), before);
}

#[cfg(unix)] // The folders are paths of the pretend system.
#[test]
fn a_schedule_from_before_it_was_told_where_git_is_learns_it_once() {
    let rig = set_up();
    let unit = rig.unit_dir().join("spendbranch-sync.service");
    let bin = rig.dir.path().join("brew/bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("git"), "").unwrap();
    let runs = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(bin.join("git"), runs).unwrap();
    let bin = bin.to_str().unwrap();
    let sync_with_git = || {
        let out = rig.run_with(&["sync"], "", false, &[("PATH", bin)]);
        assert_eq!(out.code, 0, "{}", out.text);
        fs::read_to_string(&unit).unwrap()
    };
    // `setup` looked and had nothing to tell: another terminal's git changes nothing.
    assert!(!sync_with_git().contains("PATH="));

    // The note of a version that never looked.
    rig.store()
        .meta_set("installed_schedule_agents", "")
        .unwrap();
    installed_by(&rig, "0.0.9");
    sync(&rig); // the schedule's own run finds no git, and the next one still looks
    let told = sync_with_git();
    assert!(told.contains(&format!("PATH={bin}:")), "{told}");
    rig.system.ran.borrow_mut().clear();
    assert_eq!(sync_with_git(), told);
    sync(&rig);
    assert!(rig.system.ran.borrow().is_empty());

    // One the person turned off is not written again for it.
    rig.store()
        .meta_set("installed_schedule_agents", "")
        .unwrap();
    let state = "systemctl --user is-enabled spendbranch-sync.timer";
    rig.system.answer(state, 0, "disabled\n");
    sync_with_git();
    let calls = rig.system.tool_calls("systemctl");
    assert!(calls.iter().all(|c| c[1] != "enable"), "{calls:?}");
}
