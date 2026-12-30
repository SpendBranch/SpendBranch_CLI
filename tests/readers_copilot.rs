//! GitHub Copilot reader against temporary VS Code session directories only.
use serde_json::json;
use spendbranch::contract::{CoverageState, GapReason, Iso, Source};
use spendbranch::infra::store::{Commit, SpoolLimits, Store};
use spendbranch::readers::copilot::{Config, read};
use spendbranch::readers::named_folder;
use spendbranch::sources::folders::{Mode, Rule};
use spendbranch::sources::outcome::ReadOutcome;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

fn now() -> Iso {
    Iso::parse("2026-06-01T12:00:00Z").unwrap()
}

fn path_to_uri(dir: &Path) -> String {
    let raw = dir.to_string_lossy().replace('\\', "/");
    if raw.starts_with('/') {
        format!("file://{raw}")
    } else {
        format!("file:///{raw}")
    }
}

struct Rig {
    root: tempfile::TempDir,
    store: Store,
    _data: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(data.path()).unwrap();
        Self {
            root: tempfile::tempdir().unwrap(),
            store,
            _data: data,
        }
    }

    fn ws_root(&self) -> PathBuf {
        self.root.path().join("Code/User/workspaceStorage")
    }

    fn empty_root(&self) -> PathBuf {
        self.root
            .path()
            .join("Code/User/globalStorage/emptyWindowChatSessions")
    }

    fn write_chat(&self, path: &Path, lines: &[serde_json::Value]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut f = File::create(path).unwrap();
        for line in lines {
            writeln!(f, "{line}").unwrap();
        }
        f.set_modified(SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
    }

    fn config(&self) -> Config {
        Config {
            chat_roots: vec![self.ws_root()],
            empty_window_roots: vec![self.empty_root()],
            home: None,
        }
    }

    fn collect(&mut self) -> ReadOutcome {
        let outcome = read(
            &self.config(),
            &self.store.reader_state(Source::Copilot).unwrap(),
            now(),
        );
        assert_eq!(
            self.store
                .commit_read(&outcome, SpoolLimits::default())
                .unwrap(),
            Commit::Stored
        );
        outcome
    }
}

#[test]
fn reads_workspace_and_empty_window_chat_sessions_and_dedupes() {
    let mut rig = Rig::new();
    let repo_dir = rig.root.path().join("portal");
    fs::create_dir_all(&repo_dir).unwrap();

    let ws_dir = rig.ws_root().join("ws-1");
    fs::create_dir_all(&ws_dir).unwrap();
    fs::write(
        ws_dir.join("workspace.json"),
        json!({ "folder": path_to_uri(&repo_dir) }).to_string(),
    )
    .unwrap();

    rig.write_chat(
        &ws_dir.join("chatSessions/chat-1.jsonl"),
        &[
            json!({
                "kind": 0,
                "v": {
                    "sessionId": "cop-ws-1",
                    "inputState": { "selectedModel": { "metadata": { "auth": { "accountLabel": "pilot-user" } } } }
                }
            }),
            json!({
                "kind": 2,
                "v": [{
                    "requestId": "req-1",
                    "responseId": "resp-1",
                    "timestamp": 1780310000000_i64,
                    "responseTimestamp": 1780310001000_i64,
                    "modelId": "copilot/gpt-4o",
                    "message": { "text": "SECRET_COPILOT_PROMPT" },
                    "result": {
                        "metadata": {
                            "resolvedModel": "gpt-4o",
                            "promptTokens": 80,
                            "outputTokens": 30
                        }
                    }
                }]
            }),
        ],
    );

    rig.write_chat(
        &rig.empty_root().join("empty-1.jsonl"),
        &[
            json!({
                "kind": 0,
                "v": { "sessionId": "cop-empty-1" }
            }),
            json!({
                "kind": 2,
                "v": [{
                    "requestId": "req-2",
                    "responseId": "resp-2",
                    "timestamp": 1780310002000_i64,
                    "modelId": "gpt-4.1",
                    "promptTokens": 25,
                    "completionTokens": 15
                }]
            }),
        ],
    );

    let first = rig.collect();
    assert_eq!(first.observations.len(), 2);
    assert_eq!(first.observations.len(), first.folders.len());
    assert!(
        first
            .observations
            .iter()
            .all(|o| o.source == Source::Copilot)
    );
    assert!(
        first
            .coverage
            .iter()
            .any(|c| c.state() == CoverageState::Observed)
    );

    let wire = serde_json::to_string(&first.observations).unwrap();
    assert!(!wire.contains("SECRET_COPILOT_PROMPT"));
    assert!(!wire.contains("portal"));

    let schema_text = include_str!("../schema/ingest-v1.json");
    let schema: serde_json::Value = serde_json::from_str(schema_text).unwrap();
    let batch = json!({
        "contractVersion": "ingest/v1",
        "installationId": "0193a2b4-c5d6-7e8f-9a0b-1c2d3e4f5a6b",
        "observations": first.observations,
        "coverage": first.coverage,
    });
    assert!(
        jsonschema::is_valid(&schema, &batch),
        "batch must fit ingest-v1.json"
    );

    let second = rig.collect();
    assert!(second.observations.is_empty());
}

#[test]
fn applies_folder_filter_from_workspace_json() {
    let mut rig = Rig::new();
    let keep_dir = rig.root.path().join("client-a");
    let skip_dir = rig.root.path().join("personal");
    fs::create_dir_all(&keep_dir).unwrap();
    fs::create_dir_all(&skip_dir).unwrap();

    let (keep_folder, ok) = named_folder(&keep_dir.to_string_lossy(), None);
    assert!(ok);
    let rule = Rule {
        mode: Mode::Only,
        folders: vec![keep_folder],
    };
    rig.store.set_folder_rule(&rule, 0).unwrap();

    for (ws_name, dir, sid, rid) in [
        ("ws-keep", &keep_dir, "sid-keep", "resp-keep"),
        ("ws-skip", &skip_dir, "sid-skip", "resp-skip"),
    ] {
        let ws_dir = rig.ws_root().join(ws_name);
        fs::create_dir_all(&ws_dir).unwrap();
        fs::write(
            ws_dir.join("workspace.json"),
            json!({ "folder": path_to_uri(dir) }).to_string(),
        )
        .unwrap();
        rig.write_chat(
            &ws_dir.join("chatSessions/s.jsonl"),
            &[
                json!({ "kind": 0, "v": { "sessionId": sid } }),
                json!({
                    "kind": 2,
                    "v": [{
                        "requestId": rid,
                        "responseId": rid,
                        "timestamp": 1780310000000_i64,
                        "modelId": "gpt-4o",
                        "promptTokens": 10,
                        "completionTokens": 5
                    }]
                }),
            ],
        );
    }

    let outcome = rig.collect();
    assert_eq!(outcome.observations.len(), 1);
    assert_eq!(
        outcome.observations[0].external_session_id.as_str(),
        "sid-keep"
    );
}

#[test]
fn rejects_overflow_out_of_range_and_respects_except_unc_uris_and_incremental_append() {
    use spendbranch::sources::copilot::parse_chat_jsonl;

    // Thinking token sum overflow and > 10^12 rejected, valid sibling kept
    let jsonl = concat!(
        r#"{"kind":0,"v":{"sessionId":"s1","requests":[{"requestId":"r1","responseId":"resp1","timestamp":1780310000000,"modelId":"copilot/gpt-4o","promptTokens":10,"completionTokens":5}]}}"#,
        "\n",
        r#"{"kind":2,"v":[{"requestId":"r-ovf","responseId":"ovf","timestamp":1780310001000,"modelId":"gpt-4o","result":{"metadata":{"promptTokens":10,"outputTokens":5,"toolCallRounds":[{"thinking":{"tokens":18446744073709551615}},{"thinking":{"tokens":1}}]}}},{"requestId":"r-big","responseId":"big","timestamp":1780310002000,"modelId":"gpt-4o","promptTokens":1000000000001,"completionTokens":5}]}"#
    );
    let parsed = parse_chat_jsonl(jsonl);
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].external_event_id.as_str(), "resp1");
    assert_eq!(parsed[0].model.as_str(), "gpt-4o");

    // Mode::Except excludes file://server/share UNC workspace folders and keeps incremental append header
    let mut rig = Rig::new();
    // forward slashes: a network path on every platform (a backslash form is only that on Windows)
    let (unc, ok) = named_folder("//server/share/private", None);
    assert!(ok);
    rig.store
        .set_folder_rule(
            &Rule {
                mode: Mode::Except,
                folders: vec![unc],
            },
            0,
        )
        .unwrap();

    let ws_exc = rig.ws_root().join("ws-unc");
    fs::create_dir_all(&ws_exc).unwrap();
    fs::write(
        ws_exc.join("workspace.json"),
        json!({ "folder": "file://Server/Share/Private" }).to_string(),
    )
    .unwrap();
    rig.write_chat(
        &ws_exc.join("chatSessions/u.jsonl"),
        &[json!({
            "kind": 0,
            "v": {
                "sessionId": "s-unc",
                "requests": [{ "requestId": "req-u", "responseId": "resp-u", "timestamp": 1780310000000_i64, "modelId": "gpt-4o", "promptTokens": 10, "completionTokens": 5 }]
            }
        })],
    );

    let ws_ok = rig.ws_root().join("ws-ok");
    let ok_dir = rig.root.path().join("work");
    fs::create_dir_all(&ok_dir).unwrap();
    fs::create_dir_all(&ws_ok).unwrap();
    fs::write(
        ws_ok.join("workspace.json"),
        json!({ "folder": path_to_uri(&ok_dir).replacen("file:///", "file://localhost/", 1) })
            .to_string(),
    )
    .unwrap();
    let chat_path = ws_ok.join("chatSessions/inc.jsonl");
    rig.write_chat(
        &chat_path,
        &[json!({ "kind": 0, "v": { "sessionId": "s-inc" } })],
    );
    let first = rig.collect();
    assert!(first.observations.is_empty());

    // Append turn line after header was already consumed incrementally
    use std::io::Write;
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(&chat_path)
        .unwrap();
    writeln!(
        f,
        "{}",
        json!({ "kind": 2, "v": [{ "requestId": "req-i", "responseId": "resp-i", "timestamp": 1780310005000_i64, "modelId": "gpt-4o", "promptTokens": 20, "completionTokens": 10 }] })
    )
    .unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();

    let second = rig.collect();
    assert_eq!(second.observations.len(), 1);
    assert_eq!(second.observations[0].external_session_id.as_str(), "s-inc");
}

/// A repository with an `origin`. `None` without git.
fn repository(rig: &Rig, name: &str) -> Option<PathBuf> {
    let dir = rig.root.path().join(name);
    fs::create_dir_all(&dir).unwrap();
    for args in [
        &["init", "-q"][..],
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/portal.git",
        ],
    ] {
        let done = std::process::Command::new("git")
            .args(args)
            .current_dir(&dir)
            .output()
            .ok()?;
        assert!(done.status.success());
    }
    Some(dir)
}

/// One chat made in `folder`, whose address is escaped as VS Code does it.
fn chat_in(rig: &Rig, id: &str, folder: &Path) {
    let escaped: String = path_to_uri(folder)["file://".len()..]
        .bytes()
        .map(|b| match b {
            b'/' | b'-' | b'_' | b'.' | b'~' => char::from(b).to_string(),
            b if b.is_ascii_alphanumeric() => char::from(b).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect();
    let workspace = rig.ws_root().join(id);
    fs::create_dir_all(&workspace).unwrap();
    fs::write(
        workspace.join("workspace.json"),
        json!({ "folder": format!("file://{escaped}") }).to_string(),
    )
    .unwrap();
    rig.write_chat(
        &workspace.join("chatSessions/chat.jsonl"),
        &[
            json!({ "kind": 0, "v": { "sessionId": id } }),
            json!({ "kind": 2, "v": [{ "requestId": id, "responseId": id, "modelId": "gpt-4o",
                "timestamp": 1780310000000_i64, "promptTokens": 10, "completionTokens": 5 }] }),
        ],
    );
}

fn repositories(outcome: &ReadOutcome) -> Vec<Option<&str>> {
    outcome
        .observations
        .iter()
        .map(|o| o.repository.as_ref().map(|r| r.as_str()))
        .collect()
}

#[test]
fn a_chat_has_the_repository_of_its_folder_whatever_the_name() {
    for name in ["portal", "my work/ação (2)"] {
        let mut rig = Rig::new();
        let Some(folder) = repository(&rig, name) else {
            return; // no git on this machine
        };
        chat_in(&rig, "c1", &folder);
        assert_eq!(
            repositories(&rig.collect()),
            [Some("github.com/acme/portal")],
            "{name}"
        );
    }
}

#[test]
fn a_folder_removed_after_a_read_keeps_its_repository() {
    let mut rig = Rig::new();
    rig.store.meta_set("device_id", "dev-1").unwrap();
    let Some(folder) = repository(&rig, "tree") else {
        return;
    };
    chat_in(&rig, "c1", &folder);
    rig.collect();
    fs::remove_dir_all(&folder).unwrap();
    chat_in(&rig, "c2", &folder);
    assert_eq!(
        repositories(&rig.collect()),
        [Some("github.com/acme/portal")]
    );
}

#[test]
fn git_is_only_asked_about_a_folder_that_is_collected() {
    let mut rig = Rig::new();
    let (Some(work), Some(play)) = (repository(&rig, "work"), repository(&rig, "play")) else {
        return;
    };
    let (left_out, _) = named_folder(&play.to_string_lossy(), None);
    let rule = Rule {
        mode: Mode::Except,
        folders: vec![left_out],
    };
    rig.store.set_folder_rule(&rule, 0).unwrap();
    chat_in(&rig, "w", &work);
    chat_in(&rig, "p", &play);
    let out = rig.collect();
    assert_eq!(repositories(&out), [Some("github.com/acme/portal")]);
    assert_eq!(out.repositories.len(), 1);
}

#[test]
fn what_waits_to_be_sent_leaves_when_its_folder_is_left_out() {
    let mut rig = Rig::new();
    let play = rig.root.path().join("play");
    fs::create_dir_all(&play).unwrap();
    chat_in(&rig, "p", &play);
    rig.collect();
    assert_eq!(rig.store.pending_counts().unwrap().0, 1);
    let (left_out, _) = named_folder(&play.to_string_lossy(), None);
    let rule = Rule {
        mode: Mode::Except,
        folders: vec![left_out],
    };
    rig.store.set_folder_rule(&rule, 0).unwrap();
    assert_eq!(rig.store.pending_counts().unwrap().0, 0);
}

/// The chat as VS Code writes it: a snapshot, then changes that name what they change (`k`).
fn log(changes: &[serde_json::Value]) -> Vec<serde_json::Value> {
    let mut lines = vec![json!({"kind": 0, "v": {"sessionId": "s-log", "requests": []}})];
    lines.extend_from_slice(changes);
    lines
}

fn asked(id: &str) -> serde_json::Value {
    json!({"kind": 2, "k": ["requests"], "v": [{"requestId": id, "modelId": "copilot/gpt-4o",
        "timestamp": 1780310000000_i64, "message": {"text": "SECRET"}}]})
}

fn answered(at: usize, id: &str, output: u64) -> serde_json::Value {
    json!({"kind": 1, "k": ["requests", at, "result"], "v": {"metadata": {"responseId": id,
        "resolvedModel": "gpt-4o", "promptTokens": 80, "outputTokens": output}}})
}

fn outputs(outcome: &ReadOutcome) -> Vec<(&str, Option<u64>)> {
    outcome
        .observations
        .iter()
        .map(|o| (o.external_event_id.as_str(), o.counters.output_tokens.get()))
        .collect()
}

#[test]
fn the_counters_written_after_the_request_are_read() {
    let mut rig = Rig::new();
    let chat = rig.empty_root().join("c.jsonl");
    rig.write_chat(
        &chat,
        &log(&[
            asked("r1"),
            json!({"kind": 1, "k": ["requests", 0, "responseId"], "v": "p1"}),
            answered(0, "p1", 30),
            asked("r2"),
            json!({"kind": 1, "k": ["requests", 1, "completionTokens"], "v": 7}),
        ]),
    );
    assert_eq!(outputs(&rig.collect()), [("p1", Some(30)), ("r2", Some(7))]);
    assert!(rig.collect().observations.is_empty());
}

#[test]
fn a_request_taken_out_of_the_chat_makes_room_for_the_next() {
    let mut rig = Rig::new();
    let chat = rig.empty_root().join("c.jsonl");
    rig.write_chat(
        &chat,
        &log(&[
            asked("r1"),
            answered(0, "p1", 30),
            // The list is cut and nothing is added: the change has no `v`.
            json!({"kind": 2, "k": ["requests"], "i": 0}),
            asked("r2"),
            answered(0, "p2", 7),
        ]),
    );
    assert_eq!(outputs(&rig.collect()), [("r2", Some(7))]);
}

#[test]
fn counters_that_come_in_a_later_read_find_their_request() {
    let mut rig = Rig::new();
    let chat = rig.empty_root().join("c.jsonl");
    rig.write_chat(&chat, &log(&[asked("r1")]));
    assert!(rig.collect().observations.is_empty());
    let mut file = fs::OpenOptions::new().append(true).open(&chat).unwrap();
    writeln!(file, "{}", answered(0, "p1", 30)).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
    assert_eq!(outputs(&rig.collect()), [("r1", Some(30))]);
}

#[test]
fn what_was_still_being_written_is_sent_once_the_file_settles() {
    let mut rig = Rig::new();
    let chat = rig.empty_root().join("c.jsonl");
    rig.write_chat(&chat, &log(&[asked("r1"), answered(0, "p1", 30)]));
    let age = |seconds: u64| {
        let at = std::time::UNIX_EPOCH
            + Duration::from_millis(u64::try_from(now().millis()).unwrap() - seconds * 1000);
        File::options()
            .write(true)
            .open(&chat)
            .unwrap()
            .set_modified(at)
            .unwrap();
    };
    age(5);
    assert!(rig.collect().observations.is_empty());
    age(5);
    let later = Iso::from_millis(now().millis() + 60_000).unwrap();
    let state = rig.store.reader_state(Source::Copilot).unwrap();
    assert_eq!(
        outputs(&read(&rig.config(), &state, later)),
        [("r1", Some(30))]
    );
}

#[test]
fn a_chat_written_while_the_reading_goes_on_is_still_being_written() {
    let mut rig = Rig::new();
    let chat = rig.empty_root().join("c.jsonl");
    rig.write_chat(&chat, &log(&[asked("r1"), answered(0, "p1", 30)]));
    // The clock of a run is read once, before the first file: this one was written after it.
    let written = std::time::UNIX_EPOCH
        + Duration::from_millis(u64::try_from(now().millis()).unwrap() + 5_000);
    File::options()
        .write(true)
        .open(&chat)
        .unwrap()
        .set_modified(written)
        .unwrap();
    assert!(rig.collect().observations.is_empty());
}

#[test]
fn a_request_asked_again_takes_the_place_of_the_ones_after_it() {
    let mut rig = Rig::new();
    let mut again = asked("r3");
    again["i"] = json!(1);
    rig.write_chat(
        &rig.empty_root().join("c.jsonl"),
        &log(&[asked("r1"), asked("r2"), again, answered(1, "p3", 9)]),
    );
    assert_eq!(outputs(&rig.collect()), [("r3", Some(9))]);
}

fn gaps(outcome: &ReadOutcome) -> Vec<GapReason> {
    let reason = |c: &spendbranch::contract::CoverageReport| match c.state() {
        CoverageState::Unavailable { reason } => Some(reason),
        CoverageState::Observed => None,
    };
    outcome.coverage.iter().filter_map(reason).collect()
}

fn with_text(mut line: serde_json::Value, mebibytes: usize) -> serde_json::Value {
    line["v"]["text"] = json!("x".repeat(mebibytes << 20));
    line
}

#[test]
fn a_chat_that_begins_with_a_long_line_is_read() {
    let mut rig = Rig::new();
    let mut lines = log(&[asked("r1"), answered(0, "p1", 30)]);
    lines[0] = with_text(lines[0].take(), 5);
    rig.write_chat(&rig.empty_root().join("c.jsonl"), &lines);
    let read = rig.collect();
    assert_eq!(outputs(&read), [("r1", Some(30))]);
    assert!(gaps(&read).is_empty());
}

#[test]
fn a_line_too_long_to_read_is_a_gap_and_the_changes_after_it_touch_no_other_request() {
    let mut rig = Rig::new();
    let chat = rig.empty_root().join("c.jsonl");
    let lines = log(&[
        asked("r1"),
        answered(0, "p1", 30),
        with_text(answered(0, "p1", 30), 17),
        asked("r3"),
        answered(1, "p2", 7),
    ]);
    rig.write_chat(&chat, &lines);
    let read = rig.collect();
    // Which request the last answer is of cannot be told any more.
    assert_eq!(outputs(&read), [("r1", Some(30))]);
    assert_eq!(gaps(&read), [GapReason::UnsupportedFormat]);
    let again = rig.collect();
    assert!(gaps(&again).is_empty(), "told once");
    assert_eq!(again.unsupported_files.len(), 1, "but still counted");
    // What is asked later is not read either, and says so.
    let mut later = lines;
    later.push(asked("r4"));
    later.push(answered(2, "p4", 9));
    rig.write_chat(&chat, &later);
    let grown = rig.collect();
    assert!(outputs(&grown).is_empty());
    assert_eq!(gaps(&grown), [GapReason::UnsupportedFormat]);
    // A line still being written adds nothing yet, however often it is looked at.
    let mut file = fs::OpenOptions::new().append(true).open(&chat).unwrap();
    write!(file, "{{").unwrap();
    for _ in 0..2 {
        assert!(gaps(&rig.collect()).is_empty());
    }
}

#[cfg(unix)]
#[test]
fn a_chat_that_fails_to_open_goes_on_from_where_it_was() {
    use std::os::unix::fs::PermissionsExt;
    let mut rig = Rig::new();
    let chat = rig.empty_root().join("c.jsonl");
    rig.write_chat(&chat, &log(&[asked("r1"), answered(0, "p1", 30)]));
    rig.collect();
    let before = rig.store.reader_state(Source::Copilot).unwrap().cursors;
    let mut file = fs::OpenOptions::new().append(true).open(&chat).unwrap();
    writeln!(file, "{}", asked("r2")).unwrap();
    fs::set_permissions(&chat, fs::Permissions::from_mode(0o000)).unwrap();
    if File::open(&chat).is_ok() {
        return; // running as root: permissions do not apply
    }
    assert_eq!(gaps(&rig.collect()), [GapReason::AdapterError]);
    let after = rig.store.reader_state(Source::Copilot).unwrap().cursors;
    assert_eq!(before, after);
}

#[cfg(unix)]
#[test]
fn a_folder_of_chats_that_cannot_be_listed_is_one_gap_and_its_chats_keep_their_place() {
    use std::os::unix::fs::PermissionsExt;
    let mut rig = Rig::new();
    let chats = rig.ws_root().join("ws-1/chatSessions");
    rig.write_chat(
        &chats.join("chat-1.jsonl"),
        &[json!({"kind": 0, "v": {"sessionId": "cop-1"}})],
    );
    rig.collect();
    let before = rig.store.reader_state(Source::Copilot).unwrap().cursors;
    assert_eq!(before.len(), 1);
    for folder in [chats, rig.ws_root()] {
        let open_to =
            |mode| fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
        open_to(0o000);
        if fs::read_dir(&folder).is_ok() {
            return; // running as root: permissions do not apply
        }
        let first = gaps(&rig.collect());
        let again = gaps(&rig.collect());
        let after = rig.store.reader_state(Source::Copilot).unwrap().cursors;
        open_to(0o700);
        assert_eq!(first, [GapReason::AdapterError], "{}", folder.display());
        assert!(again.is_empty(), "told once");
        assert_eq!(before, after);
        rig.collect();
    }
}

/// What is sent of two windows, each with the folders its workspace file names.
fn sent_of_windows(
    mode: Mode,
    chosen: &str,
    windows: [(&str, Option<serde_json::Value>); 2],
) -> Vec<String> {
    let mut rig = Rig::new();
    let home = rig.root.path().join("home");
    for dir in ["work", "personal", "other", "files"] {
        fs::create_dir_all(home.join(dir)).unwrap();
    }
    let (folder, _) = named_folder(&home.join(chosen).to_string_lossy(), None);
    let rule = Rule {
        mode,
        folders: vec![folder],
    };
    rig.store.set_folder_rule(&rule, 0).unwrap();
    for (name, folders) in windows {
        let file = home.join("files").join(format!("{name}.code-workspace"));
        if let Some(folders) = folders {
            let text = match folders {
                serde_json::Value::String(written_by_hand) => written_by_hand,
                folders => json!({ "folders": folders }).to_string(),
            };
            fs::write(&file, text).unwrap();
        }
        let ws_dir = rig.ws_root().join(name);
        fs::create_dir_all(&ws_dir).unwrap();
        fs::write(
            ws_dir.join("workspace.json"),
            json!({ "workspace": path_to_uri(&file) }).to_string(),
        )
        .unwrap();
        rig.write_chat(
            &ws_dir.join("chatSessions/s.jsonl"),
            &[
                json!({ "kind": 0, "v": { "sessionId": name } }),
                json!({ "kind": 2, "v": [{ "requestId": name, "responseId": name,
                    "timestamp": 1780310000000_i64, "modelId": "gpt-4o", "promptTokens": 10,
                    "completionTokens": 5 }] }),
            ],
        );
    }
    let sent = rig.collect().observations;
    assert!(sent.iter().all(|one| one.repository.is_none()));
    sent.iter()
        .map(|one| one.external_session_id.as_str().to_owned())
        .collect()
}

#[test]
fn a_window_of_several_folders_is_left_out_when_any_of_them_is() {
    let windows = [
        (
            "mixed",
            Some(json!([{ "path": "../work" }, { "path": "../personal" }])),
        ),
        (
            "fine",
            Some(json!([{ "path": "../work" }, { "path": "../other" }])),
        ),
    ];
    assert_eq!(sent_of_windows(Mode::Except, "personal", windows), ["fine"]);
}

#[test]
fn a_workspace_file_with_comments_still_leaves_its_window_out() {
    let by_hand = |second: &str| {
        json!(format!(
            "// mine: \"personal\"\n{{ /* the\nfolders */ \"folders\": [\n\
             {{ \"path\": \"../work\" }}, // the \"job\", ]\n\
             {{ \"path\": \"{second}\", }},\n],\n\
             \"settings\": {{ \"a\": \"https://x.test/*,]\\\"//\" }} }}\n"
        ))
    };
    let windows = [
        ("mixed", Some(by_hand("../personal"))),
        ("fine", Some(by_hand("../other"))),
    ];
    assert_eq!(sent_of_windows(Mode::Except, "personal", windows), ["fine"]);
}

#[test]
fn a_folder_left_out_and_since_removed_still_leaves_its_window_out() {
    let gone = json!([{ "path": "../work" }, { "path": "./../gone" }]);
    let windows = [
        ("mixed", Some(gone)),
        ("fine", Some(json!([{ "path": "../work" }]))),
    ];
    assert_eq!(sent_of_windows(Mode::Except, "gone", windows), ["fine"]);
}

#[test]
fn a_window_of_several_folders_is_not_taken_by_only() {
    let windows = [
        (
            "mixed",
            Some(json!([{ "path": "../work" }, { "path": "../personal" }])),
        ),
        ("fine", Some(json!([{ "path": "../work" }]))),
    ];
    assert!(sent_of_windows(Mode::Only, "work", windows).is_empty());
}

#[test]
fn a_workspace_file_that_is_gone_goes_by_the_folder_it_was_in() {
    let gone = [("one", None), ("two", None)];
    assert!(sent_of_windows(Mode::Except, "files", gone.clone()).is_empty());
    assert_eq!(
        sent_of_windows(Mode::Except, "personal", gone),
        ["one", "two"]
    );
}

/// One window whose `.code-workspace` holds `text`, with a chat of one answer.
fn window(rig: &Rig, text: &str) -> PathBuf {
    let file = rig.root.path().join("home/files/w.code-workspace");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, text).unwrap();
    let ws_dir = rig.ws_root().join("w");
    let answer = json!({ "requestId": "r", "responseId": "r", "timestamp": 1780310000000_i64,
        "modelId": "gpt-4o", "promptTokens": 10, "completionTokens": 5 });
    rig.write_chat(
        &ws_dir.join("chatSessions/s.jsonl"),
        &[
            json!({ "kind": 0, "v": { "sessionId": "w" } }),
            json!({ "kind": 2, "v": [answer] }),
        ],
    );
    fs::write(
        ws_dir.join("workspace.json"),
        json!({ "workspace": path_to_uri(&file) }).to_string(),
    )
    .unwrap();
    file
}

fn leave_out(rig: &mut Rig, mode: Mode, name: &str) {
    let folder = rig.root.path().join("home").join(name);
    fs::create_dir_all(&folder).unwrap();
    let folders = vec![named_folder(&folder.to_string_lossy(), None).0];
    let rule = Rule { mode, folders };
    rig.store.set_folder_rule(&rule, 0).unwrap();
}

const LISTED: &str = r#"{ "folders": [{ "path": "../work" }] }"#;

#[test]
fn a_workspace_file_of_an_absurd_size_holds_its_window_while_a_folder_is_left_out() {
    let huge = format!("{LISTED}{}", " ".repeat(2 << 20));
    for mode in [Mode::Except, Mode::Only] {
        let mut rig = Rig::new();
        leave_out(&mut rig, mode, "personal");
        let file = window(&rig, &huge);
        let first = rig.collect();
        assert!(first.observations.is_empty() && first.seen.is_empty());
        assert_eq!(gaps(&first), [GapReason::UnsupportedFormat], "{mode:?}");
        let again = rig.collect();
        assert!(gaps(&again).is_empty(), "told once");
        assert_eq!(again.unsupported_files.len(), 1, "but still counted");
        // Readable again: what waited goes by the folders it names.
        fs::write(&file, LISTED).unwrap();
        let sent = rig.collect();
        let expected = usize::from(mode == Mode::Except);
        assert_eq!(sent.observations.len(), expected, "{mode:?}");
        assert!(sent.unsupported_files.is_empty());
        assert!(rig.collect().observations.is_empty());
    }
    // With no folder left out there is nothing to wait for.
    let mut rig = Rig::new();
    window(&rig, &huge);
    let all = rig.collect();
    assert_eq!((all.observations.len(), gaps(&all).len()), (1, 0));
}

#[test]
fn what_says_the_folders_of_a_window_and_is_not_understood_holds_it() {
    let mut rig = Rig::new();
    leave_out(&mut rig, Mode::Except, "personal");
    let file = window(&rig, "{ \"folders\": [{ \"path\": \"../wo");
    let held = |rig: &mut Rig| {
        let read = rig.collect();
        read.observations.is_empty() && read.unsupported_files.len() == 1
    };
    assert!(held(&mut rig), "cut short");
    fs::write(&file, [0xff, 0xfe, b'{']).unwrap();
    assert!(held(&mut rig), "not text");
    fs::write(&file, LISTED).unwrap();
    let settings = rig.ws_root().join("w/workspace.json");
    let good = fs::read(&settings).unwrap();
    fs::write(&settings, "{ \"fol").unwrap();
    assert!(held(&mut rig), "the window's own file");
    fs::remove_file(&settings).unwrap();
    fs::create_dir(&settings).unwrap();
    assert!(held(&mut rig), "not a file");
    fs::remove_dir(&settings).unwrap();
    fs::write(&settings, good).unwrap();
    assert_eq!(rig.collect().observations.len(), 1);
}

#[test]
fn a_window_held_under_a_rule_stays_held_when_the_folder_is_taken_back() {
    let mut rig = Rig::new();
    leave_out(&mut rig, Mode::Except, "personal");
    let personal = r#"{ "folders": [{ "path": "../personal" }] }"#;
    let file = window(&rig, &personal[..20]);
    assert!(rig.collect().observations.is_empty());
    let back = now().millis() + 60_000;
    rig.store.set_folder_rule(&Rule::default(), back).unwrap();
    assert!(rig.collect().observations.is_empty());
    fs::write(&file, personal).unwrap();
    assert!(
        rig.collect().observations.is_empty(),
        "made while it was out"
    );
}
