//! What a person keeps from leaving this machine: a paused agent. Journeys through the real
//! readers, with synthetic sessions in the rig's own home.
use crate::rig;

use rig::{Rig, now_ms, observation};
use serde_json::{Value, json};
use spendbranch::contract::{Iso, Source};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    time::{Duration, SystemTime},
};

const MINUTE: i64 = 60_000;

/// The time `ms_ago` before now (negative: after now).
fn at(ms_ago: i64) -> String {
    Iso::from_millis(now_ms() - ms_ago).unwrap().to_string()
}

/// Adds lines to a session file, which then looks settled (written an hour ago).
fn append(path: &PathBuf, lines: &[Value]) {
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
fn claude(request: &str, cwd: &str, ms_ago: i64) -> Value {
    json!({
        "type": "assistant", "sessionId": "sess-1", "requestId": request, "timestamp": at(ms_ago),
        "version": "2.1.300", "cwd": cwd,
        "message": {"id": format!("m_{request}"), "model": "claude-test-1",
            "usage": {"input_tokens": 10, "output_tokens": 5,
                      "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}}
    })
}

fn claude_file(rig: &Rig, name: &str) -> PathBuf {
    rig.dir
        .path()
        .join(".claude/projects/p")
        .join(format!("{name}.jsonl"))
}

fn codex_file(rig: &Rig, thread: &str) -> PathBuf {
    rig.dir
        .path()
        .join(".codex/sessions/2026")
        .join(format!("rollout-{thread}.jsonl"))
}

/// The first line of a Codex rollout, started in `cwd`.
fn codex_meta(thread: &str, cwd: &str) -> Value {
    json!({"timestamp": at(60 * MINUTE), "type": "session_meta", "ordinal": 0,
        "payload": {"id": thread, "cli_version": "0.160.0", "cwd": cwd}})
}

/// One Codex turn with its answer, at `ordinal` and `ordinal + 1`.
fn codex_turn(response: &str, ordinal: u64, ms_ago: i64) -> [Value; 2] {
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
fn sent(rig: &Rig) -> Vec<String> {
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

fn sync(rig: &Rig) {
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
}

// --- disable is a real pause -------------------------------------------------------------

#[test]
fn disable_drops_what_was_waiting_so_no_later_sync_sends_it() {
    let rig = Rig::ready();
    rig.buffer(
        now_ms(),
        vec![
            observation("codex", "s1", "codex-1", &at(MINUTE)),
            observation("claude_code", "s2", "claude-1", &at(MINUTE)),
        ],
    );
    let gap = spendbranch::sources::coverage::failure_now(
        Source::Codex,
        Iso::from_millis(now_ms()).unwrap(),
        spendbranch::contract::GapReason::AdapterError,
    );
    rig.store().add_pending_coverage(&[gap]).unwrap();

    assert_eq!(rig.run(&["disable", "codex"]).code, 0);
    assert_eq!(rig.store().pending_counts().unwrap(), (1, 0));
    sync(&rig);
    assert_eq!(sent(&rig), ["claude-1"]);
}

#[test]
fn turning_an_agent_on_again_never_reads_what_happened_before_that() {
    let rig = Rig::ready();
    let codex = codex_file(&rig, "thread-1");
    append(&codex, &[codex_meta("thread-1", "/synthetic/work")]);
    // Used before `disable` and never read, then used while off.
    append(&codex, &codex_turn("codex-before", 1, 30 * MINUTE));
    append(
        &claude_file(&rig, "a"),
        &[claude("claude-before", "/synthetic/work", 30 * MINUTE)],
    );
    for agent in ["codex", "claude-code"] {
        assert_eq!(rig.run(&["disable", agent]).code, 0);
    }
    append(&codex, &codex_turn("codex-off", 3, 20 * MINUTE));
    append(
        &claude_file(&rig, "a"),
        &[claude("claude-off", "/synthetic/work", 20 * MINUTE)],
    );
    for agent in ["codex", "claude-code"] {
        assert_eq!(rig.run(&["enable", agent]).code, 0);
    }
    append(&codex, &codex_turn("codex-after", 5, 0));
    append(
        &claude_file(&rig, "a"),
        &[claude("claude-after", "/synthetic/work", 0)],
    );
    // A forked session copies the history into a new file.
    append(
        &claude_file(&rig, "fork"),
        &[claude("claude-off", "/synthetic/work", 20 * MINUTE)],
    );

    std::thread::sleep(Duration::from_millis(20)); // the read comes after the events
    sync(&rig);
    assert_eq!(sent(&rig), ["claude-after", "codex-after"]);
    // Coverage never says the paused time was observed.
    let coverage = rig.server.state.lock().unwrap().stored_coverage.clone();
    assert!(!coverage.is_empty());
    let floor = at(MINUTE);
    for report in coverage {
        assert!(
            report["from"].as_str().unwrap() > floor.as_str(),
            "{report}"
        );
    }
}

#[test]
fn an_answer_that_arrives_after_a_disable_puts_nothing_back_in_the_buffer() {
    use spendbranch::infra::store::{Change, SpoolLimits};
    use spendbranch::sources::outcome::ReadOutcome;
    let rig = Rig::ready();
    rig.buffer(
        now_ms(),
        vec![observation("codex", "s1", "codex-1", &at(MINUTE))],
    );
    let mut store = rig.store();
    let held = store.queued(&["codex"], i64::MAX, 10).unwrap();
    assert_eq!(rig.run(&["disable", "codex"]).code, 0);
    // The batch in flight is told to try again...
    store
        .apply(&Change {
            requeue: held,
            ..Change::default()
        })
        .unwrap();
    // ...and a read that was going on when `disable` was typed finishes.
    let mut late = ReadOutcome::empty(Source::Codex, Iso::from_millis(now_ms()).unwrap());
    late.observations = vec![observation("codex", "s1", "codex-2", &at(MINUTE))];
    store.commit_read(&late, SpoolLimits::default()).unwrap();
    assert_eq!(store.pending_counts().unwrap(), (0, 0));
}
