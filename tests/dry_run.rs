//! `sync --dry-run`: the same uploads, and nothing sent or changed.
use crate::rig;
use crate::sessions::{
    MINUTE, PERSONAL, WORK, append, at, bodies, choose, chosen, claude, claude_file, dry_run, sent,
    sync, work_and_play, would_send,
};

use rig::{Rig, now_ms, observation};
use serde_json::json;
use spendbranch::cli::messages as m;
use spendbranch::sources::folders::Mode;
use std::{
    fs::{self},
    path::Path,
};

const WORK_IDS: [&str; 4] = ["claude-w", "claude-wsub", "codex-w", "codex-wsub"];

#[test]
fn a_dry_run_shows_the_uploads_and_sends_and_changes_nothing() {
    let rig = Rig::ready();
    choose(&rig, Mode::Except, &[PERSONAL], 60 * MINUTE);
    work_and_play(&rig, MINUTE);
    let requests = rig.paths_seen().len();

    let out = dry_run(&rig);
    assert_eq!(would_send(&out.text), WORK_IDS);
    assert!(out.text.contains("Nothing was sent"), "{}", out.text);
    assert!(!out.text.contains("synthetic/"), "{}", out.text);
    let schema = Path::new(env!("CARGO_MANIFEST_DIR")).join("schema/ingest-v1.json");
    let schema = serde_json::from_str(&fs::read_to_string(schema).unwrap()).unwrap();
    let schema = jsonschema::validator_for(&schema).unwrap();
    for body in bodies(&out.text) {
        assert!(schema.is_valid(&body), "{body}");
    }
    assert_eq!(rig.paths_seen().len(), requests, "the server is not asked");
    assert_eq!(rig.buffered(), 0);
    assert_eq!(rig.sync_state("lastSyncAttemptAt"), None);

    // A second one says the same, and the real run sends exactly that.
    assert_eq!(would_send(&dry_run(&rig).text), WORK_IDS);
    sync(&rig);
    assert_eq!(sent(&rig), WORK_IDS);
}

#[test]
fn a_dry_run_includes_what_already_waits_in_the_buffer() {
    let rig = Rig::ready();
    rig.buffer(
        now_ms(),
        vec![observation("codex", "s1", "codex-1", &at(MINUTE))],
    );
    assert_eq!(would_send(&dry_run(&rig).text), ["codex-1"]);
    assert_eq!(rig.buffered(), 1);
}

#[test]
fn a_dry_run_uses_the_last_authorization_saved_here_and_says_so() {
    let rig = Rig::ready();
    work_and_play(&rig, MINUTE);
    let out = dry_run(&rig);
    assert!(
        out.text.contains("answer from less than an hour ago"),
        "{}",
        out.text
    );

    rig.store().sync_delete(&["lastAuthorization"]).unwrap();
    let out = dry_run(&rig);
    assert!(
        out.text.contains(m::DRY_RUN_NO_AUTHORIZATION),
        "{}",
        out.text
    );
    assert_eq!(would_send(&out.text).len(), 6);

    // The company authorizes Claude Code alone, from now on.
    rig.server.configure(|s| {
        s.sources.retain(|x| x["source"] == "claude_code");
        s.sources[0]["windowStart"] = json!(at(0));
    });
    append(
        &claude_file(&rig, "late"),
        &[claude("claude-first", WORK, 2 * MINUTE)],
    );
    rig.buffer(
        now_ms(),
        vec![observation("codex", "s1", "codex-1", &at(MINUTE))],
    );
    sync(&rig); // asks the server
    rig.buffer(
        now_ms(),
        vec![observation("claude_code", "s9", "claude-old", &at(MINUTE))],
    );
    let out = dry_run(&rig);
    assert!(would_send(&out.text).is_empty(), "{}", out.text);
    assert!(
        out.text.contains("events of Codex stay here"),
        "{}",
        out.text
    );
    assert!(
        out.text
            .contains("1 event would be dropped: from before the collection window"),
        "{}",
        out.text
    );
}

#[test]
fn a_dry_run_needs_a_connected_device_and_belongs_to_sync_alone() {
    let rig = Rig::new();
    let out = rig.run(&["sync", "--dry-run"]);
    assert_eq!(out.code, 1);
    assert!(out.text.contains(m::NOT_CONNECTED), "{}", out.text);
    for args in [
        &["uninstall", "--dry-run", "--yes"][..],
        &["projects", "all", "--dry-run"],
    ] {
        assert_eq!(rig.run(args).code, 2, "{args:?}");
    }
    assert!(rig.system.removed.borrow().is_empty());
    assert_eq!(chosen(&rig), None);
}

#[test]
fn what_the_hook_starts_keeps_the_same_filter() {
    let rig = Rig::ready();
    choose(&rig, Mode::Except, &[PERSONAL], 60 * MINUTE);
    work_and_play(&rig, MINUTE);
    rig.claude_event("Stop");
    assert_eq!(rig.run(&["hook", "claude-code", "Stop"]).code, 0);
    // The schedule runs the same `sync`.
    let args = rig.system.spawned.borrow()[0].1.clone();
    assert_eq!(args, ["sync"]);
    sync(&rig);
    assert_eq!(sent(&rig), WORK_IDS);
}

#[test]
fn a_dry_run_judges_an_account_switch_like_the_real_run_and_remembers_nothing() {
    let rig = Rig::ready();
    let log_in = |organization: &str| {
        let account = json!({"oauthAccount": {"organizationUuid": organization}});
        fs::write(rig.dir.path().join(".claude.json"), account.to_string()).unwrap();
    };
    log_in("org_a");
    append(
        &claude_file(&rig, "sess-1"),
        &[claude("first", WORK, 2 * MINUTE)],
    );
    sync(&rig);
    let remembered = rig.store().meta_get("claude_account").unwrap();
    assert!(remembered.as_deref().unwrap().contains("org_a"));

    log_in("org_b");
    // One session goes on, another begins after the switch: neither says whose it is.
    append(
        &claude_file(&rig, "sess-1"),
        &[claude("second", WORK, MINUTE)],
    );
    let mut third = claude("third", WORK, -MINUTE);
    third["sessionId"] = json!("sess-2");
    append(&claude_file(&rig, "sess-2"), &[third]);
    let out = dry_run(&rig);
    let preview = bodies(&out.text);
    let would_pay: Vec<_> = preview[0]["observations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| (o["externalEventId"].as_str(), o["payerAccountRef"].as_str()))
        .collect();
    assert_eq!(
        would_pay,
        [(Some("second"), None), (Some("third"), None)],
        "{}",
        out.text
    );
    assert_eq!(rig.store().meta_get("claude_account").unwrap(), remembered);

    sync(&rig);
    let stored = rig.server.state.lock().unwrap().stored.clone();
    let payers: Vec<_> = stored
        .iter()
        .map(|o| (o["externalEventId"].as_str(), o["payerAccountRef"].as_str()))
        .collect();
    assert_eq!(
        payers,
        [
            (Some("first"), Some("org_a")),
            (Some("second"), None),
            (Some("third"), None)
        ]
    );
    let after = rig.store().meta_get("claude_account").unwrap().unwrap();
    assert!(after.contains("org_b"), "{after}");
}

// --- an authorization made for something else than this build reads ------------------------
