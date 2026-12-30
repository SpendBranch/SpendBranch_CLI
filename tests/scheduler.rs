//! The system schedule `setup` installs and `logout` removes, against a fake `System`; one
//! ignored test uses the real systemd.
use crate::rig;

use rig::Rig;
use spendbranch::infra::scheduler::{self, Method, Platform};
use std::fs;

// --- the path written for the executable ----------------------------------------------

#[test]
fn a_homebrew_version_folder_becomes_the_opt_path_that_survives_upgrades() {
    use spendbranch::scheduler::stable_exe;
    for (path, stable) in [
        (
            "/opt/homebrew/Cellar/spendbranch/0.2.0/bin/spendbranch",
            "/opt/homebrew/opt/spendbranch/bin/spendbranch",
        ),
        (
            "/usr/local/Cellar/spendbranch/0.2.0_1/bin/spendbranch",
            "/usr/local/opt/spendbranch/bin/spendbranch",
        ),
        (
            "/home/linuxbrew/.linuxbrew/Cellar/spendbranch/0.2.0/bin/spendbranch",
            "/home/linuxbrew/.linuxbrew/opt/spendbranch/bin/spendbranch",
        ),
        // The last Cellar is the one Homebrew made.
        (
            "/home/me/Cellar/x/Cellar/spendbranch/1.0.0/bin/spendbranch",
            "/home/me/Cellar/x/opt/spendbranch/bin/spendbranch",
        ),
    ] {
        assert_eq!(stable_exe(path), stable, "{path}");
    }
    // Anything else stays as it is.
    for path in [
        "/home/me/.local/bin/spendbranch",
        "/opt/spend branch/spendbranch",
        "/opt/homebrew/Cellar/spendbranch",
        "/opt/homebrew/Cellar/spendbranch/0.2.0",
        "/opt/homebrew/Cellar/spendbranch/0.2.0/",
        "/opt/homebrew/Cellar//0.2.0/bin/spendbranch",
        "/opt/homebrew/Cellar/spendbranch//bin/spendbranch",
        "/opt/homebrew/cellar/spendbranch/0.2.0/bin/spendbranch",
        r"C:\Users\me\AppData\Local\Programs\spendbranch\spendbranch.exe",
        r"C:\Users\me\AppData\Local\Microsoft\WinGet\Packages\SpendBranch.CLI_Microsoft.Winget.Source_8wekyb3d8bbwe\spendbranch.exe",
    ] {
        assert_eq!(stable_exe(path), path, "{path}");
    }
}

// --- the schedule ---------------------------------------------------------------------

#[cfg(unix)] // The folder is a path of the pretend system.
#[test]
fn systemd_gets_a_service_and_a_timer_that_run_the_sync_every_half_hour_and_at_login() {
    let rig = Rig::new();
    assert_eq!(
        rig.install_schedule(Platform::Linux, &[("SPENDBRANCH_HOME", "/data/sb")]),
        Ok(Method::Systemd)
    );
    let service = fs::read_to_string(rig.unit_dir().join("spendbranch-sync.service")).unwrap();
    assert!(
        service.contains("ExecStart=\"/opt/spend branch/spendbranch\" sync\n"),
        "{service}"
    );
    assert!(
        service.contains("Environment=\"SPENDBRANCH_HOME=/data/sb\"\n"),
        "{service}"
    );
    assert!(service.contains("Type=oneshot"));
    let timer = fs::read_to_string(rig.unit_dir().join("spendbranch-sync.timer")).unwrap();
    assert!(
        timer.contains("OnStartupSec=2min") && timer.contains("OnUnitActiveSec=30min"),
        "{timer}"
    );
    let calls = rig.system.tool_calls("systemctl");
    assert_eq!(
        calls.last().unwrap(),
        &["--user", "enable", "--now", "spendbranch-sync.timer"]
    );
    assert!(calls.iter().any(|c| c == &["--user", "daemon-reload"]));
}

#[cfg(unix)] // The folders are paths of the pretend system.
#[test]
fn an_agent_folder_the_shell_moves_is_told_to_the_schedule() {
    let moved = [
        ("CLAUDE_CONFIG_DIR", "/work/claude 50%"),
        ("CODEX_HOME", "relative/codex"),
        ("CURSOR_CONFIG_DIR", "/work/cursor\nExecStartPre=/bin/evil"),
    ];
    let rig = Rig::new();
    rig.install_schedule(Platform::Linux, &moved).unwrap();
    let service = fs::read_to_string(rig.unit_dir().join("spendbranch-sync.service")).unwrap();
    assert!(
        service.contains("Environment=\"CLAUDE_CONFIG_DIR=/work/claude 50%%\"\n"),
        "{service}"
    );
    assert_eq!(service.matches("Environment=").count(), 1, "{service}");
    assert!(!service.contains("evil"), "{service}");

    let plist = spendbranch::scheduler::launchd_plist(&spendbranch::scheduler::Job {
        exe: "/opt/spendbranch",
        env: &[
            ("SPENDBRANCH_HOME", "/data".into()),
            ("CODEX_HOME", "/a & b".into()),
        ],
    });
    assert_eq!(plist.matches("<key>EnvironmentVariables</key>").count(), 1);
    assert!(
        plist.contains("<key>CODEX_HOME</key>\n    <string>/a &amp; b</string>"),
        "{plist}"
    );
}

#[test]
fn installing_the_schedule_again_leaves_the_same_files_and_one_timer() {
    let rig = Rig::new();
    rig.install_schedule(Platform::Linux, &[]).unwrap();
    let before = fs::read_to_string(rig.unit_dir().join("spendbranch-sync.timer")).unwrap();
    rig.install_schedule(Platform::Linux, &[]).unwrap();
    assert_eq!(
        fs::read_to_string(rig.unit_dir().join("spendbranch-sync.timer")).unwrap(),
        before
    );
    assert_eq!(fs::read_dir(rig.unit_dir()).unwrap().count(), 2);
}

#[cfg(unix)] // The folder is a path of the pretend system.
#[test]
fn without_systemd_the_crontab_gets_our_lines_and_the_others_stay() {
    let rig = Rig::new();
    rig.system.answer("systemctl --user", 1, "");
    rig.system.answer("crontab -l", 0, "0 3 * * * backup\n");
    assert_eq!(
        rig.install_schedule(Platform::Linux, &[("SPENDBRANCH_HOME", "/d/it's")]),
        Ok(Method::Cron)
    );
    let calls = rig.system.ran.borrow();
    let (_, args, stdin) = calls.iter().rfind(|(p, ..)| p == "crontab").unwrap();
    assert_eq!(args, &["-"]);
    let table = stdin.clone().unwrap();
    assert!(table.starts_with("0 3 * * * backup\n"), "{table}");
    assert!(table.contains("*/30 * * * * SPENDBRANCH_HOME='/d/it'\\''s' '/opt/spend branch/spendbranch' sync >/dev/null 2>&1 # spendbranch-sync\n"), "{table}");
    assert!(table.contains("@reboot "), "{table}");
    drop(calls);
    // Run again over a table that already has our lines: they are replaced, not added.
    let once = table.clone();
    rig.system.answer("crontab -l", 0, &once);
    rig.install_schedule(Platform::Linux, &[("SPENDBRANCH_HOME", "/d/it's")])
        .unwrap();
    let calls = rig.system.ran.borrow();
    let (_, _, stdin) = calls.iter().rfind(|(p, ..)| p == "crontab").unwrap();
    assert_eq!(stdin.as_deref(), Some(once.as_str()));
}

#[test]
fn a_crontab_that_cannot_be_read_is_never_replaced() {
    for (said, empty) in [
        ("no crontab for me", true),
        ("crontab: can't open 'me': No such file or directory", true),
        ("cannot access the spool: Permission denied", false),
    ] {
        let rig = Rig::new();
        rig.system.answer("systemctl --user", 1, "");
        rig.system.answer("crontab -l", 1, said);
        let installed = rig.install_schedule(Platform::Linux, &[]);
        assert_eq!(installed.is_ok(), empty, "{said}: {installed:?}");
        let written = rig.system.tool_calls("crontab").iter().any(|a| a == &["-"]);
        assert_eq!(written, empty, "{said}");
    }
}

#[test]
fn a_crontab_that_cannot_be_read_is_not_taken_for_an_empty_one_when_removing() {
    let remove = |rig: &Rig| {
        let env = rig.env_of(&[]);
        scheduler::remove(&rig.system, &|k| env.get(k).cloned(), Platform::Linux)
    };
    let rig = Rig::new();
    rig.system.answer(
        "crontab -l",
        1,
        "cannot access the spool: Permission denied",
    );
    let why = remove(&rig).unwrap_err();
    assert!(why.contains("Permission denied"), "{why}");
    let rig = Rig::new();
    rig.system.answer("crontab -l", 1, "no crontab for me");
    assert_eq!(remove(&rig), Ok(false));
    let rig = Rig::new();
    rig.system
        .missing
        .borrow_mut()
        .insert("crontab".to_string());
    assert_eq!(remove(&rig), Ok(false), "a system without cron");
}

#[test]
fn with_neither_systemd_nor_cron_it_says_so() {
    let rig = Rig::new();
    rig.system
        .missing
        .borrow_mut()
        .extend(["systemctl".to_string(), "crontab".to_string()]);
    let why = rig.install_schedule(Platform::Linux, &[]).unwrap_err();
    assert!(
        why.contains("neither `systemctl --user` nor `crontab`"),
        "{why}"
    );
}

#[test]
fn a_tool_that_fails_is_reported_with_what_it_said() {
    let rig = Rig::new();
    rig.system.answer("systemctl --user enable", 1, "");
    let why = rig.install_schedule(Platform::Linux, &[]).unwrap_err();
    assert!(why.contains("systemctl"), "{why}");
    assert!(
        !rig.unit_dir().join("spendbranch-sync.timer").exists(),
        "a timer that never started is not a schedule"
    );
}

#[cfg(unix)] // The folder is a path of the pretend system.
#[test]
fn a_timer_already_there_stays_when_installing_again_fails() {
    let rig = Rig::new();
    rig.install_schedule(Platform::Linux, &[]).unwrap();
    rig.system.answer("systemctl --user enable", 1, "");
    rig.install_schedule(Platform::Linux, &[]).unwrap_err();
    assert!(rig.unit_dir().join("spendbranch-sync.timer").exists());
}

#[test]
fn macos_gets_a_launch_agent_that_runs_at_load_and_every_half_hour() {
    let rig = Rig::new();
    assert_eq!(
        rig.install_schedule(Platform::MacOs, &[]),
        Ok(Method::Launchd)
    );
    let plist = fs::read_to_string(
        rig.dir
            .path()
            .join("Library/LaunchAgents/com.spendbranch.sync.plist"),
    )
    .unwrap();
    assert!(
        plist.contains("<string>/opt/spend branch/spendbranch</string>"),
        "{plist}"
    );
    assert!(
        plist.contains("<key>StartInterval</key>\n  <integer>1800</integer>"),
        "{plist}"
    );
    assert!(plist.contains("<key>RunAtLoad</key>\n  <true/>"), "{plist}");
    let calls = rig.system.tool_calls("launchctl");
    assert_eq!(calls.last().unwrap()[0..2], ["load", "-w"]);
}

#[test]
fn windows_gets_one_task_of_this_user_every_half_hour_and_at_logon() {
    let rig = Rig::new();
    let home = rig.dir.path().to_str().unwrap();
    assert_eq!(
        rig.install_schedule(Platform::Windows, &[("SPENDBRANCH_HOME", home)]),
        Ok(Method::TaskScheduler)
    );
    let calls = rig.system.ran.borrow();
    let (_, args, task) = calls
        .iter()
        .find(|(p, a, _)| p == "schtasks" && a[0] == "/Create")
        .unwrap();
    assert_eq!(args[..3], ["/Create", "/TN", "SpendBranchSync"]);
    assert_eq!(args.last().unwrap(), "/F");
    let task = task.as_deref().unwrap();
    let user = format!("<UserId>{}</UserId>", rig::SID);
    // A logon trigger for everyone needs an administrator; one for this user does not.
    assert!(
        task.contains(&format!("<LogonTrigger>{user}</LogonTrigger>")),
        "{task}"
    );
    assert!(task.contains(&format!("<Principal>{user}")), "{task}");
    assert!(task.contains("<Interval>PT30M</Interval>"), "{task}");
    assert!(
        task.contains("<Command>/opt/spend branch/spendbranch</Command>"),
        "{task}"
    );
    assert!(task.contains("<Arguments>sync</Arguments>"), "{task}");
    // A laptop on battery syncs too.
    assert!(
        task.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"),
        "{task}"
    );
    // The definition is not left behind, and the second task of older versions goes away.
    assert!(!std::path::Path::new(&args[4]).exists());
    assert!(
        calls
            .iter()
            .any(|(p, a, _)| p == "schtasks"
                && a == &["/Delete", "/TN", "SpendBranchSyncLogon", "/F"])
    );
}

#[test]
fn on_windows_the_task_runs_the_program_without_a_window_when_it_is_there() {
    let rig = Rig::new();
    let home = rig.dir.path().to_str().unwrap();
    let env = rig.env_of(&[("SPENDBRANCH_HOME", home)]);
    let exe = rig.dir.path().join("spendbranch.exe");
    let helper = rig.dir.path().join("spendbranchw.exe");
    for there in [false, true] {
        if there {
            fs::write(&helper, "").unwrap();
        }
        scheduler::install(
            &rig.system,
            &|k| env.get(k).cloned(),
            Platform::Windows,
            exe.to_str().unwrap(),
            &[],
        )
        .unwrap();
        let calls = rig.system.ran.borrow();
        let (_, _, task) = calls.iter().rfind(|(_, a, _)| a[0] == "/Create").unwrap();
        let runs = if there { &helper } else { &exe };
        let line = format!("<Command>{}</Command>", runs.display());
        assert!(task.as_deref().unwrap().contains(&line), "{task:?}");
    }
}

#[test]
fn the_program_without_a_window_is_next_to_the_other() {
    use spendbranch::scheduler::windows_helper;
    for (exe, helper) in [
        (r"C:\a b\spendbranch.exe", r"C:\a b\spendbranchw.exe"),
        ("C:/a/other.exe", "C:/a/spendbranchw.exe"),
        ("spendbranch.exe", "spendbranchw.exe"),
    ] {
        assert_eq!(windows_helper(exe), helper);
    }
}

#[test]
fn on_windows_a_refused_task_or_an_unknown_user_is_an_error() {
    let rig = Rig::new();
    rig.system.answer("schtasks /Create", 1, "");
    let home = rig.dir.path().to_str().unwrap();
    let why = rig
        .install_schedule(Platform::Windows, &[("SPENDBRANCH_HOME", home)])
        .unwrap_err();
    assert!(why.contains("schtasks"), "{why}");
    let rig = Rig::new();
    rig.system.answer("whoami /user", 0, "nothing useful");
    let why = rig.install_schedule(Platform::Windows, &[]).unwrap_err();
    assert!(why.contains("whoami"), "{why}");
    assert!(rig.system.tool_calls("schtasks").is_empty());
}

#[test]
fn a_path_with_xml_characters_stays_text_in_the_task() {
    let task = spendbranch::scheduler::windows_task(
        &spendbranch::scheduler::Job {
            exe: r"C:\a & <b>\spendbranch.exe",
            env: &[],
        },
        rig::SID,
        "2026-01-01T00:00:00Z",
    );
    assert!(
        task.contains(r"<Command>C:\a &amp; &lt;b&gt;\spendbranch.exe</Command>"),
        "{task}"
    );
}

/// On Windows, without an administrator: the real Task Scheduler takes the task and gives it
/// back. Touches the real tasks (briefly), so it only runs when asked:
/// `cargo test --test integration -- --ignored real_task_scheduler`.
#[cfg(windows)]
#[test]
#[ignore = "installs a real scheduled task for a moment"]
fn real_task_scheduler_takes_the_task_without_an_administrator() {
    use spendbranch::infra::system::{Real, System};
    struct Cleanup(String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let env = |k: &str| (k == "SPENDBRANCH_HOME").then(|| self.0.clone());
            let _ = scheduler::remove(&Real, &env, Platform::Windows);
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().to_str().unwrap().to_owned();
    let env = |k: &str| (k == "SPENDBRANCH_HOME").then(|| home.clone());
    assert!(
        !scheduler::installed(&Real, &env, Platform::Windows),
        "this machine has the real schedule: not touching it"
    );
    let _cleanup = Cleanup(home.clone());
    let exe = r"C:\Windows\System32\whoami.exe";
    for _ in 0..2 {
        assert_eq!(
            scheduler::install(&Real, &env, Platform::Windows, exe, &[]),
            Ok(Method::TaskScheduler)
        );
    }
    assert!(scheduler::installed(&Real, &env, Platform::Windows));
    let said = Real
        .run(
            "schtasks",
            &["/Query", "/TN", "SpendBranchSync", "/XML"],
            None,
        )
        .unwrap()
        .stdout;
    assert!(said.contains(exe) && said.contains("PT30M"), "{said}");
    assert!(said.contains("<LogonTrigger>"), "{said}");
    assert_eq!(scheduler::remove(&Real, &env, Platform::Windows), Ok(true));
    assert!(!scheduler::installed(&Real, &env, Platform::Windows));
}

#[test]
fn removing_takes_away_what_was_installed_and_is_quiet_when_nothing_was() {
    for platform in [Platform::Linux, Platform::MacOs] {
        let rig = Rig::new();
        let env = rig.env_of(&[]);
        let env = |k: &str| env.get(k).cloned();
        assert_eq!(scheduler::remove(&rig.system, &env, platform), Ok(false));
        assert!(!scheduler::installed(&rig.system, &env, platform));
        rig.install_schedule(platform, &[]).unwrap();
        assert!(
            scheduler::installed(&rig.system, &env, platform),
            "{platform:?}"
        );
        assert_eq!(scheduler::remove(&rig.system, &env, platform), Ok(true));
        assert!(
            !scheduler::installed(&rig.system, &env, platform),
            "{platform:?}"
        );
    }
}

#[test]
fn removing_cleans_our_cron_lines_and_nothing_else() {
    let rig = Rig::new();
    rig.system.answer("systemctl --user", 1, "");
    rig.system.answer(
        "crontab -l",
        0,
        "0 3 * * * backup\n*/30 * * * * '/x' sync >/dev/null 2>&1 # spendbranch-sync\n@reboot '/x' sync # spendbranch-sync\n",
    );
    let env = rig.env_of(&[]);
    assert_eq!(
        scheduler::remove(&rig.system, &|k| env.get(k).cloned(), Platform::Linux),
        Ok(true)
    );
    let calls = rig.system.ran.borrow();
    let (_, _, stdin) = calls
        .iter()
        .rfind(|(p, a, _)| p == "crontab" && a == &["-"])
        .unwrap();
    assert_eq!(stdin.as_deref(), Some("0 3 * * * backup\n"));
}

/// On a machine with a systemd user manager: the real timer, started by hand, runs the stand-in
/// program, and removing leaves nothing behind. Touches the real user units (briefly), so it
/// only runs when asked: `cargo test --test scheduler -- --ignored real_systemd`.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "installs a real user timer for a moment"]
fn real_systemd_runs_the_sync_and_removal_leaves_nothing() {
    use spendbranch::infra::system::{Real, System};
    use std::os::unix::fs::PermissionsExt;
    struct Cleanup;
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let env = |k: &str| std::env::var(k).ok();
            let _ = scheduler::remove(&Real, &env, Platform::Linux);
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let stamp = dir.path().join("ran");
    let stub = dir.path().join("spendbranch");
    fs::write(
        &stub,
        format!("#!/bin/sh\necho \"$@\" > '{}'\n", stamp.display()),
    )
    .unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    let env = |k: &str| std::env::var(k).ok();
    let _cleanup = Cleanup;
    assert_eq!(
        scheduler::install(&Real, &env, Platform::Linux, stub.to_str().unwrap(), &[]),
        Ok(Method::Systemd)
    );
    assert!(scheduler::installed(&Real, &env, Platform::Linux));
    let timers = Real
        .run(
            "systemctl",
            &[
                "--user",
                "list-timers",
                "spendbranch-sync.timer",
                "--no-pager",
            ],
            None,
        )
        .unwrap();
    assert!(
        timers.stdout.contains("spendbranch-sync.timer"),
        "{}",
        timers.stdout
    );
    let started = Real
        .run(
            "systemctl",
            &["--user", "start", "spendbranch-sync.service"],
            None,
        )
        .unwrap();
    assert_eq!(started.code, 0, "{}", started.stderr);
    assert_eq!(fs::read_to_string(&stamp).unwrap().trim(), "sync");
    assert_eq!(scheduler::remove(&Real, &env, Platform::Linux), Ok(true));
    assert!(!scheduler::installed(&Real, &env, Platform::Linux));
    let after = Real
        .run(
            "systemctl",
            &[
                "--user",
                "list-timers",
                "spendbranch-sync.timer",
                "--no-pager",
            ],
            None,
        )
        .unwrap();
    assert!(
        !after.stdout.contains("spendbranch-sync.timer"),
        "{}",
        after.stdout
    );
}

#[test]
fn a_line_break_or_an_expanding_character_never_reaches_a_scheduler_or_hook_line() {
    use spendbranch::scheduler::fits_a_command;
    for bad in ["/opt/x\nExecStartPre=/bin/evil", "/opt/x\r", "/opt/x\0"] {
        assert!(!fits_a_command(bad, false), "{bad:?}");
        assert!(!fits_a_command(bad, true), "{bad:?}");
    }
    for windows_only in [
        r"C:\$(calc)\spendbranch.exe",
        r"C:\%APPDATA%\x",
        "C:\\a\"b",
        "C:\\`x`",
    ] {
        assert!(fits_a_command(windows_only, false));
        assert!(!fits_a_command(windows_only, true), "{windows_only}");
    }
    assert!(fits_a_command(
        "/opt/spend branch/o'neil/spendbranch",
        false
    ));
    assert!(fits_a_command(
        r"C:\Program Files\SpendBranch\spendbranch.exe",
        true
    ));

    let rig = Rig::new();
    let refused = rig.install_schedule(
        Platform::Linux,
        &[("SPENDBRANCH_HOME", "/data\nExecStartPre=/bin/evil")],
    );
    assert!(refused.is_err(), "{refused:?}");
    assert!(!rig.unit_dir().join("spendbranch-sync.service").exists());
    assert!(rig.system.tool_calls("crontab").is_empty());
}

#[test]
fn a_dollar_is_written_as_it_is_in_the_systemd_unit() {
    let unit = spendbranch::scheduler::systemd_service(&spendbranch::scheduler::Job {
        exe: "/opt/a$b/spendbranch",
        env: &[("SPENDBRANCH_HOME", "/data/$HOME-ish".into())],
    });
    assert!(
        unit.contains("ExecStart=\"/opt/a$b/spendbranch\" sync"),
        "systemd does not undo a doubled `$` in the path of the program\n{unit}"
    );
    assert!(
        unit.contains("Environment=\"SPENDBRANCH_HOME=/data/$HOME-ish\""),
        "Environment= does not expand `$`: doubling it would change the folder\n{unit}"
    );
}

#[cfg(unix)] // The folder is a path of the pretend system.
#[test]
fn the_schedule_finds_the_data_folder_of_this_terminal() {
    // systemd, launchd and cron do not see what the shell files export.
    let rig = Rig::new();
    let xdg = rig.dir.path().join("cfg");
    let text = xdg.to_str().unwrap();
    rig.install_schedule(Platform::Linux, &[("XDG_CONFIG_HOME", text)])
        .unwrap();
    let service = std::fs::read_to_string(rig.unit_dir().join("spendbranch-sync.service")).unwrap();
    let data = xdg.join("spendbranch");
    assert!(
        service.contains(&format!("SPENDBRANCH_HOME={}", data.display())),
        "{service}"
    );
    // The usual place needs no word.
    let plain = Rig::new();
    plain.install_schedule(Platform::Linux, &[]).unwrap();
    let service =
        std::fs::read_to_string(plain.unit_dir().join("spendbranch-sync.service")).unwrap();
    assert!(!service.contains("SPENDBRANCH_HOME"), "{service}");
}

#[cfg(unix)] // The folders are paths of the pretend system.
#[test]
fn the_unit_goes_where_systemd_looks_and_not_where_only_the_shell_does() {
    let rig = Rig::new();
    let shell = rig.dir.path().join("shell");
    let env = [("XDG_CONFIG_HOME", shell.to_str().unwrap())];
    let timer = "systemd/user/spendbranch-sync.timer";

    rig.install_schedule(Platform::Linux, &env).unwrap();
    assert!(rig.unit_dir().join("spendbranch-sync.timer").exists());
    assert!(!shell.join(timer).exists());

    let its = format!(
        "{0}/systemd/user.control /run/user/1000/systemd/transient {0}/systemd/user /etc/systemd/user\n",
        shell.display()
    );
    rig.system
        .answer("systemctl --user show -p UnitPath --value", 0, &its);
    rig.install_schedule(Platform::Linux, &env).unwrap();
    assert!(shell.join(timer).exists());
    // A terminal that was not told of the folder finds it, and takes the schedule out of it.
    let bare = rig.env_of(&[]);
    let bare = |k: &str| bare.get(k).cloned();
    assert_eq!(
        scheduler::remove(&rig.system, &bare, Platform::Linux),
        Ok(true)
    );
    assert!(!shell.join(timer).exists());
    rig.install_schedule(Platform::Linux, &[]).unwrap();
    assert!(shell.join(timer).exists());

    let env = rig.env_of(&env);
    let env = |k: &str| env.get(k).cloned();
    assert_eq!(
        scheduler::remove(&rig.system, &env, Platform::Linux),
        Ok(true)
    );
    assert!(!shell.join(timer).exists());
    assert!(!rig.unit_dir().join("spendbranch-sync.timer").exists());
}

#[cfg(unix)] // The folders are paths of the pretend system.
#[test]
fn the_schedule_is_told_where_git_is_when_it_is_out_of_the_usual_folders() {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::new();
    let bin = rig.dir.path().join("brew/bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("git"), "").unwrap();
    let (folder, bin) = (&bin, bin.to_str().unwrap());
    let told = |path: String, platform| {
        scheduler::path_to_git(&|k| (k == "PATH").then(|| path.clone()), platform)
    };
    let allow = |path: &std::path::Path, mode| {
        fs::set_permissions(path, Permissions::from_mode(mode)).unwrap()
    };
    assert_eq!(told(bin.into(), Platform::Linux), None, "it does not run");
    allow(&folder.join("git"), 0o755);
    allow(folder, 0o777);
    assert_eq!(
        told(bin.into(), Platform::Linux),
        None,
        "anyone writes in it"
    );
    allow(folder, 0o775);
    let expected = format!("{bin}:/usr/local/bin:/usr/bin:/bin");
    for platform in [Platform::Linux, Platform::MacOs] {
        assert_eq!(
            told(format!("relative:/nonexistent:{bin}"), platform),
            Some(("PATH", expected.clone()))
        );
        assert_eq!(told("/nonexistent".into(), platform), None);
    }
    assert_eq!(told(bin.into(), Platform::Windows), None);
}
