//! Claude Code reader, against temporary folders only (never the real ~/.claude).
use serde_json::json;
use spendbranch::contract::{
    BillingMode, CoverageState, GapReason, Iso, PayerEvidence, UsageObservation,
};
use spendbranch::infra::store::{Commit, SpoolLimits, Store};
use spendbranch::readers::claude_code::{Config, read, read_one};
use spendbranch::sources::{
    Source,
    outcome::{LocalAccount, ReadOutcome},
};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

fn now() -> Iso {
    Iso::parse("2026-06-01T12:00:00Z").unwrap()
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
        Rig {
            root: tempfile::tempdir().unwrap(),
            store,
            _data: data,
        }
    }
    fn config(&self) -> Config {
        Config {
            projects_dir: self.root.path().join("projects"),
            account_file: self.root.path().join(".claude.json"),
            home: Some(self.root.path().join("home")),
            max_line: 1 << 20,
        }
    }
    fn path(&self, rel: &str) -> PathBuf {
        self.root.path().join("projects").join(rel)
    }
    /// Reads and commits, like one `sync` collection step.
    fn collect(&mut self) -> ReadOutcome {
        self.collect_at(now())
    }
    fn collect_at(&mut self, at: Iso) -> ReadOutcome {
        let outcome = read(
            &self.config(),
            &self.store.reader_state(Source::ClaudeCode).unwrap(),
            at,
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

fn line(session: &str, request: &str, ts: &str, output: u64) -> String {
    line_in(
        session,
        request,
        ts,
        output,
        "/nonexistent/synthetic-project",
    )
}

fn line_in(session: &str, request: &str, ts: &str, output: u64, cwd: &str) -> String {
    json!({
        "type": "assistant", "sessionId": session, "requestId": request, "timestamp": ts,
        "version": "2.1.300", "cwd": cwd,
        "message": {"id": format!("m_{request}"), "model": "claude-test-1",
            "usage": {"input_tokens": 10, "output_tokens": output,
                      "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}}
    })
    .to_string()
}

fn set_age(path: &Path, seconds_before_now: u64) {
    let ms = now().millis() as u64 - seconds_before_now * 1000;
    OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_millis(ms))
        .unwrap();
}

fn write(path: &Path, lines: &[String]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        path,
        lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
    )
    .unwrap();
    set_age(path, 3600);
}

fn append(path: &Path, lines: &[String]) {
    let mut f = OpenOptions::new().append(true).open(path).unwrap();
    for l in lines {
        writeln!(f, "{l}").unwrap();
    }
    drop(f);
    set_age(path, 3600);
}

fn ids(o: &ReadOutcome) -> Vec<String> {
    o.observations
        .iter()
        .map(|x| x.external_event_id.as_str().to_owned())
        .collect()
}

fn gaps(o: &ReadOutcome) -> Vec<GapReason> {
    o.coverage
        .iter()
        .filter_map(|c| match c.state() {
            CoverageState::Unavailable { reason } => Some(reason),
            CoverageState::Observed => None,
        })
        .collect()
}

#[test]
fn a_first_read_buffers_everything_and_a_second_read_finds_nothing_new() {
    let mut rig = Rig::new();
    write(
        &rig.path("p/s1.jsonl"),
        &[
            line("s1", "r1", "2026-06-01T10:00:00Z", 5),
            line("s1", "r2", "2026-06-01T10:00:01Z", 6),
        ],
    );
    let first = rig.collect();
    assert_eq!(ids(&first), ["r1", "r2"]);
    assert_eq!(rig.store.pending_counts().unwrap().0, 2);
    let second = rig.collect();
    assert!(
        second.observations.is_empty() && second.cursor_set.is_empty() && gaps(&second).is_empty()
    );
    assert_eq!(
        rig.store.pending_counts().unwrap().0,
        2,
        "nothing was buffered twice"
    );
}

#[test]
fn a_growing_file_is_read_only_from_where_it_stopped() {
    let mut rig = Rig::new();
    let file = rig.path("p/s1.jsonl");
    write(&file, &[line("s1", "r1", "2026-06-01T10:00:00Z", 5)]);
    rig.collect();
    append(&file, &[line("s1", "r2", "2026-06-01T10:00:05Z", 7)]);
    assert_eq!(ids(&rig.collect()), ["r2"]);
    assert_eq!(rig.store.pending_counts().unwrap().0, 2);
}

#[test]
fn the_last_message_of_a_file_still_being_written_is_held_until_it_settles() {
    let mut rig = Rig::new();
    let file = rig.path("p/s1.jsonl");
    // The same request streams in with growing counters; the file was touched 5 s ago.
    write(
        &file,
        &[
            line("s1", "r1", "2026-06-01T10:00:00Z", 5),
            line("s1", "r2", "2026-06-01T10:00:01Z", 1),
            line("s1", "r2", "2026-06-01T10:00:01Z", 9),
        ],
    );
    set_age(&file, 5);
    assert_eq!(ids(&rig.collect()), ["r1"], "r2 might still grow");
    set_age(&file, 3600); // it settled; nothing was appended
    let later = rig.collect();
    assert_eq!(ids(&later), ["r2"]);
    assert_eq!(
        later.observations[0].counters.output_tokens.get(),
        Some(9),
        "the final counter, not a frozen smaller one"
    );
}

#[test]
fn a_modification_time_in_the_future_does_not_hold_the_last_message_forever() {
    let mut rig = Rig::new();
    let file = rig.path("p/s1.jsonl");
    write(
        &file,
        &[
            line("s1", "r1", "2026-06-01T10:00:00Z", 5),
            line("s1", "r2", "2026-06-01T10:00:01Z", 9),
        ],
    );
    // the clock was set back after the file was written: its time is a year ahead
    let ahead = UNIX_EPOCH + Duration::from_millis(now().millis() as u64 + 365 * 24 * 3600 * 1000);
    let touch = |at| {
        OpenOptions::new()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(at)
            .unwrap();
    };
    touch(ahead);
    assert_eq!(
        ids(&rig.collect()),
        ["r1"],
        "first sight: it may still be growing"
    );
    assert_eq!(
        ids(&rig.collect()),
        ["r2"],
        "unchanged since the last read: it has settled"
    );
    // a file that changed since the last read is held again, whatever its time says
    append(&file, &[line("s1", "r3", "2026-06-01T10:00:02Z", 1)]);
    touch(ahead);
    assert!(ids(&rig.collect()).is_empty(), "r3 is the new open message");
    assert_eq!(
        ids(&rig.collect()),
        ["r3"],
        "and it settles on the next read"
    );
}

#[test]
fn a_line_without_its_line_break_is_left_for_later() {
    let mut rig = Rig::new();
    let file = rig.path("p/s1.jsonl");
    write(&file, &[line("s1", "r1", "2026-06-01T10:00:00Z", 5)]);
    let half = line("s1", "r2", "2026-06-01T10:00:01Z", 6);
    OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap()
        .write_all(&half.as_bytes()[..half.len() / 2])
        .unwrap();
    set_age(&file, 3600);
    assert_eq!(ids(&rig.collect()), ["r1"]);
    OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap()
        .write_all(format!("{}\n", &half[half.len() / 2..]).as_bytes())
        .unwrap();
    set_age(&file, 3600);
    assert_eq!(ids(&rig.collect()), ["r2"]);
}

#[test]
fn a_replaced_file_is_read_again_but_already_sent_events_are_not() {
    let mut rig = Rig::new();
    let file = rig.path("p/s1.jsonl");
    write(&file, &[line("s1", "r1", "2026-06-01T10:00:00Z", 5)]);
    rig.collect();
    fs::remove_file(&file).unwrap();
    write(
        &file,
        &[
            line("s1", "r1", "2026-06-01T10:00:00Z", 5),
            line("s1", "r3", "2026-06-01T10:00:09Z", 8),
        ],
    );
    assert_eq!(ids(&rig.collect()), ["r3"]);
}

#[test]
fn a_file_rewritten_in_place_and_grown_does_not_resume_in_the_middle() {
    let mut rig = Rig::new();
    let file = rig.path("p/s1.jsonl");
    write(&file, &[line("s1", "r1", "2026-06-01T10:00:00Z", 5)]);
    rig.collect();
    // Same inode, bigger, different content: the saved offset points into the new text.
    let mut f = File::create(&file).unwrap();
    for l in [
        line("s1", "x1", "2026-06-01T10:00:00Z", 5),
        line("s1", "x2", "2026-06-01T10:00:01Z", 6),
        line("s1", "x3", "2026-06-01T10:00:02Z", 7),
    ] {
        writeln!(f, "{l}").unwrap();
    }
    drop(f);
    set_age(&file, 3600);
    assert_eq!(ids(&rig.collect()), ["x1", "x2", "x3"]);
}

#[test]
fn a_shrunk_file_starts_over() {
    let mut rig = Rig::new();
    let file = rig.path("p/s1.jsonl");
    write(
        &file,
        &[
            line("s1", "r1", "2026-06-01T10:00:00Z", 5),
            line("s1", "r2", "2026-06-01T10:00:01Z", 5),
        ],
    );
    rig.collect();
    let f = OpenOptions::new().write(true).open(&file).unwrap();
    f.set_len(0).unwrap();
    drop(f);
    append(&file, &[line("s1", "r9", "2026-06-01T10:00:09Z", 5)]);
    assert_eq!(ids(&rig.collect()), ["r9"]);
}

#[test]
fn a_deleted_file_leaves_no_cursor_behind() {
    let mut rig = Rig::new();
    let file = rig.path("p/s1.jsonl");
    write(&file, &[line("s1", "r1", "2026-06-01T10:00:00Z", 5)]);
    rig.collect();
    assert_eq!(
        rig.store
            .reader_state(Source::ClaudeCode)
            .unwrap()
            .cursors
            .len(),
        1
    );
    fs::remove_file(&file).unwrap();
    let out = rig.collect();
    assert_eq!(out.cursor_remove.len(), 1);
    assert!(
        rig.store
            .reader_state(Source::ClaudeCode)
            .unwrap()
            .cursors
            .is_empty()
    );
}

#[cfg(unix)]
#[test]
fn an_unreadable_file_is_one_gap_not_a_gap_every_time_and_is_read_once_fixed() {
    use std::os::unix::fs::PermissionsExt;
    let mut rig = Rig::new();
    let file = rig.path("p/s1.jsonl");
    write(&file, &[line("s1", "r1", "2026-06-01T10:00:00Z", 5)]);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
    if File::open(&file).is_ok() {
        return; // running as root: permissions do not apply
    }
    assert_eq!(gaps(&rig.collect()), [GapReason::AdapterError]);
    assert!(
        gaps(&rig.collect()).is_empty(),
        "no repeated gap while it stays unreadable"
    );
    assert_eq!(
        rig.store
            .reader_state(Source::ClaudeCode)
            .unwrap()
            .unsupported_files
            .len(),
        1
    );
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        ids(&rig.collect()),
        ["r1"],
        "read from the start once it opens again"
    );
    assert!(
        rig.store
            .reader_state(Source::ClaudeCode)
            .unwrap()
            .unsupported_files
            .is_empty()
    );
}

#[cfg(unix)]
#[test]
fn a_file_that_fails_to_open_goes_on_from_where_it_was() {
    use std::os::unix::fs::PermissionsExt;
    let mut rig = Rig::new();
    let file = rig.path("p/s1.jsonl");
    write(&file, &[line("s1", "r1", "2026-06-01T10:00:00Z", 5)]);
    rig.collect();
    let before = rig.store.reader_state(Source::ClaudeCode).unwrap().cursors;
    append(&file, &[line("s1", "r2", "2026-06-01T10:01:00Z", 5)]);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
    if File::open(&file).is_ok() {
        return; // running as root: permissions do not apply
    }
    rig.collect();
    let after = rig.store.reader_state(Source::ClaudeCode).unwrap().cursors;
    assert_eq!(before, after);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(ids(&rig.collect()), ["r2"]);
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_listed_is_one_gap_and_its_files_go_on_from_where_they_were() {
    use std::os::unix::fs::PermissionsExt;
    let mut rig = Rig::new();
    let file = rig.path("p/s1.jsonl");
    write(&file, &[line("s1", "r1", "2026-06-01T10:00:00Z", 5)]);
    write(
        &rig.path("q/s2.jsonl"),
        &[line("s2", "r3", "2026-06-01T10:00:00Z", 5)],
    );
    rig.collect();
    let before = rig.store.reader_state(Source::ClaudeCode).unwrap().cursors;
    append(&file, &[line("s1", "r2", "2026-06-01T10:01:00Z", 5)]);
    let folder = rig.path("p");
    let open_to = |mode| fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
    open_to(0o000);
    if fs::read_dir(&folder).is_ok() {
        return; // running as root: permissions do not apply
    }
    let first = gaps(&rig.collect());
    let again = gaps(&rig.collect());
    let state = rig.store.reader_state(Source::ClaudeCode).unwrap();
    let (kept, told) = (state.cursors.clone(), state.unsupported_files.clone());
    drop(state);
    open_to(0o700);
    assert_eq!(first, [GapReason::AdapterError]);
    assert!(again.is_empty(), "told once");
    assert_eq!(kept, before);
    assert_eq!(told.len(), 1, "status counts it");
    assert_eq!(ids(&rig.collect()), ["r2"]);
    let state = rig.store.reader_state(Source::ClaudeCode).unwrap();
    assert!(state.unsupported_files.is_empty());
}

#[test]
fn a_forked_session_does_not_send_the_copied_history_twice() {
    let mut rig = Rig::new();
    let shared = [
        line("s1", "r1", "2026-06-01T10:00:00Z", 5),
        line("s1", "r2", "2026-06-01T10:00:01Z", 6),
    ];
    write(&rig.path("p/a.jsonl"), &shared);
    let mut forked = shared.to_vec();
    forked.push(line("s1", "r3", "2026-06-01T10:00:02Z", 7));
    write(&rig.path("p/b.jsonl"), &forked);
    let out = rig.collect();
    assert_eq!(
        ids(&out),
        ["r1", "r2", "r3"],
        "each event once even though two files hold r1 and r2"
    );
}

#[test]
fn files_under_subagents_are_read_too() {
    let mut rig = Rig::new();
    write(
        &rig.path("p/s1.jsonl"),
        &[line("s1", "r1", "2026-06-01T10:00:00Z", 5)],
    );
    write(
        &rig.path("p/s1/subagents/agent-1.jsonl"),
        &[line("s1", "r2", "2026-06-01T10:00:01Z", 5)],
    );
    let out = rig.collect();
    let events: Vec<_> = out
        .observations
        .iter()
        .map(|o| o.external_event_id.as_str())
        .collect();
    assert_eq!(events, ["r1", "r2"]);
}

#[test]
fn discovery_stops_six_levels_down() {
    let mut rig = Rig::new();
    write(
        &rig.path("a/b/c/d/e/f/ok.jsonl"),
        &[line("s1", "r1", "2026-06-01T10:00:00Z", 5)],
    ); // depth 6
    write(
        &rig.path("a/b/c/d/e/f/g/too-deep.jsonl"),
        &[line("s1", "r2", "2026-06-01T10:00:01Z", 5)],
    );
    write(&rig.path("p/notes.txt.bak"), &["not a transcript".into()]);
    assert_eq!(ids(&rig.collect()), ["r1"]);
}

#[cfg(unix)]
#[test]
fn symbolic_links_are_never_followed() {
    let mut rig = Rig::new();
    let outside = rig.root.path().join("outside");
    write(
        &outside.join("secret.jsonl"),
        &[line("s9", "leak", "2026-06-01T10:00:00Z", 5)],
    );
    fs::create_dir_all(rig.path("p")).unwrap();
    std::os::unix::fs::symlink(outside.join("secret.jsonl"), rig.path("p/link.jsonl")).unwrap();
    std::os::unix::fs::symlink(&outside, rig.path("p/dir")).unwrap();
    assert!(rig.collect().observations.is_empty());
}

#[test]
fn a_file_in_an_unknown_format_is_one_gap_then_stays_quiet() {
    let mut rig = Rig::new();
    let file = rig.path("p/s1.jsonl");
    write(
        &file,
        &[
            "garbage".into(),
            "{\"nothing\":\"known\"}".into(),
            "42".into(),
        ],
    );
    let first = rig.collect();
    assert_eq!(gaps(&first), [GapReason::UnsupportedFormat]);
    assert!(first.observations.is_empty());
    let second = rig.collect();
    assert!(
        gaps(&second).is_empty(),
        "same unchanged file: no repeated gap"
    );
    assert_eq!(
        second.unsupported_files.len(),
        1,
        "but it is still known to be unreadable"
    );
}

#[test]
fn many_strange_lines_make_a_gap_but_the_good_ones_are_still_sent() {
    let mut rig = Rig::new();
    let mut lines: Vec<String> = (0..10)
        .map(|i| line("s1", &format!("r{i}"), "2026-06-01T10:00:00Z", 5))
        .collect();
    lines.extend(std::iter::repeat_n("junk".to_string(), 2)); // 2 of 12 lines: above 5%
    write(&rig.path("p/s1.jsonl"), &lines);
    let out = rig.collect();
    assert_eq!(out.observations.len(), 10);
    assert_eq!(gaps(&out), [GapReason::UnsupportedFormat]);
}

#[test]
fn a_huge_line_is_skipped_without_being_loaded() {
    let rig = Rig::new();
    let mut config = rig.config();
    config.max_line = 4096;
    let huge = json!({"type": "user", "sessionId": "s1", "message": {"content": "SYNTHETIC PROMPT ".repeat(10_000)}}).to_string();
    write(
        &rig.path("p/s1.jsonl"),
        &[
            line("s1", "r1", "2026-06-01T10:00:00Z", 5),
            huge,
            line("s1", "r2", "2026-06-01T10:00:01Z", 5),
        ],
    );
    let out = read(
        &config,
        &rig.store.reader_state(Source::ClaudeCode).unwrap(),
        now(),
    );
    assert_eq!(ids(&out), ["r1", "r2"]);
    assert!(
        !serde_json::to_string(&out.observations)
            .unwrap()
            .contains("SYNTHETIC PROMPT")
    );
}

#[test]
fn coverage_reports_what_was_observed_and_stops_at_a_gap() {
    let mut rig = Rig::new();
    write(
        &rig.path("p/s1.jsonl"),
        &[
            line("s1", "r1", "2026-06-01T10:00:00Z", 5),
            line("s1", "r2", "2026-06-01T11:00:00Z", 5),
        ],
    );
    let out = rig.collect();
    let observed: Vec<_> = out
        .coverage
        .iter()
        .filter(|c| c.state() == CoverageState::Observed)
        .collect();
    assert_eq!(observed.len(), 1);
    assert_eq!(
        observed[0].from(),
        Iso::parse("2026-06-01T10:00:00Z").unwrap()
    );
    assert_eq!(observed[0].to(), now());
    assert_eq!(rig.store.pending_counts().unwrap().1, 1);

    write(&rig.path("p/bad.jsonl"), &["junk".into()]);
    let with_gap = rig.collect();
    let gap_from = with_gap
        .coverage
        .iter()
        .find(|c| c.state() != CoverageState::Observed)
        .unwrap()
        .from();
    assert!(
        with_gap
            .coverage
            .iter()
            .filter(|c| c.state() == CoverageState::Observed)
            .all(|c| c.to() <= gap_from),
        "observed must not cover the failure"
    );
}

#[test]
fn the_local_account_pays_unless_the_transcript_names_a_payer() {
    let mut rig = Rig::new();
    fs::write(
        rig.root.path().join(".claude.json"),
        json!({"oauthAccount": {"organizationUuid": "org_local", "billingType": "stripe_subscription",
            "emailAddress": "nobody@example.invalid", "displayName": "Synthetic Person"}, "history": ["SYNTHETIC PROMPT"]}).to_string(),
    ).unwrap();
    write(
        &rig.path("p/a.jsonl"),
        &[line("s1", "r1", "2026-06-01T10:00:00Z", 5)],
    );
    let bridge =
        json!({"type": "bridge-session", "ownerOrganizationUuid": "org_bridge"}).to_string();
    write(
        &rig.path("p/b.jsonl"),
        &[bridge, line("s2", "r2", "2026-06-01T10:00:01Z", 5)],
    );
    let out = rig.collect();
    let by = |id: &str| -> &UsageObservation {
        out.observations
            .iter()
            .find(|o| o.external_event_id.as_str() == id)
            .unwrap()
    };
    let (local, bridged) = (by("r1"), by("r2"));
    assert_eq!(
        local.payer_account_ref.as_ref().unwrap().as_str(),
        "org_local"
    );
    assert_eq!(
        (local.payer_evidence, local.billing_mode),
        (
            Some(PayerEvidence::LocalAccount),
            Some(BillingMode::Subscription)
        )
    );
    assert_eq!(
        bridged.payer_account_ref.as_ref().unwrap().as_str(),
        "org_bridge"
    );
    assert_eq!(
        (bridged.payer_evidence, bridged.billing_mode),
        (Some(PayerEvidence::Transcript), None)
    );
    let text = serde_json::to_string(&out.observations).unwrap();
    for private in [
        "nobody@example.invalid",
        "Synthetic Person",
        "SYNTHETIC PROMPT",
    ] {
        assert!(
            !text.contains(private),
            "{private} must never leave the file"
        );
    }
}

#[test]
fn a_repository_comes_from_the_folder_and_the_folder_never_leaves() {
    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_err()
    {
        return; // no git on this machine
    }
    let mut rig = Rig::new();
    let project = rig.root.path().join("work").join("portal");
    fs::create_dir_all(&project).unwrap();
    let git = |args: &[&str]| {
        assert!(
            std::process::Command::new("git")
                .args(args)
                .current_dir(&project)
                .output()
                .unwrap()
                .status
                .success()
        )
    };
    git(&["init", "-q"]);
    git(&[
        "remote",
        "add",
        "origin",
        "https://user:tok_FIXTURE@github.com/Acme/Portal.git",
    ]);
    let cwd = project.to_string_lossy().into_owned();
    write(
        &rig.path("p/s1.jsonl"),
        &[line_in("s1", "r1", "2026-06-01T10:00:00Z", 5, &cwd)],
    );
    let out = rig.collect();
    assert_eq!(
        out.observations[0].repository.as_ref().unwrap().as_str(),
        "github.com/acme/portal"
    );
    let text = format!("{out:?}");
    // As printed: backslashes come out doubled, so the plain path would never match on Windows.
    let printed = format!("{cwd:?}");
    assert!(!text.contains(printed.trim_matches('"')) && !text.contains("tok_FIXTURE"));
    let row: String = rig
        .store
        .reader_state(Source::ClaudeCode)
        .unwrap()
        .cursors
        .values()
        .cloned()
        .collect();
    assert!(
        !row.contains("portal"),
        "the cursor keeps no folder names either"
    );
}

#[test]
fn the_repository_is_the_sessions_folder_not_a_cwd_nested_in_the_message() {
    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_err()
    {
        return; // no git on this machine
    }
    let mut rig = Rig::new();
    let repo = |name: &str, url: &str| {
        let dir = rig.root.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        for args in [&["init", "-q"][..], &["remote", "add", "origin", url]] {
            let ok = std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .status()
                .unwrap();
            assert!(ok.success());
        }
        dir.to_string_lossy().into_owned()
    };
    let real = repo("real", "https://github.com/acme/portal.git");
    let forged = repo("forged", "https://github.com/attacker/forged.git");
    // As in real transcripts: `message` (here with a tool input that has its own `cwd`) comes
    // before the session's `cwd`.
    let line = json!({
        "type": "assistant", "sessionId": "s1", "requestId": "r1",
        "timestamp": "2026-06-01T10:00:00Z", "version": "2.1.300",
        "message": {"id": "m_r1", "model": "claude-test-1",
            "content": [{"type": "tool_use", "name": "Bash", "input": {"cwd": forged}}],
            "usage": {"input_tokens": 10, "output_tokens": 5,
                      "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}},
        "cwd": real,
    })
    .to_string();
    write(&rig.path("p/s1.jsonl"), &[line]);
    let out = rig.collect();
    assert_eq!(
        out.observations[0].repository.as_ref().unwrap().as_str(),
        "github.com/acme/portal"
    );
}

#[test]
fn nothing_is_saved_until_the_store_commits() {
    let mut rig = Rig::new();
    write(
        &rig.path("p/s1.jsonl"),
        &[line("s1", "r1", "2026-06-01T10:00:00Z", 5)],
    );
    // "crash" between reading and committing: the outcome is simply dropped
    let lost = read(
        &rig.config(),
        &rig.store.reader_state(Source::ClaudeCode).unwrap(),
        now(),
    );
    assert_eq!(ids(&lost), ["r1"]);
    assert_eq!(rig.store.pending_counts().unwrap(), (0, 0));
    assert!(
        rig.store
            .reader_state(Source::ClaudeCode)
            .unwrap()
            .cursors
            .is_empty()
    );
    // so the next run reads the same thing: nothing was lost
    let again = rig.collect();
    assert_eq!(ids(&again), ["r1"]);
    // "crash" right after the commit: the next run finds the cursor and the seen key already saved
    assert!(rig.collect().observations.is_empty());
    assert_eq!(
        rig.store.pending_counts().unwrap().0,
        1,
        "nothing was duplicated"
    );
}

#[test]
fn a_full_buffer_commits_nothing_and_loses_nothing() {
    let mut rig = Rig::new();
    write(
        &rig.path("p/s1.jsonl"),
        &[
            line("s1", "r1", "2026-06-01T10:00:00Z", 5),
            line("s1", "r2", "2026-06-01T10:00:01Z", 5),
        ],
    );
    let outcome = read(
        &rig.config(),
        &rig.store.reader_state(Source::ClaudeCode).unwrap(),
        now(),
    );
    // Something of the agent already waits: one item.
    let mut waiting = ReadOutcome::empty(Source::ClaudeCode, now());
    waiting.observations = vec![outcome.observations[0].clone()];
    rig.store
        .commit_read(&waiting, SpoolLimits::default())
        .unwrap();
    let tiny = SpoolLimits {
        items: 1,
        bytes: u64::MAX,
    };
    assert_eq!(rig.store.commit_read(&outcome, tiny).unwrap(), Commit::Full);
    assert_eq!(rig.store.pending_counts().unwrap(), (1, 0));
    assert!(
        rig.store
            .reader_state(Source::ClaudeCode)
            .unwrap()
            .cursors
            .is_empty(),
        "no cursor moved"
    );
    let by_size = SpoolLimits {
        items: u64::MAX,
        bytes: 10,
    };
    assert_eq!(
        rig.store.commit_read(&outcome, by_size).unwrap(),
        Commit::Full
    );
    // once there is room, the very same data goes in
    assert_eq!(
        rig.store
            .commit_read(&outcome, SpoolLimits::default())
            .unwrap(),
        Commit::Stored
    );
    assert_eq!(rig.store.pending_counts().unwrap().0, 3);
}

#[test]
fn a_failure_in_the_middle_of_a_commit_rolls_everything_back() {
    let mut rig = Rig::new();
    write(
        &rig.path("p/s1.jsonl"),
        &[line("s1", "r1", "2026-06-01T10:00:00Z", 5)],
    );
    let outcome = read(
        &rig.config(),
        &rig.store.reader_state(Source::ClaudeCode).unwrap(),
        now(),
    );
    // make the cursor write (the last step but one) fail
    let raw = rusqlite::Connection::open(_state_db(&rig)).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER boom BEFORE INSERT ON cursor BEGIN SELECT RAISE(ABORT, 'boom'); END;",
    )
    .unwrap();
    assert!(
        rig.store
            .commit_read(&outcome, SpoolLimits::default())
            .is_err()
    );
    assert_eq!(
        rig.store.pending_counts().unwrap(),
        (0, 0),
        "the buffered observation was rolled back"
    );
    assert!(
        rig.store.seen_count(Source::ClaudeCode).unwrap() == 0,
        "and so were the seen keys"
    );
}

fn _state_db(rig: &Rig) -> PathBuf {
    rig._data.path().join("state.db")
}

#[test]
fn the_state_roundtrips_and_old_event_keys_are_forgotten_after_45_days() {
    let mut rig = Rig::new();
    write(
        &rig.path("p/s1.jsonl"),
        &[line("s1", "r1", "2026-06-01T10:00:00Z", 5)],
    );
    rig.collect();
    assert_eq!(rig.store.seen_count(Source::ClaudeCode).unwrap(), 1);
    let later = Iso::parse("2026-07-30T12:00:00Z").unwrap(); // 59 days on
    let empty = ReadOutcome::empty(Source::ClaudeCode, later);
    rig.store
        .commit_read(&empty, SpoolLimits::default())
        .unwrap();
    assert_eq!(rig.store.seen_count(Source::ClaudeCode).unwrap(), 0);
}

#[test]
fn an_untested_version_stays_until_a_tested_one_is_in_use() {
    let mut rig = Rig::new();
    let old = line("s1", "r1", "2026-06-01T10:00:00Z", 5).replace("2.1.300", "9.9.9");
    write(&rig.path("p/s1.jsonl"), &[old]);
    assert_eq!(rig.collect().untested_version.as_deref(), Some("9.9.9"));
    assert_eq!(
        rig.collect().untested_version.as_deref(),
        Some("9.9.9"),
        "carried over a read that found nothing new"
    );
    write(
        &rig.path("p/s2.jsonl"),
        &[line("s2", "r2", "2026-06-01T10:01:00Z", 5)],
    );
    assert_eq!(rig.collect().untested_version, None);
}

#[test]
fn enabling_a_source_is_remembered() {
    let rig = Rig::new();
    assert!(!rig.store.source_enabled(Source::Codex).unwrap());
    rig.store.enable_source(Source::Codex, now()).unwrap();
    assert!(rig.store.source_enabled(Source::Codex).unwrap());
    assert!(!rig.store.source_enabled(Source::ClaudeCode).unwrap());
}

#[test]
fn each_answer_is_attributed_to_the_folder_it_was_made_in() {
    let mut rig = Rig::new();
    let mut folders = Vec::new();
    for name in ["portal", "billing"] {
        let project = rig.root.path().join("work").join(name);
        fs::create_dir_all(&project).unwrap();
        for args in [
            vec!["init", "-q"],
            vec![
                "remote",
                "add",
                "origin",
                &format!("https://github.com/acme/{name}.git"),
            ],
        ] {
            let done = std::process::Command::new("git")
                .args(&args)
                .current_dir(&project)
                .output();
            if done.is_err() {
                return; // no git on this machine
            }
        }
        folders.push(project.to_string_lossy().into_owned());
    }
    write(
        &rig.path("p/s1.jsonl"),
        &[
            line_in("s1", "r1", "2026-06-01T10:00:00Z", 5, &folders[0]),
            line_in("s1", "r2", "2026-06-01T10:01:00Z", 5, &folders[1]),
        ],
    );
    let out = rig.collect();
    let repositories: Vec<_> = out
        .observations
        .iter()
        .map(|o| o.repository.as_ref().unwrap().as_str())
        .collect();
    assert_eq!(
        repositories,
        ["github.com/acme/portal", "github.com/acme/billing"]
    );
    let used: Vec<_> = out.folders.iter().flatten().map(|f| &f.path).collect();
    assert_eq!(used, [&folders[0], &folders[1]]);
}

#[test]
fn a_zeroed_copy_in_another_file_never_takes_the_counters_away() {
    let copy = |tokens: u64, hour: u64| {
        json!({"type": "assistant", "sessionId": "s1", "requestId": "r1",
            "timestamp": "2026-06-01T10:00:00Z", "version": "2.1.300",
            "message": {"id": "m_r1", "model": "claude-test-1", "usage": {
                "input_tokens": tokens, "output_tokens": tokens, "cache_read_input_tokens": tokens,
                "cache_creation_input_tokens": hour,
                "cache_creation": {"ephemeral_1h_input_tokens": hour}}}})
        .to_string()
    };
    let (real, zeroed) = (copy(5, 40), copy(0, 0));
    // The files are read in name order, in one read or in two.
    for (first, second) in [(&real, &zeroed), (&zeroed, &real)] {
        for two_reads in [false, true] {
            let mut rig = Rig::new();
            write(&rig.path("p/a.jsonl"), std::slice::from_ref(first));
            let mut observations = Vec::new();
            if two_reads {
                observations.extend(rig.collect().observations);
            }
            write(&rig.path("p/b.jsonl"), std::slice::from_ref(second));
            observations.extend(rig.collect().observations);
            assert_eq!(observations.len(), 1, "two reads: {two_reads}");
            let c = &observations[0].counters;
            assert_eq!(c.output_tokens.get(), Some(5));
            assert_eq!(c.cache_write_tokens.get(), Some(40));
            assert_eq!(c.cache_write_1h_tokens.unwrap().get(), Some(40));
        }
    }
}

// --- the paying account across account switches -------------------------------------------

fn log_in(rig: &Rig, organization: &str) {
    let account = json!({"oauthAccount": {"organizationUuid": organization,
        "billingType": "stripe_subscription"}});
    fs::write(rig.root.path().join(".claude.json"), account.to_string()).unwrap();
}

/// A file written the day before, so a read at any time of 2026-06-01 finds it settled.
fn settled(path: &Path, lines: &[String]) {
    write(path, lines);
    set_age(path, 24 * 3600);
}

/// A settled file with one answer of `session` at `time` of 2026-06-01.
fn answer_in(rig: &Rig, file: &str, session: &str, request: &str, time: &str) {
    settled(
        &rig.path(file),
        &[line(session, request, &format!("2026-06-01T{time}Z"), 5)],
    );
}

/// A session of one answer, begun at `time`: its transcript is named after it.
fn answer_at(rig: &Rig, request: &str, time: &str) {
    answer_in(rig, &format!("p/{request}.jsonl"), request, request, time);
}

fn on_day(time: &str) -> Iso {
    Iso::parse(&format!("2026-06-01T{time}Z")).unwrap()
}

/// Who pays each answer, and whether it is said to be a subscription.
fn payers(o: &ReadOutcome) -> Vec<(String, Option<String>, bool)> {
    let mut all: Vec<_> = o
        .observations
        .iter()
        .map(|x| {
            let payer = x.payer_account_ref.as_ref().map(|p| p.as_str().to_owned());
            assert_eq!(x.payer_evidence.is_some(), payer.is_some());
            (
                x.external_event_id.as_str().to_owned(),
                payer,
                x.billing_mode == Some(BillingMode::Subscription),
            )
        })
        .collect();
    all.sort();
    all
}

fn paid_by(request: &str, organization: &str) -> (String, Option<String>, bool) {
    (request.into(), Some(organization.into()), true)
}

fn nobody(request: &str) -> (String, Option<String>, bool) {
    (request.into(), None, false)
}

#[test]
fn once_two_accounts_were_seen_neither_pays_for_a_session_of_unknown_account() {
    let mut rig = Rig::new();
    log_in(&rig, "org_a");
    answer_at(&rig, "r1", "10:00:00");
    assert_eq!(
        payers(&rig.collect_at(on_day("11:00:00"))),
        [paid_by("r1", "org_a")]
    );

    log_in(&rig, "org_b");
    answer_at(&rig, "r2", "11:30:00");
    answer_at(&rig, "r3", "12:10:00");
    assert_eq!(
        payers(&rig.collect_at(on_day("12:00:00"))),
        [nobody("r2"), nobody("r3")]
    );

    // Back to the first one: there are still two.
    log_in(&rig, "org_a");
    answer_at(&rig, "r4", "14:00:00");
    assert_eq!(payers(&rig.collect_at(on_day("14:30:00"))), [nobody("r4")]);
}

fn hook_saw(rig: &mut Rig, session: &str, organization: &str, time: &str) {
    rig.store.meta_set("device_id", "dev-1").unwrap();
    let account = LocalAccount {
        account: organization.into(),
        subscription: true,
    };
    rig.store
        .remember_session_account(0, session, &account, on_day(time))
        .unwrap();
}

#[test]
fn a_session_pays_with_the_account_it_was_seen_running_under() {
    let mut rig = Rig::new();
    log_in(&rig, "org_a");
    rig.collect_at(on_day("09:00:00"));
    hook_saw(&mut rig, "s_a", "org_a", "10:00:00");
    hook_saw(&mut rig, "s_b", "org_b", "10:05:00");
    hook_saw(&mut rig, "both", "org_a", "10:10:00");
    hook_saw(&mut rig, "both", "org_b", "10:20:00");
    for session in ["s_a", "s_b", "both", "unseen"] {
        answer_at(&rig, session, "10:00:00");
    }
    answer_in(
        &rig,
        "p/s_b/subagents/agent-1.jsonl",
        "s_b",
        "sub_b",
        "10:01:00",
    );
    // The account logged in now is the first one, and it only pays for its own session.
    assert_eq!(
        payers(&rig.collect_at(on_day("11:00:00"))),
        [
            nobody("both"),
            paid_by("s_a", "org_a"),
            paid_by("s_b", "org_b"),
            paid_by("sub_b", "org_b"),
            nobody("unseen"),
        ]
    );
}

#[test]
fn an_account_the_hook_saw_during_the_first_read_is_not_forgotten() {
    let mut rig = Rig::new();
    log_in(&rig, "org_a");
    let state = rig.store.reader_state(Source::ClaudeCode).unwrap();
    let outcome = read(&rig.config(), &state, on_day("09:00:00"));
    drop(state);
    hook_saw(&mut rig, "s_b", "org_b", "09:01:00");
    rig.store
        .commit_read(&outcome, SpoolLimits::default())
        .unwrap();
    answer_at(&rig, "r1", "09:10:00");
    assert_eq!(payers(&rig.collect_at(on_day("10:00:00"))), [nobody("r1")]);
}

#[test]
fn a_payer_in_the_transcript_stays_and_only_its_own_account_says_the_billing_type() {
    let mut rig = Rig::new();
    log_in(&rig, "org_b");
    rig.collect_at(on_day("09:00:00"));
    log_in(&rig, "org_a");
    let bridge =
        |org: &str| json!({"type": "bridge-session", "ownerOrganizationUuid": org}).to_string();
    for (request, org, time) in [
        ("old", "org_a", "10:00:00"),
        ("new", "org_a", "11:00:00"),
        ("other", "org_c", "11:00:00"),
    ] {
        settled(
            &rig.path(&format!("p/{request}.jsonl")),
            &[
                bridge(org),
                line(request, request, &format!("2026-06-01T{time}Z"), 5),
            ],
        );
    }
    let out = rig.collect_at(on_day("11:00:00"));
    assert!(
        out.observations
            .iter()
            .all(|o| o.payer_evidence == Some(PayerEvidence::Transcript))
    );
    assert_eq!(
        payers(&out),
        [
            paid_by("new", "org_a"),
            paid_by("old", "org_a"),
            ("other".into(), Some("org_c".into()), false),
        ]
    );
}

#[test]
fn being_logged_out_forgets_nothing() {
    let mut rig = Rig::new();
    log_in(&rig, "org_a");
    rig.collect_at(on_day("11:00:00"));

    fs::remove_file(rig.root.path().join(".claude.json")).unwrap();
    answer_at(&rig, "r1", "11:10:00");
    assert_eq!(payers(&rig.collect_at(on_day("11:30:00"))), [nobody("r1")]);

    log_in(&rig, "org_a");
    answer_at(&rig, "r2", "10:00:00");
    assert_eq!(
        payers(&rig.collect_at(on_day("12:00:00"))),
        [paid_by("r2", "org_a")],
        "the same account again is not a switch"
    );
}

#[test]
fn a_switch_is_remembered_even_when_nothing_else_of_the_read_is_kept() {
    let mut rig = Rig::new();
    log_in(&rig, "org_a");
    rig.collect_at(on_day("09:00:00"));

    log_in(&rig, "org_b");
    answer_at(&rig, "r1", "10:30:00");
    let state = rig.store.reader_state(Source::ClaudeCode).unwrap();
    let outcome = read(&rig.config(), &state, on_day("11:00:00"));
    drop(state);
    // The first account's answer still waits, so nothing more fits.
    let mut waiting = ReadOutcome::empty(Source::ClaudeCode, on_day("10:00:00"));
    waiting.observations = vec![outcome.observations[0].clone()];
    rig.store
        .commit_read(&waiting, SpoolLimits::default())
        .unwrap();
    let no_room = SpoolLimits { items: 0, bytes: 0 };
    assert_eq!(
        rig.store.commit_read(&outcome, no_room).unwrap(),
        Commit::Full
    );

    // Back before there is room again: what was done meanwhile is not the first account's.
    log_in(&rig, "org_a");
    assert_eq!(payers(&rig.collect_at(on_day("12:00:00"))), [nobody("r1")]);
}

/// A repository with an `origin` and a worktree of it, which can be removed. `None` without git.
fn worktree(root: &Path) -> Option<(PathBuf, impl Fn(&[&str]) + use<>)> {
    std::process::Command::new("git")
        .arg("--version")
        .output()
        .ok()?;
    let main = root.join("work/portal");
    fs::create_dir_all(&main).unwrap();
    let git = move |args: &[&str]| {
        let done = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(&main)
            .output()
            .unwrap();
        assert!(done.status.success(), "{args:?}: {done:?}");
    };
    let tree = root.join("orca/workspaces/portal/abc-1");
    git(&["init", "-q"]);
    git(&["commit", "-q", "--allow-empty", "-m", "x"]);
    git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/acme/portal.git",
    ]);
    git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "me/abc-1",
        tree.to_str().unwrap(),
    ]);
    Some((tree, git))
}

#[test]
fn a_worktree_removed_before_the_next_read_keeps_its_repository() {
    let mut rig = Rig::new();
    rig.store.meta_set("device_id", "dev-1").unwrap();
    let Some((tree, git)) = worktree(rig.root.path()) else {
        return; // no git on this machine
    };
    let cwd = tree.to_str().unwrap().to_owned();
    let file = rig.path("p/s1.jsonl");
    let first = line_in("s1", "r1", "2026-06-01T10:00:00Z", 5, &cwd);
    write(&file, std::slice::from_ref(&first));
    rig.collect();

    git(&["worktree", "remove", &cwd]);
    let second = line_in("s1", "r2", "2026-06-01T10:05:00Z", 5, &cwd);
    write(&file, &[first, second]);
    let out = rig.collect();
    let found: Vec<_> = out
        .observations
        .iter()
        .map(|o| o.repository.as_ref().map(|r| r.as_str()))
        .collect();
    assert_eq!(found, [Some("github.com/acme/portal")]);
}

#[test]
fn a_folder_that_is_still_there_without_an_origin_does_not_use_the_remembered_one() {
    let mut rig = Rig::new();
    let Some((tree, git)) = worktree(rig.root.path()) else {
        return;
    };
    let cwd = tree.to_str().unwrap().to_owned();
    let file = rig.path("p/s1.jsonl");
    let first = line_in("s1", "r1", "2026-06-01T10:00:00Z", 5, &cwd);
    write(&file, std::slice::from_ref(&first));
    rig.collect();

    git(&["remote", "remove", "origin"]);
    let second = line_in("s1", "r2", "2026-06-01T10:05:00Z", 5, &cwd);
    write(&file, &[first, second]);
    let out = rig.collect();
    assert_eq!(out.observations.len(), 1);
    assert!(out.observations[0].repository.is_none());
}

#[test]
fn a_payer_named_before_an_incremental_read_still_pays() {
    let mut rig = Rig::new();
    let path = rig.path("p/s1.jsonl");
    let bridge = json!({"type": "bridge-session", "sessionId": "s1",
        "ownerOrganizationUuid": "org_bridge"});
    write(
        &path,
        &[
            bridge.to_string(),
            line("s1", "r1", "2026-06-01T10:00:00Z", 5),
        ],
    );
    rig.collect();
    append(&path, &[line("s1", "r2", "2026-06-01T10:05:00Z", 5)]);
    let second = rig.collect();
    assert_eq!(ids(&second), ["r2"]);
    assert_eq!(
        second.observations[0]
            .payer_account_ref
            .as_ref()
            .map(|a| a.as_str()),
        Some("org_bridge")
    );
}

#[test]
fn an_answer_without_a_request_id_is_held_until_it_settles_too() {
    let mut rig = Rig::new();
    let path = rig.path("p/s1.jsonl");
    let copy = |output: u64| {
        json!({"type": "assistant", "sessionId": "s1", "timestamp": "2026-06-01T11:59:00Z",
            "message": {"id": "msg_1", "model": "claude-test-1",
                "usage": {"input_tokens": 10, "output_tokens": output}}})
        .to_string()
    };
    write(&path, &[copy(1)]);
    set_age(&path, 5);
    assert!(rig.collect().observations.is_empty(), "still growing");
    append(&path, &[copy(40)]);
    let settled = rig.collect();
    assert_eq!(ids(&settled), ["msg:msg_1"]);
    assert_eq!(
        settled.observations[0].counters.output_tokens.get(),
        Some(40)
    );
}

#[test]
fn a_long_answer_that_stops_writing_for_a_minute_is_still_held() {
    let mut rig = Rig::new();
    let file = rig.path("p/s1.jsonl");
    write(&file, &[line("s1", "r1", "2026-06-01T11:58:00Z", 1)]);
    set_age(&file, 60);
    assert!(ids(&rig.collect()).is_empty(), "the answer may go on");
    append(&file, &[line("s1", "r1", "2026-06-01T11:58:00Z", 9000)]);
    let done = rig.collect();
    assert_eq!(ids(&done), ["r1"]);
    assert_eq!(
        done.observations[0].counters.output_tokens.get(),
        Some(9000)
    );
}

/// Changes the cursors saved for the reader, as another version or another boot left them.
fn rewrite_cursors(rig: &mut Rig, mut last: ReadOutcome, edit: impl Fn(&mut serde_json::Value)) {
    for (_, cursor) in &mut last.cursor_set {
        let mut value = serde_json::from_str(cursor).unwrap();
        edit(&mut value);
        *cursor = value.to_string();
    }
    last.observations.clear();
    last.coverage.clear();
    rig.store
        .commit_read(&last, SpoolLimits::default())
        .unwrap();
}

#[test]
fn what_an_older_version_did_not_understand_is_tried_again_by_this_one() {
    let mut rig = Rig::new();
    let file = rig.path("p/s1.jsonl");
    write(&file, &["garbage".into(), "42".into(), "43".into()]);
    let refused = rig.collect();
    assert_eq!(gaps(&refused), [GapReason::UnsupportedFormat]);
    assert!(
        gaps(&rig.collect()).is_empty(),
        "this version already tried"
    );
    let cursor: serde_json::Value = serde_json::from_str(&refused.cursor_set[0].1).unwrap();
    assert_eq!(cursor["offset"], 0, "the place before what was not read");
    rewrite_cursors(&mut rig, refused, |c| c["refused_by"] = json!("0.0.1"));
    let again = rig.collect();
    let cursor = &again.cursor_set.first().expect("it was tried again").1;
    assert!(cursor.contains(spendbranch::cli::VERSION), "{cursor}");
    assert!(rig.collect().cursor_set.is_empty(), "once");
}

#[test]
fn a_disk_with_another_number_after_a_boot_does_not_send_an_old_file_again() {
    let mut rig = Rig::new();
    write(
        &rig.path("p/s1.jsonl"),
        &[line("s1", "r1", "2026-06-01T10:00:00Z", 5)],
    );
    let first = rig.collect();
    rewrite_cursors(&mut rig, first, |c| c["dev"] = json!(987_654));
    // Long enough for the event itself to be forgotten: only the place in the file is left.
    let later = Iso::parse("2026-07-30T12:00:00Z").unwrap();
    let empty = ReadOutcome::empty(Source::ClaudeCode, later);
    rig.store
        .commit_read(&empty, SpoolLimits::default())
        .unwrap();
    assert_eq!(rig.store.seen_count(Source::ClaudeCode).unwrap(), 0);
    assert!(rig.collect_at(later).observations.is_empty());
}

#[test]
fn an_answer_held_after_a_line_that_cannot_be_read_is_sent_once_it_settles() {
    let mut rig = Rig::new();
    let file = rig.path("p/s1.jsonl");
    settled(&file, &[line("s1", "r1", "2026-06-01T10:00:00Z", 1)]);
    assert_eq!(ids(&rig.collect()), ["r1"]);
    append(
        &file,
        &[
            "garbage".into(),
            line("s1", "r2", "2026-06-01T11:58:00Z", 7),
        ],
    );
    set_age(&file, 60);
    let waiting = rig.collect();
    assert!(ids(&waiting).is_empty() && gaps(&waiting).is_empty());
    set_age(&file, 11 * 60);
    assert_eq!(ids(&rig.collect()), ["r2"]);
}

#[test]
fn a_file_of_the_agent_named_to_be_read_waits_as_the_folder_does() {
    let rig = Rig::new();
    let file = rig.path("p/s1.jsonl");
    write(&file, &[line("s1", "r1", "2026-06-01T11:58:00Z", 1)]);
    set_age(&file, 60);
    let state = rig.store.reader_state(Source::ClaudeCode).unwrap();
    fs::create_dir_all(rig.root.path().join("elsewhere")).unwrap();
    let by_another_name = rig.root.path().join("elsewhere/../projects/p/s1.jsonl");
    for named in [file, by_another_name] {
        let read = read_one(&rig.config(), &state, &named, now()).unwrap();
        assert!(ids(&read).is_empty(), "the answer may go on: {named:?}");
    }
}
