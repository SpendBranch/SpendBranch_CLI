//! Cursor reader against temporary SQLite/JSONL folders only (never the real Cursor data).
use rusqlite::Connection;
use serde_json::json;
use spendbranch::contract::{CoverageState, GapReason, Iso, Source};
use spendbranch::infra::cursor_db::read_state_db;
use spendbranch::infra::store::{Commit, SpoolLimits, Store};
use spendbranch::readers::cursor::{Config, read};
use spendbranch::readers::named_folder;
use spendbranch::sources::folders::{Folder, Mode, Rule};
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
    db_dir: tempfile::TempDir,
    store: Store,
    _data: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(data.path()).unwrap();
        Self {
            root: tempfile::tempdir().unwrap(),
            db_dir: tempfile::tempdir().unwrap(),
            store,
            _data: data,
        }
    }

    fn db_path(&self) -> PathBuf {
        self.db_dir.path().join("state.vscdb")
    }

    fn write_db(&self, entries: &[(&str, String)]) {
        let path = self.db_path();
        let conn = Connection::open(&path).unwrap();
        conn.execute(
            "CREATE TABLE IF NOT EXISTS cursorDiskKV (key TEXT PRIMARY KEY, value TEXT)",
            [],
        )
        .unwrap();
        for (k, v) in entries {
            conn.execute(
                "INSERT OR REPLACE INTO cursorDiskKV (key, value) VALUES (?1, ?2)",
                [k, v.as_str()],
            )
            .unwrap();
        }
        drop(conn);
        let f = File::options().write(true).open(&path).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
    }

    fn write_agent_jsonl(&self, rel: &str, lines: &[serde_json::Value]) {
        let path = self.root.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut f = File::create(&path).unwrap();
        for line in lines {
            writeln!(f, "{line}").unwrap();
        }
        f.set_modified(SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
    }

    fn config(&self) -> Config {
        Config {
            state_db: self.db_path().exists().then(|| self.db_path()),
            root: self.root.path().to_path_buf(),
            home: None,
        }
    }

    fn collect(&mut self) -> ReadOutcome {
        let outcome = read(
            &self.config(),
            &self.store.reader_state(Source::Cursor).unwrap(),
            now(),
            |db, bubble| read_state_db(db, bubble).ok(),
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
fn reads_state_db_bubbles_and_cursor_agent_jsonl_and_dedupes() {
    let mut rig = Rig::new();
    let repo_dir = rig.root.path().join("acme-app");
    fs::create_dir_all(&repo_dir).unwrap();
    let repo_uri = path_to_uri(&repo_dir);

    rig.write_db(&[
        (
            "composerData:comp-1",
            json!({ "workspace": repo_uri, "text": "SECRET_PROMPT_COMPOSER" }).to_string(),
        ),
        (
            "bubbleId:comp-1:bub-1",
            json!({
                "bubbleId": "bub-1",
                "createdAt": 1780310000000_i64,
                "modelInfo": { "modelName": "claude-4-sonnet" },
                "tokenCount": { "inputTokens": 120, "outputTokens": 45, "cacheReadTokens": 10, "cacheWriteTokens": 5 },
                "text": "SECRET_PROMPT_BUBBLE"
            })
            .to_string(),
        ),
        (
            "bubbleId:comp-1:empty",
            json!({
                "bubbleId": "empty",
                "createdAt": 1780310005000_i64,
                "modelInfo": { "modelName": "claude-4-sonnet" },
                "tokenCount": { "inputTokens": 0, "outputTokens": 0 }
            })
            .to_string(),
        ),
    ]);

    rig.write_agent_jsonl(
        "projects/p1/transcripts/sess.jsonl",
        &[json!({
            "session_id": "agent-s1",
            "event_id": "evt-1",
            "timestamp": "2026-06-01T10:30:00Z",
            "model": "gpt-5",
            "cwd": repo_dir.to_string_lossy(),
            "prompt": "SECRET_AGENT_PROMPT",
            "usage": { "input_tokens": 50, "output_tokens": 25 }
        })],
    );

    let first = rig.collect();
    assert_eq!(first.observations.len(), 2);
    assert_eq!(first.observations.len(), first.folders.len());
    assert!(
        first
            .observations
            .iter()
            .all(|o| o.source == Source::Cursor)
    );
    assert!(
        first
            .coverage
            .iter()
            .any(|c| c.state() == CoverageState::Observed)
    );

    let json = serde_json::to_string(&first.observations).unwrap();
    assert!(!json.contains("SECRET_PROMPT"));
    assert!(!json.contains("SECRET_AGENT_PROMPT"));
    assert!(!json.contains("SECRET_PROMPT_COMPOSER"));
    assert!(!json.contains("acme-app"));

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
fn applies_folder_filter_to_composer_workspace_and_agent_cwd() {
    let mut rig = Rig::new();
    let keep_dir = rig.root.path().join("keep");
    let skip_dir = rig.root.path().join("skip");
    fs::create_dir_all(&keep_dir).unwrap();
    fs::create_dir_all(&skip_dir).unwrap();

    let (keep_folder, ok) = named_folder(&keep_dir.to_string_lossy(), None);
    assert!(ok);
    let rule = Rule {
        mode: Mode::Only,
        folders: vec![keep_folder],
    };
    rig.store.set_folder_rule(&rule, 0).unwrap();

    rig.write_db(&[
        (
            "composerData:keep",
            json!({ "workspace": path_to_uri(&keep_dir) }).to_string(),
        ),
        (
            "composerData:skip",
            json!({ "workspace": path_to_uri(&skip_dir) }).to_string(),
        ),
        (
            "bubbleId:keep:b1",
            json!({
                "bubbleId": "b1",
                "createdAt": 1780310000000_i64,
                "modelInfo": { "modelName": "claude-4-sonnet" },
                "tokenCount": { "inputTokens": 20, "outputTokens": 10 }
            })
            .to_string(),
        ),
        (
            "bubbleId:skip:b2",
            json!({
                "bubbleId": "b2",
                "createdAt": 1780310000000_i64,
                "modelInfo": { "modelName": "claude-4-sonnet" },
                "tokenCount": { "inputTokens": 20, "outputTokens": 10 }
            })
            .to_string(),
        ),
    ]);

    rig.write_agent_jsonl(
        "chats/c1/transcript.jsonl",
        &[json!({
            "session_id": "agent-skip",
            "event_id": "evt-skip",
            "timestamp": "2026-06-01T10:40:00Z",
            "model": "gpt-5",
            "cwd": skip_dir.to_string_lossy(),
            "usage": { "input_tokens": 10, "output_tokens": 5 }
        })],
    );

    let outcome = rig.collect();
    assert_eq!(outcome.observations.len(), 1);
    assert_eq!(outcome.observations[0].external_session_id.as_str(), "keep");
}

#[test]
fn skips_old_db_rows_rejects_out_of_range_counters_and_reports_db_errors() {
    use spendbranch::sources::cursor::{parse_agent_line, parse_bubble};

    assert!(
        parse_bubble(
            "c1",
            "b1",
            r#"{"bubbleId":"b1","createdAt":1780310000000,"modelInfo":{"modelName":"gpt-4o"},"tokenCount":{"inputTokens":1000000000001,"outputTokens":1}}"#
        )
        .is_none()
    );
    assert!(
        parse_agent_line(
            r#"{"session_id":"s1","event_id":"e1","timestamp":"2026-06-01T10:30:00Z","model":"gpt-5","usage":{"input_tokens":-1,"output_tokens":5}}"#
        )
        .is_none()
    );

    let mut rig = Rig::new();
    rig.write_db(&[(
        "bubbleId:old:1",
        json!({
            "bubbleId": "1",
            "createdAt": "2026-01-01T00:00:00Z",
            "modelInfo": { "modelName": "gpt-4o" },
            "tokenCount": { "inputTokens": 10, "outputTokens": 5 }
        })
        .to_string(),
    )]);

    let err_out = read(
        &rig.config(),
        &rig.store.reader_state(Source::Cursor).unwrap(),
        now(),
        |_, _| None,
    );
    assert!(err_out.coverage.iter().any(|c| c.state()
        == CoverageState::Unavailable {
            reason: GapReason::AdapterError
        }));
    assert!(!err_out.unsupported_files.is_empty());

    let collected = rig.collect();
    assert!(collected.observations.is_empty());
    let quiet = read(
        &rig.config(),
        &rig.store.reader_state(Source::Cursor).unwrap(),
        now(),
        |_, _| panic!("a database that did not change is not read again"),
    );
    assert!(quiet.unsupported_files.is_empty() && quiet.cursor_remove.is_empty());
}

#[test]
fn a_folder_with_an_accent_in_its_name_is_read() {
    // The seventh byte of the path falls inside a letter.
    for cwd in ["/home/ágata/app", "ação/é", "日本語"] {
        let mut rig = Rig::new();
        rig.write_agent_jsonl(
            "projects/a/session.jsonl",
            &[
                json!({"session_id": "s", "event_id": "e", "timestamp": "2026-06-01T11:00:00Z",
                "model": "gpt-4o", "cwd": cwd,
                "usage": {"input_tokens": 8, "output_tokens": 2}}),
            ],
        );
        assert_eq!(rig.collect().observations.len(), 1, "{cwd}");
    }
}

type Pairs = Vec<(String, String)>;

/// The messages and the conversations of the database, as key and fields.
fn rows_of(rig: &Rig) -> (Pairs, Pairs) {
    let mut bubbles = Vec::new();
    let composers = read_state_db(&rig.db_path(), &mut |key, fields| {
        bubbles.push((key.to_owned(), fields.to_owned()));
    });
    let composers = composers.unwrap().into_iter();
    let read = composers.filter_map(|(key, fields)| Some((key, fields?)));
    (bubbles, read.collect())
}

#[test]
fn a_message_without_counters_is_never_handed_over() {
    let rig = Rig::new();
    let without = |tokens: serde_json::Value| {
        json!({"createdAt": "2026-06-01T11:00:00Z", "tokenCount": tokens}).to_string()
    };
    rig.write_db(&[
        ("bubbleId:c1:b1", bubble("b1")),
        ("bubbleId:c1:b2", without(json!(null))),
        ("bubbleId:c1:b3", without(json!("x"))),
        ("bubbleId:c1:b4", "{}".into()),
        ("bubbleId:c1:b5", "[]".into()),
    ]);
    let (bubbles, _) = rows_of(&rig);
    let keys: Vec<_> = bubbles.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["bubbleId:c1:b1"]);
}

#[test]
fn the_text_of_a_conversation_is_never_loaded() {
    let rig = Rig::new();
    rig.write_db(&[
        (
            "bubbleId:c1:b1",
            json!({"bubbleId": "b1", "createdAt": "2026-06-01T11:00:00Z", "text": "SECRET",
                "modelInfo": {"modelName": "gpt-4o", "note": "SECRET"},
                "tokenCount": {"inputTokens": 8, "outputTokens": 2}})
            .to_string(),
        ),
        (
            "composerData:c1",
            json!({"cwd": "/work", "text": "SECRET"}).to_string(),
        ),
        ("bubbleId:c1:b2", "not json SECRET".into()),
        ("bubbleIdOld:c1:b1", json!({"text": "SECRET"}).to_string()),
        ("composerDataOld:c1", json!({"text": "SECRET"}).to_string()),
    ]);
    let (bubbles, composers) = rows_of(&rig);
    assert_eq!((bubbles.len(), composers.len()), (1, 1));
    assert!(!format!("{bubbles:?}{composers:?}").contains("SECRET"));
}

#[test]
fn values_kept_as_bytes_are_read() {
    let rig = Rig::new();
    let conn = Connection::open(rig.db_path()).unwrap();
    conn.execute_batch("CREATE TABLE cursorDiskKV (key TEXT PRIMARY KEY, value BLOB)")
        .unwrap();
    let bubble = json!({"bubbleId": "b1", "createdAt": 1_780_310_000_000_i64,
        "modelInfo": {"modelName": "gpt-4o"}, "tokenCount": {"inputTokens": 8}});
    conn.execute(
        "INSERT INTO cursorDiskKV VALUES('bubbleId:c1:b1', ?1)",
        [bubble.to_string().as_bytes()],
    )
    .unwrap();
    drop(conn);
    assert_eq!(rows_of(&rig).0.len(), 1);
}

fn bubble(id: &str) -> String {
    json!({"bubbleId": id, "createdAt": "2026-06-01T11:00:00Z",
        "modelInfo": {"modelName": "gpt-4o"}, "tokenCount": {"inputTokens": 8, "outputTokens": 2}})
    .to_string()
}

fn ids(outcome: &ReadOutcome) -> Vec<&str> {
    outcome
        .observations
        .iter()
        .map(|o| o.external_event_id.as_str())
        .collect()
}

#[test]
fn what_cursor_writes_while_it_is_being_read_is_found_by_the_next_read() {
    let mut rig = Rig::new();
    rig.write_db(&[("bubbleId:c1:b1", bubble("b1"))]);
    let first = read(
        &rig.config(),
        &rig.store.reader_state(Source::Cursor).unwrap(),
        now(),
        |db, each| {
            let rows = read_state_db(db, each).ok();
            rig.write_db(&[("bubbleId:c1:b2", bubble("b2") + &" ".repeat(64 * 1024))]);
            rows
        },
    );
    assert_eq!(ids(&first), ["b1"]);
    rig.store
        .commit_read(&first, SpoolLimits::default())
        .unwrap();
    assert_eq!(ids(&rig.collect()), ["b2"]);
}

#[test]
fn a_transcript_line_too_long_to_read_is_a_gap_told_once() {
    let mut rig = Rig::new();
    let event = |id: &str, text: String| {
        json!({"session_id": "s", "event_id": id, "timestamp": "2026-06-01T11:00:00Z",
            "model": "gpt-4o", "text": text, "usage": {"input_tokens": 8, "output_tokens": 2}})
    };
    rig.write_agent_jsonl(
        "projects/a/session.jsonl",
        &[
            event("e1", String::new()),
            event("e2", "x".repeat(5 << 20)),
            event("e3", String::new()),
        ],
    );
    let read = rig.collect();
    assert_eq!(ids(&read), ["e1", "e3"]);
    let gap = CoverageState::Unavailable {
        reason: GapReason::UnsupportedFormat,
    };
    assert!(read.coverage.iter().any(|c| c.state() == gap));
    let again = rig.collect();
    assert!(again.coverage.is_empty(), "told once");
    assert_eq!(again.unsupported_files.len(), 1, "but still counted");
    // Another answer that is not read is usage lost once more.
    rig.write_agent_jsonl(
        "projects/a/session.jsonl",
        &[
            event("e1", String::new()),
            event("e2", "x".repeat(5 << 20)),
            event("e3", String::new()),
            event("e4", "x".repeat(5 << 20)),
        ],
    );
    let grown = rig.collect();
    assert!(grown.coverage.iter().any(|c| c.state() == gap));
}

fn unavailable(outcome: &ReadOutcome) -> Vec<GapReason> {
    let reason = |state| match state {
        CoverageState::Unavailable { reason } => Some(reason),
        _ => None,
    };
    let reports = outcome.coverage.iter();
    reports.filter_map(|c| reason(c.state())).collect()
}

fn choose(rig: &mut Rig, mode: Mode, folder: &str) {
    // As the records name it: made absolute, it would gain a drive on Windows.
    let folders = vec![Folder {
        path: folder.into(),
        real: None,
    }];
    let rule = Rule { mode, folders };
    rig.store.set_folder_rule(&rule, 0).unwrap();
}

fn conversation(cwd: &str) -> String {
    json!({ "cwd": cwd }).to_string()
}

#[test]
fn a_conversation_whose_record_cannot_be_read_waits_while_a_folder_is_left_out() {
    let huge = json!({"cwd": "/synthetic/personal", "text": "x".repeat(17 << 20)}).to_string();
    let odd = json!({"workspace": {"id": 1}}).to_string();
    for (record, mode) in [
        (huge.as_str(), Mode::Except),
        (huge.as_str(), Mode::Only),
        ("{\"cwd\": \"/synth", Mode::Except),
        ("[]", Mode::Except),
        (odd.as_str(), Mode::Except),
    ] {
        let mut rig = Rig::new();
        choose(&mut rig, mode, "/synthetic/personal");
        rig.write_db(&[
            ("bubbleId:c1:b1", bubble("b1")),
            ("composerData:c1", record.to_owned()),
            // Read well, and of no conversation: they go by the rule, as ever.
            ("bubbleId:c2:b2", bubble("b2")),
            ("composerData:c2", conversation("/synthetic/work")),
            ("bubbleId:c3:b3", bubble("b3")),
        ]);
        let except = mode == Mode::Except;
        let first = rig.collect();
        let others = if except { vec!["b2", "b3"] } else { vec![] };
        assert_eq!(ids(&first), others);
        assert_eq!(unavailable(&first), [GapReason::UnsupportedFormat]);
        let again = rig.collect();
        assert!(again.observations.is_empty() && again.coverage.is_empty());
        assert_eq!(again.unsupported_files.len(), 1, "told once, still counted");
        // Readable again: sent, or left out, by its folder.
        let folder = ["/synthetic/personal", "/synthetic/work"][usize::from(except)];
        rig.write_db(&[("composerData:c1", conversation(folder))]);
        let read = rig.collect();
        assert_eq!(ids(&read), ["b1"], "{mode:?}");
        assert!(read.unsupported_files.is_empty());
        assert!(rig.collect().observations.is_empty());
    }
}

#[test]
fn with_every_folder_collected_a_record_that_cannot_be_read_holds_nothing() {
    let mut rig = Rig::new();
    rig.write_db(&[
        ("bubbleId:c1:b1", bubble("b1")),
        ("composerData:c1", "{".into()),
    ]);
    let read = rig.collect();
    assert_eq!(ids(&read), ["b1"]);
    assert!(read.unsupported_files.is_empty());
}

#[test]
fn a_transcript_that_names_no_folder_waits_for_the_record_of_its_conversation() {
    let line = json!({"session_id": "c1", "event_id": "b1", "timestamp": "2026-06-01T11:00:00Z",
        "model": "gpt-4o", "usage": {"input_tokens": 8, "output_tokens": 2}});
    let mut rig = Rig::new();
    choose(&mut rig, Mode::Except, "/synthetic/personal");
    rig.write_agent_jsonl("projects/a/session.jsonl", &[line]);
    rig.write_db(&[
        ("bubbleId:c1:b1", bubble("b1")),
        ("composerData:c1", "{".into()),
    ]);
    // The database cannot be opened now: it may say whose folder this is.
    let locked = read(
        &rig.config(),
        &rig.store.reader_state(Source::Cursor).unwrap(),
        now(),
        |_, _| None,
    );
    assert!(locked.observations.is_empty() && locked.seen.is_empty());
    rig.store
        .commit_read(&locked, SpoolLimits::default())
        .unwrap();
    // Opened, and the record is not understood.
    assert!(rig.collect().observations.is_empty());
    rig.write_db(&[("composerData:c1", conversation("/synthetic/personal"))]);
    assert!(rig.collect().observations.is_empty());
    assert!(rig.collect().observations.is_empty());
}
