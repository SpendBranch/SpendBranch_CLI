//! The check-in at the end of a `sync` that left nothing to send: when it goes, what it
//! carries, and what its answer does.
use crate::rig;

use rig::{Rig, authorize, now_ms, observation, on_screen};
use serde_json::json;
use spendbranch::cli::messages;
use spendbranch::contract::Iso;
use std::{collections::VecDeque, fs};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const PATH: &str = "/api/cli/v1/checkin";
const ACCEPTED: &str = "lastCheckinAt";
const TRIED: &str = "lastCheckinTryAt";

fn at_now() -> String {
    Iso::from_millis(now_ms() - HOUR).unwrap().to_string()
}

fn event(id: &str) -> spendbranch::contract::UsageObservation {
    observation("codex", "s1", id, &at_now())
}

fn checkins(rig: &Rig) -> usize {
    rig.paths_seen().iter().filter(|p| *p == PATH).count()
}

/// As if `ago` had passed since the last check-in, accepted or not.
fn age(rig: &Rig, ago: i64) {
    let store = rig.store();
    for key in [ACCEPTED, TRIED] {
        if store.sync_get(key).unwrap().is_some() {
            let then = Iso::from_millis(now_ms() - ago).unwrap().to_string();
            store.sync_set(key, &then).unwrap();
        }
    }
}

fn fail(rig: &Rig, status: u16, code: &str) {
    rig.server
        .configure(|s| s.checkin.fail_next = VecDeque::from(vec![(status, code.into())]));
}

fn revoke_all(rig: &Rig, active: bool) {
    rig.server.configure(|s| {
        for d in s.devices.values_mut() {
            d.active = active;
        }
    });
}

#[test]
fn a_sync_with_nothing_to_send_checks_in_with_a_signed_empty_object() {
    let rig = Rig::ready();
    let before = rig.paths_seen().len();
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.ends_with("Nothing new to upload.\n"),
        "{}",
        out.text
    );
    assert!(!out.text.to_lowercase().contains("check"), "{}", out.text);
    let sent = rig.server.seen().split_off(before);
    assert_eq!(sent.len(), 1, "the check-in and nothing else");
    assert_eq!(
        (sent[0].method.as_str(), sent[0].path.as_str()),
        ("POST", PATH)
    );
    assert_eq!(sent[0].body, b"{}", "no usage data, path, folder or name");
    assert_eq!(sent[0].headers["content-type"], "application/json");
    // The server checked the signature before it counted it.
    assert_eq!(rig.server.state.lock().unwrap().checkin.accepted, ["dev-1"]);
    let at = Iso::parse(&rig.sync_state(ACCEPTED).expect("kept")).unwrap();
    assert!((now_ms() - at.millis()).abs() < MINUTE);
}

#[test]
fn an_accepted_check_in_is_not_repeated_for_three_hours() {
    let rig = Rig::ready();
    rig.run(&["sync"]);
    for ago in [0, HOUR, 3 * HOUR - MINUTE] {
        age(&rig, ago);
        rig.run(&["sync"]);
        assert_eq!(checkins(&rig), 1, "{ago} ms after");
    }
    age(&rig, 3 * HOUR + MINUTE);
    rig.run(&["sync"]);
    assert_eq!(checkins(&rig), 2);
}

#[test]
fn a_time_saved_under_a_clock_that_ran_ahead_does_not_hold_the_check_in_back() {
    let rig = Rig::ready();
    rig.run(&["sync"]);
    age(&rig, -24 * HOUR);
    rig.run(&["sync"]);
    assert_eq!(checkins(&rig), 2);
}

#[test]
fn the_check_in_follows_the_upload_that_empties_the_buffer() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), vec![event("e1")]);
    let before = rig.paths_seen().len();
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.ends_with("Uploaded 1 usage events.\n"),
        "{}",
        out.text
    );
    assert_eq!(
        rig.paths_seen()[before..],
        ["/api/cli/v1/status", "/api/ingest/v1/events", PATH]
    );
}

#[test]
fn a_run_that_uploaded_checks_in_at_once_however_recent_the_last_one_is() {
    let rig = Rig::ready();
    let upload = |id: &str| {
        rig.buffer(now_ms(), vec![event(id)]);
        let out = rig.run(&["sync"]);
        assert_eq!(out.code, 0, "{}", out.text);
        assert!(
            out.text.ends_with(
                "Uploaded 1 usage events.
"
            ),
            "{}",
            out.text
        );
    };
    rig.run(&["sync"]);
    upload("after-an-accepted-one");
    assert_eq!(checkins(&rig), 2);
    rig.run(&["sync"]);
    assert_eq!(checkins(&rig), 2, "nothing uploaded: the three hours hold");

    // One that failed holds the next run back only while there is nothing new.
    fail(&rig, 404, "NOT_FOUND");
    upload("refused");
    assert_eq!(checkins(&rig), 3);
    rig.run(&["sync"]);
    assert_eq!(checkins(&rig), 3, "the failed try counts");
    upload("after-a-failed-one");
    assert_eq!(checkins(&rig), 4);
}

#[test]
fn an_upload_that_leaves_something_or_follows_a_failed_read_does_not_check_in() {
    // One event goes, one is put back for the next run.
    let rig = Rig::ready();
    rig.run(&["sync"]);
    rig.buffer(now_ms(), vec![event("fine"), event("early")]);
    rig.server
        .configure(|s| drop(s.ingest.reject.insert("early".into(), "CLOCK_SKEW".into())));
    let out = rig.run(&["sync"]);
    assert!(
        out.text.contains("Uploaded 1 usage events."),
        "{}",
        out.text
    );
    assert_eq!(checkins(&rig), 1);

    // Everything buffered goes, but a session file could not be opened.
    let rig = Rig::ready();
    rig.run(&["sync"]);
    let path = rig
        .dir
        .path()
        .join(".codex/archived_sessions/rollout-broken.jsonl.zst");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "not zstd").unwrap();
    rig.buffer(now_ms(), vec![event("e1")]);
    let out = rig.run(&["sync"]);
    assert!(
        out.text.contains("Uploaded 1 usage events."),
        "{}",
        out.text
    );
    assert_eq!(rig.buffered(), 0);
    assert_eq!(checkins(&rig), 1);
}

#[test]
fn items_the_company_has_not_authorized_do_not_hold_the_check_in_back() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), vec![event("held")]);
    rig.server
        .configure(|s| s.sources.retain(|x| x["source"] != "codex"));
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(rig.buffered(), 1);
    assert_eq!(checkins(&rig), 1);
}

#[test]
fn something_still_to_send_means_no_check_in() {
    // Put back by the server for the next run.
    let rig = Rig::ready();
    rig.buffer(now_ms(), vec![event("early")]);
    rig.server
        .configure(|s| drop(s.ingest.reject.insert("early".into(), "CLOCK_SKEW".into())));
    assert_eq!(rig.run(&["sync"]).code, 0);
    assert_eq!(rig.buffered(), 1);
    assert_eq!(checkins(&rig), 0);

    // A send the server refused: the run stops.
    for (status, code) in [(401, "UNAUTHENTICATED"), (402, "PLAN_REQUIRED")] {
        let rig = Rig::ready();
        rig.buffer(now_ms(), vec![event("e1")]);
        rig.server
            .configure(|s| s.ingest.fail_next = VecDeque::from(vec![(status, code.into(), None)]));
        assert_eq!(rig.run(&["sync"]).code, 1, "{code}");
        assert_eq!(checkins(&rig), 0, "{code}");
    }
}

#[test]
fn a_deferred_upload_means_no_check_in() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), vec![event("e1")]);
    rig.server.configure(|s| {
        s.ingest.fail_next = VecDeque::from(vec![(429, "RATE_LIMITED".into(), Some(3600))]);
    });
    assert_eq!(rig.run(&["sync"]).code, 1);
    let out = rig.run(&["sync"]);
    assert!(out.text.contains("Upload deferred until"), "{}", out.text);
    assert_eq!(checkins(&rig), 0);

    // Even with nothing buffered: the server asked to be left alone.
    let rig = Rig::ready();
    let later = Iso::from_millis(now_ms() + HOUR).unwrap().to_string();
    rig.store().sync_set("nextAttemptAt", &later).unwrap();
    assert_eq!(rig.run(&["sync"]).code, 0);
    assert_eq!(checkins(&rig), 0);
}

#[test]
fn a_run_that_could_not_read_a_session_file_does_not_check_in() {
    // An archive that cannot be opened, and a transcript in a format nobody knows.
    for (file, text) in [
        (
            ".codex/archived_sessions/rollout-broken.jsonl.zst",
            "not zstd".to_owned(),
        ),
        (".claude/projects/p/odd.jsonl", "not json\n".repeat(20)),
    ] {
        let rig = Rig::ready();
        let path = rig.dir.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        let out = rig.run(&["sync"]);
        assert_eq!(out.code, 0, "{file}: {}", out.text);
        let (items, coverage) = rig.store().pending_counts().unwrap();
        assert_eq!((items, coverage), (0, 0), "{file}: the gap was sent");
        assert!(
            !rig.server.state.lock().unwrap().stored_coverage.is_empty(),
            "{file}"
        );
        assert_eq!(checkins(&rig), 0, "{file}");
        // The file did not change, so it is not read again: the next run did not fail.
        rig.run(&["sync"]);
        assert_eq!(checkins(&rig), 1, "{file}");
    }
}

#[test]
fn a_read_the_buffer_had_no_room_for_does_not_check_in() {
    let rig = Rig::ready();
    let path = rig
        .dir
        .path()
        .join(".codex/sessions/2026/11/12/rollout-a.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, include_str!("fixtures/codex/basic/input.jsonl")).unwrap();
    let db = rusqlite::Connection::open(rig.dir.path().join("state.db")).unwrap();
    db.execute("UPDATE spool_size SET items = 100000", [])
        .unwrap();
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.contains("the local buffer is full"),
        "{}",
        out.text
    );
    assert_eq!(rig.store().pending_counts().unwrap(), (0, 0));
    assert_eq!(checkins(&rig), 0);
}

#[test]
fn a_check_in_that_fails_changes_nothing_and_waits_three_hours_to_try_again() {
    for (status, code) in [
        (404, "NOT_FOUND"),
        (401, "CLOCK_SKEW"),
        (402, "PLAN_REQUIRED"),
        (429, "RATE_LIMITED"),
        (503, "UNAVAILABLE"),
        // Not the `204` of the contract.
        (200, "WHAT"),
    ] {
        let rig = Rig::ready();
        fail(&rig, status, code);
        let out = rig.run(&["sync"]);
        assert_eq!(out.code, 0, "{status} {code}: {}", out.text);
        assert!(
            out.text.ends_with("Nothing new to upload.\n"),
            "{status} {code}: {}",
            out.text
        );
        assert!(
            !out.text.contains("server"),
            "{status} {code}: {}",
            out.text
        );
        assert!(out.sleeps.is_empty(), "{status} {code}: one try");
        assert_eq!(checkins(&rig), 1, "{status} {code}");
        for key in [ACCEPTED, "nextAttemptAt", "failures", "lastError"] {
            assert_eq!(rig.sync_state(key), None, "{status} {code}: {key}");
        }
        assert!(rig.sync_state("lastSyncAt").is_some(), "{status} {code}");

        age(&rig, 3 * HOUR - MINUTE);
        rig.run(&["sync"]);
        assert_eq!(checkins(&rig), 1, "{status} {code}: not yet");
        age(&rig, 3 * HOUR + MINUTE);
        rig.run(&["sync"]);
        assert_eq!(checkins(&rig), 2, "{status} {code}");
        assert!(rig.sync_state(ACCEPTED).is_some(), "{status} {code}");
    }
}

#[test]
fn an_old_accepted_check_in_does_not_let_a_failing_one_repeat_every_run() {
    let rig = Rig::ready();
    rig.run(&["sync"]);
    age(&rig, 4 * HOUR);
    let accepted = rig.sync_state(ACCEPTED);
    fail(&rig, 404, "NOT_FOUND");
    rig.run(&["sync"]);
    rig.run(&["sync"]);
    assert_eq!(checkins(&rig), 2);
    assert_eq!(
        rig.sync_state(ACCEPTED),
        accepted,
        "only a 204 moves the accepted time"
    );
}

#[test]
fn a_server_that_cannot_be_reached_does_not_fail_the_sync() {
    let rig = Rig::ready();
    // A port nothing listens on.
    rig.store()
        .meta_set("server", &format!("http://127.0.0.1:{}", rig::free_port()))
        .unwrap();
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.ends_with("Nothing new to upload.\n"),
        "{}",
        out.text
    );
    assert!(rig.sync_state(TRIED).is_some());
    assert_eq!(rig.sync_state(ACCEPTED), None);
}

#[test]
fn a_revoked_device_is_told_as_when_the_status_says_it() {
    let rig = Rig::ready();
    revoke_all(&rig, false);
    rig.store().sync_set("grantsView", "{}").unwrap();
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(
        out.text
            .contains(&messages::failure_message("UNAUTHENTICATED")),
        "{}",
        out.text
    );
    assert_eq!(
        rig.sync_state("lastError").as_deref(),
        Some("UNAUTHENTICATED")
    );
    assert_eq!(rig.sync_state("grantsView"), None);
    assert_eq!(rig.sync_state("lastSyncAt"), None);
    assert_eq!(rig.sync_state(ACCEPTED), None);

    // Access given back: the check-in that goes through clears what `status` was saying.
    revoke_all(&rig, true);
    age(&rig, 3 * HOUR + MINUTE);
    assert_eq!(rig.run(&["sync"]).code, 0);
    assert_eq!(rig.sync_state("lastError"), None);
}

#[test]
fn a_revocation_after_an_upload_still_says_what_was_uploaded() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), vec![event("e1")]);
    fail(&rig, 401, "UNAUTHENTICATED");
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 1, "{}", out.text);
    let uploaded = out.text.find("Uploaded 1 usage events.");
    let revoked = out.text.find(&messages::failure_message("UNAUTHENTICATED"));
    assert!(uploaded.is_some() && uploaded < revoked, "{}", out.text);
}

#[test]
fn on_a_terminal_the_check_in_leaves_no_line_behind() {
    let rig = Rig::ready();
    let out = rig.run_with(&["sync"], "", true, &[]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(
        on_screen(&out.text).last().map(String::as_str),
        Some("[ok] Upload      nothing new")
    );
    assert_eq!(checkins(&rig), 1);

    let rig = Rig::ready();
    revoke_all(&rig, false);
    let out = rig.run_with(&["sync"], "", true, &[]);
    assert_eq!(out.code, 1, "{}", out.text);
    let screen = on_screen(&out.text);
    assert_eq!(screen[2], "[x] Upload      stopped", "{screen:#?}");
}

#[test]
fn signing_out_or_pairing_again_forgets_when_the_last_check_in_was() {
    let rig = Rig::ready();
    rig.run(&["sync"]);
    fail(&rig, 404, "NOT_FOUND");
    age(&rig, 4 * HOUR);
    rig.run(&["sync"]);
    assert!(rig.sync_state(ACCEPTED).is_some() && rig.sync_state(TRIED).is_some());
    assert_eq!(rig.run(&["logout"]).code, 0);
    assert_eq!(
        (rig.sync_state(ACCEPTED), rig.sync_state(TRIED)),
        (None, None)
    );

    authorize(&rig);
    assert_eq!(rig.run(&["login"]).code, 0);
    rig.run(&["sync"]);
    assert_eq!(checkins(&rig), 3, "the new device says so at once");

    // Pairing again over a working connection makes a new device too.
    assert_eq!(rig.run(&["login"]).code, 0);
    assert_eq!(
        (rig.sync_state(ACCEPTED), rig.sync_state(TRIED)),
        (None, None)
    );
    rig.run(&["sync"]);
    assert_eq!(checkins(&rig), 4);
    let accepted = rig.server.state.lock().unwrap().checkin.accepted.clone();
    assert_eq!(accepted, ["dev-1", "dev-2", "dev-3"]);
}

#[test]
fn the_check_in_says_nothing_about_this_machine() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), vec![event("e1")]);
    rig.run(&["sync"]);
    let sent = rig
        .server
        .seen()
        .into_iter()
        .find(|r| r.path == PATH)
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&sent.body).unwrap(),
        json!({})
    );
    let mut names: Vec<&str> = sent.headers.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "accept",
            "content-length",
            "content-type",
            "host",
            "user-agent",
            "x-sb-device",
            "x-sb-nonce",
            "x-sb-signature",
            "x-sb-timestamp",
        ]
    );
}
