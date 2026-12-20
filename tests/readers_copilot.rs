//! GitHub Copilot reader against temporary VS Code session directories only.
use serde_json::json;
use spendbranch::contract::{CoverageState, Iso, Source};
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
            root: self.root.path().join(".copilot"),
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
