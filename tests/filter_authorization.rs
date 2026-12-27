//! An agent the company authorized for something else than this build reads.
use crate::rig;
use crate::sessions::{
    MINUTE, append, asked, at, claude, claude_file, codex_file, codex_meta, codex_turn, dry_run,
    reached, sent, sync, would_send,
};

use rig::{Rig, authorize, now_ms, observation};
use serde_json::{Value, json};
use spendbranch::cli::messages as m;
use spendbranch::contract::{Iso, Source};
use std::time::Duration;

/// One answer of each agent, not read yet.
fn one_of_each(rig: &Rig) {
    append(
        &claude_file(rig, "a"),
        &[claude("claude-1", "/synthetic/work", MINUTE)],
    );
    let codex = codex_file(rig, "thread-1");
    append(&codex, &[codex_meta("thread-1", "/synthetic/work")]);
    append(&codex, &codex_turn("codex-1", 1, MINUTE));
}

/// Changes what the company authorized for `source`; the answer saved here stays.
fn company_changes(rig: &Rig, source: &str, edit: impl Fn(&mut Value)) {
    rig.server.configure(|s| {
        for granted in s.sources.iter_mut().filter(|g| g["source"] == source) {
            edit(granted);
        }
    });
}

fn older_parser(granted: &mut Value) {
    granted["parserVersion"] = json!("claude-code/v2");
}

#[test]
fn an_agent_authorized_for_something_else_is_neither_read_nor_sent() {
    type Edit = fn(&mut Value);
    let cases: [(&str, &str, Edit); 6] = [
        ("claude_code", "Claude Code", older_parser),
        ("claude_code", "Claude Code", |g| {
            g["fields"].as_array_mut().unwrap().pop();
        }),
        ("claude_code", "Claude Code", |g| {
            g["fields"]
                .as_array_mut()
                .unwrap()
                .push(json!("message.new"));
        }),
        ("claude_code", "Claude Code", |g| {
            g["fields"].as_array_mut().unwrap().swap(0, 1);
        }),
        ("claude_code", "Claude Code", |g| {
            older_parser(g);
            g["state"] = json!("expired");
        }),
        ("codex", "Codex", |g| g["parserVersion"] = json!("codex/v2")),
    ];
    for (case, (source, agent, edit)) in cases.into_iter().enumerate() {
        let rig = Rig::ready();
        one_of_each(&rig);
        rig.buffer(
            now_ms(),
            vec![observation(source, "s9", "waiting", &at(MINUTE))],
        );
        let kind = if source == "codex" {
            Source::Codex
        } else {
            Source::ClaudeCode
        };
        let gap = spendbranch::sources::coverage::failure_now(
            kind,
            Iso::from_millis(now_ms()).unwrap(),
            spendbranch::contract::GapReason::AdapterError,
        );
        rig.store().add_pending_coverage(&[gap]).unwrap();
        company_changes(&rig, source, edit);

        let other = if source == "codex" {
            "claude-1"
        } else {
            "codex-1"
        };
        // The same on every run.
        for _ in 0..2 {
            let out = rig.run(&["sync"]);
            assert_eq!(out.code, 0, "{case}: {}", out.text);
            assert_eq!(
                out.text.matches(&m::different_fields(agent)).count(),
                1,
                "{case}: {}",
                out.text
            );
            assert!(
                !out.text.contains("has not authorized"),
                "{case}: {}",
                out.text
            );
            assert_eq!(sent(&rig), [other], "{case}");
            assert_eq!(reached(&rig, source), (0, 0), "{case}");
            assert_eq!(rig.store().pending_counts().unwrap(), (1, 1), "{case}");
        }

        // Renewed: what was left is picked up.
        authorize(&rig);
        sync(&rig);
        let mut all = vec!["claude-1", "codex-1", "waiting"];
        all.sort_unstable();
        assert_eq!(sent(&rig), all, "{case}");
    }
}

#[test]
fn a_renewal_is_seen_by_the_very_next_sync() {
    let rig = Rig::ready();
    company_changes(&rig, "claude_code", older_parser);
    one_of_each(&rig);
    sync(&rig);
    authorize(&rig);
    let before = asked(&rig);
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        !out.text.contains(&m::different_fields("Claude Code")),
        "{}",
        out.text
    );
    assert_eq!(sent(&rig), ["claude-1", "codex-1"]);
    assert_eq!(asked(&rig), before + 1);
    // Current again: the recent answer does, with nothing more asked.
    rig.buffer(
        now_ms(),
        vec![observation("codex", "s1", "later", &at(MINUTE))],
    );
    sync(&rig);
    assert_eq!(asked(&rig), before + 1);
}

#[test]
fn an_outdated_authorization_of_an_agent_that_is_off_asks_for_nothing_more() {
    let rig = Rig::ready();
    assert_eq!(rig.run(&["disable", "codex"]).code, 0);
    company_changes(&rig, "codex", |g| g["parserVersion"] = json!("codex/v2"));
    sync(&rig);
    let before = asked(&rig);
    sync(&rig);
    assert_eq!(asked(&rig), before);
}

#[test]
fn an_agent_stays_stopped_when_the_server_cannot_say_whether_it_was_renewed() {
    let rig = Rig::ready();
    company_changes(&rig, "claude_code", older_parser);
    sync(&rig); // the recent answer stops Claude Code
    one_of_each(&rig);
    authorize(&rig);

    // Waiting before the next try: nothing is asked.
    rig.store()
        .sync_set("nextAttemptAt", &at(-5 * MINUTE))
        .unwrap();
    let before = asked(&rig);
    sync(&rig);
    assert_eq!(asked(&rig), before);
    assert_eq!(rig.buffered(), 1, "Codex alone was read");
    rig.store().sync_delete(&["nextAttemptAt"]).unwrap();

    // The question fails: the recent answer still does for the rest, at once.
    rig.server.configure(|s| s.status_down = true);
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.sleeps.is_empty(), "{}", out.text);
    assert_eq!(asked(&rig), before + 1);
    assert_eq!(sent(&rig), ["codex-1"]);
    assert!(
        out.text.contains(&m::different_fields("Claude Code")),
        "{}",
        out.text
    );

    // It is still an old answer: nothing is dropped on its word.
    rig.buffer(
        now_ms(),
        vec![observation(
            "codex",
            "s1",
            "october",
            "2026-10-15T10:00:00.000Z",
        )],
    );
    rig.run(&["sync"]);
    assert_eq!(rig.buffered(), 1);
    assert!(rig.store().rejected_counts().unwrap().is_empty());
}

#[test]
fn an_answer_saved_by_a_build_that_kept_no_field_list_is_asked_again() {
    let rig = Rig::ready();
    let old = json!({"at": now_ms(), "sources": {"claude_code": null, "codex": null}}).to_string();
    for key in ["grantsView", "lastAuthorization"] {
        rig.store().sync_set(key, &old).unwrap();
    }
    company_changes(&rig, "claude_code", older_parser);
    one_of_each(&rig);
    sync(&rig);
    assert_eq!(sent(&rig), ["codex-1"]);
}

#[test]
fn when_the_server_cannot_be_asked_the_last_answer_decides_what_is_read() {
    let rig = Rig::ready();
    company_changes(&rig, "claude_code", older_parser);
    sync(&rig); // asks, with nothing to read yet
    one_of_each(&rig);
    let calls = rig.paths_seen().len();

    // Waiting before the next try: nothing is asked.
    rig.store().forget_grants().unwrap();
    rig.store()
        .sync_set("nextAttemptAt", &at(-5 * MINUTE))
        .unwrap();
    sync(&rig);
    assert_eq!(rig.paths_seen().len(), calls);
    assert_eq!(rig.buffered(), 1, "Codex alone was read");

    // A server that cannot be reached.
    let nobody = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    rig.store().sync_delete(&["nextAttemptAt"]).unwrap();
    rig.store()
        .meta_set("server", &format!("http://{nobody}"))
        .unwrap();
    rig.run(&["sync"]);
    assert_eq!(rig.buffered(), 1);
}

#[test]
fn an_outdated_answer_found_while_uploading_keeps_what_waits_and_says_why() {
    let rig = Rig::ready();
    sync(&rig); // asks
    company_changes(&rig, "claude_code", older_parser);
    // Older than the window of the recent answer: it is asked again before anything is dropped.
    rig.buffer(
        now_ms(),
        vec![observation(
            "claude_code",
            "s9",
            "october",
            "2026-10-15T10:00:00.000Z",
        )],
    );
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.contains(&m::different_fields("Claude Code")),
        "{}",
        out.text
    );
    assert_eq!(rig.buffered(), 1);
    assert!(rig.store().rejected_counts().unwrap().is_empty());
}

#[test]
fn a_dry_run_goes_by_the_last_answer_any_command_saw() {
    for step in [
        &["sync"][..],
        &["status"][..],
        &["enable", "claude-code"][..],
        &["login"][..],
    ] {
        let rig = Rig::ready();
        sync(&rig); // a current answer is saved
        rig.store().forget_grants().unwrap();
        company_changes(&rig, "claude_code", older_parser);
        // A child another test forked can hold the sync lock for a moment (see `Rig::run_with`),
        // and the waits of a `login` for it are not real: it is run again.
        let mut ran = rig.run(step);
        for _ in 0..40 {
            if !ran.text.contains(m::LOGIN_LOCK_BUSY) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
            ran = rig.run(step);
        }
        // `enable` refuses what it was told; the others succeed.
        assert_eq!(
            ran.code,
            i32::from(step[0] == "enable"),
            "{step:?}: {}",
            ran.text
        );
        one_of_each(&rig);
        rig.buffer(
            now_ms(),
            vec![observation("claude_code", "s9", "waiting", &at(MINUTE))],
        );
        let out = dry_run(&rig);
        assert_eq!(would_send(&out.text), ["codex-1"], "{step:?}: {}", out.text);
        assert!(
            out.text.contains(&m::different_fields("Claude Code")),
            "{step:?}: {}",
            out.text
        );
        assert!(
            !out.text.contains("events of Claude Code stay here"),
            "{step:?}: {}",
            out.text
        );
    }
}

#[test]
fn after_status_saw_the_renewal_the_next_sync_reads_again() {
    let rig = Rig::ready();
    company_changes(&rig, "claude_code", older_parser);
    sync(&rig);
    authorize(&rig);
    assert_eq!(rig.run(&["status"]).code, 0);
    one_of_each(&rig);
    sync(&rig);
    assert_eq!(sent(&rig), ["claude-1", "codex-1"]);
}

#[test]
fn after_status_saw_an_outdated_authorization_the_next_sync_stops_reading() {
    let rig = Rig::ready();
    sync(&rig); // a current answer, still recent
    company_changes(&rig, "claude_code", older_parser);
    assert_eq!(rig.run(&["status"]).code, 0);
    one_of_each(&rig);
    sync(&rig);
    assert_eq!(sent(&rig), ["codex-1"]);
}

#[test]
fn on_a_terminal_the_read_step_says_which_agent_is_not_authorized() {
    let rig = Rig::ready();
    company_changes(&rig, "claude_code", older_parser);
    one_of_each(&rig);
    let out = rig.run_with(&["sync"], "", true, &[]);
    assert_eq!(out.code, 0, "{}", out.text);
    let screen = rig::on_screen(&out.text);
    assert_eq!(
        screen[0], "[!] Read        Claude Code not authorized · Codex 1 new",
        "{screen:#?}"
    );
    assert!(
        screen[1].starts_with("│   The company authorized a different"),
        "{screen:#?}"
    );
}

// --- worktrees (Orca and the like) ----------------------------------------------------------
