//! `uninstall`: the device revoked, the hooks, the schedule, the installer's PATH lines, the data
//! folder and the program removed, against a fake `System` (nothing outside the test folder is
//! touched, and the program file is only recorded).
use crate::rig;

use rig::{EXE, Rig, authorize};
use spendbranch::cli::messages as m;
use spendbranch::infra::{
    keys::{KeyFiles, KeyStore, Slot},
    scheduler::Platform,
    store::Store,
};
use spendbranch::uninstall::{
    PATH_MARK, folder_is_ours, installed_by_homebrew, powershell_encoded, tilde,
    windows_path_script, without_path_lines as without_path_bytes,
};
use std::{fs, path::PathBuf};

const BASH_LINE: &str = "export PATH=\"$HOME/.local/bin:$PATH\"";

/// What install.sh appends to a startup file.
fn added(line: &str) -> String {
    format!("\n{PATH_MARK}\n{line}\n")
}

fn without_path_lines(text: &str) -> Option<String> {
    without_path_bytes(text.as_bytes()).map(|kept| String::from_utf8(kept).unwrap())
}

// --- the rules ------------------------------------------------------------------------

#[test]
fn install_sh_writes_the_mark_uninstall_looks_for() {
    let script =
        fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("install/install.sh"))
            .unwrap();
    assert!(
        script.contains(&format!("PATH_MARK=\"{PATH_MARK}\"")),
        "install.sh and uninstall disagree on the mark"
    );
}

#[test]
fn only_the_lines_the_installer_added_are_taken_out() {
    let mine = "alias ll='ls -l'\nexport PATH=\"$HOME/bin:$PATH\"\n";
    // Added once, at the end.
    assert_eq!(
        without_path_lines(&format!("{mine}{}", added(BASH_LINE))).as_deref(),
        Some(mine)
    );
    // Added to an empty file, and twice (both go).
    assert_eq!(without_path_lines(&added(BASH_LINE)).as_deref(), Some(""));
    let twice = format!(
        "{mine}{}{mine}{}",
        added(BASH_LINE),
        added("export PATH='/x y':\"$PATH\"")
    );
    assert_eq!(without_path_lines(&twice), Some(format!("{mine}{mine}")));
    // fish, and Windows line ends.
    assert_eq!(
        without_path_lines(&added("fish_add_path '/home/me/.local/bin'")).as_deref(),
        Some("")
    );
    assert_eq!(
        without_path_lines(&format!("a\r\n\r\n{PATH_MARK}\r\n{BASH_LINE}\r\nb\r\n")).as_deref(),
        Some("a\r\nb\r\n")
    );
    // A mark followed by someone else's line: the mark goes, their line stays.
    assert_eq!(
        without_path_lines(&format!("{PATH_MARK}\nalias x=y\n")).as_deref(),
        Some("alias x=y\n")
    );
    // Nothing of ours: nothing to write.
    assert_eq!(without_path_lines(mine), None);
    assert_eq!(
        without_path_lines(&format!("# {PATH_MARK}\n{BASH_LINE}\n")),
        None
    );
}

#[test]
fn only_a_folder_named_spendbranch_is_ours() {
    assert!(folder_is_ours(Some("spendbranch")));
    assert!(folder_is_ours(Some("SpendBranch")));
    for other in [Some("me"), Some("spendbranch-data"), Some(""), None] {
        assert!(!folder_is_ours(other), "{other:?}");
    }
}

#[test]
fn only_a_windows_program_folder_named_spendbranch_leaves_the_path() {
    use spendbranch::uninstall::windows_folder_of;
    assert_eq!(
        windows_folder_of(r"C:\Users\me\AppData\Local\Programs\spendbranch\spendbranch.exe"),
        Some(r"C:\Users\me\AppData\Local\Programs\spendbranch")
    );
    assert_eq!(windows_folder_of(r"C:\tools\spendbranch.exe"), None);
    assert_eq!(windows_folder_of("spendbranch.exe"), None);
}

#[test]
fn homebrew_installs_are_left_to_brew() {
    assert!(installed_by_homebrew(
        "/opt/homebrew/Cellar/spendbranch/0.2.0/bin/spendbranch"
    ));
    assert!(!installed_by_homebrew("/home/me/.local/bin/spendbranch"));
}

#[test]
fn the_windows_path_script_quotes_the_folder_and_keeps_the_value_expandable() {
    let script = windows_path_script(r"C:\Users\o'neil\AppData\Local\Programs\spendbranch");
    assert!(
        script.contains(r"$d = 'C:\Users\o''neil\AppData\Local\Programs\spendbranch'"),
        "{script}"
    );
    assert!(script.contains("DoNotExpandEnvironmentNames"));
    assert!(script.contains("'ExpandString'"));
    // base64 of UTF-16LE, as -EncodedCommand wants.
    assert_eq!(powershell_encoded("ab"), "YQBiAA==");
}

// --- the command ----------------------------------------------------------------------

/// A data folder named `spendbranch` inside the test folder (the rig's default is the test
/// folder itself, which uninstall must never delete).
fn home(rig: &Rig) -> (PathBuf, String) {
    let dir = rig.dir.path().join("spendbranch");
    let text = dir.to_str().unwrap().to_owned();
    (dir, text)
}

fn run(rig: &Rig, args: &[&str], input: &str, tty: bool) -> rig::Out {
    let (_, data) = home(rig);
    rig.run_with(args, input, tty, &[("SPENDBRANCH_HOME", &data)])
}

#[test]
fn uninstall_removes_everything_and_leaves_the_rest() {
    let rig = Rig::new();
    authorize(&rig);
    let (data, _) = home(&rig);
    assert_eq!(run(&rig, &["login"], "y\n", false).code, 0);
    assert_eq!(
        run(&rig, &["hooks", "install", "claude-code"], "", false).code,
        0
    );
    // Someone else's hook and the person's own shell lines must survive.
    let settings = rig.dir.path().join(".claude/settings.json");
    let mut json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
    json["hooks"]["SessionEnd"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"hooks": [{"type": "command", "command": "echo bye"}]}));
    fs::write(&settings, json.to_string()).unwrap();
    let profile = rig.dir.path().join(".profile");
    fs::write(&profile, format!("umask 022\n{}", added(BASH_LINE))).unwrap();
    let fish = rig
        .dir
        .path()
        .join(".config")
        .join("fish")
        .join("conf.d")
        .join("spendbranch.fish");
    fs::create_dir_all(fish.parent().unwrap()).unwrap();
    fs::write(&fish, added("fish_add_path '/home/me/.local/bin'")).unwrap();
    rig.install_schedule(Platform::Linux, &[]).unwrap();
    let timer = rig.unit_dir().join("spendbranch-sync.timer");
    assert!(timer.exists());

    let out = run(&rig, &["uninstall", "--yes"], "", false);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains(m::UNINSTALL_REVOKED), "{}", out.text);
    assert_eq!(
        rig.server.revoked_reason("dev-1").as_deref(),
        Some("logout")
    );
    assert!(
        out.text.contains(m::UNINSTALL_SCHEDULE_REMOVED),
        "{}",
        out.text
    );
    assert!(!timer.exists(), "the schedule is gone");

    let left = fs::read_to_string(&settings).unwrap();
    assert!(!left.contains("spendbranch"), "{left}");
    assert!(left.contains("echo bye"), "{left}");
    let kept: Vec<_> = fs::read_dir(settings.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(kept, ["settings.json"], "no backup of ours is left");
    assert_eq!(fs::read_to_string(&profile).unwrap(), "umask 022\n");
    assert!(!fish.exists(), "the fish file held only our line");
    assert!(!data.exists(), "the data folder is gone");
    assert_eq!(rig.system.removed.borrow().as_slice(), [PathBuf::from(EXE)]);
    assert!(
        out.text.ends_with(&format!("{}\n", m::UNINSTALL_DONE)),
        "{}",
        out.text
    );
    // One line per step, in order, like setup; paths under the home shown with ~.
    let steps: Vec<&str> = out
        .text
        .lines()
        .filter(|l| l.starts_with("[ok]") || l.starts_with("[!]") || l.starts_with("[x]"))
        .collect();
    let names: Vec<&str> = steps
        .iter()
        .map(|l| l.split_whitespace().nth(1).unwrap())
        .collect();
    assert_eq!(
        names,
        ["Disconnect", "Hooks", "Schedule", "PATH", "Data", "Program"],
        "{}",
        out.text
    );
    assert!(steps.iter().all(|l| l.starts_with("[ok]")), "{}", out.text);
    assert!(
        out.text
            .contains(&m::uninstall_hooks_removed("Claude Code")),
        "{}",
        out.text
    );
    // Built with the platform's separator, as the command builds them.
    let shown = |p: &PathBuf| tilde(p.to_str().unwrap(), rig.dir.path().to_str());
    assert!(
        out.text.contains(&m::uninstall_path_files(&format!(
            "{}, {}",
            shown(&profile),
            shown(&fish)
        ))),
        "{}",
        out.text
    );
    assert!(
        out.text.contains(&m::uninstall_deleted(&shown(&data))),
        "{}",
        out.text
    );
}

#[test]
fn the_backup_goes_even_when_the_hook_was_already_out_and_stays_beside_a_file_we_could_not_edit() {
    let rig = Rig::new();
    let backup = |dir: &str, file: &str| {
        let path = rig.dir.path().join(dir).join(file);
        path.with_file_name(format!("{file}.spendbranch.bak"))
    };
    let (claude, codex) = (
        backup(".claude", "settings.json"),
        backup(".codex", "hooks.json"),
    );
    fs::create_dir_all(claude.parent().unwrap()).unwrap();
    fs::write(claude.with_file_name("settings.json"), "{}").unwrap();
    for args in [["hooks", "install"], ["hooks", "uninstall"]] {
        let out = run(&rig, &[args[0], args[1], "claude-code"], "", false);
        assert_eq!(out.code, 0, "{}", out.text);
    }
    assert!(claude.exists());
    fs::create_dir_all(codex.parent().unwrap()).unwrap();
    fs::write(codex.with_file_name("hooks.json"), "{ nope").unwrap();
    fs::write(&codex, "{}").unwrap();

    let out = run(&rig, &["uninstall", "--yes"], "", false);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(!claude.exists());
    assert_eq!(fs::read_to_string(&codex).unwrap(), "{}");
}

#[test]
fn the_shell_files_are_joined_with_the_platform_separator() {
    use spendbranch::infra::uninstall::shell_files;
    let home = std::env::temp_dir();
    let home_text = home.to_str().unwrap().to_owned();
    let env = move |k: &str| (k == "HOME").then(|| home_text.clone());
    let fish = home
        .join(".config")
        .join("fish")
        .join("conf.d")
        .join("spendbranch.fish");
    let files = shell_files(&env);
    // Compared as text: `Path` equality ignores which separator was used.
    assert_eq!(
        files.last().and_then(|f| f.to_str()),
        fish.to_str(),
        "{files:?}"
    );
}

#[test]
fn paths_under_the_home_are_shown_with_a_tilde() {
    assert_eq!(tilde("/home/me/.zshrc", Some("/home/me")), "~/.zshrc");
    assert_eq!(tilde(r"C:\Users\me\x", Some(r"C:\Users\me")), r"~\x");
    assert_eq!(
        tilde("/home/meg/.zshrc", Some("/home/me")),
        "/home/meg/.zshrc"
    );
    assert_eq!(tilde("/home/me/.zshrc", Some("")), "/home/me/.zshrc");
    assert_eq!(tilde("/home/me/.zshrc", None), "/home/me/.zshrc");
}

#[test]
fn a_device_that_is_not_connected_is_still_cleaned_and_no_folder_is_created() {
    let rig = Rig::new();
    let (data, _) = home(&rig);
    // A schedule left by an earlier setup is removed even without a device.
    rig.install_schedule(Platform::Linux, &[]).unwrap();
    let out = run(&rig, &["uninstall", "--yes"], "", false);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(rig.paths_seen().is_empty(), "nothing to revoke, no request");
    assert!(!data.exists(), "uninstall never creates the data folder");
    assert!(
        out.text.contains(m::UNINSTALL_SCHEDULE_REMOVED),
        "{}",
        out.text
    );
    assert!(!rig.unit_dir().join("spendbranch-sync.timer").exists());
    assert_eq!(rig.system.removed.borrow().len(), 1);
}

#[test]
fn without_a_terminal_it_needs_yes_and_removes_nothing() {
    let rig = Rig::new();
    authorize(&rig);
    let (data, _) = home(&rig);
    assert_eq!(run(&rig, &["login"], "y\n", false).code, 0);
    let out = run(&rig, &["uninstall"], "y\n", false);
    assert_eq!((out.code, out.text.trim()), (2, m::UNINSTALL_NEEDS_YES));
    assert!(data.exists());
    assert!(rig.system.removed.borrow().is_empty());
}

#[test]
fn on_a_terminal_it_asks_first_and_anything_but_yes_cancels() {
    let rig = Rig::new();
    let (data, _) = home(&rig);
    fs::create_dir_all(&data).unwrap();
    let out = run(&rig, &["uninstall"], "n\n", true);
    assert_eq!(out.code, 1);
    assert!(out.text.contains("Continue? [y/N]"), "{}", out.text);
    assert!(out.text.contains(m::UNINSTALL_CANCELLED));
    assert!(data.exists());
    assert!(rig.system.removed.borrow().is_empty());

    let out = run(&rig, &["uninstall"], "Y\n", true);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(!data.exists());
}

#[test]
fn on_a_terminal_an_answer_that_is_neither_yes_nor_no_is_asked_again_three_times_at_most() {
    let rig = Rig::new();
    let (data, _) = home(&rig);
    fs::create_dir_all(&data).unwrap();
    let out = run(&rig, &["uninstall"], "sim\nmaybe\nwhat\ny\n", true);
    assert_eq!(out.code, 1, "{}", out.text);
    assert_eq!(out.text.matches("Answer y or n").count(), 3, "{}", out.text);
    assert_eq!(out.text.matches("? Continue? [y/N]").count(), 3);
    assert!(out.text.contains(m::UNINSTALL_CANCELLED) && data.exists());
    // The paragraph about what goes is said once; the question line alone is asked again.
    assert_eq!(out.text.matches("removes SpendBranch").count(), 1);

    let out = run(&rig, &["uninstall"], "sim\nyes\n", true);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(!data.exists());
}

#[test]
fn a_data_folder_that_is_not_named_spendbranch_is_left_alone() {
    let rig = Rig::new();
    // The rig's default: SPENDBRANCH_HOME is the test folder itself, the HOME of this test.
    fs::write(rig.dir.path().join("my-notes.txt"), "keep me").unwrap();
    let out = rig.run_with(&["uninstall", "--yes"], "", false, &[]);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(
        out.text.contains("is not a folder named spendbranch"),
        "{}",
        out.text
    );
    assert!(rig.dir.path().join("my-notes.txt").exists());
    assert!(out.text.ends_with(&format!("{}\n", m::UNINSTALL_PARTIAL)));
}

#[test]
fn a_homebrew_program_is_left_to_brew() {
    let mut rig = Rig::new();
    rig.system.exe = "/opt/homebrew/Cellar/spendbranch/0.2.0/bin/spendbranch".into();
    let out = run(&rig, &["uninstall", "--yes"], "", false);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(out.text.contains(m::UNINSTALL_HOMEBREW));
    assert!(rig.system.removed.borrow().is_empty());
}

#[test]
fn on_windows_the_program_folder_leaves_the_user_path() {
    let mut rig = Rig::new();
    rig.system.platform = Platform::Windows;
    rig.system.exe = r"C:\Users\me\AppData\Local\Programs\spendbranch\spendbranch.exe".into();
    rig.system.answer("powershell", 0, "removed\n");
    let out = run(&rig, &["uninstall", "--yes"], "", false);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.contains(&m::uninstall_path_entry(
            r"C:\Users\me\AppData\Local\Programs\spendbranch"
        )),
        "{}",
        out.text
    );
    let calls = rig.system.tool_calls("powershell");
    let encoded = calls.last().unwrap().last().unwrap().clone();
    assert_eq!(
        encoded,
        powershell_encoded(&windows_path_script(
            r"C:\Users\me\AppData\Local\Programs\spendbranch"
        ))
    );
    // Shell startup files are a Unix thing: none is touched on Windows.
    let profile = rig.dir.path().join(".profile");
    assert!(!profile.exists());
}

#[test]
fn on_windows_a_shared_folder_stays_on_the_path() {
    let mut rig = Rig::new();
    rig.system.platform = Platform::Windows;
    rig.system.exe = r"C:\tools\spendbranch.exe".into();
    let out = run(&rig, &["uninstall", "--yes"], "", false);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        rig.system.tool_calls("powershell").is_empty(),
        "C:\\tools is not ours"
    );
}

#[cfg(windows)]
#[test]
fn on_windows_uninstall_with_a_key_outside_the_profile_skips_the_revoke_and_removes_the_rest() {
    let rig = Rig::new();
    authorize(&rig);
    let (data, _) = home(&rig);
    assert_eq!(run(&rig, &["login"], "y\n", false).code, 0);
    let other = tempfile::tempdir().unwrap();
    let (_, text) = home(&rig);
    let out = rig.run_with(
        &["uninstall", "--yes"],
        "",
        false,
        &[
            ("SPENDBRANCH_HOME", &text),
            ("USERPROFILE", other.path().to_str().unwrap()),
        ],
    );
    assert!(out.text.contains(m::UNINSTALL_NOT_REVOKED), "{}", out.text);
    assert!(rig.server.revoked_reason("dev-1").is_none(), "no revoke");
    assert!(
        !data.exists(),
        "the data folder, key file included, is gone"
    );
    assert_eq!(rig.system.removed.borrow().as_slice(), [PathBuf::from(EXE)]);
}

#[test]
fn a_key_left_in_a_closed_keychain_sends_the_person_to_the_web_not_to_a_removed_command() {
    let rig = Rig::new();
    authorize(&rig);
    let (data, _) = home(&rig);
    assert_eq!(run(&rig, &["login"], "y\n", false).code, 0);
    KeyFiles::new(&data).delete(Slot::Active).unwrap();
    Store::open(&data)
        .unwrap()
        .meta_set("key_in", "keychain")
        .unwrap();
    let out = run(&rig, &["uninstall", "--yes"], "", false);
    assert!(out.text.contains(m::UNINSTALL_NOT_REVOKED), "{}", out.text);
    assert!(out.text.contains("system keychain"), "{}", out.text);
    assert!(!out.text.contains("spendbranch logout"), "{}", out.text);
}

/// The program, the one the schedule ran and what an update moved aside all go, and the folder
/// with them.
#[cfg(windows)]
#[test]
fn the_delete_script_leaves_nothing_of_ours_and_keeps_what_is_not() {
    use spendbranch::infra::system::{Real, System};
    use spendbranch::uninstall::{powershell_encoded, windows_delete_script};
    for other in [None, Some("mine.txt")] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("it's here");
        fs::create_dir(&dir).unwrap();
        let exe = dir.join("spendbranch.exe");
        for name in [
            "spendbranch.exe",
            "spendbranch.exe.old",
            "spendbranchw.exe",
            "spendbranchw.exe.old",
        ]
        .into_iter()
        .chain(other)
        {
            fs::write(dir.join(name), "").unwrap();
        }
        // No process has an odd id: the wait is over at once.
        let script = windows_delete_script(1, exe.to_str().unwrap(), dir.to_str().unwrap());
        let ran = Real
            .run(
                "powershell",
                &[
                    "-NoProfile",
                    "-NonInteractive",
                    "-EncodedCommand",
                    &powershell_encoded(&script),
                ],
                None,
            )
            .unwrap();
        assert_eq!(ran.code, 0, "{}", ran.stderr);
        let left: Vec<_> = fs::read_dir(&dir)
            .map(|d| d.map(|e| e.unwrap().file_name()).collect())
            .unwrap_or_default();
        assert_eq!(left, other.into_iter().collect::<Vec<_>>());
        assert_eq!(dir.exists(), other.is_some());
    }
}

#[test]
fn one_agent_whose_file_cannot_be_edited_does_not_keep_the_other_hook_and_keeps_the_program() {
    let rig = Rig::new();
    for dir in [".claude", ".codex"] {
        fs::create_dir_all(rig.dir.path().join(dir)).unwrap();
    }
    assert_eq!(run(&rig, &["hooks", "install", "codex"], "", false).code, 0);
    let broken = rig.dir.path().join(".claude/settings.json");
    fs::write(&broken, "{ nope \"spendbranch hook claude-code Stop\"").unwrap();
    let out = run(&rig, &["uninstall", "--yes"], "", false);
    assert_eq!(out.code, 1, "{}", out.text);
    let codex = fs::read_to_string(rig.dir.path().join(".codex/hooks.json")).unwrap();
    assert!(!codex.contains("spendbranch"), "{codex}");
    assert!(out.text.contains("settings.json"), "{}", out.text);
    // A hook may still start it: a program that is gone would fail in every session.
    assert!(rig.system.removed.borrow().is_empty());
    assert!(out.text.contains(m::UNINSTALL_FIX_HOOK), "{}", out.text);
    fs::write(&broken, "{}").unwrap();
    assert_eq!(run(&rig, &["uninstall", "--yes"], "", false).code, 0);
    assert_eq!(rig.system.removed.borrow().len(), 1);
}

#[test]
fn a_hook_put_in_a_folder_only_that_terminal_knew_is_found_again() {
    let rig = Rig::new();
    let (_, data) = home(&rig);
    let elsewhere = rig.dir.path().join("work-claude");
    fs::create_dir_all(&elsewhere).unwrap();
    let there = elsewhere.to_str().unwrap();
    let settings = elsewhere.join("settings.json");
    let install = || {
        let env = [("SPENDBRANCH_HOME", &*data), ("CLAUDE_CONFIG_DIR", there)];
        let out = rig.run_with(&["hooks", "install", "claude-code"], "", false, &env);
        assert_eq!(out.code, 0, "{}", out.text);
        assert!(
            fs::read_to_string(&settings)
                .unwrap()
                .contains("spendbranch")
        );
    };
    install();
    let out = run(&rig, &["hooks", "uninstall", "claude-code"], "", false);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        !fs::read_to_string(&settings)
            .unwrap()
            .contains("spendbranch")
    );
    install();
    let out = run(&rig, &["uninstall", "--yes"], "", false);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        !fs::read_to_string(&settings)
            .unwrap()
            .contains("spendbranch")
    );
}

/// `hooks install claude-code` in a terminal where Claude Code's folder is `folder`.
fn install_in(rig: &Rig, folder: &str) -> PathBuf {
    let (_, data) = home(rig);
    let there = rig.dir.path().join(folder);
    fs::create_dir_all(&there).unwrap();
    let env = [
        ("SPENDBRANCH_HOME", &*data),
        ("CLAUDE_CONFIG_DIR", there.to_str().unwrap()),
    ];
    let out = rig.run_with(&["hooks", "install", "claude-code"], "", false, &env);
    assert_eq!(out.code, 0, "{}", out.text);
    there.join("settings.json")
}

#[test]
fn a_hook_that_stayed_is_still_found_by_the_next_uninstall() {
    for first in [
        &["uninstall", "--yes"][..],
        &["hooks", "uninstall", "claude-code"],
    ] {
        let rig = Rig::new();
        let settings = install_in(&rig, "work-claude");
        let profile = rig.dir.path().join(".profile");
        fs::write(&profile, added(BASH_LINE)).unwrap();
        let whole = fs::read_to_string(&settings).unwrap();
        fs::write(&settings, format!("// mine\n{whole}")).unwrap();
        let out = run(&rig, first, "", false);
        assert_eq!(out.code, 1, "{}", out.text);
        assert!(rig.system.removed.borrow().is_empty());
        // The command it asks for can still be typed in a new terminal.
        assert_eq!(fs::read_to_string(&profile).unwrap(), added(BASH_LINE));

        fs::write(&settings, whole).unwrap();
        let out = run(&rig, &["uninstall", "--yes"], "", false);
        assert_eq!(out.code, 0, "{}", out.text);
        let left = fs::read_to_string(&settings).unwrap();
        assert!(!left.contains("spendbranch"), "{left}");
        assert_eq!(rig.system.removed.borrow().len(), 1);
        assert_eq!(fs::read_to_string(&profile).unwrap(), "");
    }
}

#[test]
fn a_hook_the_person_asked_to_remove_is_not_put_back_after_a_failure() {
    let rig = Rig::ready();
    let settings = rig.dir.path().join(".claude/settings.json");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    let install = ["hooks", "install", "claude-code"];
    assert_eq!(rig.run(&install).code, 0);
    let whole = fs::read_to_string(&settings).unwrap();
    fs::write(&settings, format!("// mine\n{whole}")).unwrap();
    assert_eq!(rig.run(&["hooks", "uninstall", "claude-code"]).code, 1);
    // Taken out by hand: the next sync leaves it out.
    fs::write(&settings, "{}").unwrap();
    assert_eq!(rig.run(&["sync"]).code, 0);
    assert_eq!(fs::read_to_string(&settings).unwrap(), "{}");
}

#[test]
fn a_hook_is_removed_even_when_the_local_database_cannot_be_read() {
    let rig = Rig::new();
    let (_, data) = home(&rig);
    let settings = rig.dir.path().join(".claude/settings.json");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    assert_eq!(
        run(&rig, &["hooks", "install", "claude-code"], "", false).code,
        0
    );
    let database = PathBuf::from(data).join("state.db");
    fs::write(&database, "not a database".repeat(400)).unwrap();

    let out = run(&rig, &["hooks", "uninstall", "claude-code"], "", false);
    let left = fs::read_to_string(&settings).unwrap();
    assert!(!left.contains("spendbranch"), "{left}");
    // What could not be forgotten here is still said, with what to do about it.
    assert_eq!(out.code, 1, "{}", out.text);
    let again = "run `spendbranch hooks uninstall claude-code` again";
    assert!(out.text.contains(again), "{}", out.text);
}

#[test]
fn every_folder_a_hook_was_put_in_is_remembered() {
    let rig = Rig::new();
    let files = ["work", "home", "work"].map(|folder| install_in(&rig, folder));
    let out = run(&rig, &["uninstall", "--yes"], "", false);
    assert_eq!(out.code, 0, "{}", out.text);
    for file in files {
        let left = fs::read_to_string(&file).unwrap();
        assert!(!left.contains("spendbranch"), "{}", file.display());
    }
}

#[test]
fn an_agent_file_we_cannot_read_and_never_touched_keeps_nothing() {
    for text in ["", "// mine\n{}", "{\"hooks\": []}", "caf\u{e9}"] {
        let rig = Rig::new();
        let settings = rig.dir.path().join(".claude/settings.json");
        fs::create_dir_all(settings.parent().unwrap()).unwrap();
        fs::write(&settings, text).unwrap();
        let out = run(&rig, &["uninstall", "--yes"], "", false);
        assert_eq!(out.code, 0, "{text:?}: {}", out.text);
        assert_eq!(rig.system.removed.borrow().len(), 1, "{text:?}");
        assert_eq!(fs::read_to_string(&settings).unwrap(), text);
    }
}

#[test]
fn a_copy_that_cannot_be_deleted_does_not_keep_the_program() {
    let rig = Rig::new();
    let settings = install_in(&rig, ".claude");
    fs::write(&settings, "{}").unwrap(); // the hook was taken out by hand
    let copy = settings.with_file_name("settings.json.spendbranch.bak");
    fs::create_dir_all(copy.join("x")).unwrap(); // a folder: cannot be deleted as a file
    let out = run(&rig, &["uninstall", "--yes"], "", false);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(out.text.contains("spendbranch.bak"), "{}", out.text);
    assert_eq!(rig.system.removed.borrow().len(), 1);
}

#[test]
fn a_shell_file_that_is_not_utf_8_loses_only_our_lines() {
    let rig = Rig::new();
    let profile = rig.dir.path().join(".profile");
    let mut text = b"# caf\xe9\n".to_vec();
    text.extend(added(BASH_LINE).as_bytes());
    fs::write(&profile, &text).unwrap();
    let out = run(&rig, &["uninstall", "--yes"], "", false);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(fs::read(&profile).unwrap(), b"# caf\xe9\n");
}

#[test]
fn one_shell_file_that_cannot_be_changed_does_not_stop_the_others() {
    let rig = Rig::new();
    fs::create_dir_all(rig.dir.path().join(".profile")).unwrap(); // a folder: unreadable as a file
    let bashrc = rig.dir.path().join(".bashrc");
    fs::write(&bashrc, added(BASH_LINE)).unwrap();
    let out = run(&rig, &["uninstall", "--yes"], "", false);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(out.text.contains(".profile"), "{}", out.text);
    assert_eq!(fs::read_to_string(&bashrc).unwrap(), "");
}

#[test]
fn a_windows_task_that_could_not_be_deleted_is_not_said_to_be_absent() {
    let mut rig = Rig::new();
    rig.system.platform = Platform::Windows;
    rig.system
        .answer("schtasks /Delete", 1, "Access is denied.");
    let out = run(&rig, &["uninstall", "--yes"], "", false);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(out.text.contains("Access is denied."), "{}", out.text);
    // There is no task: nothing to say.
    rig.system.answer("schtasks /Query", 1, "");
    let out = run(&rig, &["uninstall", "--yes"], "", false);
    assert_eq!(out.code, 0, "{}", out.text);
}

#[test]
fn a_shell_file_whose_writing_stops_halfway_is_put_back() {
    use spendbranch::infra::uninstall::strip_with;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(".zshrc");
    let whole = format!("alias a=b\n{}", added(BASH_LINE));
    let copy = dir.path().join(".zshrc.spendbranch.bak");
    let full = || std::io::Error::from(std::io::ErrorKind::StorageFull);

    // The disk fills once: the text of before goes back, and no copy is left.
    fs::write(&file, &whole).unwrap();
    let calls = std::cell::Cell::new(0);
    let once = |path: &std::path::Path, text: &[u8]| {
        calls.set(calls.get() + 1);
        if calls.get() == 1 {
            fs::write(path, "ali")?;
            return Err(full());
        }
        fs::write(path, text)
    };
    assert!(strip_with(&file, &once).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), whole);
    assert!(!copy.exists());

    // It stays full: the copy stays too, and the error says where it is.
    let always = |path: &std::path::Path, _: &[u8]| {
        fs::write(path, "ali")?;
        Err(full())
    };
    let why = strip_with(&file, &always).unwrap_err().to_string();
    assert!(why.contains(".zshrc.spendbranch.bak"), "{why}");
    assert_eq!(fs::read_to_string(&copy).unwrap(), whole);

    // Tried again, that copy is never written over, whatever is left of the file.
    let write = |path: &std::path::Path, text: &[u8]| fs::write(path, text);
    for left in ["ali", &added(BASH_LINE)] {
        fs::write(&file, left).unwrap();
        let why = strip_with(&file, &write).unwrap_err().to_string();
        assert!(why.contains(".zshrc.spendbranch.bak"), "{why}");
        assert_eq!(fs::read_to_string(&copy).unwrap(), whole);
        assert_eq!(fs::read_to_string(&file).unwrap(), left);
    }

    fs::remove_file(&copy).unwrap();
    fs::write(&file, &whole).unwrap();
    assert!(strip_with(&file, &write).unwrap());
    assert_eq!(fs::read_to_string(&file).unwrap(), "alias a=b\n");
    assert!(!copy.exists());
}
