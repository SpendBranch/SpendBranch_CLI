//! Performance budget. Slow, so ignored by default; run it in release mode:
//!
//! ```text
//! cargo test --release --test perf -- --ignored --nocapture --test-threads=1
//! ```
//!
//! The thresholds are a safety net against gross regressions (they only apply to release
//! builds). The goal is a first read of 1 GB of transcripts in under 10 s, which is
//! about 100 MiB/s; these floors are set at half of that. The CI runs this file on all 6
//! systems: the hook under 200 ms, a sync with nothing new under 300 ms, a first sync under
//! 30 MB of memory (Linux, where /proc shows it).
#[path = "common/fake_server.rs"]
mod fake_server;
#[path = "common/rig.rs"]
mod rig;

use spendbranch::contract::Iso;
use spendbranch::infra::store::{SpoolLimits, Store};
use spendbranch::readers::{claude_code, codex};
use spendbranch::sources::{Source, outcome::ReadOutcome, outcome::ReaderState};
use std::{
    fs,
    io::{BufWriter, Write},
    path::Path,
    time::{Duration, Instant, UNIX_EPOCH},
};

const MIB: usize = 1 << 20;

fn now() -> Iso {
    Iso::parse("2026-06-01T12:00:00Z").unwrap()
}

/// Yesterday by the clock of this computer, which is the one the real program goes by.
fn recent() -> String {
    let day = 24 * 60 * 60 * 1000;
    Iso::from_millis(spendbranch::infra::clock::now_ms() - day)
        .unwrap()
        .to_string()
}

fn age(path: &Path) {
    let old = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(old)
        .unwrap();
}

/// A Claude Code transcript where one line in ten carries usage and the rest is conversation.
fn claude_transcript(path: &Path, mib: usize, at: &str) -> usize {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut out = BufWriter::new(fs::File::create(path).unwrap());
    let filler = "lorem ipsum dolor sit amet ".repeat(55);
    let (mut bytes, mut i) = (0usize, 0u64);
    while bytes < mib * MIB {
        let line = if i.is_multiple_of(10) {
            format!(
                r#"{{"type":"assistant","sessionId":"s1","requestId":"req_{i}","timestamp":"{at}","version":"2.1.300","cwd":"/x","message":{{"id":"m{i}","model":"claude-test-1","content":[{{"type":"text","text":"{filler}"}}],"usage":{{"input_tokens":10,"output_tokens":20,"cache_read_input_tokens":30,"cache_creation_input_tokens":40}}}}}}"#
            )
        } else {
            format!(
                r#"{{"type":"user","sessionId":"s1","timestamp":"{at}","message":{{"role":"user","content":"{filler}"}}}}"#
            )
        };
        bytes += line.len() + 1;
        writeln!(out, "{line}").unwrap();
        i += 1;
    }
    out.flush().unwrap();
    age(path);
    bytes
}

/// A Codex rollout where one line in five is a usage record and the rest is conversation.
fn codex_rollout(path: &Path, mib: usize) -> usize {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut out = BufWriter::new(fs::File::create(path).unwrap());
    let filler = "lorem ipsum dolor sit amet ".repeat(55);
    writeln!(out, r#"{{"timestamp":"2026-06-01T10:00:00Z","type":"session_meta","ordinal":0,"payload":{{"id":"t1"}}}}"#).unwrap();
    writeln!(out, r#"{{"timestamp":"2026-06-01T10:00:00Z","type":"turn_context","ordinal":1,"payload":{{"turn_id":"u1","model":"gpt-test-1"}}}}"#).unwrap();
    let (mut bytes, mut ordinal, mut input, mut output) = (0usize, 2u64, 0u64, 0u64);
    while bytes < mib * MIB {
        let line = if ordinal.is_multiple_of(5) {
            (input, output) = (input + 100, output + 20);
            format!(
                r#"{{"timestamp":"2026-06-01T10:00:00Z","type":"token_usage_record","ordinal":{ordinal},"payload":{{"thread_id":"t1","turn_id":"u1","response_id":"p{ordinal}","usage":{{"input_tokens":100,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":20,"reasoning_output_tokens":0,"total_tokens":120}},"thread_token_usage":{{"input_tokens":{input},"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":{output},"reasoning_output_tokens":0,"total_tokens":{}}}}}}}"#,
                input + output
            )
        } else {
            format!(
                r#"{{"timestamp":"2026-06-01T10:00:00Z","type":"response_item","ordinal":{ordinal},"payload":{{"text":"{filler}"}}}}"#
            )
        };
        bytes += line.len() + 1;
        writeln!(out, "{line}").unwrap();
        ordinal += 1;
    }
    out.flush().unwrap();
    bytes
}

fn report(what: &str, bytes: usize, took: Duration) -> f64 {
    let rate = (bytes / MIB) as f64 / took.as_secs_f64();
    println!("{what}: {} MiB in {took:?} = {rate:.0} MiB/s", bytes / MIB);
    rate
}

#[test]
#[ignore = "benchmark: run with --release -- --ignored --nocapture"]
fn reading_and_saving_stay_within_budget() {
    let dir = tempfile::tempdir().unwrap();

    let file = dir.path().join("claude/projects/p/s1.jsonl");
    let bytes = claude_transcript(&file, 400, "2026-06-01T10:00:00Z");
    let config = claude_code::Config {
        projects_dir: dir.path().join("claude/projects"),
        account_file: dir.path().join("none.json"),
        home: None,
        max_line: 4 * MIB,
    };
    let started = Instant::now();
    let claude = claude_code::read(&config, &ReaderState::default(), now());
    let claude_rate = report("claude-code read", bytes, started.elapsed());

    let data = tempfile::tempdir().unwrap();
    let mut store = Store::open(data.path()).unwrap();
    let started = Instant::now();
    store.commit_read(&claude, SpoolLimits::default()).unwrap();
    println!(
        "commit of {} observations: {:?}",
        claude.observations.len(),
        started.elapsed()
    );

    // 450 thousand remembered keys is what 45 days of heavy use leaves behind
    let mut many = ReadOutcome::empty(Source::ClaudeCode, now());
    many.seen = (0..450_000u64)
        .map(|k| (k.wrapping_mul(0x9E37_79B9_7F4A_7C15), now()))
        .collect();
    store.commit_read(&many, SpoolLimits::default()).unwrap();
    let started = Instant::now();
    let state = store.reader_state(Source::ClaudeCode).unwrap();
    let state_took = started.elapsed();
    println!(
        "reader_state with {} seen keys: {state_took:?}",
        store.seen_count(Source::ClaudeCode).unwrap()
    );
    drop(state);

    let rollout = dir.path().join("codex/sessions/rollout-a.jsonl");
    let bytes = codex_rollout(&rollout, 200);
    let config = codex::Config {
        root: dir.path().join("codex"),
        max_line: 4 * MIB,
        max_archive_output: codex::MAX_ARCHIVE_OUTPUT,
        ssh: "ssh".into(),
    };
    let started = Instant::now();
    let _ = codex::read(&config, &ReaderState::default(), now());
    let codex_rate = report("codex read", bytes, started.elapsed());

    if !cfg!(debug_assertions) {
        assert!(
            claude_rate > 50.0,
            "claude-code reads {claude_rate:.0} MiB/s"
        );
        assert!(codex_rate > 50.0, "codex reads {codex_rate:.0} MiB/s");
        assert!(
            state_took < Duration::from_millis(50),
            "reader_state took {state_took:?}: the seen keys must not be loaded"
        );
    }
}

/// The hook is the one thing the agent waits for: from start to exit, under 200 ms. Measured on the real binary with a connected device, so it also starts the
/// detached `sync` (which stops at once: there is no key).
#[test]
#[ignore = "slow; run in release mode with the others"]
fn the_hook_exits_in_under_200_ms() {
    use std::process::Command;
    let dir = tempfile::tempdir().unwrap();
    {
        let store = Store::open(dir.path()).unwrap();
        store.meta_set("device_id", "dev-1").unwrap();
        store.enable_source(Source::ClaudeCode, now()).unwrap();
    }
    // A folder with an `origin`: the hook asks git about it and remembers the answer.
    let folder = dir.path().join("work");
    std::fs::create_dir(&folder).unwrap();
    for args in [
        &["init", "-q"][..],
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/portal.git",
        ],
    ] {
        let done = Command::new("git").args(args).current_dir(&folder).status();
        assert!(done.unwrap().success());
    }
    // The end of a turn brings the agent's whole last answer: up to 1 MiB of it is read.
    for answer in [0, 1_000_000] {
        let body = serde_json::json!({"last_assistant_message": "a \"b\"\n".repeat(answer / 10),
            "hook_event_name": "SessionEnd", "session_id": "s1",
            "transcript_path": "/x", "cwd": folder})
        .to_string();
        let median = median_of_the_hook(dir.path(), &body);
        println!("hook with an answer of {answer} bytes: median {median:?}");
        if !cfg!(debug_assertions) {
            assert!(median < Duration::from_millis(200), "{median:?}");
        }
    }
}

fn median_of_the_hook(data: &Path, body: &str) -> Duration {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut times = Vec::new();
    for _ in 0..15 {
        let started = Instant::now();
        let mut child = Command::new(env!("CARGO_BIN_EXE_spendbranch"))
            .args(["hook", "claude-code"])
            .env("SPENDBRANCH_HOME", data)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(body.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        times.push(started.elapsed());
        assert!(out.status.success());
        assert!(
            out.stdout.is_empty() && out.stderr.is_empty(),
            "the hook says nothing"
        );
    }
    times.sort();
    std::thread::sleep(Duration::from_millis(500)); // let the detached syncs finish
    times[times.len() / 2]
}

/// The real binary, in the rig's home, against its server. Variables from the machine running
/// the tests that would point elsewhere are taken out.
fn spendbranch(rig: &rig::Rig, args: &[&str]) -> std::process::Child {
    use std::process::{Command, Stdio};
    let mut command = Command::new(env!("CARGO_BIN_EXE_spendbranch"));
    for name in [
        "CLAUDE_CONFIG_DIR",
        "CODEX_HOME",
        "XDG_CONFIG_HOME",
        "SPENDBRANCH_HOME",
    ] {
        command.env_remove(name);
    }
    command
        .args(args)
        .env("SPENDBRANCH_HOME", rig.dir.path())
        .env("SPENDBRANCH_KEY_STORE", "file")
        .env("SPENDBRANCH_SERVER", &rig.server.base)
        .env("HOME", rig.dir.path())
        .env("USERPROFILE", rig.dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

/// Waits for `child`, with its peak resident memory in KiB where /proc shows it (Linux).
// ponytail: polls VmHWM every 5 ms, so growth in the last moments before exit can be missed;
// wait4/getrusage would be exact but need `unsafe`.
fn wait_with_peak(mut child: std::process::Child) -> (std::process::ExitStatus, Option<u64>) {
    let status_file = format!("/proc/{}/status", child.id());
    let mut peak = None;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return (status, peak);
        }
        let hwm = fs::read_to_string(&status_file).ok().and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("VmHWM:"))
                .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
        });
        if let Some(kib) = hwm {
            peak = Some(peak.unwrap_or(0).max(kib));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// What the scheduler and the hooks run most: a sync that finds nothing new, under 300 ms.
#[test]
#[ignore = "slow; run in release mode with the others"]
fn a_sync_with_nothing_new_takes_under_300_ms() {
    let rig = rig::Rig::ready();
    for dir in [".claude/projects", ".codex/sessions"] {
        fs::create_dir_all(rig.dir.path().join(dir)).unwrap();
    }
    assert!(spendbranch(&rig, &["sync"]).wait().unwrap().success());
    let mut times = Vec::new();
    for _ in 0..9 {
        let started = Instant::now();
        assert!(spendbranch(&rig, &["sync"]).wait().unwrap().success());
        times.push(started.elapsed());
    }
    times.sort();
    let median = times[times.len() / 2];
    println!("sync with nothing new: median {median:?}");
    if !cfg!(debug_assertions) {
        assert!(median < Duration::from_millis(300), "median {median:?}");
    }
}

/// A first sync that reads a big transcript and uploads what it found stays under 30 MB: the
/// transcript is streamed and the buffer is sent in batches, never held whole.
#[test]
#[ignore = "slow; run in release mode with the others"]
fn a_first_sync_of_a_big_transcript_stays_under_30_mb() {
    let rig = rig::Rig::ready();
    let file = rig.dir.path().join(".claude/projects/p/s1.jsonl");
    let bytes = claude_transcript(&file, 200, &recent());
    let started = Instant::now();
    let (status, peak) = wait_with_peak(spendbranch(&rig, &["sync"]));
    let took = started.elapsed();
    assert!(status.success());
    report("first sync (read and upload)", bytes, took);
    match peak {
        Some(kib) => println!("first sync: peak memory {} MiB", kib / 1024),
        None => println!("first sync: peak memory not measured here (no /proc)"),
    }
    if !cfg!(debug_assertions) {
        if let Some(kib) = peak {
            assert!(kib < 30 * 1024, "peak memory {kib} KiB");
        }
        // The goal is 1 GB in 10 s; a 5x margin keeps a slow CI machine from failing.
        assert!(took < Duration::from_secs(10), "200 MiB took {took:?}");
    }
}

/// One answer with its counters, as a line of a Claude Code transcript.
fn answer(session: &str, request: &str, cwd: &str) -> String {
    format!(
        r#"{{"type":"assistant","sessionId":"{session}","requestId":"{request}","timestamp":"{}","version":"2.1.300","cwd":{cwd:?},"message":{{"id":"m_{request}","model":"claude-test-1","usage":{{"input_tokens":10,"output_tokens":20}}}}}}"#,
        recent()
    )
}

/// The first sync of someone with sessions in 500 folders asks git about each one.
#[test]
#[ignore = "slow; run in release mode with the others"]
fn a_first_sync_over_500_repositories_stays_within_budget() {
    let rig = rig::Rig::ready();
    let projects = rig.dir.path().join(".claude/projects/p");
    fs::create_dir_all(&projects).unwrap();
    for i in 0..500 {
        let folder = rig.dir.path().join(format!("work/r{i}"));
        fs::create_dir_all(folder.join(".git/objects")).unwrap();
        fs::create_dir_all(folder.join(".git/refs")).unwrap();
        fs::write(folder.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(
            folder.join(".git/config"),
            format!("[remote \"origin\"]\n\turl = https://github.com/acme/r{i}.git\n"),
        )
        .unwrap();
        let file = projects.join(format!("s{i}.jsonl"));
        let line = answer(&format!("s{i}"), &format!("r{i}"), folder.to_str().unwrap());
        fs::write(&file, format!("{line}\n")).unwrap();
        age(&file);
    }
    let started = Instant::now();
    assert!(spendbranch(&rig, &["sync"]).wait().unwrap().success());
    let took = started.elapsed();
    println!("first sync over 500 repositories: {took:?}");
    if !cfg!(debug_assertions) {
        // Each folder starts a git process, which costs tens of times more on Windows.
        let budget = if cfg!(windows) { 30 } else { 10 };
        assert!(took < Duration::from_secs(budget), "took {took:?}");
    }
}

/// Years of sessions, all read before: every sync looks at each file and opens none.
#[test]
#[ignore = "slow; run in release mode with the others"]
fn a_sync_with_5000_transcripts_already_read_stays_within_budget() {
    let rig = rig::Rig::ready();
    for i in 0..5_000 {
        let file = rig
            .dir
            .path()
            .join(format!(".claude/projects/p{}/s{i}.jsonl", i % 50));
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let line = answer(&format!("s{i}"), &format!("r{i}"), "/x");
        fs::write(&file, format!("{line}\n")).unwrap();
        age(&file);
    }
    let started = Instant::now();
    assert!(spendbranch(&rig, &["sync"]).wait().unwrap().success());
    println!("first sync of 5000 transcripts: {:?}", started.elapsed());
    let mut times = Vec::new();
    for _ in 0..5 {
        let started = Instant::now();
        assert!(spendbranch(&rig, &["sync"]).wait().unwrap().success());
        times.push(started.elapsed());
    }
    times.sort();
    let median = times[times.len() / 2];
    println!("sync with 5000 transcripts already read: median {median:?}");
    if !cfg!(debug_assertions) {
        assert!(median < Duration::from_secs(1), "median {median:?}");
    }
}

/// What a first sync holds in memory while it reads: every observation of one agent.
#[test]
#[ignore = "slow; run in release mode with the others"]
fn the_memory_of_a_first_sync_grows_little_with_the_events() {
    for (events, most_mib) in [(10_000, 40), (100_000, 100)] {
        let rig = rig::Rig::ready();
        let folder = rig.dir.path().join(".claude/projects/p");
        fs::create_dir_all(&folder).unwrap();
        for s in 0..events / 200 {
            let file = folder.join(format!("s{s}.jsonl"));
            let lines: String = (0..200)
                .map(|i| answer(&format!("s{s}"), &format!("r{s}_{i}"), "/x") + "\n")
                .collect();
            fs::write(&file, lines).unwrap();
            age(&file);
        }
        let started = Instant::now();
        let (status, peak) = wait_with_peak(spendbranch(&rig, &["sync"]));
        assert!(status.success());
        let mib = peak.unwrap_or(0) / 1024;
        println!(
            "first sync of {events} events: {:?}, peak {mib} MiB",
            started.elapsed()
        );
        if !cfg!(debug_assertions) {
            assert!(mib < most_mib, "peak memory {mib} MiB");
        }
    }
}

/// Cursor keeps every message ever written in one database, and most of them carry no counters:
/// what a first sync holds depends on what it sends, not on the size of that history.
#[test]
#[ignore = "slow; run in release mode with the others"]
fn a_first_sync_of_a_big_cursor_history_stays_within_budget() {
    let rig = rig::Rig::ready();
    rig.server.configure(|s| {
        s.sources
            .push(serde_json::json!({"source": "cursor", "state": "active",
            "parserVersion": spendbranch::sources::cursor::PARSER,
            "fields": spendbranch::sources::cursor::FIELDS,
            "windowStart": "2026-11-01T00:00:00Z"}));
    });
    assert_eq!(rig.run(&["enable", "cursor"]).code, 0);
    let folder = rig
        .dir
        .path()
        .join(".config/Cursor/User/globalStorage/state.vscdb");
    fs::create_dir_all(folder.parent().unwrap()).unwrap();
    let mut db = rusqlite::Connection::open(&folder).unwrap();
    db.execute_batch("CREATE TABLE cursorDiskKV (key TEXT PRIMARY KEY, value TEXT)")
        .unwrap();
    let text = "lorem ipsum dolor sit amet ".repeat(20);
    let all = db.transaction().unwrap();
    let recent = recent();
    for i in 0..300_000 {
        let (at, tokens) = match i % 30 {
            0 => (
                recent.as_str(),
                r#","tokenCount":{"inputTokens":10,"outputTokens":20}"#,
            ),
            1..=9 => (
                "2025-01-15T10:00:00Z",
                r#","tokenCount":{"inputTokens":10,"outputTokens":20}"#,
            ),
            10..=19 => (
                recent.as_str(),
                r#","tokenCount":{"inputTokens":0,"outputTokens":0}"#,
            ),
            _ => (recent.as_str(), ""),
        };
        let bubble = format!(
            r#"{{"bubbleId":"b{i}","createdAt":"{at}","modelInfo":{{"modelName":"gpt-test-1"}},"text":"{text}"{tokens}}}"#
        );
        all.execute(
            "INSERT INTO cursorDiskKV VALUES (?1, ?2)",
            [&format!("bubbleId:c{}:b{i}", i / 100), &bubble],
        )
        .unwrap();
    }
    all.commit().unwrap();
    drop(db);
    let started = Instant::now();
    let (status, peak) = wait_with_peak(spendbranch(&rig, &["sync"]));
    let took = started.elapsed();
    assert!(status.success());
    let sent = rig.server.state.lock().unwrap().stored.len();
    let mib = peak.unwrap_or(0) / 1024;
    println!("first sync of 300000 Cursor messages: {took:?}, peak {mib} MiB, {sent} sent");
    assert_eq!(sent, 10_000);
    if !cfg!(debug_assertions) {
        assert!(mib < 45, "peak memory {mib} MiB");
        assert!(took < Duration::from_secs(30), "took {took:?}");
    }
}
