//! The account journeys: login, status, enable, disable and logout, in-process, against the
//! fake server. Nothing here waits, opens a browser or touches the real keychain.
use crate::fake_server;

use crate::rig;

use rig::{Rig, authorize, on_screen};
use serde_json::{Value, json};
use spendbranch::cli::{self, messages};
use spendbranch::contract::{Iso, Source};
use spendbranch::infra::{
    keys::{KeyFiles, KeyStore, Slot},
    lock,
    store::SpoolLimits,
};
use spendbranch::sources::{claude_code, outcome::ReadOutcome};

fn observation(id: &str) -> spendbranch::contract::UsageObservation {
    serde_json::from_value(json!({
        "source": "codex", "externalSessionId": "s", "externalEventId": id,
        "occurredAt": "2026-06-01T10:00:00.000Z", "model": "m",
        "counters": {"inputTokens": 1, "outputTokens": 1, "cacheReadTokens": 0,
                     "cacheWriteTokens": 0, "reasoningTokens": 0},
        "parserVersion": "codex/v2"
    }))
    .unwrap()
}

/// One buffered item and one saved cursor for Codex.
fn buffer_something(rig: &Rig) {
    let mut outcome =
        ReadOutcome::empty(Source::Codex, Iso::from_millis(1_790_000_000_000).unwrap());
    outcome.observations.push(observation("e1"));
    outcome.cursor_set.push(("file:/x".into(), "{}".into()));
    rig.store()
        .commit_read(&outcome, SpoolLimits::default())
        .unwrap();
}

#[test]
fn login_status_and_logout_work_end_to_end() {
    let rig = Rig::new();
    authorize(&rig);

    let login = rig.run(&["login"]);
    assert_eq!(login.code, 0, "{}", login.text);
    assert!(
        login.text.contains("Organization: Acme Inc."),
        "{}",
        login.text
    );
    assert!(login.text.contains("Code: BCDF-GHJK"));
    // The name in quotes: one ending in a period does not end the sentence twice.
    assert!(
        login
            .text
            .contains("Ready: this device collects for \"Acme Inc.\"."),
        "{}",
        login.text
    );
    assert!(
        login.text.contains(messages::KEY_IN_FILE),
        "the key is in a file here"
    );
    assert_eq!(login.sleeps, [5, 5], "polled twice, a pause before each");
    assert!(login.opened.is_empty(), "no terminal, no browser");
    assert!(
        !login.text.contains("dc-abcdef"),
        "the pairing secret is never printed"
    );
    let store = rig.store();
    assert_eq!(
        store.meta_get("device_id").unwrap().as_deref(),
        Some("dev-1")
    );
    assert_eq!(store.meta_get("org_id").unwrap().as_deref(), Some("org_1"));
    assert_eq!(
        store.meta_get("org_name").unwrap().as_deref(),
        Some("Acme Inc.")
    );
    assert_eq!(
        store.meta_get("server").unwrap().as_deref(),
        Some(rig.server.base.as_str())
    );
    assert!(rig.key_file(Slot::Active) && !rig.key_file(Slot::Pending));
    assert!(rig.server.device_active("dev-1"));

    let status = rig.run(&["status"]);
    assert_eq!(status.code, 0, "{}", status.text);
    for line in [
        "Organization   Acme Inc.",
        "Member         Jane Doe",
        "Device         [ok] test-laptop · valid to ",
        "Server         [ok] http://",
        "Estimated      US$ 0.0001 today, 1 session",
        "               at least US$ 0.0002 in 2026-11, 1 of 2 sessions unpriced",
        "Claude Code    [-] off       [!] no hook   [ok] authorized",
        "Upload         0 waiting",
    ] {
        assert!(
            status.text.contains(line),
            "missing `{line}` in\n{}",
            status.text
        );
    }
    assert!(
        !status.text.contains("this device's key"),
        "the fingerprints agree"
    );

    let logout = rig.run(&["logout"]);
    assert_eq!(logout.code, 0);
    assert!(logout.text.contains(messages::LOGOUT_REVOKED));
    assert_eq!(
        rig.server.revoked_reason("dev-1").as_deref(),
        Some("logout")
    );
    assert!(!rig.key_file(Slot::Active));
    let store = rig.store();
    assert!(!store.is_connected().unwrap());
    assert_eq!(
        store.meta_get("org_id").unwrap().as_deref(),
        Some("org_1"),
        "kept to notice a change"
    );
    assert_eq!(
        rig.run(&["status"]).text,
        format!("{}\n", messages::NOT_CONNECTED)
    );
    assert_eq!(
        rig.run(&["logout"]).text,
        format!("{}\n", messages::ALREADY_DISCONNECTED)
    );
}

#[test]
fn the_status_names_the_device_and_shows_its_key_only_when_the_server_disagrees() {
    let rig = Rig::new();
    rig.run(&["login"]);
    let key = KeyFiles::new(rig.dir.path())
        .load(Slot::Active)
        .unwrap()
        .unwrap();
    let status = rig.run(&["status"]);
    assert!(status.text.contains("test-laptop"), "{}", status.text);
    assert!(
        !status.text.contains(&key.fingerprint()),
        "the keys agree: nothing to show\n{}",
        status.text
    );
}

#[test]
fn the_new_device_is_made_with_the_public_key_and_the_installation_id() {
    let rig = Rig::new();
    rig.run(&["login"]);
    let started = rig
        .server
        .seen()
        .into_iter()
        .find(|s| s.path == "/api/cli/v1/device-codes")
        .unwrap();
    let body: Value = serde_json::from_slice(&started.body).unwrap();
    let key = KeyFiles::new(rig.dir.path())
        .load(Slot::Active)
        .unwrap()
        .unwrap();
    assert_eq!(body["publicKey"], key.public_key());
    assert_eq!(
        body["installationId"],
        rig.store().installation_id().unwrap()
    );
    assert_eq!(body["cliVersion"], cli::VERSION);
}

#[test]
fn a_person_who_does_not_confirm_the_organization_leaves_nothing_behind() {
    for answer in ["n\n", "\n", "", "maybe\n"] {
        let rig = Rig::new();
        let out = rig.run_with(&["login"], answer, false, &[]);
        assert_eq!(out.code, 1, "{answer:?}: {}", out.text);
        assert!(out.text.contains(messages::LOGIN_CANCELLED));
        let nobody = out.text.contains(messages::NO_ANSWER);
        assert_eq!(nobody, answer.is_empty(), "{answer:?}: {}", out.text);
        assert!(!rig.store().is_connected().unwrap());
        assert!(!rig.key_file(Slot::Active) && !rig.key_file(Slot::Pending));
        assert_eq!(
            rig.server.revoked_reason("dev-1").as_deref(),
            Some("logout"),
            "the device the server made is taken back"
        );
    }
}

#[test]
fn the_confirmation_names_the_member_the_device_is_paired_to_before_asking() {
    // Whoever approved the code may not be the person at this keyboard.
    let rig = Rig::new();
    let out = rig.run_with(&["login"], "n\n", false, &[]);
    let member = out.text.find("Member: Jane Doe").expect(&out.text);
    let prompt = out
        .text
        .find("Is that your organization?")
        .expect(&out.text);
    assert!(
        member < prompt,
        "the name comes before the question: {}",
        out.text
    );
}

#[test]
fn the_status_is_fetched_once_per_login() {
    let rig = Rig::new();
    authorize(&rig);
    assert_eq!(rig.run(&["login"]).code, 0);
    let asked = rig
        .paths_seen()
        .iter()
        .filter(|p| *p == "/api/cli/v1/status")
        .count();
    assert_eq!(
        asked, 1,
        "the answer before the question is the one shown after"
    );
}

#[test]
fn a_slow_status_does_not_hold_the_question_and_says_the_member_is_unknown() {
    let rig = Rig::new();
    authorize(&rig);
    rig.server
        .configure(|s| s.delay_next_status = Some(std::time::Duration::from_millis(450)));
    let started = std::time::Instant::now();
    let out = rig.run_with(&["login"], "n\n", false, &[]);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "waited {:?} for the name",
        started.elapsed()
    );
    assert!(out.text.contains(messages::MEMBER_UNKNOWN), "{}", out.text);
    assert!(out.text.contains("Is that your organization?"));
}

#[test]
fn a_status_with_one_odd_part_still_names_the_member() {
    // Too many sources makes the whole status unusable, but not the name of the member.
    let rig = Rig::new();
    rig.server.configure(|s| {
        s.sources = (0..9)
            .map(|_| json!({"source": "other", "state": "active", "parserVersion": "x/v1", "fields": []}))
            .collect()
    });
    let out = rig.run_with(&["login"], "n\n", false, &[]);
    assert!(out.text.contains("Member: Jane Doe"), "{}", out.text);
}

#[test]
fn yes_in_any_case_confirms() {
    for answer in ["y\n", "Y\n", "yes\n", "YES\n", "  yes  \n"] {
        let rig = Rig::new();
        assert_eq!(
            rig.run_with(&["login"], answer, false, &[]).code,
            0,
            "{answer:?}"
        );
    }
}

#[test]
fn slow_down_adds_five_seconds_each_time() {
    let rig = Rig::new();
    rig.server.configure(|s| {
        s.script.slow_downs = 2;
        s.script.approve_at_poll = Some(3);
    });
    let out = rig.run(&["login"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(out.sleeps, [5, 10, 15]);
}

#[test]
fn a_denied_or_expired_pairing_says_so_and_saves_nothing() {
    for (edit, text) in [
        (
            (|s: &mut fake_server::State| s.script.deny = true) as fn(&mut fake_server::State),
            messages::LOGIN_DENIED,
        ),
        (|s| s.script.expire = true, messages::LOGIN_EXPIRED),
    ] {
        let rig = Rig::new();
        rig.server.configure(edit);
        let out = rig.run(&["login"]);
        assert_eq!(
            (out.code, out.text.contains(text)),
            (1, true),
            "{}",
            out.text
        );
        assert!(!rig.store().is_connected().unwrap());
        assert!(!rig.key_file(Slot::Pending), "the waiting key is removed");
    }
}

#[test]
fn a_code_nobody_approves_expires_after_its_lifetime() {
    let rig = Rig::new();
    rig.server.configure(|s| s.script.approve_at_poll = None);
    let out = rig.run(&["login"]);
    assert_eq!(out.code, 1);
    assert!(out.text.contains(messages::LOGIN_EXPIRED));
    assert_eq!(out.sleeps.len(), 120, "600 s of life at 5 s a poll");
}

#[test]
fn an_address_that_is_another_site_says_to_check_the_address() {
    for status in [200, 301, 404, 405] {
        let rig = Rig::new();
        rig.server.configure(|s| s.script.other_site = Some(status));
        let out = rig.run(&["login"]);
        assert_eq!(out.code, 1);
        assert!(
            out.text.contains("is not a SpendBranch server"),
            "{status}: {}",
            out.text
        );
        assert!(!out.text.contains("Try again later"), "{}", out.text);
    }
    let rig = Rig::new();
    rig.server.configure(|s| s.script.other_site = Some(502));
    let out = rig.run(&["login"]);
    assert!(out.text.contains("Try again later"), "{}", out.text);
}

#[test]
fn a_verification_address_on_another_domain_stops_the_login_before_any_poll() {
    let rig = Rig::new();
    rig.server
        .configure(|s| s.script.link_origin = Some("https://evil.example".into()));
    let out = rig.run(&["login"]);
    assert_eq!(out.code, 1);
    assert!(out.text.contains(messages::LOGIN_BAD_PAIRING));
    assert!(
        !out.text.contains("evil.example"),
        "the hostile address is not shown"
    );
    assert!(!rig.paths_seen().contains(&"/api/cli/v1/tokens".to_string()));
    assert!(out.opened.is_empty());
}

#[test]
fn a_server_that_keeps_failing_ends_the_polling_after_a_few_tries() {
    let rig = Rig::new();
    rig.server.configure(|s| s.script.poll_status = Some(503));
    let out = rig.run(&["login"]);
    assert_eq!(out.code, 1);
    let polls = rig
        .paths_seen()
        .iter()
        .filter(|p| p.ends_with("/tokens"))
        .count();
    assert_eq!(polls, 4, "the first try and three more");
    assert!(!rig.store().is_connected().unwrap());
}

#[test]
fn a_server_that_cannot_be_reached_is_one_clear_message() {
    let rig = Rig::new();
    let out = rig.run_with(
        &["login"],
        "y\n",
        false,
        &[("SPENDBRANCH_SERVER", "http://127.0.0.1:1")],
    );
    assert_eq!(out.code, 1);
    assert_eq!(
        out.text,
        format!("{}\n", messages::failure_message("NETWORK"))
    );
}

#[test]
fn on_a_terminal_login_shows_the_code_and_turns_until_the_approval() {
    let rig = Rig::new();
    authorize(&rig);
    std::fs::create_dir_all(rig.dir.path().join(".claude")).unwrap();
    let out = rig.run_with(&["login"], "y\n", true, &[("SPENDBRANCH_NO_BROWSER", "1")]);
    assert_eq!(out.code, 0, "{}", out.text);
    let screen = on_screen(&out.text);
    // The code in its rounded pill.
    for line in [
        "│     ╭───────────╮",
        "│     │ BCDF-GHJK │  type it on the page · expires in 10 min",
        "│     ╰───────────╯",
    ] {
        assert!(screen.iter().any(|l| l == line), "{line}\n{screen:#?}");
    }
    // The code's time counts down across both waits, a bar draining with it (still full this
    // early), then the line is gone.
    for left in ["10:00 left", "9:56 left", "9:51 left"] {
        let line = format!("Waiting     ########## for the approval · {left}");
        assert!(out.text.contains(&line), "{left}");
    }
    assert!(
        screen.iter().any(|l| l == "│   Organization: Acme Inc."),
        "{screen:#?}"
    );
    assert!(!screen.iter().any(|l| l.contains("Waiting")), "{screen:#?}");
}

#[test]
fn the_browser_opens_only_on_a_terminal_and_when_not_switched_off() {
    let link = |rig: &Rig| format!("{}/devices/pair?code=BCDF-GHJK", rig.server.base);
    let rig = Rig::new();
    assert_eq!(
        rig.run_with(&["login"], "y\n", true, &[]).opened,
        [link(&rig)]
    );
    let rig = Rig::new();
    let off = rig.run_with(&["login"], "y\n", true, &[("SPENDBRANCH_NO_BROWSER", "1")]);
    assert!(off.opened.is_empty() && rig.store().is_connected().unwrap());
    let rig = Rig::new();
    assert!(
        rig.run_with(&["login"], "y\n", false, &[])
            .opened
            .is_empty()
    );
}

#[test]
fn the_server_comes_from_the_flag_then_the_environment_and_must_be_acceptable() {
    let rig = Rig::new();
    let out = rig.run_with(
        &["login", "--server", "http://example.com"],
        "y\n",
        false,
        &[],
    );
    assert_eq!(out.code, 2);
    assert!(out.text.contains(messages::INVALID_SERVER) && out.text.contains("https://"));
    // the flag wins over the environment
    let out = rig.run_with(
        &["login", "--server", &rig.server.base],
        "y\n",
        false,
        &[("SPENDBRANCH_SERVER", "http://127.0.0.1:1")],
    );
    assert_eq!(out.code, 0, "{}", out.text);
}

#[test]
fn logging_in_again_replaces_the_device_and_keeps_the_buffer_of_the_same_organization() {
    let rig = Rig::new();
    rig.run(&["login"]);
    buffer_something(&rig);
    let again = rig.run(&["login"]);
    assert_eq!(again.code, 0, "{}", again.text);
    assert_eq!(
        rig.server.revoked_reason("dev-1").as_deref(),
        Some("replaced")
    );
    assert_eq!(
        rig.store().meta_get("device_id").unwrap().as_deref(),
        Some("dev-2")
    );
    assert!(!again.text.contains(messages::OLD_DEVICE_NOT_REVOKED));
    assert!(!again.text.contains(messages::BUFFER_DISCARDED));
    assert_eq!(
        rig.store().pending_counts().unwrap(),
        (1, 0),
        "same organization: kept"
    );
}

#[test]
fn another_organization_discards_the_buffer_compared_by_id_not_name() {
    let rig = Rig::new();
    authorize(&rig);
    rig.run(&["login"]);
    rig.run(&["enable", "codex"]);
    buffer_something(&rig);
    // a new name for the same organization is not a new organization
    rig.server
        .configure(|s| s.script.organization_name = Some("Acme Renamed".into()));
    assert!(
        !rig.run(&["login"])
            .text
            .contains(messages::BUFFER_DISCARDED)
    );
    assert_eq!(rig.store().pending_counts().unwrap(), (1, 0));
    // the send bookkeeping of the same organization stays...
    let bookkeeping = |rig: &Rig| {
        let db = rusqlite::Connection::open(rig.dir.path().join("state.db")).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO rejected VALUES('CLOCK_SKEW', 3)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO sync_state VALUES('lastError', 'NETWORK')",
            [],
        )
        .unwrap();
    };
    bookkeeping(&rig);
    rig.run(&["login"]);
    assert_eq!(rig.store().rejected_counts().unwrap().len(), 1);
    assert!(rig.store().sync_get("lastError").unwrap().is_some());
    // another id is a new organization: its counts and errors are not ours to show
    rig.server
        .configure(|s| s.script.organization_id = Some("org_2".into()));
    let out = rig.run(&["login"]);
    assert!(
        out.text.contains(messages::BUFFER_DISCARDED),
        "{}",
        out.text
    );
    let store = rig.store();
    assert_eq!(store.pending_counts().unwrap(), (0, 0));
    assert!(store.rejected_counts().unwrap().is_empty());
    assert_eq!(store.sync_get("lastError").unwrap(), None);
    assert_eq!(store.meta_get("org_id").unwrap().as_deref(), Some("org_2"));
    assert!(
        store
            .source_facts(Source::Codex)
            .unwrap()
            .enabled_since
            .is_none(),
        "the new organization has to authorize it again"
    );
    assert_eq!(
        store.source_facts(Source::Codex).unwrap().tracked_files,
        1,
        "the cursor stays"
    );
}

#[test]
fn a_login_to_another_organization_after_a_logout_still_discards_the_buffer() {
    let rig = Rig::new();
    rig.run(&["login"]);
    buffer_something(&rig);
    rig.run(&["logout"]);
    rig.server
        .configure(|s| s.script.organization_id = Some("org_9".into()));
    let out = rig.run(&["login"]);
    assert!(
        out.text.contains(messages::BUFFER_DISCARDED),
        "{}",
        out.text
    );
    assert_eq!(rig.store().pending_counts().unwrap(), (0, 0));
}

/// What the note about the time away says, before the question about the organization.
fn noted_before_the_question(text: &str) -> Option<&str> {
    let (before, _) = text.split_once("Is that your organization?")?;
    before.lines().find(|l| l.contains("Still on from before"))
}

#[test]
fn logging_in_again_says_that_what_was_done_while_logged_out_is_sent() {
    let rig = Rig::ready();
    assert_eq!(rig.run(&["login"]).code, 0);
    // Connected all along: there was no time away.
    let out = rig.run(&["login"]);
    assert_eq!(noted_before_the_question(&out.text), None, "{}", out.text);

    assert_eq!(rig.run(&["logout"]).code, 0);
    let out = rig.run_with(&["login"], "n\n", false, &[]);
    let note = noted_before_the_question(&out.text).expect("a note");
    assert!(
        note.contains("Claude Code, Codex") && note.contains("spendbranch disable <agent>"),
        "{note}"
    );

    // The way out it gives works without a connection, and the note follows it.
    let out = rig.run(&["disable", "codex"]);
    assert_eq!(out.code, 0, "{}", out.text);
    let out = rig.run_with(&["login"], "n\n", false, &[]);
    let note = noted_before_the_question(&out.text).expect("a note");
    assert!(
        note.contains("Claude Code") && !note.contains("Codex"),
        "{note}"
    );
    assert_eq!(rig.run(&["disable", "claude-code"]).code, 0);
    let out = rig.run(&["login"]);
    assert_eq!(noted_before_the_question(&out.text), None, "{}", out.text);
    // Turned on again, it starts from now.
    assert_eq!(rig.run(&["enable", "codex"]).code, 0);
    let store = rig.store();
    assert!(
        store
            .reader_state(Source::Codex)
            .unwrap()
            .skip_before
            .is_some()
    );
}

#[test]
fn another_organization_is_not_told_about_the_time_away() {
    let rig = Rig::ready();
    assert_eq!(rig.run(&["logout"]).code, 0);
    rig.server
        .configure(|s| s.script.organization_id = Some("org_2".into()));
    let out = rig.run(&["login"]);
    assert_eq!(noted_before_the_question(&out.text), None, "{}", out.text);
    assert!(out.text.contains(messages::BUFFER_DISCARDED));
}

#[test]
fn a_running_sync_holds_the_login_back_and_a_late_one_gives_up_cleanly() {
    let rig = Rig::new();
    let held = lock::try_acquire(rig.dir.path()).unwrap().unwrap();
    let out = rig.run(&["login"]);
    assert_eq!(out.code, 1);
    assert!(out.text.contains(messages::LOGIN_LOCK_BUSY));
    assert_eq!(&out.sleeps[2..], &[1u64; 59], "60 tries, a second apart");
    assert!(!rig.store().is_connected().unwrap());
    assert_eq!(
        rig.server.revoked_reason("dev-1").as_deref(),
        Some("logout")
    );
    drop(held);
    assert_eq!(
        rig.run(&["login"]).code,
        0,
        "and once it ends the login works"
    );
}

#[test]
fn status_says_what_went_wrong_and_still_shows_the_local_part() {
    let rig = Rig::new();
    rig.run(&["login"]);
    buffer_something(&rig);
    // the server revokes the device
    rig.run(&["logout"]);
    rig.server.configure(|_| {});
    // not connected any more: fresh login, then the owner revokes it behind our back
    rig.run(&["login"]);
    rig.server.configure(|s| {
        for d in s.devices.values_mut() {
            d.active = false;
        }
    });
    let out = rig.run(&["status"]);
    assert_eq!(out.code, 1);
    assert!(out.text.starts_with(&format!(
        "{}\n",
        messages::failure_message("UNAUTHENTICATED")
    )));
    assert!(
        out.text.contains("Upload         1 waiting"),
        "{}",
        out.text
    );
}

#[test]
fn a_wrong_clock_is_reported_in_minutes() {
    let rig = Rig::new();
    rig.run(&["login"]);
    rig.server.configure(|s| s.clock_offset_ms = 20 * 60 * 1000);
    let out = rig.run(&["status"]);
    assert_eq!(out.code, 1);
    assert!(
        out.text.contains("minutes behind the server's"),
        "{}",
        out.text
    );
}

#[test]
fn a_missing_key_is_one_instruction_and_logout_still_cleans_up() {
    let rig = Rig::new();
    rig.run(&["login"]);
    KeyFiles::new(rig.dir.path()).delete(Slot::Active).unwrap();
    let out = rig.run(&["status"]);
    assert_eq!(out.code, 1);
    assert!(out.text.starts_with(messages::KEY_MISSING), "{}", out.text);
    let out = rig.run(&["logout"]);
    assert_eq!(out.code, 0);
    assert!(out.text.contains(messages::LOGOUT_NOT_REVOKED));
    assert!(!rig.store().is_connected().unwrap());
}

#[test]
fn logout_without_a_reachable_server_still_deletes_the_key_and_says_what_to_do() {
    let rig = Rig::new();
    rig.run(&["login"]);
    // the server moved: the saved address no longer answers
    rig.store()
        .meta_set("server", "http://127.0.0.1:1")
        .unwrap();
    let out = rig.run(&["logout"]);
    assert_eq!(out.code, 0);
    assert!(
        out.text.contains(messages::LOGOUT_NOT_REVOKED),
        "{}",
        out.text
    );
    assert!(!rig.key_file(Slot::Active));
    assert!(!rig.store().is_connected().unwrap());
}

#[test]
fn logout_of_a_device_the_server_already_revoked_says_so() {
    let rig = Rig::new();
    rig.run(&["login"]);
    rig.server.configure(|s| {
        for d in s.devices.values_mut() {
            d.active = false;
        }
    });
    let out = rig.run(&["logout"]);
    assert!(
        out.text.contains(messages::LOGOUT_ALREADY_REVOKED),
        "{}",
        out.text
    );
    assert!(!rig.key_file(Slot::Active));
}

#[test]
fn enable_checks_the_authorized_fields_exactly_and_keeps_its_start_date() {
    let rig = Rig::new();
    authorize(&rig);
    rig.run(&["login"]);
    let out = rig.run(&["enable", "claude-code"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains("Fields read from Claude Code sessions:"));
    assert!(out.text.contains("  message.usage.input_tokens"));
    let since = rig
        .store()
        .source_facts(Source::ClaudeCode)
        .unwrap()
        .enabled_since;
    assert!(since.is_some());
    // again, with the other spelling: nothing moves
    assert_eq!(rig.run(&["enable", "claude_code"]).code, 0);
    assert_eq!(
        rig.store()
            .source_facts(Source::ClaudeCode)
            .unwrap()
            .enabled_since,
        since
    );
}

#[test]
fn enable_refuses_what_the_company_did_not_authorize_in_the_same_form() {
    let rig = Rig::new();
    authorize(&rig);
    rig.run(&["login"]);
    let agent = "Claude Code";
    let mut fields: Vec<&str> = claude_code::FIELDS.to_vec();
    let one_more: Vec<&str> = [claude_code::FIELDS.to_vec(), vec!["message.content"]].concat();
    let cases: Vec<(&str, Vec<Value>, String)> = vec![
        ("absent", vec![], messages::not_authorized(agent)),
        (
            "expired",
            vec![
                json!({"source": "claude_code", "state": "expired", "parserVersion": claude_code::PARSER,
                "fields": &claude_code::FIELDS[..], "windowStart": null}),
            ],
            messages::not_authorized(agent),
        ),
        (
            "an unknown state is not active",
            vec![
                json!({"source": "claude_code", "state": "pending", "parserVersion": claude_code::PARSER,
                "fields": &claude_code::FIELDS[..], "windowStart": null}),
            ],
            messages::not_authorized(agent),
        ),
        (
            "a field fewer",
            vec![
                json!({"source": "claude_code", "state": "active", "parserVersion": claude_code::PARSER,
                "fields": &claude_code::FIELDS[1..], "windowStart": null}),
            ],
            messages::different_fields(agent),
        ),
        (
            "a field more",
            vec![
                json!({"source": "claude_code", "state": "active", "parserVersion": claude_code::PARSER,
                "fields": one_more, "windowStart": null}),
            ],
            messages::different_fields(agent),
        ),
        (
            "another order",
            vec![{
                fields.swap(0, 1);
                json!({"source": "claude_code", "state": "active", "parserVersion": claude_code::PARSER,
                    "fields": fields, "windowStart": null})
            }],
            messages::different_fields(agent),
        ),
        (
            "another parser version",
            vec![
                json!({"source": "claude_code", "state": "active", "parserVersion": "claude-code/v2",
                "fields": &claude_code::FIELDS[..], "windowStart": null}),
            ],
            messages::different_fields(agent),
        ),
    ];
    for (name, sources, text) in cases {
        rig.server.configure(|s| s.sources = sources);
        let out = rig.run(&["enable", "claude-code"]);
        assert_eq!(out.code, 1, "{name}: {}", out.text);
        assert_eq!(out.text, format!("{text}\n"), "{name}");
        assert!(
            rig.store()
                .source_facts(Source::ClaudeCode)
                .unwrap()
                .enabled_since
                .is_none(),
            "{name}: nothing was turned on"
        );
    }
}

#[test]
fn disable_turns_collection_off_and_keeps_the_reading_position() {
    let rig = Rig::new();
    authorize(&rig);
    rig.run(&["login"]);
    rig.run(&["enable", "codex"]);
    buffer_something(&rig);
    let out = rig.run(&["disable", "codex"]);
    assert_eq!(
        (out.code, out.text.as_str()),
        (0, format!("{}\n", messages::DISABLED).as_str())
    );
    let facts = rig.store().source_facts(Source::Codex).unwrap();
    assert!(facts.enabled_since.is_none());
    assert_eq!(facts.tracked_files, 1, "the cursor is still there");
    // turning it on again starts a new window, not a new reading
    assert_eq!(rig.run(&["enable", "codex"]).code, 0);
    assert_eq!(
        rig.store()
            .source_facts(Source::Codex)
            .unwrap()
            .tracked_files,
        1
    );
}

#[test]
fn status_warns_about_a_source_that_is_on_here_but_not_authorized() {
    let rig = Rig::new();
    authorize(&rig);
    rig.run(&["login"]);
    rig.run(&["enable", "claude-code"]);
    rig.server.configure(|s| s.sources.clear());
    let out = rig.run(&["status"]);
    assert!(
        out.text
            .contains("[!] Claude Code is on here but the company has not authorized it"),
        "{}",
        out.text
    );
    let way_out = "run `spendbranch disable claude-code`";
    assert!(out.text.contains(way_out), "{}", out.text);
}

#[test]
fn status_says_when_an_agent_that_is_on_was_authorized_for_something_else() {
    let rig = Rig::new();
    authorize(&rig);
    rig.run(&["login"]);
    rig.run(&["enable", "claude-code"]);
    // Both lists change; Codex is off here.
    rig.server.configure(|s| {
        for source in &mut s.sources {
            source["fields"].as_array_mut().unwrap().pop();
        }
    });
    let why = messages::different_fields("Claude Code");
    let out = rig.run(&["status"]);
    assert_eq!(out.code, 0, "{}", out.text);
    for line in [
        "Claude Code    [ok] reading  [!] no hook   [x] not authorized",
        "Codex          [-] off       [!] no hook   [ok] authorized",
        &format!("[!] {why}"),
    ] {
        assert!(out.text.contains(line), "missing `{line}` in\n{}", out.text);
    }
    assert!(!out.text.contains("is on here but"), "{}", out.text);
    assert!(
        !out.text.contains(&messages::different_fields("Codex")),
        "{}",
        out.text
    );

    // No longer active as well: that word stays, and the sentence says what to ask for.
    rig.server.configure(|s| {
        for source in &mut s.sources {
            source["state"] = json!("expired");
            source["windowStart"] = json!(null);
        }
    });
    let out = rig.run(&["status"]);
    assert!(out.text.contains("[!] expired"), "{}", out.text);
    assert!(out.text.contains(&why), "{}", out.text);
}

#[test]
fn status_does_not_send_to_sync_for_an_agent_it_cannot_read() {
    let rig = Rig::ready(); // both on
    let told = || {
        let text = rig.run(&["status"]).text;
        ["Claude Code", "Codex"]
            .map(|agent| text.contains(&format!("{agent} was last read more than 24 hours ago")))
    };
    let expire = || {
        rig.server.configure(|s| {
            for source in &mut s.sources {
                source["state"] = json!("expired");
                source["windowStart"] = json!(null);
            }
        });
    };
    assert_eq!(told(), [false, false], "not read yet is not late");
    let late = spendbranch::contract::Iso::from_millis(rig::now_ms() - 25 * 3_600_000).unwrap();
    for source in [Source::ClaudeCode, Source::Codex] {
        let outcome = spendbranch::sources::outcome::ReadOutcome::empty(source, late);
        rig.store()
            .commit_read(&outcome, Default::default())
            .unwrap();
    }
    assert_eq!(told(), [true, true]);
    rig.server.configure(|s| {
        s.sources[0]["parserVersion"] = json!("claude-code/v2");
    });
    assert_eq!(told(), [false, true]);
    // No longer active as well: still not read.
    expire();
    assert_eq!(told(), [false, true]);
    // Expired with the current list: it is read into the buffer, so the warning stays.
    authorize(&rig);
    expire();
    assert_eq!(told(), [true, true]);
}

#[test]
fn status_never_prints_text_the_server_could_use_to_attack_the_terminal() {
    let rig = Rig::new();
    rig.run(&["login"]);
    rig.server
        .configure(|s| s.organization_name = "Acme\u{1b}[2J".into());
    let out = rig.run(&["status"]);
    assert_eq!(out.code, 1);
    assert!(out.text.starts_with(messages::BAD_STATUS), "{}", out.text);
    assert!(!out.text.contains('\u{1b}'));
}

#[test]
fn status_warns_when_the_servers_fingerprint_is_not_this_devices_key() {
    let rig = Rig::new();
    rig.run(&["login"]);
    rig.server
        .configure(|s| s.script.fingerprint = Some("0000-1111-2222-3333".into()));
    let out = rig.run(&["status"]);
    assert_eq!(out.code, 0, "the call itself worked");
    assert!(
        out.text.contains("[!] This device's key is "),
        "{}",
        out.text
    );
    assert!(out.text.contains("0000-1111-2222-3333"));
}

#[test]
fn status_warns_in_the_last_week_of_a_device_and_not_before() {
    let rig = Rig::new();
    rig.run(&["login"]);
    let in_days = |days: u64| {
        let at = std::time::SystemTime::now() + std::time::Duration::from_secs(days * 86_400);
        Iso::from_millis(
            at.duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as i64,
        )
        .unwrap()
        .to_string()
    };
    for (days, warns) in [(3, true), (6, true), (9, false), (80, false)] {
        rig.server
            .configure(|s| s.script.device_expires_at = Some(in_days(days)));
        let out = rig.run(&["status"]);
        assert_eq!(
            out.text.contains("expires soon"),
            warns,
            "{days} days left:\n{}",
            out.text
        );
    }
}

#[test]
fn a_status_answer_with_a_malformed_fingerprint_is_refused() {
    for bad in [
        "",
        "5647-5aa7-5463",
        "5647-5AA7-5463-474C",
        "5647-5aa7-5463-474g",
        "56475aa754634740000",
    ] {
        let rig = Rig::new();
        rig.run(&["login"]);
        rig.server
            .configure(|s| s.script.fingerprint = Some(bad.into()));
        let out = rig.run(&["status"]);
        assert!(
            out.text.starts_with(messages::BAD_STATUS),
            "{bad:?}: {}",
            out.text
        );
    }
}

#[test]
fn an_approval_the_browser_refused_for_lack_of_authorization_ends_as_an_expired_code_with_a_hint() {
    let rig = Rig::new();
    rig.server.configure(|s| s.script.refuse_approval = true);
    let out = rig.run(&["login"]);
    assert_eq!(out.code, 1);
    assert!(
        out.text.contains("may not have authorized collection yet"),
        "{}",
        out.text
    );
    assert_eq!(out.sleeps.len(), 120, "it kept polling until the code died");
    assert!(!rig.store().is_connected().unwrap());
}

#[cfg(windows)]
#[test]
fn on_windows_login_refuses_a_key_file_outside_the_profile_before_asking_the_server() {
    let rig = Rig::new();
    let elsewhere = tempfile::tempdir().unwrap();
    let data = elsewhere.path().join("spendbranch");
    let out = rig.run_with(
        &["login"],
        "y\n",
        false,
        &[("SPENDBRANCH_HOME", data.to_str().unwrap())],
    );
    assert_ne!(out.code, 0, "{}", out.text);
    assert!(
        out.text.contains("outside your user profile"),
        "{}",
        out.text
    );
    assert!(rig.paths_seen().is_empty(), "no device code was asked for");
    assert!(
        std::fs::read_dir(&data)
            .map(|d| d
                .flatten()
                .all(|e| !e.file_name().to_string_lossy().starts_with("device.key")))
            .unwrap_or(true),
        "no key file"
    );
    // Inside the profile, the file store works as before.
    authorize(&rig);
    assert_eq!(rig.run(&["login"]).code, 0);
    assert!(
        KeyFiles::new(rig.dir.path())
            .load(Slot::Active)
            .unwrap()
            .is_some()
    );
}

#[cfg(windows)]
#[test]
fn on_windows_a_chosen_data_folder_outside_the_profile_is_never_created() {
    let rig = Rig::new();
    let elsewhere = tempfile::tempdir().unwrap();
    let data = elsewhere.path().join("spendbranch");
    let env = [("SPENDBRANCH_HOME", data.to_str().unwrap())];
    for command in [&["setup"][..], &["login"], &["sync"], &["status"]] {
        let out = rig.run_with(command, "y\n", false, &env);
        assert_ne!(out.code, 0, "{command:?}: {}", out.text);
        assert!(
            out.text.contains("outside your user profile"),
            "{command:?}: {}",
            out.text
        );
        assert!(!data.exists(), "{command:?}");
    }
    assert!(rig.paths_seen().is_empty());
}

/// The data folder of a rig that logged in, now seen from a profile it is not inside.
#[cfg(windows)]
fn as_another_profile(profile: &std::path::Path) -> [(&'static str, &str); 1] {
    [("USERPROFILE", profile.to_str().unwrap())]
}

#[cfg(windows)]
#[test]
fn on_windows_a_key_file_already_outside_the_profile_stops_sync_and_status_before_the_server() {
    let rig = Rig::ready();
    let other = tempfile::tempdir().unwrap();
    let env = as_another_profile(other.path());
    let asked = rig.paths_seen().len();
    for command in [&["sync"][..], &["status"], &["relay"]] {
        let out = rig.run_with(command, "", false, &env);
        assert_ne!(out.code, 0, "{command:?}: {}", out.text);
        assert!(
            out.text.contains("outside your user profile")
                && out.text.contains("SPENDBRANCH_HOME")
                && out.text.contains("spendbranch setup"),
            "{command:?}: {}",
            out.text
        );
    }
    assert_eq!(rig.paths_seen().len(), asked, "nothing was sent");
    assert!(rig.key_file(Slot::Active), "the file is left in place");
    // Inside the profile it works as before.
    assert_eq!(rig.run(&["status"]).code, 0);
    assert!(rig.paths_seen().len() > asked);
}

#[cfg(windows)]
#[test]
fn on_windows_logout_with_a_key_outside_the_profile_skips_the_revoke_and_clears_what_is_local() {
    let rig = Rig::ready();
    let other = tempfile::tempdir().unwrap();
    let out = rig.run_with(&["logout"], "", false, &as_another_profile(other.path()));
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.contains(messages::LOGOUT_NOT_REVOKED),
        "{}",
        out.text
    );
    assert!(
        out.text.contains("outside your user profile"),
        "it says why: {}",
        out.text
    );
    assert!(
        !rig.paths_seen().iter().any(|p| p.ends_with("/logout")),
        "the key was not used to sign a revoke"
    );
    assert!(!rig.store().is_connected().unwrap());
    assert!(!rig.key_file(Slot::Active), "logout deletes the local key");
}

#[test]
fn turned_on_for_another_organization_an_agent_starts_from_that_moment() {
    let rig = Rig::new();
    authorize(&rig);
    rig.run(&["login"]);
    rig.run(&["enable", "codex"]);
    rig.server
        .configure(|s| s.script.organization_id = Some("org_2".into()));
    rig.run(&["login"]);
    let before = rig::now_ms();
    assert_eq!(rig.run(&["enable", "codex"]).code, 0);
    let store = rig.store();
    let from = store.reader_state(Source::Codex).unwrap().skip_before;
    assert!(
        from.is_some_and(|at| at.millis() >= before),
        "what was done for the one before is not for this one: {from:?}"
    );
}

#[test]
fn a_logout_takes_the_relay_endpoint_and_every_copy_of_the_key_with_it() {
    let rig = Rig::new();
    authorize(&rig);
    rig.run(&["login"]);
    assert_eq!(rig.run(&["enable", "claude-code"]).code, 0);
    assert_eq!(rig.run(&["otel", "claude-code"]).code, 0);
    let file = |name: &str| rig.dir.path().join(name);
    assert!(file("otel-claude_code.env").exists());
    // What a login that was killed leaves behind.
    let left = ["device.key.pending", "device.key.active.77.tmp"];
    for name in left {
        std::fs::write(file(name), "x").unwrap();
    }
    let out = rig.run(&["logout"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains(messages::LOGOUT_LOCAL_DELETED));
    for key in ["relay_token", "relay_port"] {
        assert_eq!(rig.store().meta_get(key).unwrap(), None, "{key}");
    }
    assert!(!file("otel-claude_code.env").exists());
    assert!(left.iter().all(|name| !file(name).exists()));
    // Also when there is no connection any more.
    std::fs::write(file(left[0]), "x").unwrap();
    assert!(
        rig.run(&["logout"])
            .text
            .contains(messages::ALREADY_DISCONNECTED)
    );
    assert!(!file(left[0]).exists());
}

#[test]
fn a_login_without_the_keychain_does_not_forget_the_key_left_in_it() {
    let rig = Rig::new();
    authorize(&rig);
    assert_eq!(rig.run(&["login"]).code, 0);
    // That login was made with a keychain; this one has none.
    rig.store().meta_set("key_in", "keychain").unwrap();
    assert_eq!(rig.run(&["login"]).code, 0);
    let out = rig.run(&["logout"]);
    assert!(
        out.text.contains(messages::KEY_LEFT_IN_KEYCHAIN),
        "{}",
        out.text
    );
}

#[test]
fn a_keychain_that_does_not_open_is_not_taken_for_a_missing_key() {
    let rig = Rig::new();
    rig.run(&["login"]);
    KeyFiles::new(rig.dir.path()).delete(Slot::Active).unwrap();
    rig.store().meta_set("key_in", "keychain").unwrap();
    let out = rig.run(&["status"]);
    assert_eq!(out.code, 1);
    assert!(
        out.text.starts_with(messages::KEYCHAIN_CLOSED),
        "{}",
        out.text
    );
}

#[test]
fn a_key_in_a_keychain_that_cannot_be_opened_is_not_said_to_be_deleted() {
    let rig = Rig::new();
    rig.run(&["login"]);
    // The login was made with a keychain; now there is none, and the file is used instead.
    rig.store().meta_set("key_in", "keychain").unwrap();
    for _ in 0..2 {
        let out = rig.run(&["logout"]);
        assert!(
            out.text.contains(messages::KEY_LEFT_IN_KEYCHAIN),
            "{}",
            out.text
        );
        assert_eq!(out.code, 1, "a key left behind is not a success");
        assert!(!out.text.contains(messages::LOGOUT_LOCAL_DELETED));
    }
}

/// The owner can only authorize what the server reads now: an old program is the usual reason.
#[test]
fn another_field_list_sends_the_person_to_update_first() {
    let said = messages::different_fields("Codex");
    let (update, owner) = (said.find("spendbranch update"), said.find("owner"));
    assert!(update.is_some() && update < owner, "{said}");
    assert!(messages::failure_message("FIELDS_NOT_AUTHORIZED").contains("spendbranch update"));
}

#[test]
fn a_server_the_person_said_no_to_is_not_the_next_default() {
    let rig = Rig::new();
    let out = rig.run_with(&["login"], "n\n", false, &[]);
    assert_eq!(out.code, 1, "{}", out.text);
    assert_eq!(rig.store().meta_get("last_server").unwrap(), None);
}

#[test]
fn a_lone_enter_is_asked_again_on_a_narrow_terminal_too() {
    // Taken as no, it would revoke the device that was just approved.
    let rig = Rig::new();
    rig.columns.set(Some(60));
    let env = [("SPENDBRANCH_NO_BROWSER", "1")];
    let out = rig.run_with(&["login"], "\ny\n", true, &env);
    assert!(rig.store().is_connected().unwrap(), "{}", out.text);
}

#[test]
fn a_device_the_server_could_not_take_back_is_named_to_the_person() {
    let refused = |script: fn(&mut crate::fake_server::State)| {
        let rig = Rig::new();
        rig.server.configure(script);
        rig.run_with(&["login"], "n\n", false, &[]).text
    };
    let said = refused(|s| s.logout_down = true);
    assert!(said.contains(messages::NEW_DEVICE_NOT_REVOKED), "{said}");
    let said = refused(|_| ());
    assert!(!said.contains(messages::NEW_DEVICE_NOT_REVOKED), "{said}");
}
