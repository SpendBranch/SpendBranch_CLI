//! The repository of a folder that is gone, remembered from when it was there.
use crate::rig;
use crate::sessions::{MINUTE, append, claude, claude_file, remembered, sync};

use rig::Rig;
use serde_json::json;
use std::{
    fs::{self},
    path::{Path, PathBuf},
    time::Duration,
};

/// A repository at `name` under the rig's home, with an `origin`. `None` without git.
fn repository(rig: &Rig, name: &str) -> Option<PathBuf> {
    let dir = rig.dir.path().join(name);
    fs::create_dir_all(&dir).unwrap();
    for args in [
        &["init", "-q"][..],
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/portal.git",
        ],
    ] {
        let done = std::process::Command::new("git")
            .args(args)
            .current_dir(&dir)
            .output()
            .ok()?;
        assert!(done.status.success());
    }
    Some(dir)
}

/// What Claude Code tells the hook at the end of an answer given in `cwd`.
fn stop_in(rig: &Rig, cwd: &Path) {
    *rig.system.stdin.borrow_mut() = Some(
        json!({"hook_event_name": "Stop", "session_id": "sess-1", "cwd": cwd})
            .to_string()
            .into_bytes(),
    );
    let out = rig.run(&["hook", "claude-code"]);
    assert_eq!((out.code, out.text.as_str()), (0, ""));
}

#[test]
fn the_hook_remembers_the_repository_of_a_folder_removed_before_the_sync() {
    let rig = Rig::ready();
    let Some(tree) = repository(&rig, "orca/workspaces/portal/abc-1") else {
        return; // no git on this machine
    };
    sync(&rig); // so the next Stop comes too soon to start another one
    stop_in(&rig, &tree);
    let cwd = tree.to_str().unwrap().to_owned();
    fs::remove_dir_all(&tree).unwrap();
    append(&claude_file(&rig, "sess-1"), &[claude("r1", &cwd, MINUTE)]);
    sync(&rig);
    let stored = rig.server.state.lock().unwrap().stored.clone();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0]["repository"], "github.com/acme/portal");
    // Neither what was sent nor what is kept says where the folder was.
    assert!(!format!("{stored:?}").contains("abc-1"));
    let log = fs::read_to_string(rig.dir.path().join("hook.log")).unwrap();
    assert!(!log.contains("abc-1"), "{log}");
    let kept: String = rusqlite::Connection::open(rig.dir.path().join("state.db"))
        .unwrap()
        .query_row(
            "SELECT group_concat(typeof(folder_hash) || ' ' || repository) FROM folder_repository",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kept, "integer github.com/acme/portal");
}

#[test]
fn two_accounts_used_in_turns_never_pay_for_each_other() {
    let rig = Rig::ready();
    let home = rig.dir.path().to_path_buf();
    let account = |dir: &Path, organization: &str| {
        fs::create_dir_all(dir).unwrap();
        let text = json!({"oauthAccount": {"organizationUuid": organization}}).to_string();
        fs::write(dir.join(".claude.json"), text).unwrap();
    };
    let other = home.join("other-account");
    account(&home, "org_a");
    account(&other, "org_b");
    sync(&rig);
    let stop = |session: &str, extra: &[(&str, &str)]| {
        *rig.system.stdin.borrow_mut() = Some(
            json!({"hook_event_name": "Stop", "session_id": session, "cwd": "/w"})
                .to_string()
                .into_bytes(),
        );
        let out = rig.run_with(&["hook", "claude-code"], "", false, extra);
        assert_eq!((out.code, out.text.as_str()), (0, ""));
    };
    stop("mine", &[]);
    stop("theirs", &[("CLAUDE_CONFIG_DIR", other.to_str().unwrap())]);
    for (session, request) in [("mine", "r1"), ("theirs", "r2"), ("unseen", "r3")] {
        let mut line = claude(request, "/w", MINUTE);
        line["sessionId"] = json!(session);
        append(&claude_file(&rig, session), &[line]);
    }
    sync(&rig);
    let stored = rig.server.state.lock().unwrap().stored.clone();
    let mut paid: Vec<_> = stored
        .iter()
        .map(|o| {
            let id = o["externalSessionId"].as_str().unwrap().to_owned();
            (id, o["payerAccountRef"].as_str().map(str::to_owned))
        })
        .collect();
    paid.sort();
    assert_eq!(
        paid,
        [
            ("mine".to_owned(), Some("org_a".to_owned())),
            ("theirs".to_owned(), Some("org_b".to_owned())),
            ("unseen".to_owned(), None),
        ]
    );
}

#[test]
fn a_folder_used_again_by_another_repository_is_remembered_as_the_new_one() {
    let rig = Rig::ready();
    let Some(tree) = repository(&rig, "work") else {
        return;
    };
    stop_in(&rig, &tree);
    let moved = std::process::Command::new("git")
        .args(["remote", "set-url", "origin"])
        .arg("https://github.com/acme/other.git")
        .current_dir(&tree)
        .output()
        .unwrap();
    assert!(moved.status.success());
    stop_in(&rig, &tree);
    let kept: String = rusqlite::Connection::open(rig.dir.path().join("state.db"))
        .unwrap()
        .query_row("SELECT repository FROM folder_repository", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, "github.com/acme/other");
}

#[test]
fn a_folder_left_out_is_not_remembered_and_changing_the_filter_forgets() {
    let rig = Rig::ready();
    let (Some(work), Some(play)) = (repository(&rig, "work"), repository(&rig, "play")) else {
        return;
    };
    let play_text = play.to_str().unwrap().to_owned();
    assert_eq!(rig.run(&["projects", "exclude", &play_text]).code, 0);
    stop_in(&rig, &play);
    assert_eq!(remembered(&rig), 0);
    stop_in(&rig, &work);
    assert_eq!(remembered(&rig), 1);
    let work_text = work.to_str().unwrap().to_owned();
    assert_eq!(rig.run(&["projects", "exclude", &work_text]).code, 0);
    assert_eq!(remembered(&rig), 0);
}

#[test]
fn the_hook_remembers_nothing_of_an_agent_that_is_off() {
    let rig = Rig::ready();
    let Some(work) = repository(&rig, "work") else {
        return;
    };
    assert_eq!(rig.run(&["disable", "claude-code"]).code, 0);
    stop_in(&rig, &work);
    assert_eq!(remembered(&rig), 0);
}

#[test]
fn turning_an_agent_off_or_logging_out_forgets_the_repositories() {
    for command in [&["disable", "claude-code"][..], &["logout"]] {
        let rig = Rig::ready();
        let Some(work) = repository(&rig, "work") else {
            return;
        };
        stop_in(&rig, &work);
        assert_eq!(remembered(&rig), 1);
        assert_eq!(rig.run(command).code, 0);
        assert_eq!(remembered(&rig), 0, "{command:?}");
    }
}

#[test]
fn a_folder_used_again_without_an_origin_is_forgotten() {
    let rig = Rig::ready();
    let Some(tree) = repository(&rig, "work") else {
        return;
    };
    for by_hook in [true, false] {
        let git = |args: &[&str]| {
            let done = std::process::Command::new("git")
                .args(args)
                .current_dir(&tree)
                .output()
                .unwrap();
            assert!(done.status.success());
        };
        stop_in(&rig, &tree);
        assert_eq!(remembered(&rig), 1);
        git(&["remote", "remove", "origin"]);
        if by_hook {
            stop_in(&rig, &tree);
        } else {
            let cwd = tree.to_str().unwrap();
            append(&claude_file(&rig, "sess-1"), &[claude("r1", cwd, MINUTE)]);
            sync(&rig);
        }
        assert_eq!(remembered(&rig), 0, "by the hook: {by_hook}");
        git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/portal.git",
        ]);
    }
}

#[test]
fn a_busy_database_does_not_hold_the_agent() {
    let rig = Rig::ready();
    let Some(work) = repository(&rig, "work") else {
        return;
    };
    sync(&rig);
    let other = rusqlite::Connection::open(rig.dir.path().join("state.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = std::time::Instant::now();
    stop_in(&rig, &work);
    let took = started.elapsed();
    other.execute_batch("ROLLBACK").unwrap();
    assert!(took < Duration::from_secs(2), "took {took:?}");
}

#[test]
fn a_database_nobody_else_can_open_does_not_hold_the_agent_when_a_sync_is_due() {
    let rig = Rig::ready();
    let Some(work) = repository(&rig, "work") else {
        return;
    };
    let other = rusqlite::Connection::open(rig.dir.path().join("state.db")).unwrap();
    other
        .execute_batch("PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE")
        .unwrap();
    other
        .execute_batch("INSERT INTO sync_state(key, value) VALUES ('held', '1')")
        .unwrap();
    let started = std::time::Instant::now();
    stop_in(&rig, &work);
    let took = started.elapsed();
    assert!(took < Duration::from_secs(3), "took {took:?}");
}
