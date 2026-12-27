//! Reading a VS Code chat whose lines are full of text must keep only the metadata. One test
//! only (process-wide counter).
use spendbranch::contract::Iso;
use spendbranch::readers::copilot;
use spendbranch::sources::outcome::ReaderState;
use std::{fs, io::Write};

mod common;
use common::extra_peak;

#[global_allocator]
static ALLOC: common::Counting = common::Counting;

#[test]
fn a_chat_with_lines_of_15_mib_is_read_within_the_budget_of_sync() {
    let dir = tempfile::tempdir().unwrap();
    let chats = dir.path().join("empty-window");
    fs::create_dir_all(&chats).unwrap();
    let text = "SYNTHETIC PROMPT \\\"quoted\\\" ".repeat((15 << 20) / 28);
    let path = chats.join("a.jsonl");
    let mut f = fs::File::create(&path).unwrap();
    writeln!(
        f,
        r#"{{"kind":0,"v":{{"sessionId":"s1","requests":[{{"requestId":"r1","timestamp":1780000000000,"modelId":"copilot/gpt-test-1","message":{{"text":"{text}"}},"result":{{"metadata":{{"promptTokens":7,"outputTokens":3}}}}}}]}}}}"#
    )
    .unwrap();
    writeln!(
        f,
        r#"{{"kind":1,"k":["inputState","inputText"],"v":"{text}"}}"#
    )
    .unwrap();
    writeln!(
        f,
        r#"{{"kind":1,"k":["requests",0,"response"],"v":["{text}"]}}"#
    )
    .unwrap();
    writeln!(
        f,
        r#"{{"kind":1,"k":["requests",0,"responseId"],"v":"p1"}}"#
    )
    .unwrap();
    drop((f, text));
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let f = fs::OpenOptions::new().write(true).open(&path).unwrap();
    f.set_modified(old).unwrap();

    let cfg = copilot::Config {
        root: dir.path().join("none"),
        chat_roots: Vec::new(),
        empty_window_roots: vec![chats],
        home: None,
    };
    let now = Iso::parse("2026-06-01T12:00:00Z").unwrap();
    let (peak, out) = extra_peak(|| copilot::read(&cfg, &ReaderState::default(), now));
    let ids: Vec<_> = out
        .observations
        .iter()
        .map(|o| o.external_event_id.as_str())
        .collect();
    assert_eq!(ids, ["p1"]);
    assert!(
        peak < 26 << 20,
        "copilot reader used {peak} extra bytes for a line of 15 MiB"
    );
}
