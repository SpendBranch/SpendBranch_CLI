//! Session files of Claude Code and Codex in a rig's home, and what of them was sent.
use crate::rig;

use rig::{Rig, now_ms};
use serde_json::{Value, json};
use spendbranch::contract::Iso;
use spendbranch::sources::folders::{Folder, Mode, Rule};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    time::{Duration, SystemTime},
};

pub const MINUTE: i64 = 60_000;

/// The time `ms_ago` before now (negative: after now).
pub fn at(ms_ago: i64) -> String {
    Iso::from_millis(now_ms() - ms_ago).unwrap().to_string()
}

/// Adds lines to a session file, which then looks settled (written an hour ago).
pub fn append(path: &PathBuf, lines: &[Value]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    for line in lines {
        writeln!(file, "{line}").unwrap();
    }
    file.set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
}

/// One Claude Code answer, made in `cwd`.
pub fn claude(request: &str, cwd: &str, ms_ago: i64) -> Value {
    json!({
        "type": "assistant", "sessionId": "sess-1", "requestId": request, "timestamp": at(ms_ago),
        "version": "2.1.300", "cwd": cwd,
        "message": {"id": format!("m_{request}"), "model": "claude-test-1",
            "usage": {"input_tokens": 10, "output_tokens": 5,
                      "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}}
    })
}

pub fn claude_file(rig: &Rig, name: &str) -> PathBuf {
    rig.dir
        .path()
        .join(".claude/projects/p")
        .join(format!("{name}.jsonl"))
}

pub fn codex_file(rig: &Rig, thread: &str) -> PathBuf {
    rig.dir
        .path()
        .join(".codex/sessions/2026")
        .join(format!("rollout-{thread}.jsonl"))
}

/// The first line of a Codex rollout, started in `cwd`.
pub fn codex_meta(thread: &str, cwd: &str) -> Value {
    json!({"timestamp": at(60 * MINUTE), "type": "session_meta", "ordinal": 0,
        "payload": {"id": thread, "cli_version": "0.160.0", "cwd": cwd}})
}

/// One Codex turn with its answer, at `ordinal` and `ordinal + 1`.
pub fn codex_turn(response: &str, ordinal: u64, ms_ago: i64) -> [Value; 2] {
    let usage = json!({"input_tokens": 100, "cached_input_tokens": 0, "cache_write_input_tokens": 0,
        "output_tokens": 20, "reasoning_output_tokens": 0, "total_tokens": 120});
    [
        json!({"timestamp": at(ms_ago), "type": "turn_context", "ordinal": ordinal,
            "payload": {"turn_id": format!("turn-{response}"), "model": "gpt-test-1"}}),
        json!({"timestamp": at(ms_ago), "type": "token_usage_record", "ordinal": ordinal + 1,
            "payload": {"turn_id": format!("turn-{response}"), "response_id": response, "usage": usage}}),
    ]
}

/// The ids of the events the server stored, sorted.
pub fn sent(rig: &Rig) -> Vec<String> {
    let mut ids: Vec<String> = rig
        .server
        .state
        .lock()
        .unwrap()
        .stored
        .iter()
        .map(|o| o["externalEventId"].as_str().unwrap().to_owned())
        .collect();
    ids.sort();
    ids
}

pub fn sync(rig: &Rig) {
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
}

// --- disable is a real pause -------------------------------------------------------------

pub const WORK: &str = "/synthetic/work";

pub const PERSONAL: &str = "/synthetic/personal";

pub fn rule(mode: Mode, folders: &[&str]) -> Rule {
    Rule {
        mode,
        folders: folders
            .iter()
            .map(|f| Folder {
                path: f.to_string(),
                real: None,
            })
            .collect(),
    }
}

/// Puts the rule in force from `ms_ago` before now.
pub fn choose(rig: &Rig, mode: Mode, folders: &[&str], ms_ago: i64) {
    rig.store()
        .set_folder_rule(&rule(mode, folders), now_ms() - ms_ago)
        .unwrap();
}

/// One answer of each agent in each of: work, a folder under work, personal.
pub fn work_and_play(rig: &Rig, ms_ago: i64) {
    let under = format!("{WORK}/api");
    let answers = [("w", WORK), ("wsub", under.as_str()), ("p", PERSONAL)];
    for (i, (name, cwd)) in answers.iter().enumerate() {
        append(
            &claude_file(rig, name),
            &[claude(&format!("claude-{name}"), cwd, ms_ago)],
        );
        let thread = format!("thread-{i}");
        let file = codex_file(rig, &thread);
        append(&file, &[codex_meta(&thread, cwd)]);
        append(&file, &codex_turn(&format!("codex-{name}"), 1, ms_ago));
    }
}

pub fn nothing_of(rig: &Rig, banned: &str) {
    let state = rig.server.state.lock().unwrap();
    let wire = format!("{:?}{:?}", state.stored, state.stored_coverage);
    assert!(!wire.contains(banned), "{wire}");
}

/// Nothing is authorized for a moment: what is read waits in the buffer.
pub fn authorized(rig: &Rig, on: bool) {
    rig.server.configure(|s| {
        for source in &mut s.sources {
            source["state"] = json!(if on { "active" } else { "expired" });
        }
    });
    rig.store().forget_grants().unwrap();
}

/// A folder in the rig's own home, as the person would type it in full.
pub fn folder(rig: &Rig, name: &str) -> String {
    let path = rig.dir.path().join(name);
    fs::create_dir_all(&path).unwrap();
    path.to_str().unwrap().to_owned()
}

/// The rule in force: its mode and the folders as they were named.
pub fn chosen(rig: &Rig) -> Option<(Mode, Vec<String>)> {
    let filter = rig.store().folder_filter().unwrap();
    filter
        .current()
        .map(|r| (r.mode, r.folders.iter().map(|f| f.path.clone()).collect()))
}

pub fn projects(rig: &Rig, args: &[&str]) -> rig::Out {
    let mut all = vec!["projects"];
    all.extend_from_slice(args);
    rig.run(&all)
}

/// The upload bodies a dry run printed.
pub fn bodies(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|l| l.starts_with('{'))
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// The event ids in those bodies, sorted.
pub fn would_send(text: &str) -> Vec<String> {
    let mut ids: Vec<String> = bodies(text)
        .iter()
        .flat_map(|b| b["observations"].as_array().cloned().unwrap_or_default())
        .map(|o| o["externalEventId"].as_str().unwrap().to_owned())
        .collect();
    ids.sort();
    ids
}

pub fn dry_run(rig: &Rig) -> rig::Out {
    let out = rig.run(&["sync", "--dry-run"]);
    assert_eq!(out.code, 0, "{}", out.text);
    out
}

/// Events and coverage ranges of `source` that reached the server.
pub fn reached(rig: &Rig, source: &str) -> (usize, usize) {
    let s = rig.server.state.lock().unwrap();
    let of = |list: &[Value]| list.iter().filter(|v| v["source"] == source).count();
    (of(&s.stored), of(&s.stored_coverage))
}

pub fn asked(rig: &Rig) -> usize {
    let status = |p: &&String| *p == "/api/cli/v1/status";
    rig.paths_seen().iter().filter(status).count()
}

pub fn remembered(rig: &Rig) -> i64 {
    rusqlite::Connection::open(rig.dir.path().join("state.db"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM folder_repository", [], |r| r.get(0))
        .unwrap()
}
