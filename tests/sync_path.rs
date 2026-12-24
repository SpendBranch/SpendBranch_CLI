//! `sync --path`: one transcript kept outside the agent's folder, read under the folder's own
//! rules, without moving where the folder's reading stopped.
use crate::rig;

use rig::{Rig, now_ms};
use spendbranch::cli::messages as m;
use spendbranch::contract::{Iso, Source};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const DAY: i64 = 24 * 3_600_000;

fn yesterday() -> String {
    Iso::from_millis(now_ms() - DAY).unwrap().to_string()[..10].to_owned()
}

fn copy(rig: &Rig, fixture: &str, name: &str) -> PathBuf {
    let text = std::fs::read_to_string(format!("tests/fixtures/{fixture}/input.jsonl")).unwrap();
    let dir = rig.dir.path().join("backup");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, text.replace("2026-01-01", &yesterday())).unwrap();
    settled(&path);
    path
}

fn settled(path: &Path) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
}

fn stored(rig: &Rig) -> usize {
    rig.server.state.lock().unwrap().stored.len()
}

#[test]
fn a_transcript_kept_elsewhere_is_sent_once_and_the_folder_keeps_its_place() {
    let rig = Rig::ready();
    let folder = rig.dir.path().join(".claude/projects/p");
    std::fs::create_dir_all(&folder).unwrap();
    let regular = folder.join("s.jsonl");
    std::fs::copy(copy(&rig, "claude-code/basic", "regular.jsonl"), &regular).unwrap();
    settled(&regular);
    assert_eq!(rig.run(&["sync"]).code, 0);
    let cursors = rig
        .store()
        .reader_state(Source::ClaudeCode)
        .unwrap()
        .cursors;
    assert_eq!(cursors.len(), 1, "{cursors:?}");

    let other = copy(&rig, "claude-code/basic", "kept.jsonl");
    std::fs::write(
        &other,
        std::fs::read_to_string(&other)
            .unwrap()
            .replace("sess_synth_1", "sess_kept")
            .replace("req_1", "req_kept"),
    )
    .unwrap();
    settled(&other);
    let before = stored(&rig);
    let path = other.to_str().unwrap();
    let out = rig.run(&["sync", "--path", path]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains(&m::imported(path, 1)), "{}", out.text);
    assert_eq!(stored(&rig), before + 1);
    assert_eq!(
        rig.store()
            .reader_state(Source::ClaudeCode)
            .unwrap()
            .cursors,
        cursors,
        "the folder's place is not moved"
    );

    let out = rig.run(&["sync", "--path", path]);
    assert!(out.text.contains(&m::imported(path, 0)), "{}", out.text);
    assert_eq!(stored(&rig), before + 1, "nothing is sent twice");
}

#[test]
fn a_codex_rollout_is_told_by_its_name_and_a_dry_run_keeps_nothing() {
    let rig = Rig::ready();
    let rollout = copy(&rig, "codex/basic", "rollout-2026-12-01-kept.jsonl");
    let path = rollout.to_str().unwrap();
    let out = rig.run(&["sync", "--dry-run", "--path", path]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains(&m::imported(path, 2)), "{}", out.text);
    assert!(out.text.contains(&m::dry_run_end(1, 2)), "{}", out.text);
    assert_eq!(rig.buffered(), 0);
    assert_eq!(stored(&rig), 0);

    let out = rig.run(&["sync", "--path", path]);
    assert!(out.text.contains(&m::imported(path, 2)), "{}", out.text);
    assert_eq!(stored(&rig), 2);
}

#[test]
fn an_agent_that_is_off_is_not_read_through_a_file_either() {
    let rig = Rig::ready();
    assert_eq!(rig.run(&["disable", "codex"]).code, 0);
    let rollout = copy(&rig, "codex/basic", "rollout-off.jsonl");
    let out = rig.run(&["sync", "--path", rollout.to_str().unwrap()]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.contains(&m::import_off("Codex", "codex")),
        "{}",
        out.text
    );
    assert_eq!(stored(&rig), 0);
}

#[test]
fn a_file_that_is_not_a_transcript_or_is_missing_is_refused_before_anything_runs() {
    let rig = Rig::ready();
    let text = rig.dir.path().join("notes.txt");
    std::fs::write(&text, "x").unwrap();
    let out = rig.run(&["sync", "--path", text.to_str().unwrap()]);
    assert_eq!((out.code, out.text.trim()), (2, m::IMPORT_KIND));
    let gone = rig.dir.path().join("gone.jsonl");
    let out = rig.run(&["sync", "--path", gone.to_str().unwrap()]);
    assert_eq!(
        (out.code, out.text.trim().to_owned()),
        (2, m::import_missing(gone.to_str().unwrap()))
    );
    assert!(rig.sync_state("lastSyncAttemptAt").is_none());
}

#[test]
fn a_file_that_cannot_be_understood_says_so_and_imports_nothing() {
    let rig = Rig::ready();
    let dir = rig.dir.path().join("backup");
    std::fs::create_dir_all(&dir).unwrap();
    let odd = dir.join("rollout-odd.jsonl");
    std::fs::write(&odd, "not json\n".repeat(50)).unwrap();
    settled(&odd);
    let path = odd.to_str().unwrap();
    let out = rig.run(&["sync", "--path", path]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.contains(&m::import_unreadable(path)),
        "{}",
        out.text
    );
    let store = rig.store();
    let state = store.reader_state(Source::Codex).unwrap();
    assert!(state.unsupported_files.is_empty() && state.cursors.is_empty());
}
