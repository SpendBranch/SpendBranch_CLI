//! `sync` when the server is away, strict or unhappy: nothing is lost and nothing blocks the rest.
use crate::rig;
use crate::uploads::{DAY, HOUR, at_now, coverage, events, log_out, sizes};

use rig::{Rig, now_ms, observation, on_screen};
use serde_json::json;
use spendbranch::cli::messages;
use spendbranch::contract::Iso;
use std::collections::VecDeque;

#[test]
fn a_batch_the_server_finds_too_big_is_halved_until_it_fits_and_the_next_starts_full() {
    use spendbranch::sync::{self, Item};
    let rig = Rig::ready();
    // a limit that fits 15 observations but not 20, worked out from the real batch size
    let size = |n: usize| {
        let items: Vec<Item> = events(n)
            .into_iter()
            .enumerate()
            .map(|(i, observation)| Item::new(i as i64, 0, String::new(), observation))
            .collect();
        sync::pack(uuid::Uuid::new_v4(), &items, &[], 500)
            .unwrap()
            .json
            .len()
    };
    let per_item = size(2) - size(1);
    rig.server
        .configure(|s| s.ingest.max_plain = Some(size(1) + per_item * 14));
    rig.buffer(now_ms(), events(40));
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(rig.server.state.lock().unwrap().stored.len(), 40);
    assert_eq!(rig.buffered(), 0);
    let sizes: Vec<usize> = rig
        .server
        .state
        .lock()
        .unwrap()
        .batches
        .iter()
        .map(|b| b.0)
        .collect();
    assert_eq!(
        sizes,
        [10, 15, 15],
        "40 -> 20 -> 10, halved; after an accepted batch the next starts full again: 30 -> 15"
    );
}

#[test]
fn a_server_that_is_away_leaves_everything_in_the_buffer_and_the_next_run_sends_it_once() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(3));
    // Throttled with no time given: passing trouble that is no fault of the batch.
    rig.server.configure(|s| {
        s.ingest.fail_next = VecDeque::from(vec![
            (429, "RATE_LIMITED".into(), None),
            (429, "RATE_LIMITED".into(), None),
            (429, "RATE_LIMITED".into(), None),
        ]);
    });
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(
        out.text
            .contains("The server requested a pause (rate limit)."),
        "{}",
        out.text
    );
    assert!(
        out.text
            .contains("3 items remain buffered for the next upload."),
        "{}",
        out.text
    );
    assert_eq!(out.sleeps.len(), 2, "three tries, a pause between them");
    assert!(out.sleeps.iter().all(|s| *s <= 8));
    assert_eq!(rig.buffered(), 3);
    assert!(rig.server.state.lock().unwrap().stored.is_empty());
    let next = rig
        .sync_state("nextAttemptAt")
        .expect("the next attempt is saved");
    assert!(Iso::parse(&next).unwrap().millis() > now_ms());
    assert_eq!(rig.sync_state("failures").as_deref(), Some("3"));

    // asked again too soon, it waits without calling
    let calls = rig.paths_seen().len();
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0);
    assert!(
        out.text.contains("Upload deferred: next try in "),
        "{}",
        out.text
    );
    assert_eq!(rig.paths_seen().len(), calls);

    // time passes; the server is back
    rig.store().sync_delete(&["nextAttemptAt"]).unwrap();
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains("Uploaded 3 usage events."));
    assert_eq!(rig.server.state.lock().unwrap().stored.len(), 3);
    assert_eq!(
        rig.sync_state("failures"),
        None,
        "a success forgets the trouble"
    );
    assert_eq!(rig.sync_state("nextAttemptAt"), None);
}

#[test]
fn the_wait_says_why_and_a_person_at_a_terminal_does_not_wait_out_our_own_backoff() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(2));
    let throttled = |asked: Option<u64>| {
        rig.server.configure(|s| {
            s.ingest.fail_next = (0..3)
                .map(|_| (429, "RATE_LIMITED".into(), asked))
                .collect();
        });
        assert_eq!(rig.run(&["sync"]).code, 1);
        rig.server.configure(|s| s.ingest.fail_next.clear());
    };

    // The server asked for ten minutes: nobody goes before it.
    throttled(Some(600));
    let status = rig.run(&["status"]).text;
    for says in ["in 10 min", "The server requested a pause (rate limit)."] {
        assert!(status.contains(says), "{status}");
    }
    let calls = rig.paths_seen().len();
    let out = rig.run_with(&["sync"], "", true, &[]);
    assert!(out.text.contains("next try in 10 min."), "{}", out.text);
    assert_eq!(rig.paths_seen().len(), calls);
    assert_eq!(rig.buffered(), 2);

    // Our own backoff holds the schedule, not the person.
    rig.store().sync_delete(&["nextAttemptAt"]).unwrap();
    throttled(None);
    assert!(rig.run(&["sync"]).text.contains("Upload deferred"));
    assert_eq!(rig.buffered(), 2);
    let out = rig.run_with(&["sync"], "", true, &[]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(rig.buffered(), 0);
    assert!(!rig.run(&["status"]).text.contains("Next attempt"));
}

#[test]
fn a_person_who_tries_again_reads_why_it_failed_again() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(2));
    let failing = |times: usize, asked: Option<u64>| {
        rig.server.configure(|s| {
            s.ingest.fail_next = (0..times)
                .map(|_| (503, "UNAVAILABLE".into(), asked))
                .collect();
        });
    };
    let store = rig.store();
    let wait = |asked: Option<i64>| {
        let at = |ms: i64| Iso::from_millis(now_ms() + ms).unwrap().to_string();
        store.sync_set("nextAttemptAt", &at(3_600_000)).unwrap();
        store.sync_set("nextAttemptWhy", "UNAVAILABLE").unwrap();
        match asked {
            Some(ms) => store.sync_set("nextAttemptAsked", &at(ms)).unwrap(),
            None => store.sync_delete(&["nextAttemptAsked"]).unwrap(),
        }
    };

    // The wait of before does not end the new run in silence.
    wait(None);
    failing(9, None);
    let out = rig.run_with(&["sync"], "", true, &[]);
    assert_ne!(
        out.text.matches("for the next upload.").count(),
        0,
        "{}",
        out.text
    );

    // Of an hour of wait, only what the server asked for is kept.
    failing(0, None);
    wait(Some(600_000));
    let out = rig.run_with(&["sync"], "", true, &[]);
    assert!(out.text.contains("next try in 10 min."), "{}", out.text);
    wait(Some(-1));
    let out = rig.run_with(&["sync"], "", true, &[]);
    assert_eq!((out.code, rig.buffered()), (0, 0), "{}", out.text);

    // With nothing left to send, a wait says nothing.
    wait(None);
    assert!(!rig.run(&["status"]).text.contains("did not go through"));
}

#[test]
fn any_answer_from_the_server_forgets_the_old_trouble() {
    // Failures from an outage long gone: the status answering is proof the server is back,
    // so one stumble on the upload waits a second, not fifteen minutes.
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(2));
    rig.store().sync_set("failures", "10").unwrap();
    rig.server.configure(|s| {
        s.ingest.fail_next = VecDeque::from(vec![(503, "UNAVAILABLE".into(), None)])
    });
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(out.sleeps.len(), 1, "one short pause, then the batch went");
    assert!(out.sleeps[0] <= 1);
    assert_eq!(rig.buffered(), 0);
    assert_eq!(rig.sync_state("failures"), None);
}

/// Runs `sync` as the schedule would, the waits it saved already over, until `done` or 40 runs.
fn sync_until(rig: &Rig, done: impl Fn(&Rig) -> bool) {
    for _ in 0..40 {
        if done(rig) {
            return;
        }
        rig.store().sync_delete(&["nextAttemptAt"]).unwrap();
        rig.run(&["sync"]);
    }
    assert!(done(rig), "never settled");
}

#[test]
fn a_batch_that_keeps_failing_on_the_server_is_halved_instead_of_waiting_for_ever() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(4));
    rig.server.configure(|s| {
        s.ingest.fail_next = VecDeque::from(vec![
            (503, "UNAVAILABLE".into(), None),
            (503, "UNAVAILABLE".into(), None),
            (503, "UNAVAILABLE".into(), None),
        ]);
    });
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(rig.buffered(), 0);
    let sizes: Vec<usize> = rig
        .server
        .state
        .lock()
        .unwrap()
        .batches
        .iter()
        .map(|b| b.0)
        .collect();
    assert_eq!(sizes, [2, 2], "a whole run of 5xx on 4, then halves");
}

#[test]
fn an_item_the_server_keeps_failing_on_stays_in_the_buffer_and_status_says_so() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(8));
    rig.server.configure(|s| {
        s.ingest
            .refuse_batch
            .insert("e003".into(), (503, "UNAVAILABLE".into()));
    });
    sync_until(&rig, |r| r.server.state.lock().unwrap().stored.len() == 7);
    let left = rig
        .store()
        .queued(&["codex"], i64::MAX, crate::uploads::any_date(), 10)
        .unwrap();
    assert_eq!(left.len(), 1, "only the item at fault waits");
    assert!(left[0].payload.contains("e003"));
    assert!(
        rig.store().rejected_counts().unwrap().is_empty(),
        "nothing was dropped"
    );
    let text = rig.run(&["status"]).text;
    assert!(
        text.contains("1 item keeps failing on the server")
            && text.contains(&messages::failure_message("UNAVAILABLE")),
        "{text}"
    );
    // once the server takes it, the warning goes
    rig.server.configure(|s| s.ingest.refuse_batch.clear());
    sync_until(&rig, |r| r.buffered() == 0);
    assert!(!rig.run(&["status"]).text.contains("failing on"));
}

#[test]
fn the_server_asking_for_a_long_pause_is_obeyed_without_waiting_for_it() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(2));
    rig.server.configure(|s| {
        s.ingest.fail_next = VecDeque::from(vec![(429, "RATE_LIMITED".into(), Some(600))])
    });
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 1);
    assert!(out.sleeps.is_empty(), "10 minutes is not slept through");
    let next = Iso::parse(&rig.sync_state("nextAttemptAt").unwrap())
        .unwrap()
        .millis();
    assert!(
        (next - now_ms() - 600_000).abs() < 5_000,
        "next attempt in ~10 minutes"
    );
    assert_eq!(rig.buffered(), 2);
}

#[test]
fn a_next_attempt_further_out_than_any_server_may_ask_is_forgotten() {
    // Saved while the clock ran a month ahead: once it is right again, uploads must not wait a month.
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(2));
    let month_ahead = Iso::from_millis(now_ms() + 30 * DAY).unwrap().to_string();
    rig.store().sync_set("nextAttemptAt", &month_ahead).unwrap();
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(rig.buffered(), 0);
    assert_eq!(rig.sync_state("nextAttemptAt"), None);
    // ...while one within the server's own ceiling is still obeyed.
    rig.buffer(now_ms(), events(1));
    let hours = Iso::from_millis(now_ms() + 20 * HOUR).unwrap().to_string();
    rig.store().sync_set("nextAttemptAt", &hours).unwrap();
    assert!(
        rig.run(&["sync"])
            .text
            .contains("Upload deferred: next try in ")
    );
    assert_eq!(rig.buffered(), 1);
}

#[test]
fn errors_that_need_the_person_stop_the_run_and_keep_the_buffer() {
    for (status, code, text) in [
        (
            401,
            "UNAUTHENTICATED",
            messages::failure_message("UNAUTHENTICATED"),
        ),
        (
            402,
            "PLAN_REQUIRED",
            messages::failure_message("PLAN_REQUIRED"),
        ),
        (403, "FORBIDDEN", messages::failure_message("FORBIDDEN")),
        (
            415,
            "UNSUPPORTED_MEDIA_TYPE",
            "The server did not accept the upload format. A proxy in between may be changing requests. To use another address, run `spendbranch setup --relogin --server <URL>`.".to_owned(),
        ),
    ] {
        let rig = Rig::ready();
        rig.buffer(now_ms(), events(2));
        rig.server
            .configure(|s| s.ingest.fail_next = VecDeque::from(vec![(status, code.into(), None)]));
        let out = rig.run(&["sync"]);
        assert_eq!(out.code, 1, "{code}: {}", out.text);
        assert!(out.text.contains(&text), "{code}: {}", out.text);
        assert_eq!(rig.buffered(), 2, "{code}: the buffer stays");
        assert!(out.text.contains("2 items remain buffered."), "{}", out.text);
        assert_eq!(rig.sync_state("lastError").as_deref(), Some(code));
        assert_eq!(
            rig.sync_state("nextAttemptAt"),
            None,
            "{code}: not a passing trouble"
        );
        assert!(out.sleeps.is_empty(), "{code}: no retry");
        // and `status` says what happened
        assert!(
            rig.run(&["status"])
                .text
                .contains(&format!("[!] Last upload failed: {text}")),
            "{code}"
        );
    }
}

#[test]
fn a_device_the_server_revoked_stops_at_the_first_call() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(2));
    rig.server.configure(|s| {
        for d in s.devices.values_mut() {
            d.active = false;
        }
    });
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 1);
    assert!(
        out.text.contains("revoked, expired, or lost access"),
        "{}",
        out.text
    );
    assert_eq!(rig.buffered(), 2);
}

#[test]
fn one_item_the_server_calls_out_of_contract_is_found_by_halving_and_only_it_is_dropped() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(500));
    rig.server.configure(|s| {
        s.ingest
            .refuse_batch
            .insert("e321".into(), (400, "VALIDATION_FAILED".into()));
    });
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains("Dropped 1 item so far"), "{}", out.text);
    assert!(
        out.text
            .contains("1 event dropped: refused by the server as out of contract"),
        "{}",
        out.text
    );
    assert!(
        out.text.contains("Uploaded 499 usage events."),
        "{}",
        out.text
    );
    assert_eq!(rig.buffered(), 0);
    let stored = rig.server.state.lock().unwrap().stored.clone();
    assert_eq!(stored.len(), 499, "every good item reached the server");
    assert!(stored.iter().all(|o| o["externalEventId"] != "e321"));
    assert_eq!(
        rig.store().rejected_counts().unwrap(),
        [("VALIDATION_FAILED".into(), 1)]
    );
}

#[test]
fn coverage_is_sent_alone_before_an_event_is_blamed_for_a_refused_batch() {
    let rig = Rig::ready();
    let db = rusqlite::Connection::open(rig.dir.path().join("state.db")).unwrap();
    coverage(
        &db,
        "codex",
        "2026-11-10T10:00:00.000Z",
        "2026-11-10T11:00:00.000Z",
        "observed",
        None,
    );
    rig.buffer(now_ms(), events(1));
    rig.server.configure(|s| {
        s.ingest.fail_next = VecDeque::from(vec![(400, "VALIDATION_FAILED".into(), None)])
    });
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        rig.store().rejected_counts().unwrap().is_empty(),
        "{}",
        out.text
    );
    let s = rig.server.state.lock().unwrap();
    assert_eq!((s.stored.len(), s.stored_coverage.len()), (1, 1));
    assert_eq!(
        s.batches.iter().map(|b| (b.0, b.1)).collect::<Vec<_>>(),
        [(0, 1), (1, 0)],
        "the coverage alone, then the event"
    );
}

#[test]
fn an_installation_id_that_cannot_go_in_a_batch_stops_the_run_and_keeps_the_buffer() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(3));
    rig.store()
        .meta_set("installation_id", "00000000-0000-0000-0000-000000000001")
        .unwrap();
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(
        out.text.contains(messages::BAD_INSTALLATION_ID),
        "{}",
        out.text
    );
    assert_eq!(rig.buffered(), 3, "no event is blamed for it");
    assert!(rig.store().rejected_counts().unwrap().is_empty());
    assert!(
        !rig.paths_seen()
            .iter()
            .any(|p| p == "/api/ingest/v1/events"),
        "nothing is sent"
    );
}

#[test]
fn clock_skew_puts_an_item_back_and_after_a_day_it_is_dropped_and_counted() {
    let rig = Rig::ready();
    rig.buffer(
        now_ms() - HOUR,
        vec![observation("codex", "s1", "young", &at_now())],
    );
    rig.buffer(
        now_ms() - 25 * HOUR,
        vec![observation("codex", "s1", "old", &at_now())],
    );
    rig.buffer(
        now_ms(),
        vec![observation("codex", "s1", "fine", &at_now())],
    );
    rig.server.configure(|s| {
        s.ingest.reject.insert("young".into(), "CLOCK_SKEW".into());
        s.ingest.reject.insert("old".into(), "CLOCK_SKEW".into());
    });
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text
            .contains("1 item dropped: dated ahead of the server"),
        "{}",
        out.text
    );
    assert!(out.text.contains("Uploaded 1 usage event."));
    // the young one is back at the end of the queue, as old as it was
    let left = rig
        .store()
        .queued(&["codex"], i64::MAX, crate::uploads::any_date(), 10)
        .unwrap();
    assert_eq!(left.len(), 1);
    assert!(left[0].payload.contains("young"));
    assert!(
        (now_ms() - left[0].queued_at - HOUR).abs() < 60_000,
        "its age was kept"
    );
    assert_eq!(
        rig.store().rejected_counts().unwrap(),
        [("CLOCK_SKEW_EXPIRED".into(), 1)]
    );
    // and the same run does not take it again: one try per run
    assert_eq!(rig.server.state.lock().unwrap().batches.len(), 1);
}

#[test]
fn a_session_that_belongs_to_another_member_discards_its_buffer_and_stops_the_run() {
    let rig = Rig::ready();
    let mut items = vec![observation("codex", "theirs", "t1", &at_now())];
    items.extend((0..499).map(|i| observation("codex", "mine", &format!("m{i}"), &at_now())));
    items.push(observation("codex", "theirs", "t2", &at_now())); // lands in the second batch
    items.push(observation("codex", "mine", "m-last", &at_now()));
    rig.buffer(now_ms(), items);
    rig.server.configure(|s| {
        s.ingest.reject.insert("t1".into(), "SESSION_OWNED".into());
    });
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(
        out.text.contains(messages::SESSION_OWNED_STOP),
        "{}",
        out.text
    );
    // the other session's row that was still waiting is gone; the member's own rows are kept
    let left = rig
        .store()
        .queued(&["codex"], i64::MAX, crate::uploads::any_date(), 10)
        .unwrap();
    assert_eq!(left.len(), 1);
    assert!(left[0].payload.contains("m-last"));
    assert_eq!(rig.server.state.lock().unwrap().stored.len(), 499);
}

#[test]
fn an_answer_that_does_not_match_the_contract_keeps_the_buffer() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(3));
    rig.server.configure(|s| s.ingest.short_results = true);
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 1, "{}", out.text);
    assert_eq!(rig.buffered(), 3, "nothing is guessed");
    assert_eq!(rig.sync_state("lastError").as_deref(), Some("BAD_RESPONSE"));
}

#[test]
fn coverage_alone_that_the_server_finds_too_big_is_dropped_not_a_crash() {
    let rig = Rig::ready();
    let db = rusqlite::Connection::open(rig.dir.path().join("state.db")).unwrap();
    coverage(
        &db,
        "codex",
        "2026-06-01T00:00:00.000Z",
        "2026-06-01T01:00:00.000Z",
        "unavailable",
        Some("adapter_error"),
    );
    rig.server.configure(|s| s.ingest.max_plain = Some(10));
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(
        rig.store().pending_counts().unwrap(),
        (0, 0),
        "a report that can never fit is not kept to fail every run"
    );
}

#[test]
fn a_batch_too_big_because_of_its_coverage_sends_the_coverage_alone_and_keeps_every_event() {
    use spendbranch::sync::{self, Item};
    let rig = Rig::ready();
    let row = |i: usize| {
        json!({"source": "claude_code", "from": format!("2026-06-01T{:02}:00:00.000Z", i % 24),
               "to": format!("2026-06-01T{:02}:30:00.000Z", i % 24), "state": "unavailable",
               "reason": "adapter_error"})
        .to_string()
    };
    let reports: Vec<_> = sync::parse_coverage((0..50).map(|i| (i as i64, row(i)))).0;
    let items: Vec<Item> = events(5)
        .into_iter()
        .enumerate()
        .map(|(i, observation)| Item::new(i as i64, 0, String::new(), observation))
        .collect();
    let size = |n: usize, c: usize| {
        let id = uuid::Uuid::new_v4();
        sync::pack(id, &items[..n], &reports[..c], 500)
            .unwrap()
            .json
            .len()
    };
    let limit = size(5, 0).max(size(0, 50));
    assert!(
        size(1, 50) > limit,
        "one event with the coverage must not fit"
    );
    rig.server.configure(|s| s.ingest.max_plain = Some(limit));
    let db = rusqlite::Connection::open(rig.dir.path().join("state.db")).unwrap();
    for i in 0..50 {
        db.execute("INSERT INTO pending_coverage(payload) VALUES(?1)", [row(i)])
            .unwrap();
    }
    rig.buffer(now_ms(), events(5));
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        !out.text.contains("did not pass"),
        "valid events blamed: {}",
        out.text
    );
    let s = rig.server.state.lock().unwrap();
    assert_eq!(s.stored.len(), 5, "every event reached the server");
    assert_eq!(s.stored_coverage.len(), 50);
}

#[test]
fn on_a_terminal_the_wait_before_another_try_counts_down() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(2));
    rig.server.configure(|s| {
        s.ingest.fail_next = VecDeque::from(vec![(503, "UNAVAILABLE".into(), None)]);
    });
    let out = rig.run_with(&["sync"], "", true, &[]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.contains("Upload      trying again in "),
        "{}",
        out.text
    );
    assert_eq!(
        on_screen(&out.text).last().map(String::as_str),
        Some("[ok] Upload      2 events accepted")
    );
    // The wait is slept in ticks, and adds up to one wait off a terminal (at most 8 s).
    assert!(out.sleeps.iter().all(|s| *s == 0) && !out.sleeps.is_empty());
}

fn fail(rig: &Rig, answers: Vec<(u16, &str, Option<u64>)>) {
    rig.server.configure(|s| {
        s.ingest.fail_next = answers
            .into_iter()
            .map(|(status, code, retry)| (status, code.to_owned(), retry))
            .collect();
    });
}

#[test]
fn what_is_turned_off_while_a_failed_batch_waits_is_not_sent_again() {
    let rig = Rig::ready();
    let mut items = events(2);
    items.push(observation("claude_code", "s2", "a1", &at_now()));
    rig.buffer(now_ms(), items);
    fail(&rig, vec![(503, "UNAVAILABLE", None)]);
    *rig.meanwhile.borrow_mut() = Some(Box::new(|dir| {
        spendbranch::infra::store::Store::open(dir)
            .unwrap()
            .pause_source(spendbranch::contract::Source::Codex)
            .unwrap();
    }));
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    let s = rig.server.state.lock().unwrap();
    let sent: Vec<_> = s.stored.iter().map(|o| o["source"].clone()).collect();
    assert_eq!(sent, ["claude_code"]);
}

#[test]
fn a_batch_that_waits_does_not_go_with_the_repository_of_a_folder_left_out_meanwhile() {
    use spendbranch::contract::{Iso, Source};
    use spendbranch::readers::named_folder;
    use spendbranch::sources::folders::{Mode, Rule};
    let rig = Rig::ready();
    let mut item = observation("codex", "s1", "e1", &at_now());
    item.branch = Some(serde_json::from_value(json!("secret-branch")).unwrap());
    let mut outcome = spendbranch::sources::outcome::ReadOutcome::empty(
        Source::Codex,
        Iso::from_millis(now_ms()).unwrap(),
    );
    outcome.observations = vec![item];
    outcome.named_by = [(0, std::sync::Arc::new(named_folder("/x/secret", None).0))].into();
    rig.store()
        .commit_read(&outcome, spendbranch::infra::store::SpoolLimits::default())
        .unwrap();
    fail(&rig, vec![(503, "UNAVAILABLE", None)]);
    *rig.meanwhile.borrow_mut() = Some(Box::new(|dir| {
        let rule = Rule {
            mode: Mode::Except,
            folders: vec![named_folder("/x/secret", None).0],
        };
        spendbranch::infra::store::Store::open(dir)
            .unwrap()
            .set_folder_rule(&rule, now_ms())
            .unwrap();
    }));
    rig.run(&["sync"]);
    assert_eq!(rig.run(&["sync"]).code, 0);
    let s = rig.server.state.lock().unwrap();
    assert_eq!(s.stored.len(), 1);
    assert_eq!(s.stored[0].get("branch"), None);
}

#[test]
fn a_logout_while_a_failed_batch_waits_ends_the_run() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(2));
    fail(&rig, vec![(503, "UNAVAILABLE", None)]);
    *rig.meanwhile.borrow_mut() = Some(Box::new(|dir| {
        spendbranch::infra::store::Store::open(dir)
            .unwrap()
            .meta_delete("device_id")
            .unwrap();
    }));
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(out.text.contains(messages::NOT_CONNECTED), "{}", out.text);
    assert!(rig.server.state.lock().unwrap().stored.is_empty());
}

#[test]
fn coverage_the_server_keeps_failing_on_does_not_hold_the_events() {
    let rig = Rig::ready();
    let db = rusqlite::Connection::open(rig.dir.path().join("state.db")).unwrap();
    let (from, to) = ("2026-11-10T10:00:00.000Z", "2026-11-10T11:00:00.000Z");
    coverage(&db, "codex", from, to, "observed", None);
    rig.buffer(now_ms(), events(3));
    rig.server.configure(|s| s.ingest.fail_coverage = true);
    sync_until(&rig, |r| r.buffered() == 0);
    assert_eq!(sizes(&rig), [(3, 0)], "the events, whole and alone");
    assert_eq!(rig.store().pending_counts().unwrap().1, 1, "kept for later");
    rig.server.configure(|s| s.ingest.fail_coverage = false);
    sync_until(&rig, |r| r.store().pending_counts().unwrap() == (0, 0));
    assert_eq!(rig.server.state.lock().unwrap().stored_coverage.len(), 1);
}

#[test]
fn coverage_that_fails_with_a_long_pause_does_not_hold_the_events_either() {
    let rig = Rig::ready();
    let db = rusqlite::Connection::open(rig.dir.path().join("state.db")).unwrap();
    let (from, to) = ("2026-11-10T10:00:00.000Z", "2026-11-10T11:00:00.000Z");
    coverage(&db, "codex", from, to, "observed", None);
    rig.buffer(now_ms(), events(3));
    rig.server.configure(|s| {
        s.ingest.fail_coverage = true;
        s.ingest.fail_coverage_retry = Some(30);
    });
    sync_until(&rig, |r| r.buffered() == 0);
    assert_eq!(sizes(&rig), [(3, 0)]);
    rig.server.configure(|s| s.ingest.fail_coverage = false);
    sync_until(&rig, |r| r.store().pending_counts().unwrap() == (0, 0));
    assert_eq!(rig.server.state.lock().unwrap().stored_coverage.len(), 1);
}

#[test]
fn a_logout_during_the_pause_before_a_smaller_batch_sends_nothing() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(4));
    // Two strikes from runs before: the next server error halves the batch after its pause.
    let head = rig
        .store()
        .queued(&["codex"], i64::MAX, crate::uploads::any_date(), 1)
        .unwrap()[0]
        .id;
    let strikes = spendbranch::sync::Strikes {
        head,
        size: 4,
        count: 2,
    };
    rig.store()
        .sync_set("serverStrikes", &strikes.text())
        .unwrap();
    fail(&rig, vec![(503, "UNAVAILABLE", Some(5))]);
    *rig.meanwhile.borrow_mut() = Some(Box::new(log_out));
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(out.text.contains(messages::NOT_CONNECTED), "{}", out.text);
    assert!(rig.server.state.lock().unwrap().stored.is_empty());
}

#[test]
fn every_session_of_another_member_in_a_batch_leaves_the_buffer() {
    let rig = Rig::ready();
    let mut items = vec![
        observation("codex", "theirs", "t1", &at_now()),
        observation("codex", "another", "h1", &at_now()),
    ];
    items.extend((0..498).map(|i| observation("codex", "mine", &format!("m{i}"), &at_now())));
    items.push(observation("codex", "theirs", "t2", &at_now()));
    items.push(observation("codex", "another", "h2", &at_now()));
    rig.buffer(now_ms(), items);
    rig.server.configure(|s| {
        for event in ["t1", "h1"] {
            s.ingest.reject.insert(event.into(), "SESSION_OWNED".into());
        }
    });
    assert_eq!(rig.run(&["sync"]).code, 1);
    assert_eq!(rig.buffered(), 0);
}

#[test]
fn a_server_that_refuses_everything_does_not_empty_the_buffer() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(40));
    rig.server.configure(|s| {
        for e in events(40) {
            let event = e.external_event_id.as_str().to_owned();
            let refusal = (400, "VALIDATION_FAILED".to_owned());
            s.ingest.refuse_batch.insert(event, refusal);
        }
    });
    let dropped = |rig: &Rig| 40 - rig.buffered();
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 1, "{}", out.text);
    assert_eq!(dropped(&rig), 10);
    // Nor the next runs, while nothing gets through.
    assert_eq!(rig.run(&["sync"]).code, 1);
    assert_eq!(rig.run(&["sync"]).code, 1);
    assert_eq!(dropped(&rig), 10);
    // The server is well again: everything left goes.
    rig.server.configure(|s| s.ingest.refuse_batch.clear());
    let out = rig.run(&["sync"]);
    assert_eq!((out.code, rig.buffered()), (0, 0), "{}", out.text);
    assert_eq!(rig.server.state.lock().unwrap().stored.len(), 30);
}

#[test]
fn the_pause_the_server_asks_for_is_obeyed_on_the_last_try_too() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(4));
    fail(
        &rig,
        vec![
            (503, "UNAVAILABLE", None),
            (503, "UNAVAILABLE", None),
            (503, "UNAVAILABLE", Some(600)),
        ],
    );
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(sizes(&rig).is_empty(), "nothing goes before the pause ends");
    assert!(rig.sync_state("nextAttemptAt").is_some());
    rig.store().sync_delete(&["nextAttemptAt"]).unwrap();
    assert_eq!(rig.run(&["sync"]).code, 0);
    assert_eq!(sizes(&rig), [(2, 0), (2, 0)], "and the batch is halved");
}

#[test]
fn the_last_failure_is_forgotten_by_a_sync_that_went_through_and_by_a_new_login() {
    for again in ["sync", "login"] {
        let rig = Rig::ready();
        rig.store()
            .sync_set("lastError", "UNAUTHENTICATED")
            .unwrap();
        assert!(rig.run(&["status"]).text.contains("Last upload failed"));
        assert_eq!(rig.run(&[again]).code, 0);
        let status = rig.run(&["status"]).text;
        assert!(!status.contains("Last upload failed"), "{again}: {status}");
    }
}
