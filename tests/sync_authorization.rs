//! `sync` and what the company authorizes: asked, remembered, and what stays outside it.
use crate::rig;
use crate::uploads::{at_now, coverage, events, log_out};

use rig::{Rig, authorize, now_ms, observation};
use serde_json::json;
use spendbranch::cli::messages;
use spendbranch::contract::Source;

#[test]
fn a_source_whose_authorization_is_not_active_is_not_sent() {
    for state in ["expired", "revoked", "pending"] {
        let rig = Rig::ready();
        rig.buffer(now_ms(), events(2));
        rig.server.configure(|s| {
            for source in &mut s.sources {
                source["state"] = json!(state);
                source["windowStart"] = json!(null);
            }
        });
        let out = rig.run(&["sync"]);
        assert_eq!(out.code, 0, "{state}: {}", out.text);
        assert!(
            out.text.contains("2 Codex items stay in the buffer"),
            "{state}: {}",
            out.text
        );
        assert!(
            rig.server.state.lock().unwrap().stored.is_empty(),
            "{state}"
        );
        assert_eq!(rig.buffered(), 2, "{state}");
    }
}

#[test]
fn what_is_before_the_authorized_window_is_not_sent_and_is_counted() {
    let rig = Rig::new();
    authorize(&rig);
    rig.server.configure(|s| {
        for source in &mut s.sources {
            source["windowStart"] = json!("2026-11-01T00:00:00Z");
        }
    });
    assert_eq!(rig.run(&["login"]).code, 0);
    assert_eq!(rig.run(&["enable", "codex"]).code, 0);
    rig.buffer(
        now_ms(),
        vec![
            observation("codex", "s1", "old", "2026-10-15T10:00:00.000Z"),
            observation("codex", "s1", "new", &at_now()),
        ],
    );
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text
            .contains("1 event dropped: from before the collection window"),
        "{}",
        out.text
    );
    let stored = rig.server.state.lock().unwrap().stored.clone();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0]["externalEventId"], "new");
    assert_eq!(rig.buffered(), 0);
}

#[test]
fn a_source_the_company_has_not_authorized_stays_in_the_buffer_unsent() {
    let rig = Rig::ready();
    rig.buffer(
        now_ms(),
        vec![
            observation("codex", "s1", "c1", &at_now()),
            observation("claude_code", "s2", "a1", &at_now()),
        ],
    );
    rig.server
        .configure(|s| s.sources.retain(|x| x["source"] == "codex"));
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.contains("1 Claude Code item stays in the buffer"),
        "{}",
        out.text
    );
    assert_eq!(rig.server.state.lock().unwrap().stored.len(), 1);
    assert_eq!(rig.buffered(), 1);
}

#[test]
fn coverage_of_a_source_that_is_not_active_is_kept_here_and_not_sent() {
    let rig = Rig::ready();
    rig.server
        .configure(|s| s.sources.retain(|x| x["source"] == "codex"));
    let db = rusqlite::Connection::open(rig.dir.path().join("state.db")).unwrap();
    for source in ["codex", "claude_code"] {
        db.execute(
            "INSERT INTO pending_coverage(payload) VALUES(?1)",
            [json!({"source": source, "from": "2026-06-01T00:00:00.000Z",
                    "to": "2026-06-01T01:00:00.000Z", "state": "observed"})
            .to_string()],
        )
        .unwrap();
    }
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    let s = rig.server.state.lock().unwrap();
    assert_eq!(s.stored_coverage.len(), 1);
    assert_eq!(s.stored_coverage[0]["source"], "codex");
    drop(s);
    assert_eq!(
        rig.store().pending_counts().unwrap(),
        (0, 1),
        "the other waits for its authorization"
    );
}

#[test]
fn coverage_that_ends_past_the_server_clock_window_is_sent_and_ignored_like_the_api_does() {
    let rig = Rig::ready();
    let db = rusqlite::Connection::open(rig.dir.path().join("state.db")).unwrap();
    coverage(
        &db,
        "claude_code",
        "2026-06-01T00:00:00.000Z",
        "2099-01-01T00:00:00.000Z",
        "observed",
        None,
    );
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(rig.server.state.lock().unwrap().stored_coverage.is_empty());
    assert_eq!(
        rig.store().pending_counts().unwrap(),
        (0, 0),
        "the server answered 200, so nothing waits here"
    );
}

#[test]
fn the_status_shows_what_the_server_has_seen_and_the_gaps_still_open() {
    let rig = Rig::ready();
    // nothing sent yet: the list is empty
    assert!(!rig.run(&["status"]).text.contains("last contact"));
    rig.buffer(now_ms(), events(2));
    let db = rusqlite::Connection::open(rig.dir.path().join("state.db")).unwrap();
    coverage(
        &db,
        "codex",
        "2026-11-10T10:00:00.000Z",
        "2026-11-10T11:00:00.000Z",
        "unavailable",
        Some("adapter_error"),
    );
    coverage(
        &db,
        "codex",
        "2026-11-11T10:00:00.000Z",
        "2026-11-11T11:00:00.000Z",
        "unavailable",
        Some("buffer_full"),
    );
    coverage(
        &db,
        "codex",
        "2026-11-12T08:00:00.000Z",
        "2026-11-12T09:00:00.000Z",
        "observed",
        None,
    );
    assert_eq!(rig.run(&["sync"]).code, 0);
    let text = rig.run(&["status"]).text;
    assert!(
        text.contains("last contact less than an hour ago")
            && text.contains("observed until 2026-11-12T09:00:00"),
        "{text}"
    );
    assert!(
        text.contains("[!] Codex: open gap 2026-11-11T10:00:00")
            && text.contains("(buffer_full): this is not zero spending."),
        "{text}"
    );
    assert!(
        text.contains("open gap 2026-11-10T10:00:00") && text.contains("(adapter_error)"),
        "{text}"
    );
    assert!(
        text.find("2026-11-11T10").unwrap() < text.find("2026-11-10T10").unwrap(),
        "the gap that starts latest comes first"
    );
    // an `observed` told later that covers a gap whole closes it; one that covers part does not
    coverage(
        &db,
        "codex",
        "2026-11-11T09:00:00.000Z",
        "2026-11-11T12:00:00.000Z",
        "observed",
        None,
    );
    coverage(
        &db,
        "codex",
        "2026-11-10T10:00:00.000Z",
        "2026-11-10T10:30:00.000Z",
        "observed",
        None,
    );
    assert_eq!(rig.run(&["sync"]).code, 0);
    let text = rig.run(&["status"]).text;
    assert!(!text.contains("(buffer_full)"), "closed: {text}");
    assert!(
        text.contains("(adapter_error)"),
        "half covered stays open: {text}"
    );
    // an older `observed` does not take the furthest time back
    coverage(
        &db,
        "codex",
        "2026-11-01T00:00:00.000Z",
        "2026-11-02T00:00:00.000Z",
        "observed",
        None,
    );
    assert_eq!(rig.run(&["sync"]).code, 0);
    assert!(
        rig.run(&["status"])
            .text
            .contains("observed until 2026-11-12T09:00:00")
    );
}

fn status_calls(rig: &Rig) -> usize {
    rig.paths_seen()
        .iter()
        .filter(|p| *p == "/api/cli/v1/status")
        .count()
}

#[test]
fn what_the_company_authorized_is_asked_once_per_ten_minutes_and_status_always_asks() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(1));
    let before = status_calls(&rig);
    assert_eq!(rig.run(&["sync"]).code, 0);
    assert_eq!(status_calls(&rig), before + 1);
    rig.buffer(
        now_ms(),
        vec![observation("codex", "s1", "later", &at_now())],
    );
    let out = rig.run(&["sync"]);
    assert!(out.text.contains("Uploaded 1 usage event."), "{}", out.text);
    assert_eq!(
        status_calls(&rig),
        before + 1,
        "the second sync reuses the answer"
    );
    assert_eq!(rig.run(&["status"]).code, 0);
    assert_eq!(status_calls(&rig), before + 2, "`status` always asks");
    // ten minutes later it is asked again
    let saved: serde_json::Value =
        serde_json::from_str(&rig.sync_state("grantsView").unwrap()).unwrap();
    let mut old = saved.clone();
    old["at"] = json!(saved["at"].as_i64().unwrap() - 10 * 60_000);
    rig.store()
        .sync_set("grantsView", &old.to_string())
        .unwrap();
    rig.buffer(
        now_ms(),
        vec![observation("codex", "s1", "much-later", &at_now())],
    );
    assert_eq!(rig.run(&["sync"]).code, 0);
    assert_eq!(status_calls(&rig), before + 3);
}

#[test]
fn the_answer_asked_before_reading_is_the_one_the_upload_goes_by() {
    let rig = Rig::ready();
    rig.buffer(
        now_ms(),
        vec![observation(
            "codex",
            "s1",
            "october",
            "2026-10-15T10:00:00.000Z",
        )],
    );
    rig.store().forget_grants().unwrap();
    let before = status_calls(&rig);
    assert_eq!(rig.run(&["sync"]).code, 0);
    assert_eq!(rig.buffered(), 0, "from before the window: dropped at once");
    assert_eq!(status_calls(&rig), before + 1, "asked once");
}

#[test]
fn with_no_agent_on_nothing_is_asked() {
    let rig = Rig::ready();
    for agent in ["claude-code", "codex"] {
        assert_eq!(rig.run(&["disable", agent]).code, 0);
    }
    let before = rig.paths_seen().len();
    assert_eq!(rig.run(&["sync"]).code, 0);
    assert_eq!(rig.paths_seen().len(), before);
}

#[test]
fn a_refusal_over_the_authorization_asks_again_and_keeps_what_a_reused_answer_sent() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(1));
    assert_eq!(rig.run(&["sync"]).code, 0);
    // The company turns Codex off; the answer this device keeps still says it is on.
    rig.server.configure(|s| {
        s.sources.retain(|x| x["source"] != "codex");
        s.ingest
            .reject
            .insert("late".into(), "COLLECTION_NOT_AUTHORIZED".into());
    });
    rig.buffer(
        now_ms(),
        vec![observation("codex", "s1", "late", &at_now())],
    );
    let before = status_calls(&rig);
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(
        status_calls(&rig),
        before + 1,
        "asked again after the refusal"
    );
    assert!(
        out.text.contains("1 Codex item stays in the buffer"),
        "{}",
        out.text
    );
    assert_eq!(rig.buffered(), 1, "kept: the answer it went out on was old");
    assert!(rig.store().rejected_counts().unwrap().is_empty());
}

#[test]
fn a_refusal_on_a_fresh_answer_counts_and_the_next_sync_asks_again() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), vec![observation("codex", "s1", "odd", &at_now())]);
    rig.server.configure(|s| {
        s.ingest
            .reject
            .insert("odd".into(), "FIELDS_NOT_AUTHORIZED".into());
    });
    assert_eq!(rig.run(&["sync"]).code, 0);
    assert_eq!(rig.buffered(), 0);
    assert_eq!(
        rig.store().rejected_counts().unwrap(),
        [("FIELDS_NOT_AUTHORIZED".into(), 1)]
    );
    assert_eq!(
        rig.sync_state("grantsView"),
        None,
        "the answer is forgotten"
    );
    rig.buffer(now_ms(), events(1));
    let before = status_calls(&rig);
    assert_eq!(rig.run(&["sync"]).code, 0);
    assert_eq!(status_calls(&rig), before + 1);
}

#[test]
fn a_reused_answer_never_drops_an_item_as_before_the_window() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(1));
    assert_eq!(rig.run(&["sync"]).code, 0);
    // The window moved back since: the old answer would call this item too early.
    rig.server.configure(|s| {
        for source in &mut s.sources {
            source["windowStart"] = json!("2026-10-01T00:00:00Z");
        }
    });
    rig.buffer(
        now_ms(),
        vec![observation(
            "codex",
            "s1",
            "october",
            "2026-10-15T10:00:00.000Z",
        )],
    );
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains("Uploaded 1 usage event."), "{}", out.text);
    assert!(rig.store().rejected_counts().unwrap().is_empty());
}

#[test]
fn turning_a_source_on_or_off_or_signing_in_or_out_forgets_the_answer() {
    let rig = Rig::ready();
    let kept = |rig: &Rig| rig.sync_state("grantsView").is_some();
    let sync = |rig: &Rig| {
        rig.run(&["enable", "codex"]); // a paused source holds nothing
        rig.buffer(
            now_ms(),
            vec![observation(
                "codex",
                "s1",
                &format!("e{}", now_ms()),
                &at_now(),
            )],
        );
        assert_eq!(rig.run(&["sync"]).code, 0);
        assert!(kept(rig));
    };
    for step in [
        &["disable", "codex"][..],
        &["enable", "codex"][..],
        &["login"][..],
        &["logout"][..],
    ] {
        sync(&rig);
        rig.run(step);
        assert!(!kept(&rig), "{step:?}");
    }
}

#[test]
fn a_logout_while_the_authorization_is_asked_again_sends_nothing() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), events(4));
    let grants = ["grantsView", "lastAuthorization"];
    rig.store().sync_delete(&grants).unwrap();
    rig.server.configure(|s| s.status_down = true);
    let state = rig.server.state.clone();
    *rig.meanwhile.borrow_mut() = Some(Box::new(move |dir| {
        state.lock().unwrap().status_down = false;
        log_out(dir);
    }));
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(out.text.contains(messages::NOT_CONNECTED), "{}", out.text);
    assert!(rig.server.state.lock().unwrap().stored.is_empty());
    for key in grants {
        assert_eq!(rig.sync_state(key), None, "{key}");
    }
}

/// What a version before this one read and left in the buffer.
fn read_by_v1(source: &str, event: &str) -> spendbranch::contract::UsageObservation {
    let mut old = serde_json::to_value(observation(source, "s1", event, &at_now())).unwrap();
    old["parserVersion"] = json!(format!("{source}/v1"));
    serde_json::from_value(old).unwrap()
}

#[test]
fn what_v1_of_cursor_and_copilot_left_in_the_buffer_goes_as_the_version_authorized_now() {
    let rig = Rig::ready();
    rig.server.configure(|s| {
        for source in [Source::Cursor, Source::Copilot] {
            let (parser, fields) = source.reader();
            s.sources.push(json!({
                "source": source.name(), "state": "active", "parserVersion": parser,
                "fields": fields, "windowStart": "2026-11-01T00:00:00Z"
            }));
        }
    });
    for source in ["cursor", "copilot"] {
        assert_eq!(rig.run(&["enable", source]).code, 0);
    }
    rig.buffer(
        now_ms(),
        vec![read_by_v1("cursor", "c1"), read_by_v1("copilot", "p1")],
    );
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(rig.buffered(), 0);
    let sent: Vec<_> = rig.server.state.lock().unwrap().stored.clone();
    let sent: Vec<_> = sent
        .iter()
        .map(|o| o["parserVersion"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(sent, ["cursor/v2", "copilot/v2"]);
}

#[test]
fn an_older_version_that_read_other_things_is_not_renamed() {
    let rig = Rig::ready();
    rig.buffer(now_ms(), vec![read_by_v1("codex", "x1")]);
    assert_eq!(rig.run(&["sync"]).code, 0);
    let stored = rig.server.state.lock().unwrap().stored.clone();
    assert_eq!(stored[0]["parserVersion"], json!("codex/v1"));
}

#[test]
fn what_an_older_version_left_in_the_buffer_goes_without_the_four_fields_and_as_the_version_of_today()
 {
    for (source, before, now) in [
        ("claude_code", "claude-code/v3", "claude-code/v4"),
        ("codex", "codex/v3", "codex/v4"),
    ] {
        let good = serde_json::to_value(observation(source, "s1", "e1", &at_now())).unwrap();
        let mut old = good.clone();
        old["parserVersion"] = json!(before);
        old["agentRole"] = json!("main");
        old["counterOrigin"] = json!("reported_delta");
        old["sourceVersion"] = json!("2.1.300");
        let (items, invalid) = spendbranch::sync::parse_items([(1, old.to_string(), now_ms())]);
        assert!(invalid.is_empty(), "{source}");
        assert_eq!(items[0].observation.parser_version.as_str(), now);
        assert_eq!(serde_json::to_value(&items[0].observation).unwrap(), good);
    }
}
