//! The whole program with the four agents on one computer: what `setup` turns on, what one
//! `sync` sends, and what never leaves the machine.
use crate::rig;

use flate2::read::GzDecoder;
use rig::{Rig, now_ms};
use serde_json::{Value, json};
use spendbranch::contract::Iso;
use spendbranch::sources::Source;
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::Path,
    time::{Duration, SystemTime},
};

/// Planted in every place an agent keeps text that is not metadata.
const SECRET: &str = "SECRET-TEXT";
/// The project's folder: its name stays on the computer too.
const FOLDER: &str = "PRIVATE-FOLDER";

fn write(path: &Path, lines: &[Value]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    fs::write(path, text).unwrap();
    // The last answer of a file still being written waits: this one was closed an hour ago.
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
}

/// One answer in each agent's own files, inside this rig's home.
fn all_agents(rig: &Rig) {
    // A day ago: a fixed date would one day be older than what the readers go back to.
    let at_ms = now_ms() - 24 * 60 * 60 * 1000;
    let at = Iso::from_millis(at_ms).unwrap().to_string();
    let home = rig.dir.path();
    let project = home.join(FOLDER);
    fs::create_dir_all(&project).unwrap();
    let uri = format!(
        "file:///{}",
        project
            .to_str()
            .unwrap()
            .replace('\\', "/")
            .trim_start_matches('/')
    );

    write(
        &home.join(".claude/projects/p/claude-s.jsonl"),
        &[
            json!({"type": "user", "sessionId": "claude-s", "timestamp": at, "cwd": project,
                   "message": {"role": "user", "content": SECRET}}),
            json!({"type": "assistant", "sessionId": "claude-s", "uuid": "u1", "requestId": "r1",
                   "timestamp": at, "cwd": project, "version": "2.1.300",
                   "message": {"id": "m1", "model": "claude-sonnet-4-5", "stop_reason": "end_turn",
                               "content": [{"type": "text", "text": SECRET}],
                               "usage": {"input_tokens": 10, "output_tokens": 5}}}),
        ],
    );

    let thread = "0193a2b4-c5d6-7e8f-9a0b-1c2d3e4f5a6b";
    let usage = json!({"input_tokens": 20, "cached_input_tokens": 0, "cache_write_input_tokens": 0,
                       "output_tokens": 6, "reasoning_output_tokens": 0, "total_tokens": 26});
    let line = |ordinal: u32, kind: &str, payload: Value| json!({"timestamp": at, "ordinal": ordinal, "type": kind, "payload": payload});
    write(
        &home.join(format!(
            ".codex/sessions/2026/11/15/rollout-2026-11-15T10-00-00-{thread}.jsonl"
        )),
        &[
            line(
                0,
                "session_meta",
                json!({"id": thread, "cwd": project, "cli_version": "0.160.0",
                       "model_provider": "openai", "instructions": SECRET}),
            ),
            line(
                1,
                "turn_context",
                json!({"turn_id": "t1", "cwd": project, "model": "gpt-5", "summary": SECRET}),
            ),
            line(
                2,
                "response_item",
                json!({"type": "message", "content": [{"text": SECRET}]}),
            ),
            line(
                3,
                "token_usage_record",
                json!({"thread_id": thread, "turn_id": "t1", "response_id": "resp-1", "usage": usage, "thread_token_usage": usage}),
            ),
        ],
    );

    let cursor = home.join(".config/Cursor/User/globalStorage");
    fs::create_dir_all(&cursor).unwrap();
    let db = rusqlite::Connection::open(cursor.join("state.vscdb")).unwrap();
    db.execute_batch("CREATE TABLE cursorDiskKV (key TEXT PRIMARY KEY, value TEXT)")
        .unwrap();
    for (key, value) in [
        (
            "composerData:cursor-s",
            json!({"workspace": uri, "text": SECRET}),
        ),
        (
            "bubbleId:cursor-s:b1",
            json!({"bubbleId": "b1", "createdAt": at_ms, "text": SECRET,
                   "modelInfo": {"modelName": "gpt-5"},
                   "tokenCount": {"inputTokens": 30, "outputTokens": 7}}),
        ),
    ] {
        db.execute(
            "INSERT INTO cursorDiskKV VALUES (?1, ?2)",
            [key, &value.to_string()],
        )
        .unwrap();
    }

    let workspace = home.join(".config/Code/User/workspaceStorage/w1");
    write(&workspace.join("workspace.json"), &[json!({"folder": uri})]);
    write(
        &workspace.join("chatSessions/copilot-s.jsonl"),
        &[
            json!({"kind": 0, "v": {"sessionId": "copilot-s", "requests": []}}),
            json!({"kind": 2, "k": ["requests"], "v": [{
                "requestId": "q1", "responseId": "a1", "timestamp": at_ms,
                "responseTimestamp": at_ms + 1000, "modelId": "copilot/gpt-5",
                "message": {"text": SECRET}, "response": [{"value": SECRET}],
                "result": {"metadata": {"resolvedModel": "gpt-5", "promptTokens": 40,
                                        "outputTokens": 8}}}]}),
        ],
    );
}

/// The company authorized the four of them.
fn authorize_all(rig: &Rig) {
    rig.server.configure(|s| {
        s.sources = Source::ALL
            .into_iter()
            .map(|source| {
                let (parser, fields) = source.reader();
                json!({"source": source.name(), "state": "active", "parserVersion": parser,
                       "fields": fields, "windowStart": "2026-11-01T00:00:00Z"})
            })
            .collect();
    });
}

/// Every body that left the computer, as text.
fn sent(rig: &Rig) -> String {
    let mut all = String::new();
    for request in rig.server.seen() {
        let mut plain = String::new();
        if GzDecoder::new(&request.body[..])
            .read_to_string(&mut plain)
            .is_err()
        {
            plain = String::from_utf8(request.body).unwrap();
        }
        all.push_str(&plain);
        all.push('\n');
    }
    all
}

/// The input tokens the server has, by source.
fn stored(rig: &Rig) -> BTreeMap<String, u64> {
    let mut by_source = BTreeMap::new();
    for o in &rig.server.state.lock().unwrap().stored {
        *by_source
            .entry(o["source"].as_str().unwrap().to_owned())
            .or_default() += o["counters"]["inputTokens"].as_u64().unwrap();
    }
    by_source
}

fn expected() -> BTreeMap<String, u64> {
    [
        ("claude_code", 10),
        ("codex", 20),
        ("cursor", 30),
        ("copilot", 40),
    ]
    .map(|(source, tokens)| (source.to_owned(), tokens))
    .into()
}

#[test]
fn setup_and_one_sync_cover_the_four_agents_and_send_only_metadata() {
    let rig = Rig::new();
    authorize_all(&rig);
    all_agents(&rig);

    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 0, "{}", out.text);
    for source in Source::ALL {
        assert!(
            rig.store().source_enabled(source).unwrap(),
            "{} is off:\n{}",
            source.arg(),
            out.text
        );
    }

    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(stored(&rig), expected(), "{}", out.text);
    assert_eq!(rig.buffered(), 0);

    let bodies = sent(&rig);
    assert!(bodies.contains("copilot-s"), "the bodies were not read");
    let home = rig.dir.path().to_str().unwrap();
    // As JSON writes it: on Windows each `\\` is doubled.
    let written = home.replace('\\', "\\\\");
    for private in [SECRET, FOLDER, home, &written] {
        assert!(!bodies.contains(private), "`{private}` left the computer");
    }
    for entry in fs::read_dir(rig.dir.path()).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let bytes = fs::read(&path).unwrap();
            assert!(
                !bytes.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()),
                "{} keeps the text of a conversation",
                path.display()
            );
        }
    }

    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(stored(&rig), expected(), "nothing is counted twice");
}

#[test]
fn a_paused_agent_and_a_folder_left_out_send_nothing_whichever_the_agent() {
    for paused in Source::ALL {
        let rig = Rig::new();
        authorize_all(&rig);
        all_agents(&rig);
        assert_eq!(rig.run(&["login"]).code, 0);
        for source in Source::ALL {
            assert_eq!(rig.run(&["enable", source.arg()]).code, 0);
        }
        assert_eq!(rig.run(&["disable", paused.arg()]).code, 0);
        assert_eq!(rig.run(&["sync"]).code, 0);
        let mut others = expected();
        others.remove(paused.name());
        assert_eq!(stored(&rig), others, "{} is paused", paused.arg());
    }

    let rig = Rig::new();
    authorize_all(&rig);
    all_agents(&rig);
    assert_eq!(rig.run(&["login"]).code, 0);
    for source in Source::ALL {
        assert_eq!(rig.run(&["enable", source.arg()]).code, 0);
    }
    let folder = rig.dir.path().join(FOLDER);
    let out = rig.run(&["projects", "exclude", folder.to_str().unwrap()]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(rig.run(&["sync"]).code, 0);
    assert_eq!(stored(&rig), BTreeMap::new(), "the folder is left out");
}
