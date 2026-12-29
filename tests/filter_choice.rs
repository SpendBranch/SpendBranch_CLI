//! Choosing the folders: `setup`, `projects` and `status`.
use crate::rig;
use crate::sessions::{
    MINUTE, append, authorized, chosen, claude, claude_file, folder, nothing_of, projects, sent,
    sync,
};

use rig::Rig;
use spendbranch::cli::messages as m;
use spendbranch::sources::folders::Mode;
use std::{
    fs::{self},
    time::Duration,
};

/// A device not yet set up, with Claude Code installed.
fn fresh() -> Rig {
    let rig = Rig::new();
    rig::authorize(&rig);
    folder(&rig, ".claude");
    rig
}

#[test]
fn setup_on_a_terminal_asks_which_folders_and_only_those_are_collected() {
    let rig = fresh();
    let (work, play) = (folder(&rig, "work"), folder(&rig, "play"));
    let typed = format!("y\n1\n{work}\n\n");
    let out = rig.run_with(&["setup"], &typed, true, &[]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains("only 1 folder"), "{}", out.text);
    assert_eq!(chosen(&rig), Some((Mode::Only, vec![work.clone()])));

    append(&claude_file(&rig, "w"), &[claude("claude-w", &work, 0)]);
    append(&claude_file(&rig, "p"), &[claude("claude-p", &play, 0)]);
    std::thread::sleep(Duration::from_millis(20));
    sync(&rig);
    assert_eq!(sent(&rig), ["claude-w"]);
}

#[test]
fn enter_collects_everything_and_the_question_is_not_asked_again() {
    let rig = fresh();
    let out = rig.run_with(&["setup"], "y\n\n", true, &[]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains("all folders"), "{}", out.text);
    assert_eq!(chosen(&rig), Some((Mode::All, vec![])));

    let again = rig.run_with(&["setup"], "1\n", true, &[]);
    assert!(!again.text.contains(m::FOLDERS_CHOOSE), "{}", again.text);
    assert_eq!(chosen(&rig), Some((Mode::All, vec![])));
}

#[test]
fn without_a_terminal_setup_collects_everything_says_so_and_asks_later() {
    let rig = fresh();
    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains(m::FOLDERS_NOT_ASKED), "{}", out.text);
    assert!(!out.text.contains(m::FOLDERS_CHOOSE), "{}", out.text);
    assert_eq!(chosen(&rig), None);

    let on_a_terminal = rig.run_with(&["setup"], "2\n\n", true, &[]);
    assert!(
        on_a_terminal.text.contains(m::FOLDERS_CHOOSE),
        "{}",
        on_a_terminal.text
    );
    assert_eq!(chosen(&rig), Some((Mode::All, vec![])));
}

#[test]
fn a_wrong_answer_or_a_folder_that_is_not_there_is_asked_again() {
    let rig = fresh();
    let play = folder(&rig, "play");
    // `~` is the home, and quotes come with a folder dragged into the window.
    let typed = "y\nnope\n2\n~/not-there\n\"~/play\"\n\n";
    let out = rig.run_with(&["setup"], typed, true, &[]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains("all but 1 folder"), "{}", out.text);
    // The full path, not what was typed (it can hold a `~` of its own: a Windows short name).
    assert_eq!(chosen(&rig), Some((Mode::Except, vec![play])));
}

#[test]
fn projects_shows_and_changes_the_filter() {
    let rig = Rig::ready();
    let (work, play) = (folder(&rig, "work"), folder(&rig, "play"));
    let api = folder(&rig, "work/api");
    let ok = |args: &[&str]| {
        let out = projects(&rig, args);
        assert_eq!(out.code, 0, "{args:?}: {}", out.text);
        out.text
    };
    assert!(ok(&[]).contains("every folder"));

    assert!(ok(&["exclude", &play]).contains(&play));
    assert_eq!(chosen(&rig), Some((Mode::Except, vec![play.clone()])));
    ok(&["include", &play]);
    assert_eq!(chosen(&rig), Some((Mode::All, vec![])));

    ok(&["only", &work, &api]);
    assert_eq!(chosen(&rig), Some((Mode::Only, vec![work.clone()])));
    // A folder under a listed one cannot be left out on its own.
    let under = projects(&rig, &["exclude", &api]);
    assert_eq!(under.code, 1, "{}", under.text);
    // `except` would collect everything else.
    assert!(
        under.text.contains("projects only <folder>") && !under.text.contains("except"),
        "{}",
        under.text
    );
    assert_eq!(chosen(&rig), Some((Mode::Only, vec![work.clone()])));
    ok(&["include", &play]);
    assert_eq!(
        chosen(&rig),
        Some((Mode::Only, vec![work.clone(), play.clone()]))
    );
    // A folder that was deleted can still be taken off the list.
    fs::remove_dir(&play).unwrap();
    ok(&["exclude", &play]);
    assert_eq!(chosen(&rig), Some((Mode::Only, vec![work.clone()])));
    // The last one off leaves nothing collected, never everything.
    assert!(ok(&["exclude", &work]).contains("nothing is collected"));
    assert_eq!(chosen(&rig), Some((Mode::Only, vec![])));

    ok(&["all"]);
    assert_eq!(chosen(&rig), Some((Mode::All, vec![])));
    ok(&["except", &work]);
    assert_eq!(chosen(&rig), Some((Mode::Except, vec![work.clone()])));
}

#[test]
fn projects_refuses_what_it_cannot_do_and_changes_nothing() {
    let rig = Rig::ready();
    let missing = rig.dir.path().join("typo").to_str().unwrap().to_owned();
    for args in [
        ["only", missing.as_str()],
        ["except", missing.as_str()],
        ["exclude", missing.as_str()],
    ] {
        let out = projects(&rig, &args);
        assert_eq!(out.code, 1, "{args:?}: {}", out.text);
    }
    for args in [
        &["only"][..],
        &["except"],
        &["include"],
        &["exclude"],
        &["all", "x"],
        &["forget"],
    ] {
        let out = projects(&rig, args);
        assert_eq!(out.code, 2, "{args:?}: {}", out.text);
        assert!(out.text.contains(m::USAGE_PROJECTS), "{}", out.text);
    }
    assert_eq!(chosen(&rig), None);
}

#[test]
fn changing_the_filter_says_what_left_the_buffer() {
    let rig = Rig::ready();
    authorized(&rig, false);
    let play = folder(&rig, "play");
    append(
        &claude_file(&rig, "p"),
        &[claude("claude-p", &play, MINUTE)],
    );
    sync(&rig);
    assert_eq!(rig.buffered(), 1);
    let out = projects(&rig, &["exclude", &play]);
    assert!(out.text.contains("1 item"), "{}", out.text);
    assert_eq!(rig.buffered(), 0);
}

#[test]
fn a_long_folder_keeps_its_end_and_the_status_box_closes() {
    let rig = Rig::ready();
    let long = folder(&rig, &format!("{}/the-last-name", "a-long-name/".repeat(8)));
    assert_eq!(projects(&rig, &["exclude", &long]).code, 0);
    let out = rig.run_with(&["status"], "", true, &[]);
    assert!(out.text.contains("the-last-name"), "{}", out.text);
    for line in out.text.lines().filter(|l| l.contains('│')) {
        assert_eq!(line.chars().count(), 80, "{line}");
    }
}

#[test]
fn status_shows_the_folders_here_and_what_runs_unattended_never_names_them() {
    let rig = Rig::ready();
    let play = folder(&rig, "play-secret-name");
    assert!(rig.run(&["status"]).text.contains("all folders"));
    assert_eq!(projects(&rig, &["exclude", &play]).code, 0);
    let status = rig.run(&["status"]);
    assert!(status.text.contains("all but 1 folder"), "{}", status.text);
    assert!(status.text.contains("play-secret-name"), "{}", status.text);

    append(&claude_file(&rig, "p"), &[claude("claude-p", &play, 0)]);
    std::thread::sleep(Duration::from_millis(20));
    for args in [&["sync"][..], &["setup"], &["hook", "codex", "Stop"]] {
        let out = rig.run(args);
        assert!(!out.text.contains("play-secret-name"), "{}", out.text);
    }
    nothing_of(&rig, "play-secret-name");
}

// --- `sync --dry-run` and the hook -----------------------------------------------------------

#[test]
fn projects_and_status_say_when_the_worktrees_of_orca_are_left_out() {
    let rig = Rig::ready();
    let orca = rig.dir.path().join("orca/workspaces");
    let work = rig.dir.path().join("work");
    fs::create_dir_all(&work).unwrap();
    let work = work.to_str().unwrap().to_owned();
    let hint = "Orca keeps its worktrees in";
    let only = projects(&rig, &["only", &work]);
    assert!(!only.text.contains(hint), "no Orca here: {}", only.text);
    fs::create_dir_all(&orca).unwrap();
    for args in [&["projects"][..], &["status"]] {
        let out = rig.run(args);
        assert!(out.text.contains(hint), "{args:?}: {}", out.text);
    }
    let orca = orca.to_str().unwrap().to_owned();
    assert!(!projects(&rig, &["include", &orca]).text.contains(hint));
    // Left out by name: the person already knows.
    assert!(!projects(&rig, &["except", &orca]).text.contains(hint));
}
