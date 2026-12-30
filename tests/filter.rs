//! Which folders are collected: what is left out leaves no trace, now or later.
use crate::rig;
use crate::sessions::{
    MINUTE, PERSONAL, WORK, append, at, authorized, choose, claude, claude_file, codex_file,
    codex_meta, codex_turn, nothing_of, rule, sent, sync, work_and_play,
};

use rig::{Rig, now_ms, observation};
use serde_json::{Value, json};
use spendbranch::contract::{Iso, Source};
use spendbranch::readers::named_folder;
use spendbranch::sources::folders::{Folder, Mode, Rule};
use std::{
    fs::{self},
    time::Duration,
};

#[test]
fn disable_drops_what_was_waiting_so_no_later_sync_sends_it() {
    let rig = Rig::ready();
    rig.buffer(
        now_ms(),
        vec![
            observation("codex", "s1", "codex-1", &at(MINUTE)),
            observation("claude_code", "s2", "claude-1", &at(MINUTE)),
        ],
    );
    let gap = spendbranch::sources::coverage::failure_now(
        Source::Codex,
        Iso::from_millis(now_ms()).unwrap(),
        spendbranch::contract::GapReason::AdapterError,
    );
    rig.store().add_pending_coverage(&[gap]).unwrap();

    assert_eq!(rig.run(&["disable", "codex"]).code, 0);
    assert_eq!(rig.store().pending_counts().unwrap(), (1, 0));
    sync(&rig);
    assert_eq!(sent(&rig), ["claude-1"]);
}

#[test]
fn turning_an_agent_on_again_never_reads_what_happened_before_that() {
    let rig = Rig::ready();
    let codex = codex_file(&rig, "thread-1");
    append(&codex, &[codex_meta("thread-1", "/synthetic/work")]);
    // Used before `disable` and never read, then used while off.
    append(&codex, &codex_turn("codex-before", 1, 30 * MINUTE));
    append(
        &claude_file(&rig, "a"),
        &[claude("claude-before", "/synthetic/work", 30 * MINUTE)],
    );
    for agent in ["codex", "claude-code"] {
        assert_eq!(rig.run(&["disable", agent]).code, 0);
    }
    append(&codex, &codex_turn("codex-off", 3, 20 * MINUTE));
    append(
        &claude_file(&rig, "a"),
        &[claude("claude-off", "/synthetic/work", 20 * MINUTE)],
    );
    for agent in ["codex", "claude-code"] {
        assert_eq!(rig.run(&["enable", agent]).code, 0);
    }
    append(&codex, &codex_turn("codex-after", 5, 0));
    append(
        &claude_file(&rig, "a"),
        &[claude("claude-after", "/synthetic/work", 0)],
    );
    // A forked session copies the history into a new file.
    append(
        &claude_file(&rig, "fork"),
        &[claude("claude-off", "/synthetic/work", 20 * MINUTE)],
    );

    std::thread::sleep(Duration::from_millis(20)); // the read comes after the events
    sync(&rig);
    assert_eq!(sent(&rig), ["claude-after", "codex-after"]);
    // Coverage never says the paused time was observed.
    let coverage = rig.server.state.lock().unwrap().stored_coverage.clone();
    assert!(!coverage.is_empty());
    let floor = at(MINUTE);
    for report in coverage {
        assert!(
            report["from"].as_str().unwrap() > floor.as_str(),
            "{report}"
        );
    }
}

#[test]
fn an_answer_that_arrives_after_a_disable_puts_nothing_back_in_the_buffer() {
    use spendbranch::infra::store::{Change, SpoolLimits};
    use spendbranch::sources::outcome::ReadOutcome;
    let rig = Rig::ready();
    rig.buffer(
        now_ms(),
        vec![observation("codex", "s1", "codex-1", &at(MINUTE))],
    );
    let mut store = rig.store();
    let held = store
        .queued(&["codex"], i64::MAX, crate::uploads::any_date(), 10)
        .unwrap();
    assert_eq!(rig.run(&["disable", "codex"]).code, 0);
    // The batch in flight is told to try again...
    store
        .apply(&Change {
            requeue: held,
            ..Change::default()
        })
        .unwrap();
    // ...and a read that was going on when `disable` was typed finishes.
    let mut late = ReadOutcome::empty(Source::Codex, Iso::from_millis(now_ms()).unwrap());
    late.observations = vec![observation("codex", "s1", "codex-2", &at(MINUTE))];
    store.commit_read(&late, SpoolLimits::default()).unwrap();
    assert_eq!(store.pending_counts().unwrap(), (0, 0));
}

// --- the folder filter --------------------------------------------------------------------

#[test]
fn only_the_listed_folders_and_what_is_under_them_are_sent() {
    let rig = Rig::ready();
    choose(&rig, Mode::Only, &[WORK], 60 * MINUTE);
    work_and_play(&rig, MINUTE);
    sync(&rig);
    assert_eq!(
        sent(&rig),
        ["claude-w", "claude-wsub", "codex-w", "codex-wsub"]
    );
    assert_eq!(rig.buffered(), 0);
    nothing_of(&rig, "synthetic/");
}

#[test]
fn everything_but_the_listed_folders_is_sent() {
    let rig = Rig::ready();
    choose(&rig, Mode::Except, &[PERSONAL], 60 * MINUTE);
    work_and_play(&rig, MINUTE);
    sync(&rig);
    assert_eq!(
        sent(&rig),
        ["claude-w", "claude-wsub", "codex-w", "codex-wsub"]
    );
}

#[test]
fn usage_of_no_known_folder_follows_the_mode() {
    for (mode, expected) in [
        (Mode::Only, vec![]),
        (Mode::Except, vec!["claude-nowhere", "codex-nowhere"]),
    ] {
        let rig = Rig::ready();
        choose(&rig, mode, &[WORK], 60 * MINUTE);
        let mut line = claude("claude-nowhere", "x", MINUTE);
        line.as_object_mut().unwrap().remove("cwd");
        append(&claude_file(&rig, "a"), &[line]);
        let file = codex_file(&rig, "thread-1");
        let mut meta = codex_meta("thread-1", "x");
        meta["payload"].as_object_mut().unwrap().remove("cwd");
        append(&file, &[meta]);
        append(&file, &codex_turn("codex-nowhere", 1, MINUTE));
        sync(&rig);
        assert_eq!(sent(&rig), expected, "{mode:?}");
    }
}

#[test]
fn a_folder_that_is_left_out_leaves_no_trace_in_the_coverage() {
    let rig = Rig::ready();
    choose(&rig, Mode::Except, &[PERSONAL], 60 * MINUTE);
    append(
        &claude_file(&rig, "p"),
        &[claude("claude-p", PERSONAL, MINUTE)],
    );
    // A file this build cannot read, also in the folder left out: no gap either.
    let broken: Vec<Value> = (0..3)
        .map(|_| {
            let mut line = claude("x", PERSONAL, MINUTE);
            line["message"]["usage"]["input_tokens"] = json!("not a number");
            line
        })
        .collect();
    append(&claude_file(&rig, "broken"), &broken);
    let file = codex_file(&rig, "thread-1");
    append(&file, &[codex_meta("thread-1", PERSONAL)]);
    append(&file, &codex_turn("codex-p", 1, MINUTE));
    sync(&rig);
    assert!(sent(&rig).is_empty());
    let coverage = rig.server.state.lock().unwrap().stored_coverage.clone();
    assert!(coverage.is_empty(), "{coverage:?}");
    assert_eq!(rig.store().pending_counts().unwrap(), (0, 0));
}

#[test]
fn leaving_a_folder_out_cleans_the_buffer_and_taking_it_back_does_not_resend() {
    let rig = Rig::ready();
    authorized(&rig, false);
    work_and_play(&rig, MINUTE);
    sync(&rig);
    assert_eq!(rig.buffered(), 6);

    choose(&rig, Mode::Except, &[PERSONAL], 0);
    assert_eq!(rig.buffered(), 4);
    choose(&rig, Mode::All, &[], 0);
    authorized(&rig, true);
    sync(&rig);
    assert_eq!(
        sent(&rig),
        ["claude-w", "claude-wsub", "codex-w", "codex-wsub"]
    );
}

#[test]
fn what_was_done_while_a_folder_was_left_out_is_not_read_when_it_comes_back() {
    let rig = Rig::ready();
    choose(&rig, Mode::Except, &[PERSONAL], 60 * MINUTE);
    // Not read yet when the folder is taken back.
    work_and_play(&rig, 10 * MINUTE);
    choose(&rig, Mode::All, &[], 5 * MINUTE);
    sync(&rig);
    assert_eq!(
        sent(&rig),
        ["claude-w", "claude-wsub", "codex-w", "codex-wsub"]
    );
}

#[test]
fn a_read_that_started_before_the_filter_changed_is_thrown_away_and_done_again() {
    use spendbranch::infra::store::{Commit, SpoolLimits};
    use spendbranch::sources::outcome::ReadOutcome;
    let rig = Rig::ready();
    let mut store = rig.store();
    let mut stale = ReadOutcome::empty(Source::Codex, Iso::from_millis(now_ms()).unwrap());
    stale.observations = vec![observation("codex", "s1", "codex-1", &at(MINUTE))];
    choose(&rig, Mode::Only, &[WORK], 0);
    assert_eq!(
        store.commit_read(&stale, SpoolLimits::default()).unwrap(),
        Commit::Dropped
    );
    assert_eq!(rig.buffered(), 0);
}

#[test]
fn folders_are_compared_by_whole_names_the_way_each_system_does() {
    let takes = |mode, listed: &str, used: &str| {
        let used = Folder {
            path: used.into(),
            real: None,
        };
        rule(mode, &[listed]).takes(Some(&used))
    };
    let inside = |listed: &str, used: &str| takes(Mode::Only, listed, used);
    assert!(inside("/home/me/work", "/home/me/work"));
    assert!(inside("/home/me/work", "/home/me/work/api/src"));
    assert!(inside("/home/me/work/", "/home/me/work"));
    assert!(inside("/", "/home/me"));
    assert!(!inside("/home/me/work", "/home/me/work2"));
    assert!(!inside("/home/me/work", "/home/me"));
    assert!(!inside("/home/me/work", "/home/me/work/../play"));
    // Windows: any case, either slash, the long-path form.
    assert!(inside(r"C:\Users\Me\Work", r"c:\users\me\work\api"));
    assert!(inside("C:/Users/Me/Work", r"C:\Users\Me\Work"));
    assert!(inside(r"C:\Work", r"\\?\C:\Work\api"));
    assert!(inside(r"C:\", r"C:\Work"));
    assert!(!inside(r"C:\Work", r"D:\Work"));
    // WSL: a Windows drive seen from Linux ignores case; both names of the same share.
    assert!(inside("/mnt/c/Users/Me/Work", "/mnt/c/users/me/work/api"));
    assert!(inside(
        r"\\wsl$\Ubuntu\home\me\work",
        r"\\wsl.localhost\Ubuntu\home\me\work\api"
    ));
    if cfg!(not(any(windows, target_os = "macos"))) {
        assert!(
            !inside("/home/me/Work", "/home/me/work"),
            "case matters here"
        );
    }
    // A path that is not absolute is no folder at all: it follows the mode.
    assert!(takes(Mode::Except, "/home/me", "work"));
    assert!(!takes(Mode::Only, "/home/me", "work"));
}

#[test]
fn a_link_does_not_get_around_the_filter() {
    let linked = Folder {
        path: "/home/me/work/shortcut".into(),
        real: Some("/home/me/personal".into()),
    };
    // Only: where it really is decides. Except: either name is enough to leave it out.
    assert!(!rule(Mode::Only, &["/home/me/work"]).takes(Some(&linked)));
    assert!(rule(Mode::Only, &["/home/me/personal"]).takes(Some(&linked)));
    assert!(!rule(Mode::Except, &["/home/me/personal"]).takes(Some(&linked)));
    assert!(!rule(Mode::Except, &["/home/me/work"]).takes(Some(&linked)));
}

#[test]
fn a_real_link_on_disk_is_followed() {
    let rig = Rig::ready();
    let home = rig.dir.path();
    let (personal, link) = (home.join("personal"), home.join("shortcut"));
    fs::create_dir_all(&personal).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&personal, &link).unwrap();
    #[cfg(windows)]
    {
        // A junction needs no privilege, unlike a symbolic link.
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&link, &personal])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
    // Named as the program names it, with where it really is: a temp folder can itself be
    // reached by two names (a link on macOS, a short name on Windows).
    let chosen = Rule {
        mode: Mode::Except,
        folders: vec![named_folder(personal.to_str().unwrap(), None).0],
    };
    rig.store()
        .set_folder_rule(&chosen, now_ms() - 60 * MINUTE)
        .unwrap();
    append(
        &claude_file(&rig, "a"),
        &[claude("claude-link", link.to_str().unwrap(), MINUTE)],
    );
    sync(&rig);
    assert!(sent(&rig).is_empty());
}

// --- choosing: `setup`, `projects`, `status` -----------------------------------------------

#[test]
fn a_folder_left_out_under_a_clock_that_ran_ahead_counts_from_the_next_sync() {
    let rig = Rig::ready();
    choose(&rig, Mode::Except, &[PERSONAL], -5 * 60 * MINUTE);
    sync(&rig);
    work_and_play(&rig, 0);
    // A rule counts from its own millisecond on: the work has to be in one before it.
    std::thread::sleep(std::time::Duration::from_millis(2));
    choose(&rig, Mode::All, &[], 0);
    sync(&rig);
    assert_eq!(
        sent(&rig),
        ["claude-w", "claude-wsub", "codex-w", "codex-wsub"],
        "what was done while it was left out does not come back with it"
    );
}

#[test]
fn a_folder_left_out_under_a_clock_that_ran_ahead_and_taken_back_before_a_sync_stays_out() {
    let rig = Rig::ready();
    choose(&rig, Mode::Except, &[PERSONAL], -5 * 60 * MINUTE);
    work_and_play(&rig, MINUTE);
    choose(&rig, Mode::All, &[], 0);
    sync(&rig);
    assert_eq!(
        sent(&rig),
        ["claude-w", "claude-wsub", "codex-w", "codex-wsub"]
    );
}

#[test]
fn a_clock_that_ran_behind_does_not_rewrite_when_the_rules_began() {
    let rig = Rig::ready();
    choose(&rig, Mode::Except, &[PERSONAL], 60 * MINUTE);
    choose(&rig, Mode::All, &[], 30 * MINUTE);
    let store = rig.store();
    store
        .sync_set(
            "lastSyncAt",
            &Iso::from_millis(now_ms()).unwrap().to_string(),
        )
        .unwrap();
    store.settle_folder_rules(now_ms() - 90 * MINUTE).unwrap();
    let personal = Folder {
        path: PERSONAL.into(),
        real: None,
    };
    let filter = store.folder_filter().unwrap();
    assert!(!filter.takes(Some(&personal), now_ms() - 45 * MINUTE));
    assert!(filter.takes(Some(&personal), now_ms() - 10 * MINUTE));
}

#[test]
fn a_list_made_in_steps_under_a_clock_that_ran_ahead_holds_nothing_once_it_is_settled() {
    let rig = Rig::ready();
    choose(&rig, Mode::Only, &[WORK], -5 * 60 * MINUTE);
    choose(&rig, Mode::Only, &[WORK, PERSONAL], -301 * MINUTE);
    let store = rig.store();
    store.settle_folder_rules(now_ms()).unwrap();
    let personal = Folder {
        path: PERSONAL.into(),
        real: None,
    };
    let filter = store.folder_filter().unwrap();
    assert!(filter.takes(Some(&personal), now_ms() + MINUTE));
    assert!(!filter.takes(Some(&personal), now_ms() - MINUTE));
}

#[test]
fn a_folder_taken_back_under_a_clock_that_ran_behind_stays_out_until_the_next_sync() {
    let rig = Rig::ready();
    choose(&rig, Mode::Except, &[PERSONAL], 60 * MINUTE);
    work_and_play(&rig, 30 * MINUTE);
    choose(&rig, Mode::All, &[], 120 * MINUTE);
    sync(&rig);
    let work = ["claude-w", "claude-wsub", "codex-w", "codex-wsub"];
    assert_eq!(sent(&rig), work);
    // From then on it is collected, and no later sync dates the rule again.
    let since = now_ms();
    sync(&rig);
    let personal = Folder {
        path: PERSONAL.into(),
        real: None,
    };
    let filter = rig.store().folder_filter().unwrap();
    assert!(filter.takes(Some(&personal), since));
}

#[test]
fn a_folder_taken_back_stays_out_of_a_sync_that_runs_while_the_clock_is_still_behind() {
    let rig = Rig::ready();
    choose(&rig, Mode::Except, &[PERSONAL], 0);
    choose(&rig, Mode::All, &[], 120 * MINUTE);
    let store = rig.store();
    let last = Iso::from_millis(now_ms()).unwrap().to_string();
    store.sync_set("lastSyncAt", &last).unwrap();
    // This clock says nothing of when the rules began, and the usage is read all the same.
    store.settle_folder_rules(now_ms() - 119 * MINUTE).unwrap();
    let personal = Folder {
        path: PERSONAL.into(),
        real: None,
    };
    let filter = store.folder_filter().unwrap();
    assert!(!filter.takes(Some(&personal), now_ms() + MINUTE));
}

#[test]
fn an_answer_held_while_a_rule_from_the_future_is_settled_stays_out() {
    let rig = Rig::ready();
    choose(&rig, Mode::Except, &[PERSONAL], -5 * 60 * MINUTE);
    let file = claude_file(&rig, "p");
    let aged = |minutes: u64| {
        let when = std::time::SystemTime::now() - Duration::from_secs(minutes * 60);
        let file = fs::File::options().append(true).open(&file).unwrap();
        file.set_modified(when).unwrap();
    };
    append(&file, &[claude("claude-p", PERSONAL, MINUTE)]);
    aged(1); // it may still be growing: held
    sync(&rig);
    choose(&rig, Mode::All, &[], 0);
    aged(11);
    sync(&rig);
    assert!(sent(&rig).is_empty(), "{:?}", sent(&rig));
}

#[test]
fn a_rule_settled_never_lets_out_what_the_one_before_it_left_out() {
    let folder = |path: &str| Folder {
        path: path.into(),
        real: None,
    };
    let (other, between) = ("/synthetic/other", now_ms() - 30 * MINUTE);
    // The second one saved under a clock ahead, then under a clock behind.
    for second in [-5 * 60 * MINUTE, 120 * MINUTE] {
        let rig = Rig::ready();
        choose(&rig, Mode::Except, &[PERSONAL], 60 * MINUTE);
        choose(&rig, Mode::Except, &[other], second);
        rig.store().settle_folder_rules(now_ms()).unwrap();
        choose(&rig, Mode::All, &[], -MINUTE);
        let filter = rig.store().folder_filter().unwrap();
        assert!(!filter.takes(Some(&folder(PERSONAL)), between));
        assert!(!filter.takes(Some(&folder(other)), between));
        assert!(filter.takes(Some(&folder(WORK)), between));
        assert!(filter.takes(Some(&folder(PERSONAL)), now_ms() + 2 * MINUTE));
    }
}
