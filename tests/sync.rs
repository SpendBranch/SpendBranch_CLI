//! `sync` end to end against the fake server: what is sent and what an answer deletes.
use crate::rig;
use crate::uploads::{DAY, HOUR, at_now, events};

use rig::{Rig, authorize, now_ms, observation, on_screen};
use serde_json::json;
use spendbranch::cli::messages;
use spendbranch::contract::{ExternalId, Iso};
use std::collections::VecDeque;

#[test]
fn a_sync_sends_the_buffer_gzipped_and_deletes_only_what_the_server_took() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(3));
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.ends_with("Uploaded 3 usage events.\n"),
        "{}",
        out.text
    );
    assert_eq!(rig.buffered(), 0);
    let s = rig.server.state.lock().unwrap();
    assert_eq!(s.stored.len(), 3);
    assert_eq!((s.batches.len(), s.batches[0].0), (1, 3));
    drop(s);
    let sent = rig
        .server
        .seen()
        .into_iter()
        .find(|r| r.path == "/api/ingest/v1/events")
        .unwrap();
    assert_eq!(sent.headers["content-encoding"], "gzip");
    assert_eq!(sent.headers["content-type"], "application/json");
    assert!(
        sent.body.starts_with(&[0x1f, 0x8b]),
        "the bytes on the wire are gzip"
    );
    assert!(rig.sync_state("lastSentAt").is_some() && rig.sync_state("lastSyncAt").is_some());
    // nothing waiting: no call at all
    let before = rig.paths_seen().len();
    let out = rig.run(&["sync"]);
    assert!(
        out.text.ends_with("Nothing new to upload.\n"),
        "{}",
        out.text
    );
    assert_eq!(
        rig.paths_seen().len(),
        before,
        "an empty buffer costs no request"
    );
}

#[test]
fn a_sync_says_how_many_files_it_could_not_read() {
    let rig = Rig::ready();
    let dir = rig.dir.path().join(".codex/sessions/2026");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("rollout-odd.jsonl");
    std::fs::write(&path, "not json\n".repeat(50)).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600))
        .unwrap();
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text
            .contains("Codex: 1 file could not be read; its usage is missing, not zero."),
        "{}",
        out.text
    );
    let out = rig.run_with(&["sync"], "", true, &[]);
    assert!(
        out.text.contains("Codex 0 new, 1 file not read"),
        "{}",
        out.text
    );
}

#[test]
fn a_file_that_could_not_be_read_is_told_even_when_the_upload_waits() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(1));
    let dir = rig.dir.path().join(".codex/sessions/2026");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("rollout-odd.jsonl"), "not json\n".repeat(50)).unwrap();
    let later = Iso::from_millis(now_ms() + HOUR).unwrap().to_string();
    rig.store().sync_set("nextAttemptAt", &later).unwrap();
    let out = rig.run(&["sync"]);
    let not_read = "Codex: 1 file could not be read; its usage is missing, not zero.";
    assert_eq!(out.text.matches(not_read).count(), 1, "{}", out.text);
    assert!(
        out.text.contains("Upload deferred: next try in "),
        "{}",
        out.text
    );
}

#[test]
fn a_large_buffer_goes_in_batches_of_500() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(1200));
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    let sizes: Vec<usize> = rig
        .server
        .state
        .lock()
        .unwrap()
        .batches
        .iter()
        .map(|b| b.0)
        .collect();
    assert_eq!(sizes, [500, 500, 200]);
    assert!(out.text.contains("Uploaded 1200 usage events."));
}

#[test]
fn the_dropped_items_are_announced_on_the_first_and_every_fiftieth() {
    for (before, said) in [(0, true), (1, false), (48, false), (49, true), (50, false)] {
        let rig = Rig::ready();
        rig.buffer(now_ms(), events(1));
        rig.store()
            .sync_set("droppedItems", &before.to_string())
            .unwrap();
        rig.server.configure(|s| {
            s.ingest.fail_next = VecDeque::from(vec![(400, "VALIDATION_FAILED".into(), None)])
        });
        let out = rig.run(&["sync"]);
        assert_eq!(
            out.text.contains(" so far: refused by the server"),
            said,
            "after {before}: {}",
            out.text
        );
        assert_eq!(
            rig.sync_state("droppedItems"),
            Some((before + 1).to_string())
        );
    }
}

#[test]
fn a_repeat_of_what_the_server_already_has_is_deleted_quietly() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(2));
    assert_eq!(rig.run(&["sync"]).code, 0);
    // a crash before the delete would have left them in the buffer: the same events again
    rig.buffer(now_ms(), events(2));
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.ends_with("No events accepted.\n"), "{}", out.text);
    assert_eq!(rig.buffered(), 0);
    assert_eq!(
        rig.server.state.lock().unwrap().stored.len(),
        2,
        "stored once"
    );
}

/// One event two days ahead of this clock and one from an hour ago.
fn buffer_ahead(rig: &Rig) {
    let far = Iso::from_millis(now_ms() + 2 * DAY).unwrap().to_string();
    rig.buffer(
        now_ms(),
        vec![
            observation("codex", "s1", "far", &far),
            observation("codex", "s1", "past", &at_now()),
        ],
    );
}

#[test]
fn an_event_more_than_a_day_ahead_waits_for_the_clock() {
    let rig = Rig::ready();
    buffer_ahead(&rig);
    assert_eq!(rig.buffered(), 2);
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    let said = "1 event is dated ahead of this computer's clock and waits, for up to 45 days. Check the date and time.";
    assert!(out.text.contains(said), "{}", out.text);
    assert_eq!(rig.server.state.lock().unwrap().stored.len(), 1);
    assert_eq!(rig.buffered(), 1, "the one ahead is held");
    assert!(rig.store().rejected_counts().unwrap().is_empty());
    let status = rig.run(&["status"]);
    assert!(status.text.contains(said), "{}", status.text);

    // The clock is right again, two days on.
    let later = Iso::from_millis(now_ms() + 2 * DAY).unwrap();
    let latest = spendbranch::sync::latest_sent(later);
    let store = rig.store();
    let ready = store.queued(&["codex"], i64::MAX, latest, 10).unwrap();
    assert_eq!(ready.len(), 1);
    assert_eq!(store.ahead_count(latest).unwrap(), 0);
}

#[test]
fn an_event_still_ahead_after_the_longest_wait_is_dropped_and_counted() {
    let rig = Rig::ready();
    buffer_ahead(&rig);
    let db = rusqlite::Connection::open(rig.dir.path().join("state.db")).unwrap();
    // Read under a clock far ahead: it counts as entering now.
    let far = now_ms() + 900 * DAY;
    db.execute(
        "UPDATE spool SET queued_at = ?1 WHERE payload LIKE '%far%'",
        [far],
    )
    .unwrap();
    assert_eq!(rig.run(&["sync"]).code, 0);
    let entered: i64 = db
        .query_row("SELECT queued_at FROM spool", [], |r| r.get(0))
        .unwrap();
    assert!(entered <= now_ms(), "{entered}");
    let long_ago = now_ms() - spendbranch::sync::AHEAD_KEEP_MS - HOUR;
    db.execute("UPDATE spool SET queued_at = ?1", [long_ago])
        .unwrap();
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(rig.buffered(), 0);
    assert_eq!(rig.server.state.lock().unwrap().stored.len(), 1);
    assert_eq!(
        rig.store().rejected_counts().unwrap(),
        [("INVALID_LOCAL".into(), 1)]
    );
}

#[test]
fn a_row_that_no_longer_passes_the_contract_is_removed_and_counted() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(1));
    let db = rusqlite::Connection::open(rig.dir.path().join("state.db")).unwrap();
    db.execute(
        "INSERT INTO spool(payload, queued_at) VALUES('{\"source\":\"codex\",\"nonsense\":true}', 1)",
        [],
    )
    .unwrap();
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text
            .contains("1 event dropped: did not pass the local check"),
        "{}",
        out.text
    );
    assert_eq!(rig.buffered(), 0);
    assert_eq!(rig.server.state.lock().unwrap().stored.len(), 1);
}

#[test]
fn a_coverage_report_alone_is_sent_and_then_forgotten() {
    let rig = Rig::ready();
    let db = rusqlite::Connection::open(rig.dir.path().join("state.db")).unwrap();
    db.execute(
        "INSERT INTO pending_coverage(payload) VALUES(?1)",
        [json!({"source": "codex", "from": "2026-06-01T00:00:00.000Z",
                "to": "2026-06-01T01:00:00.000Z", "state": "unavailable", "reason": "adapter_error"})
        .to_string()],
    )
    .unwrap();
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(rig.store().pending_counts().unwrap(), (0, 0));
    let s = rig.server.state.lock().unwrap();
    assert_eq!(s.batches, [(0, 1, s.batches[0].2)]);
    assert_eq!(s.stored_coverage.len(), 1);
}

#[test]
fn the_buffer_reaches_the_server_from_real_session_files() {
    use std::io::Write;
    let rig = Rig::ready();
    let projects = rig.dir.path().join("claude/projects/p");
    std::fs::create_dir_all(&projects).unwrap();
    let file = projects.join("s1.jsonl");
    let line = |request: &str, output: u64| {
        json!({"type": "assistant", "sessionId": "s1", "requestId": request,
               "timestamp": at_now(), "version": "2.1.300", "cwd": "/nonexistent/x",
               "message": {"id": format!("m_{request}"), "model": "claude-test-1",
                   "usage": {"input_tokens": 10, "output_tokens": output,
                             "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}}})
        .to_string()
    };
    let settle = |file: &std::path::Path| {
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::OpenOptions::new()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(old)
            .unwrap();
    };
    std::fs::write(&file, format!("{}\n{}\n", line("r1", 5), line("r2", 7))).unwrap();
    settle(&file);
    let dir = rig.dir.path().join("claude");
    let env = [
        ("CLAUDE_CONFIG_DIR", dir.to_str().unwrap()),
        ("CODEX_HOME", "/nonexistent/codex"),
    ];
    let out = rig.run_with(&["sync"], "", false, &env);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.contains("Uploaded 2 usage events."),
        "{}",
        out.text
    );
    let stored = rig.server.state.lock().unwrap().stored.clone();
    assert_eq!(stored.len(), 2);
    assert!(
        stored
            .iter()
            .all(|o| o["source"] == "claude_code" && o["parserVersion"] == "claude-code/v4")
    );
    assert!(
        !serde_json::to_string(&stored)
            .unwrap()
            .contains("nonexistent"),
        "the folder never leaves the machine"
    );
    // a second sync finds nothing new, and a new line is sent alone
    assert!(
        rig.run_with(&["sync"], "", false, &env)
            .text
            .ends_with("Nothing new to upload.\n")
    );
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap();
    writeln!(f, "{}", line("r3", 9)).unwrap();
    drop(f);
    settle(&file);
    let out = rig.run_with(&["sync"], "", false, &env);
    assert!(out.text.contains("Uploaded 1 usage event."), "{}", out.text);
    assert_eq!(rig.server.state.lock().unwrap().stored.len(), 3);
}

#[test]
fn without_a_connection_or_a_source_it_says_what_to_do() {
    let rig = Rig::new();
    assert_eq!(
        rig.run(&["sync"]).text,
        format!("{}\n", messages::NOT_CONNECTED)
    );
    authorize(&rig);
    rig.run(&["login"]);
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0);
    assert!(out.text.contains(messages::NO_SOURCE_ON), "{}", out.text);
    assert!(out.text.ends_with("Nothing new to upload.\n"));
}

/// The buffer with no room left: one observation built through the contract, then 100 000 copies
/// that differ in the event id (going through JSON for each one took most of the test's time).
fn fill(rig: &Rig) {
    let template = observation("codex", "s1", "e000000", &at_now());
    let items: Vec<_> = (0..100_000)
        .map(|i| {
            let mut item = template.clone();
            item.external_event_id = ExternalId::new(&format!("e{i:06}")).unwrap();
            item
        })
        .collect();
    rig.buffer(now_ms(), items);
}

/// A Claude Code folder with one session of one event, and where it is.
fn one_claude_session(rig: &Rig) -> String {
    let projects = rig.dir.path().join("claude/projects/p");
    std::fs::create_dir_all(&projects).unwrap();
    let file = projects.join("s1.jsonl");
    let line = json!({"type": "assistant", "sessionId": "s1", "requestId": "r1",
        "timestamp": at_now(), "version": "2.1.300", "cwd": "/nonexistent/x",
        "message": {"id": "m1", "model": "claude-test-1",
            "usage": {"input_tokens": 10, "output_tokens": 5,
                      "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}}});
    std::fs::write(&file, format!("{line}\n")).unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(old)
        .unwrap();
    rig.dir.path().join("claude").to_str().unwrap().to_owned()
}

#[test]
fn what_did_not_fit_is_read_and_sent_in_the_same_run_once_there_is_room() {
    let rig = Rig::ready();
    // The key is due for a change: it changes once, after everything went.
    let soon = Iso::from_millis(now_ms() + 50 * 24 * 60 * 60 * 1000).unwrap();
    rig.store()
        .meta_set("expires_at", &soon.to_string())
        .unwrap();
    fill(&rig);
    let dir = one_claude_session(&rig);
    let env = [
        ("CLAUDE_CONFIG_DIR", dir.as_str()),
        ("CODEX_HOME", "/nonexistent/codex"),
    ];
    let out = rig.run_with(&["sync"], "", false, &env);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(out.text.matches("the local buffer is full").count(), 1);
    let seen = rig.paths_seen();
    assert_eq!(seen.last().map(String::as_str), Some("/api/cli/v1/key"));
    assert!(
        out.text.contains("Uploaded 100001 usage events."),
        "{}",
        out.text
    );
    assert_eq!(rig.store().pending_counts().unwrap(), (0, 0));
}

#[test]
fn a_full_buffer_refuses_the_read_saves_nothing_and_records_a_gap() {
    let rig = Rig::ready();
    fill(&rig);
    // the device is revoked, so the run stops after reading and the gap stays where it can be seen
    rig.server.configure(|s| {
        for d in s.devices.values_mut() {
            d.active = false;
        }
    });
    let dir = one_claude_session(&rig);
    let env = [
        ("CLAUDE_CONFIG_DIR", dir.as_str()),
        ("CODEX_HOME", "/nonexistent/codex"),
    ];
    let out = rig.run_with(&["sync"], "", false, &env);
    assert!(
        out.text.contains("Claude Code: the local buffer is full"),
        "{}",
        out.text
    );
    let store = rig.store();
    assert_eq!(
        store.pending_counts().unwrap(),
        (100_000, 1),
        "nothing was added but the gap"
    );
    assert_eq!(
        store
            .source_facts(spendbranch::contract::Source::ClaudeCode)
            .unwrap()
            .tracked_files,
        0,
        "the file will be read again"
    );
    let db = rusqlite::Connection::open(rig.dir.path().join("state.db")).unwrap();
    let gap: String = db
        .query_row("SELECT payload FROM pending_coverage", [], |r| r.get(0))
        .unwrap();
    let gap: serde_json::Value = serde_json::from_str(&gap).unwrap();
    assert_eq!(
        (
            gap["source"].as_str(),
            gap["state"].as_str(),
            gap["reason"].as_str()
        ),
        (
            Some("claude_code"),
            Some("unavailable"),
            Some("buffer_full")
        )
    );
}

#[test]
fn on_a_terminal_a_sync_shows_how_each_step_ended_and_no_spinner_is_left() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(3));
    let out = rig.run_with(&["sync"], "", true, &[]);
    assert_eq!(out.code, 0, "{}", out.text);
    // The first batch: an empty bar (nothing has left the buffer yet), then what it does.
    assert!(
        out.text.contains("Upload      ------------ sending"),
        "the spinner turned"
    );
    assert_eq!(
        on_screen(&out.text),
        [
            "[ok] Read        Claude Code 0 new · Codex 0 new",
            "│",
            "[ok] Upload      3 events accepted",
        ]
    );
    assert!(rig.sync_state("lastSyncAt").is_some());

    // What did not go is nested under the step, and the step says so.
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(2));
    rig.server.configure(|s| {
        for source in &mut s.sources {
            source["state"] = json!("revoked");
            source["windowStart"] = json!(null);
        }
    });
    let out = rig.run_with(&["sync"], "", true, &[]);
    let screen = on_screen(&out.text);
    assert_eq!(screen[2], "[!] Upload      nothing sent", "{screen:#?}");
    assert!(screen[3].starts_with("│   2 Codex items stay in the buffer"));

    // A run that stops: the reason under a failed step, and the same exit code.
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(2));
    rig.server.configure(|s| {
        s.ingest.fail_next = VecDeque::from(vec![(401, "UNAUTHENTICATED".into(), None)]);
    });
    let out = rig.run_with(&["sync"], "", true, &[]);
    assert_eq!(out.code, 1, "{}", out.text);
    let screen = on_screen(&out.text);
    assert_eq!(screen[2], "[x] Upload      stopped", "{screen:#?}");
    let reason = messages::failure_message("UNAUTHENTICATED");
    assert!(screen[3..].join(" ").contains(&reason[..30]), "{screen:#?}");
}

#[test]
fn a_buffer_that_stays_full_leaves_one_gap_and_not_one_for_each_run() {
    use spendbranch::contract::Source;
    use spendbranch::sync::full_gap;
    let rig = Rig::ready();
    let started = now_ms();
    let at = |h: i64| Iso::from_millis(started + h * HOUR).unwrap();
    let mut store = rig.store();
    // Never read before, and then since the same last read: the hours are told once.
    for last in [None, Some(at(-9))] {
        for run in [-6, -4, -2] {
            let gap = full_gap(Source::Codex, last, at(run));
            store.add_full_gap(&gap, last).unwrap();
        }
    }
    let other = full_gap(Source::ClaudeCode, None, at(-3));
    store.add_full_gap(&other, None).unwrap();
    let gaps = store.queued_coverage(&["codex"], 10).unwrap();
    assert_eq!(gaps.len(), 1, "{gaps:?}");
    let gap: serde_json::Value = serde_json::from_str(&gaps[0].1).unwrap();
    assert_eq!(gap["from"], json!(at(-9).to_string()));
    assert_eq!(gap["to"], json!(at(-2).to_string()));
    assert_eq!(store.pending_counts().unwrap().1, 2);
    // One from before a read that went through is another gap.
    let later = full_gap(Source::Codex, Some(at(-1)), at(0));
    store.add_full_gap(&later, Some(at(-1))).unwrap();
    assert_eq!(store.queued_coverage(&["codex"], 10).unwrap().len(), 2);
}
