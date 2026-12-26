//! What is kept from leaving this machine: a paused agent, the folder filter, and an agent the
//! company authorized for something else than this build reads.
//! Journeys through the real readers, with synthetic sessions in the rig's own home.
use crate::rig;

use rig::{Rig, authorize, now_ms, observation};
use serde_json::{Value, json};
use spendbranch::cli::messages as m;
use spendbranch::contract::{Iso, Source};
use spendbranch::readers::named_folder;
use spendbranch::sources::folders::{Folder, Mode, Rule};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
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

// --- the folder filter --------------------------------------------------------------------

const WORK: &str = "/synthetic/work";
const PERSONAL: &str = "/synthetic/personal";

fn rule(mode: Mode, folders: &[&str]) -> Rule {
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
fn choose(rig: &Rig, mode: Mode, folders: &[&str], ms_ago: i64) {
    rig.store()
        .set_folder_rule(&rule(mode, folders), now_ms() - ms_ago)
        .unwrap();
}

/// One answer of each agent in each of: work, a folder under work, personal.
fn work_and_play(rig: &Rig, ms_ago: i64) {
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

fn nothing_of(rig: &Rig, banned: &str) {
    let state = rig.server.state.lock().unwrap();
    let wire = format!("{:?}{:?}", state.stored, state.stored_coverage);
    assert!(!wire.contains(banned), "{wire}");
}

#[test]
fn only_the_listed_folders_and_what_is_under_them_are_sent() {
    let rig = Rig::ready();
    choose(&rig, Mode::Only, &[WORK], 60 * MINUTE);
    work_and_play(&rig, MINUTE);
    sync(&rig);
    assert_eq!(
        sent(&rig),
        ["claude-w", "claude-wsub", "codex-w", "codex-wsub"]
    );
    assert_eq!(rig.buffered(), 0);
    nothing_of(&rig, "synthetic/");
}

#[test]
fn everything_but_the_listed_folders_is_sent() {
    let rig = Rig::ready();
    choose(&rig, Mode::Except, &[PERSONAL], 60 * MINUTE);
    work_and_play(&rig, MINUTE);
    sync(&rig);
    assert_eq!(
        sent(&rig),
        ["claude-w", "claude-wsub", "codex-w", "codex-wsub"]
    );
}

#[test]
fn usage_of_no_known_folder_follows_the_mode() {
    for (mode, expected) in [
        (Mode::Only, vec![]),
        (Mode::Except, vec!["claude-nowhere", "codex-nowhere"]),
    ] {
        let rig = Rig::ready();
        choose(&rig, mode, &[WORK], 60 * MINUTE);
        let mut line = claude("claude-nowhere", "x", MINUTE);
        line.as_object_mut().unwrap().remove("cwd");
        append(&claude_file(&rig, "a"), &[line]);
        let file = codex_file(&rig, "thread-1");
        let mut meta = codex_meta("thread-1", "x");
        meta["payload"].as_object_mut().unwrap().remove("cwd");
        append(&file, &[meta]);
        append(&file, &codex_turn("codex-nowhere", 1, MINUTE));
        sync(&rig);
        assert_eq!(sent(&rig), expected, "{mode:?}");
    }
}

#[test]
fn a_folder_that_is_left_out_leaves_no_trace_in_the_coverage() {
    let rig = Rig::ready();
    choose(&rig, Mode::Except, &[PERSONAL], 60 * MINUTE);
    append(
        &claude_file(&rig, "p"),
        &[claude("claude-p", PERSONAL, MINUTE)],
    );
    // A file this build cannot read, also in the folder left out: no gap either.
    let broken: Vec<Value> = (0..3)
        .map(|_| {
            let mut line = claude("x", PERSONAL, MINUTE);
            line["message"]["usage"]["input_tokens"] = json!("not a number");
            line
        })
        .collect();
    append(&claude_file(&rig, "broken"), &broken);
    let file = codex_file(&rig, "thread-1");
    append(&file, &[codex_meta("thread-1", PERSONAL)]);
    append(&file, &codex_turn("codex-p", 1, MINUTE));
    sync(&rig);
    assert!(sent(&rig).is_empty());
    let coverage = rig.server.state.lock().unwrap().stored_coverage.clone();
    assert!(coverage.is_empty(), "{coverage:?}");
    assert_eq!(rig.store().pending_counts().unwrap(), (0, 0));
}

/// Nothing is authorized for a moment: what is read waits in the buffer.
fn authorized(rig: &Rig, on: bool) {
    rig.server.configure(|s| {
        for source in &mut s.sources {
            source["state"] = json!(if on { "active" } else { "expired" });
        }
    });
    rig.store().forget_grants().unwrap();
}

#[test]
fn leaving_a_folder_out_cleans_the_buffer_and_taking_it_back_does_not_resend() {
    let rig = Rig::ready();
    authorized(&rig, false);
    work_and_play(&rig, MINUTE);
    sync(&rig);
    assert_eq!(rig.buffered(), 6);

    choose(&rig, Mode::Except, &[PERSONAL], 0);
    assert_eq!(rig.buffered(), 4);
    choose(&rig, Mode::All, &[], 0);
    authorized(&rig, true);
    sync(&rig);
    assert_eq!(
        sent(&rig),
        ["claude-w", "claude-wsub", "codex-w", "codex-wsub"]
    );
}

#[test]
fn what_was_done_while_a_folder_was_left_out_is_not_read_when_it_comes_back() {
    let rig = Rig::ready();
    choose(&rig, Mode::Except, &[PERSONAL], 60 * MINUTE);
    // Not read yet when the folder is taken back.
    work_and_play(&rig, 10 * MINUTE);
    choose(&rig, Mode::All, &[], 5 * MINUTE);
    sync(&rig);
    assert_eq!(
        sent(&rig),
        ["claude-w", "claude-wsub", "codex-w", "codex-wsub"]
    );
}

#[test]
fn a_read_that_started_before_the_filter_changed_is_thrown_away_and_done_again() {
    use spendbranch::infra::store::{Commit, SpoolLimits};
    use spendbranch::sources::outcome::ReadOutcome;
    let rig = Rig::ready();
    let mut store = rig.store();
    let mut stale = ReadOutcome::empty(Source::Codex, Iso::from_millis(now_ms()).unwrap());
    stale.observations = vec![observation("codex", "s1", "codex-1", &at(MINUTE))];
    choose(&rig, Mode::Only, &[WORK], 0);
    assert_eq!(
        store.commit_read(&stale, SpoolLimits::default()).unwrap(),
        Commit::Dropped
    );
    assert_eq!(rig.buffered(), 0);
}

#[test]
fn folders_are_compared_by_whole_names_the_way_each_system_does() {
    let takes = |mode, listed: &str, used: &str| {
        let used = Folder {
            path: used.into(),
            real: None,
        };
        rule(mode, &[listed]).takes(Some(&used))
    };
    let inside = |listed: &str, used: &str| takes(Mode::Only, listed, used);
    assert!(inside("/home/me/work", "/home/me/work"));
    assert!(inside("/home/me/work", "/home/me/work/api/src"));
    assert!(inside("/home/me/work/", "/home/me/work"));
    assert!(inside("/", "/home/me"));
    assert!(!inside("/home/me/work", "/home/me/work2"));
    assert!(!inside("/home/me/work", "/home/me"));
    assert!(!inside("/home/me/work", "/home/me/work/../play"));
    // Windows: any case, either slash, the long-path form.
    assert!(inside(r"C:\Users\Me\Work", r"c:\users\me\work\api"));
    assert!(inside("C:/Users/Me/Work", r"C:\Users\Me\Work"));
    assert!(inside(r"C:\Work", r"\\?\C:\Work\api"));
    assert!(inside(r"C:\", r"C:\Work"));
    assert!(!inside(r"C:\Work", r"D:\Work"));
    // WSL: a Windows drive seen from Linux ignores case; both names of the same share.
    assert!(inside("/mnt/c/Users/Me/Work", "/mnt/c/users/me/work/api"));
    assert!(inside(
        r"\\wsl$\Ubuntu\home\me\work",
        r"\\wsl.localhost\Ubuntu\home\me\work\api"
    ));
    if cfg!(not(any(windows, target_os = "macos"))) {
        assert!(
            !inside("/home/me/Work", "/home/me/work"),
            "case matters here"
        );
    }
    // A path that is not absolute is no folder at all: it follows the mode.
    assert!(takes(Mode::Except, "/home/me", "work"));
    assert!(!takes(Mode::Only, "/home/me", "work"));
}

#[test]
fn a_link_does_not_get_around_the_filter() {
    let linked = Folder {
        path: "/home/me/work/shortcut".into(),
        real: Some("/home/me/personal".into()),
    };
    // Only: where it really is decides. Except: either name is enough to leave it out.
    assert!(!rule(Mode::Only, &["/home/me/work"]).takes(Some(&linked)));
    assert!(rule(Mode::Only, &["/home/me/personal"]).takes(Some(&linked)));
    assert!(!rule(Mode::Except, &["/home/me/personal"]).takes(Some(&linked)));
    assert!(!rule(Mode::Except, &["/home/me/work"]).takes(Some(&linked)));
}

#[test]
fn a_real_link_on_disk_is_followed() {
    let rig = Rig::ready();
    let home = rig.dir.path();
    let (personal, link) = (home.join("personal"), home.join("shortcut"));
    fs::create_dir_all(&personal).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&personal, &link).unwrap();
    #[cfg(windows)]
    {
        // A junction needs no privilege, unlike a symbolic link.
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&link, &personal])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
    // Named as the program names it, with where it really is: a temp folder can itself be
    // reached by two names (a link on macOS, a short name on Windows).
    let chosen = Rule {
        mode: Mode::Except,
        folders: vec![named_folder(personal.to_str().unwrap(), None).0],
    };
    rig.store()
        .set_folder_rule(&chosen, now_ms() - 60 * MINUTE)
        .unwrap();
    append(
        &claude_file(&rig, "a"),
        &[claude("claude-link", link.to_str().unwrap(), MINUTE)],
    );
    sync(&rig);
    assert!(sent(&rig).is_empty());
}

// --- choosing: `setup`, `projects`, `status` -----------------------------------------------

/// A folder in the rig's own home, as the person would type it in full.
fn folder(rig: &Rig, name: &str) -> String {
    let path = rig.dir.path().join(name);
    fs::create_dir_all(&path).unwrap();
    path.to_str().unwrap().to_owned()
}

/// The rule in force: its mode and the folders as they were named.
fn chosen(rig: &Rig) -> Option<(Mode, Vec<String>)> {
    let filter = rig.store().folder_filter().unwrap();
    filter
        .current()
        .map(|r| (r.mode, r.folders.iter().map(|f| f.path.clone()).collect()))
}

/// A device not yet set up, with Claude Code installed.
fn fresh() -> Rig {
    let rig = Rig::new();
    rig::authorize(&rig);
    folder(&rig, ".claude");
    rig
}

#[test]
fn setup_on_a_terminal_asks_which_folders_and_only_those_are_collected() {
    let rig = fresh();
    let (work, play) = (folder(&rig, "work"), folder(&rig, "play"));
    let typed = format!("y\n1\n{work}\n\n");
    let out = rig.run_with(&["setup"], &typed, true, &[]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains("only 1 folder"), "{}", out.text);
    assert_eq!(chosen(&rig), Some((Mode::Only, vec![work.clone()])));

    append(&claude_file(&rig, "w"), &[claude("claude-w", &work, 0)]);
    append(&claude_file(&rig, "p"), &[claude("claude-p", &play, 0)]);
    std::thread::sleep(Duration::from_millis(20));
    sync(&rig);
    assert_eq!(sent(&rig), ["claude-w"]);
}

#[test]
fn enter_collects_everything_and_the_question_is_not_asked_again() {
    let rig = fresh();
    let out = rig.run_with(&["setup"], "y\n\n", true, &[]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains("all folders"), "{}", out.text);
    assert_eq!(chosen(&rig), Some((Mode::All, vec![])));

    let again = rig.run_with(&["setup"], "1\n", true, &[]);
    assert!(!again.text.contains(m::FOLDERS_CHOOSE), "{}", again.text);
    assert_eq!(chosen(&rig), Some((Mode::All, vec![])));
}

#[test]
fn without_a_terminal_setup_collects_everything_says_so_and_asks_later() {
    let rig = fresh();
    let out = rig.run(&["setup"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains(m::FOLDERS_NOT_ASKED), "{}", out.text);
    assert!(!out.text.contains(m::FOLDERS_CHOOSE), "{}", out.text);
    assert_eq!(chosen(&rig), None);

    let on_a_terminal = rig.run_with(&["setup"], "2\n\n", true, &[]);
    assert!(
        on_a_terminal.text.contains(m::FOLDERS_CHOOSE),
        "{}",
        on_a_terminal.text
    );
    assert_eq!(chosen(&rig), Some((Mode::All, vec![])));
}

#[test]
fn a_wrong_answer_or_a_folder_that_is_not_there_is_asked_again() {
    let rig = fresh();
    let play = folder(&rig, "play");
    // `~` is the home, and quotes come with a folder dragged into the window.
    let typed = "y\nnope\n2\n~/not-there\n\"~/play\"\n\n";
    let out = rig.run_with(&["setup"], typed, true, &[]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.text.contains("all but 1 folder"), "{}", out.text);
    // The full path, not what was typed (it can hold a `~` of its own: a Windows short name).
    assert_eq!(chosen(&rig), Some((Mode::Except, vec![play])));
}

fn projects(rig: &Rig, args: &[&str]) -> rig::Out {
    let mut all = vec!["projects"];
    all.extend_from_slice(args);
    rig.run(&all)
}

#[test]
fn projects_shows_and_changes_the_filter() {
    let rig = Rig::ready();
    let (work, play) = (folder(&rig, "work"), folder(&rig, "play"));
    let api = folder(&rig, "work/api");
    let ok = |args: &[&str]| {
        let out = projects(&rig, args);
        assert_eq!(out.code, 0, "{args:?}: {}", out.text);
        out.text
    };
    assert!(ok(&[]).contains("every folder"));

    assert!(ok(&["exclude", &play]).contains(&play));
    assert_eq!(chosen(&rig), Some((Mode::Except, vec![play.clone()])));
    ok(&["include", &play]);
    assert_eq!(chosen(&rig), Some((Mode::All, vec![])));

    ok(&["only", &work, &api]);
    assert_eq!(chosen(&rig), Some((Mode::Only, vec![work.clone()])));
    // A folder under a listed one cannot be left out on its own.
    let under = projects(&rig, &["exclude", &api]);
    assert_eq!(under.code, 1, "{}", under.text);
    assert_eq!(chosen(&rig), Some((Mode::Only, vec![work.clone()])));
    ok(&["include", &play]);
    assert_eq!(
        chosen(&rig),
        Some((Mode::Only, vec![work.clone(), play.clone()]))
    );
    // A folder that was deleted can still be taken off the list.
    fs::remove_dir(&play).unwrap();
    ok(&["exclude", &play]);
    assert_eq!(chosen(&rig), Some((Mode::Only, vec![work.clone()])));
    // The last one off leaves nothing collected, never everything.
    assert!(ok(&["exclude", &work]).contains("nothing is collected"));
    assert_eq!(chosen(&rig), Some((Mode::Only, vec![])));

    ok(&["all"]);
    assert_eq!(chosen(&rig), Some((Mode::All, vec![])));
    ok(&["except", &work]);
    assert_eq!(chosen(&rig), Some((Mode::Except, vec![work.clone()])));
}

#[test]
fn projects_refuses_what_it_cannot_do_and_changes_nothing() {
    let rig = Rig::ready();
    let missing = rig.dir.path().join("typo").to_str().unwrap().to_owned();
    for args in [
        ["only", missing.as_str()],
        ["except", missing.as_str()],
        ["exclude", missing.as_str()],
    ] {
        let out = projects(&rig, &args);
        assert_eq!(out.code, 1, "{args:?}: {}", out.text);
    }
    for args in [
        &["only"][..],
        &["except"],
        &["include"],
        &["exclude"],
        &["all", "x"],
        &["forget"],
    ] {
        let out = projects(&rig, args);
        assert_eq!(out.code, 2, "{args:?}: {}", out.text);
        assert!(out.text.contains(m::USAGE_PROJECTS), "{}", out.text);
    }
    assert_eq!(chosen(&rig), None);
}

#[test]
fn changing_the_filter_says_what_left_the_buffer() {
    let rig = Rig::ready();
    authorized(&rig, false);
    let play = folder(&rig, "play");
    append(
        &claude_file(&rig, "p"),
        &[claude("claude-p", &play, MINUTE)],
    );
    sync(&rig);
    assert_eq!(rig.buffered(), 1);
    let out = projects(&rig, &["exclude", &play]);
    assert!(out.text.contains("1 item"), "{}", out.text);
    assert_eq!(rig.buffered(), 0);
}

#[test]
fn a_long_folder_keeps_its_end_and_the_status_box_closes() {
    let rig = Rig::ready();
    let long = folder(&rig, &format!("{}/the-last-name", "a-long-name/".repeat(8)));
    assert_eq!(projects(&rig, &["exclude", &long]).code, 0);
    let out = rig.run_with(&["status"], "", true, &[]);
    assert!(out.text.contains("the-last-name"), "{}", out.text);
    for line in out.text.lines().filter(|l| l.contains('│')) {
        assert_eq!(line.chars().count(), 80, "{line}");
    }
}

#[test]
fn status_shows_the_folders_here_and_what_runs_unattended_never_names_them() {
    let rig = Rig::ready();
    let play = folder(&rig, "play-secret-name");
    assert!(rig.run(&["status"]).text.contains("all folders"));
    assert_eq!(projects(&rig, &["exclude", &play]).code, 0);
    let status = rig.run(&["status"]);
    assert!(status.text.contains("all but 1 folder"), "{}", status.text);
    assert!(status.text.contains("play-secret-name"), "{}", status.text);

    append(&claude_file(&rig, "p"), &[claude("claude-p", &play, 0)]);
    std::thread::sleep(Duration::from_millis(20));
    for args in [&["sync"][..], &["setup"], &["hook", "codex", "Stop"]] {
        let out = rig.run(args);
        assert!(!out.text.contains("play-secret-name"), "{}", out.text);
    }
    nothing_of(&rig, "play-secret-name");
}

// --- `sync --dry-run` and the hook -----------------------------------------------------------

/// The upload bodies a dry run printed.
fn bodies(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|l| l.starts_with('{'))
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// The event ids in those bodies, sorted.
fn would_send(text: &str) -> Vec<String> {
    let mut ids: Vec<String> = bodies(text)
        .iter()
        .flat_map(|b| b["observations"].as_array().cloned().unwrap_or_default())
        .map(|o| o["externalEventId"].as_str().unwrap().to_owned())
        .collect();
    ids.sort();
    ids
}

fn dry_run(rig: &Rig) -> rig::Out {
    let out = rig.run(&["sync", "--dry-run"]);
    assert_eq!(out.code, 0, "{}", out.text);
    out
}

const WORK_IDS: [&str; 4] = ["claude-w", "claude-wsub", "codex-w", "codex-wsub"];

#[test]
fn a_dry_run_shows_the_uploads_and_sends_and_changes_nothing() {
    let rig = Rig::ready();
    choose(&rig, Mode::Except, &[PERSONAL], 60 * MINUTE);
    work_and_play(&rig, MINUTE);
    let requests = rig.paths_seen().len();

    let out = dry_run(&rig);
    assert_eq!(would_send(&out.text), WORK_IDS);
    assert!(out.text.contains("Nothing was sent"), "{}", out.text);
    assert!(!out.text.contains("synthetic/"), "{}", out.text);
    let schema = Path::new(env!("CARGO_MANIFEST_DIR")).join("schema/ingest-v1.json");
    let schema = serde_json::from_str(&fs::read_to_string(schema).unwrap()).unwrap();
    let schema = jsonschema::validator_for(&schema).unwrap();
    for body in bodies(&out.text) {
        assert!(schema.is_valid(&body), "{body}");
    }
    assert_eq!(rig.paths_seen().len(), requests, "the server is not asked");
    assert_eq!(rig.buffered(), 0);
    assert_eq!(rig.sync_state("lastSyncAttemptAt"), None);

    // A second one says the same, and the real run sends exactly that.
    assert_eq!(would_send(&dry_run(&rig).text), WORK_IDS);
    sync(&rig);
    assert_eq!(sent(&rig), WORK_IDS);
}

#[test]
fn a_dry_run_includes_what_already_waits_in_the_buffer() {
    let rig = Rig::ready();
    rig.buffer(
        now_ms(),
        vec![observation("codex", "s1", "codex-1", &at(MINUTE))],
    );
    assert_eq!(would_send(&dry_run(&rig).text), ["codex-1"]);
    assert_eq!(rig.buffered(), 1);
}

#[test]
fn a_dry_run_uses_the_last_authorization_saved_here_and_says_so() {
    let rig = Rig::ready();
    work_and_play(&rig, MINUTE);
    let out = dry_run(&rig);
    assert!(
        out.text.contains("answer from less than an hour ago"),
        "{}",
        out.text
    );

    rig.store().sync_delete(&["lastAuthorization"]).unwrap();
    let out = dry_run(&rig);
    assert!(
        out.text.contains(m::DRY_RUN_NO_AUTHORIZATION),
        "{}",
        out.text
    );
    assert_eq!(would_send(&out.text).len(), 6);

    // The company authorizes Claude Code alone, from now on.
    rig.server.configure(|s| {
        s.sources.retain(|x| x["source"] == "claude_code");
        s.sources[0]["windowStart"] = json!(at(0));
    });
    append(
        &claude_file(&rig, "late"),
        &[claude("claude-first", WORK, 2 * MINUTE)],
    );
    rig.buffer(
        now_ms(),
        vec![observation("codex", "s1", "codex-1", &at(MINUTE))],
    );
    sync(&rig); // asks the server
    rig.buffer(
        now_ms(),
        vec![observation("claude_code", "s9", "claude-old", &at(MINUTE))],
    );
    let out = dry_run(&rig);
    assert!(would_send(&out.text).is_empty(), "{}", out.text);
    assert!(
        out.text.contains("events of Codex stay here"),
        "{}",
        out.text
    );
    assert!(
        out.text
            .contains("1 event would be dropped: from before the collection window"),
        "{}",
        out.text
    );
}

#[test]
fn a_dry_run_needs_a_connected_device_and_belongs_to_sync_alone() {
    let rig = Rig::new();
    let out = rig.run(&["sync", "--dry-run"]);
    assert_eq!(out.code, 1);
    assert!(out.text.contains(m::NOT_CONNECTED), "{}", out.text);
    for args in [
        &["uninstall", "--dry-run", "--yes"][..],
        &["projects", "all", "--dry-run"],
    ] {
        assert_eq!(rig.run(args).code, 2, "{args:?}");
    }
    assert!(rig.system.removed.borrow().is_empty());
    assert_eq!(chosen(&rig), None);
}

#[test]
fn what_the_hook_starts_keeps_the_same_filter() {
    let rig = Rig::ready();
    choose(&rig, Mode::Except, &[PERSONAL], 60 * MINUTE);
    work_and_play(&rig, MINUTE);
    rig.claude_event("Stop");
    assert_eq!(rig.run(&["hook", "claude-code", "Stop"]).code, 0);
    // The schedule runs the same `sync`.
    let args = rig.system.spawned.borrow()[0].1.clone();
    assert_eq!(args, ["sync"]);
    sync(&rig);
    assert_eq!(sent(&rig), WORK_IDS);
}

#[test]
fn a_dry_run_judges_an_account_switch_like_the_real_run_and_remembers_nothing() {
    let rig = Rig::ready();
    let log_in = |organization: &str| {
        let account = json!({"oauthAccount": {"organizationUuid": organization}});
        fs::write(rig.dir.path().join(".claude.json"), account.to_string()).unwrap();
    };
    log_in("org_a");
    append(
        &claude_file(&rig, "sess-1"),
        &[claude("first", WORK, 2 * MINUTE)],
    );
    sync(&rig);
    let remembered = rig.store().meta_get("claude_account").unwrap();
    assert!(remembered.as_deref().unwrap().contains("org_a"));

    log_in("org_b");
    // One session goes on, another begins after the switch: neither says whose it is.
    append(
        &claude_file(&rig, "sess-1"),
        &[claude("second", WORK, MINUTE)],
    );
    let mut third = claude("third", WORK, -MINUTE);
    third["sessionId"] = json!("sess-2");
    append(&claude_file(&rig, "sess-2"), &[third]);
    let out = dry_run(&rig);
    let preview = bodies(&out.text);
    let would_pay: Vec<_> = preview[0]["observations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| (o["externalEventId"].as_str(), o["payerAccountRef"].as_str()))
        .collect();
    assert_eq!(
        would_pay,
        [(Some("second"), None), (Some("third"), None)],
        "{}",
        out.text
    );
    assert_eq!(rig.store().meta_get("claude_account").unwrap(), remembered);

    sync(&rig);
    let stored = rig.server.state.lock().unwrap().stored.clone();
    let payers: Vec<_> = stored
        .iter()
        .map(|o| (o["externalEventId"].as_str(), o["payerAccountRef"].as_str()))
        .collect();
    assert_eq!(
        payers,
        [
            (Some("first"), Some("org_a")),
            (Some("second"), None),
            (Some("third"), None)
        ]
    );
    let after = rig.store().meta_get("claude_account").unwrap().unwrap();
    assert!(after.contains("org_b"), "{after}");
}

// --- an authorization made for something else than this build reads ------------------------

/// One answer of each agent, not read yet.
fn one_of_each(rig: &Rig) {
    append(
        &claude_file(rig, "a"),
        &[claude("claude-1", "/synthetic/work", MINUTE)],
    );
    let codex = codex_file(rig, "thread-1");
    append(&codex, &[codex_meta("thread-1", "/synthetic/work")]);
    append(&codex, &codex_turn("codex-1", 1, MINUTE));
}

/// Changes what the company authorized for `source`; the answer saved here stays.
fn company_changes(rig: &Rig, source: &str, edit: impl Fn(&mut Value)) {
    rig.server.configure(|s| {
        for granted in s.sources.iter_mut().filter(|g| g["source"] == source) {
            edit(granted);
        }
    });
}

fn older_parser(granted: &mut Value) {
    granted["parserVersion"] = json!("claude-code/v2");
}

/// Events and coverage ranges of `source` that reached the server.
fn reached(rig: &Rig, source: &str) -> (usize, usize) {
    let s = rig.server.state.lock().unwrap();
    let of = |list: &[Value]| list.iter().filter(|v| v["source"] == source).count();
    (of(&s.stored), of(&s.stored_coverage))
}

#[test]
fn an_agent_authorized_for_something_else_is_neither_read_nor_sent() {
    type Edit = fn(&mut Value);
    let cases: [(&str, &str, Edit); 6] = [
        ("claude_code", "Claude Code", older_parser),
        ("claude_code", "Claude Code", |g| {
            g["fields"].as_array_mut().unwrap().pop();
        }),
        ("claude_code", "Claude Code", |g| {
            g["fields"]
                .as_array_mut()
                .unwrap()
                .push(json!("message.new"));
        }),
        ("claude_code", "Claude Code", |g| {
            g["fields"].as_array_mut().unwrap().swap(0, 1);
        }),
        ("claude_code", "Claude Code", |g| {
            older_parser(g);
            g["state"] = json!("expired");
        }),
        ("codex", "Codex", |g| g["parserVersion"] = json!("codex/v2")),
    ];
    for (case, (source, agent, edit)) in cases.into_iter().enumerate() {
        let rig = Rig::ready();
        one_of_each(&rig);
        rig.buffer(
            now_ms(),
            vec![observation(source, "s9", "waiting", &at(MINUTE))],
        );
        let kind = if source == "codex" {
            Source::Codex
        } else {
            Source::ClaudeCode
        };
        let gap = spendbranch::sources::coverage::failure_now(
            kind,
            Iso::from_millis(now_ms()).unwrap(),
            spendbranch::contract::GapReason::AdapterError,
        );
        rig.store().add_pending_coverage(&[gap]).unwrap();
        company_changes(&rig, source, edit);

        let other = if source == "codex" {
            "claude-1"
        } else {
            "codex-1"
        };
        // The same on every run.
        for _ in 0..2 {
            let out = rig.run(&["sync"]);
            assert_eq!(out.code, 0, "{case}: {}", out.text);
            assert_eq!(
                out.text.matches(&m::different_fields(agent)).count(),
                1,
                "{case}: {}",
                out.text
            );
            assert!(
                !out.text.contains("has not authorized"),
                "{case}: {}",
                out.text
            );
            assert_eq!(sent(&rig), [other], "{case}");
            assert_eq!(reached(&rig, source), (0, 0), "{case}");
            assert_eq!(rig.store().pending_counts().unwrap(), (1, 1), "{case}");
        }

        // Renewed: what was left is picked up.
        authorize(&rig);
        sync(&rig);
        let mut all = vec!["claude-1", "codex-1", "waiting"];
        all.sort_unstable();
        assert_eq!(sent(&rig), all, "{case}");
    }
}

fn asked(rig: &Rig) -> usize {
    let status = |p: &&String| *p == "/api/cli/v1/status";
    rig.paths_seen().iter().filter(status).count()
}

#[test]
fn a_renewal_is_seen_by_the_very_next_sync() {
    let rig = Rig::ready();
    company_changes(&rig, "claude_code", older_parser);
    one_of_each(&rig);
    sync(&rig);
    authorize(&rig);
    let before = asked(&rig);
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        !out.text.contains(&m::different_fields("Claude Code")),
        "{}",
        out.text
    );
    assert_eq!(sent(&rig), ["claude-1", "codex-1"]);
    assert_eq!(asked(&rig), before + 1);
    // Current again: the recent answer does, with nothing more asked.
    rig.buffer(
        now_ms(),
        vec![observation("codex", "s1", "later", &at(MINUTE))],
    );
    sync(&rig);
    assert_eq!(asked(&rig), before + 1);
}

#[test]
fn an_outdated_authorization_of_an_agent_that_is_off_asks_for_nothing_more() {
    let rig = Rig::ready();
    assert_eq!(rig.run(&["disable", "codex"]).code, 0);
    company_changes(&rig, "codex", |g| g["parserVersion"] = json!("codex/v2"));
    sync(&rig);
    let before = asked(&rig);
    sync(&rig);
    assert_eq!(asked(&rig), before);
}

#[test]
fn an_agent_stays_stopped_when_the_server_cannot_say_whether_it_was_renewed() {
    let rig = Rig::ready();
    company_changes(&rig, "claude_code", older_parser);
    sync(&rig); // the recent answer stops Claude Code
    one_of_each(&rig);
    authorize(&rig);

    // Waiting before the next try: nothing is asked.
    rig.store()
        .sync_set("nextAttemptAt", &at(-5 * MINUTE))
        .unwrap();
    let before = asked(&rig);
    sync(&rig);
    assert_eq!(asked(&rig), before);
    assert_eq!(rig.buffered(), 1, "Codex alone was read");
    rig.store().sync_delete(&["nextAttemptAt"]).unwrap();

    // The question fails: the recent answer still does for the rest, at once.
    rig.server.configure(|s| s.status_down = true);
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(out.sleeps.is_empty(), "{}", out.text);
    assert_eq!(asked(&rig), before + 1);
    assert_eq!(sent(&rig), ["codex-1"]);
    assert!(
        out.text.contains(&m::different_fields("Claude Code")),
        "{}",
        out.text
    );

    // It is still an old answer: nothing is dropped on its word.
    rig.buffer(
        now_ms(),
        vec![observation(
            "codex",
            "s1",
            "october",
            "2026-10-15T10:00:00.000Z",
        )],
    );
    rig.run(&["sync"]);
    assert_eq!(rig.buffered(), 1);
    assert!(rig.store().rejected_counts().unwrap().is_empty());
}

#[test]
fn an_answer_saved_by_a_build_that_kept_no_field_list_is_asked_again() {
    let rig = Rig::ready();
    let old = json!({"at": now_ms(), "sources": {"claude_code": null, "codex": null}}).to_string();
    for key in ["grantsView", "lastAuthorization"] {
        rig.store().sync_set(key, &old).unwrap();
    }
    company_changes(&rig, "claude_code", older_parser);
    one_of_each(&rig);
    sync(&rig);
    assert_eq!(sent(&rig), ["codex-1"]);
}

#[test]
fn when_the_server_cannot_be_asked_the_last_answer_decides_what_is_read() {
    let rig = Rig::ready();
    company_changes(&rig, "claude_code", older_parser);
    sync(&rig); // asks, with nothing to read yet
    one_of_each(&rig);
    let calls = rig.paths_seen().len();

    // Waiting before the next try: nothing is asked.
    rig.store().forget_grants().unwrap();
    rig.store()
        .sync_set("nextAttemptAt", &at(-5 * MINUTE))
        .unwrap();
    sync(&rig);
    assert_eq!(rig.paths_seen().len(), calls);
    assert_eq!(rig.buffered(), 1, "Codex alone was read");

    // A server that cannot be reached.
    let nobody = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    rig.store().sync_delete(&["nextAttemptAt"]).unwrap();
    rig.store()
        .meta_set("server", &format!("http://{nobody}"))
        .unwrap();
    rig.run(&["sync"]);
    assert_eq!(rig.buffered(), 1);
}

#[test]
fn an_outdated_answer_found_while_uploading_keeps_what_waits_and_says_why() {
    let rig = Rig::ready();
    sync(&rig); // asks
    company_changes(&rig, "claude_code", older_parser);
    // Older than the window of the recent answer: it is asked again before anything is dropped.
    rig.buffer(
        now_ms(),
        vec![observation(
            "claude_code",
            "s9",
            "october",
            "2026-10-15T10:00:00.000Z",
        )],
    );
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(
        out.text.contains(&m::different_fields("Claude Code")),
        "{}",
        out.text
    );
    assert_eq!(rig.buffered(), 1);
    assert!(rig.store().rejected_counts().unwrap().is_empty());
}

#[test]
fn a_dry_run_goes_by_the_last_answer_any_command_saw() {
    for step in [
        &["sync"][..],
        &["status"][..],
        &["enable", "claude-code"][..],
        &["login"][..],
    ] {
        let rig = Rig::ready();
        sync(&rig); // a current answer is saved
        rig.store().forget_grants().unwrap();
        company_changes(&rig, "claude_code", older_parser);
        // A child another test forked can hold the sync lock for a moment (see `Rig::run_with`),
        // and the waits of a `login` for it are not real: it is run again.
        let mut ran = rig.run(step);
        for _ in 0..40 {
            if !ran.text.contains(m::LOGIN_LOCK_BUSY) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
            ran = rig.run(step);
        }
        // `enable` refuses what it was told; the others succeed.
        assert_eq!(
            ran.code,
            i32::from(step[0] == "enable"),
            "{step:?}: {}",
            ran.text
        );
        one_of_each(&rig);
        rig.buffer(
            now_ms(),
            vec![observation("claude_code", "s9", "waiting", &at(MINUTE))],
        );
        let out = dry_run(&rig);
        assert_eq!(would_send(&out.text), ["codex-1"], "{step:?}: {}", out.text);
        assert!(
            out.text.contains(&m::different_fields("Claude Code")),
            "{step:?}: {}",
            out.text
        );
        assert!(
            !out.text.contains("events of Claude Code stay here"),
            "{step:?}: {}",
            out.text
        );
    }
}

#[test]
fn after_status_saw_the_renewal_the_next_sync_reads_again() {
    let rig = Rig::ready();
    company_changes(&rig, "claude_code", older_parser);
    sync(&rig);
    authorize(&rig);
    assert_eq!(rig.run(&["status"]).code, 0);
    one_of_each(&rig);
    sync(&rig);
    assert_eq!(sent(&rig), ["claude-1", "codex-1"]);
}

#[test]
fn after_status_saw_an_outdated_authorization_the_next_sync_stops_reading() {
    let rig = Rig::ready();
    sync(&rig); // a current answer, still recent
    company_changes(&rig, "claude_code", older_parser);
    assert_eq!(rig.run(&["status"]).code, 0);
    one_of_each(&rig);
    sync(&rig);
    assert_eq!(sent(&rig), ["codex-1"]);
}

#[test]
fn on_a_terminal_the_read_step_says_which_agent_is_not_authorized() {
    let rig = Rig::ready();
    company_changes(&rig, "claude_code", older_parser);
    one_of_each(&rig);
    let out = rig.run_with(&["sync"], "", true, &[]);
    assert_eq!(out.code, 0, "{}", out.text);
    let screen = rig::on_screen(&out.text);
    assert_eq!(
        screen[0], "[!] Read        Claude Code not authorized · Codex 1 new",
        "{screen:#?}"
    );
    assert!(
        screen[1].starts_with("│   The company authorized a different"),
        "{screen:#?}"
    );
}

// --- worktrees (Orca and the like) ----------------------------------------------------------

/// A repository at `name` under the rig's home, with an `origin`. `None` without git.
fn repository(rig: &Rig, name: &str) -> Option<PathBuf> {
    let dir = rig.dir.path().join(name);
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

/// What Claude Code tells the hook at the end of an answer given in `cwd`.
fn stop_in(rig: &Rig, cwd: &Path) {
    *rig.system.stdin.borrow_mut() = Some(
        json!({"hook_event_name": "Stop", "session_id": "sess-1", "cwd": cwd})
            .to_string()
            .into_bytes(),
    );
    let out = rig.run(&["hook", "claude-code"]);
    assert_eq!((out.code, out.text.as_str()), (0, ""));
}

fn remembered(rig: &Rig) -> i64 {
    rusqlite::Connection::open(rig.dir.path().join("state.db"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM folder_repository", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn the_hook_remembers_the_repository_of_a_folder_removed_before_the_sync() {
    let rig = Rig::ready();
    let Some(tree) = repository(&rig, "orca/workspaces/portal/abc-1") else {
        return; // no git on this machine
    };
    sync(&rig); // so the next Stop comes too soon to start another one
    stop_in(&rig, &tree);
    let cwd = tree.to_str().unwrap().to_owned();
    fs::remove_dir_all(&tree).unwrap();
    append(&claude_file(&rig, "sess-1"), &[claude("r1", &cwd, MINUTE)]);
    sync(&rig);
    let stored = rig.server.state.lock().unwrap().stored.clone();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0]["repository"], "github.com/acme/portal");
    // Neither what was sent nor what is kept says where the folder was.
    assert!(!format!("{stored:?}").contains("abc-1"));
    let log = fs::read_to_string(rig.dir.path().join("hook.log")).unwrap();
    assert!(!log.contains("abc-1"), "{log}");
    let kept: String = rusqlite::Connection::open(rig.dir.path().join("state.db"))
        .unwrap()
        .query_row(
            "SELECT group_concat(typeof(folder_hash) || ' ' || repository) FROM folder_repository",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kept, "integer github.com/acme/portal");
}

#[test]
fn two_accounts_used_in_turns_never_pay_for_each_other() {
    let rig = Rig::ready();
    let home = rig.dir.path().to_path_buf();
    let account = |dir: &Path, organization: &str| {
        fs::create_dir_all(dir).unwrap();
        let text = json!({"oauthAccount": {"organizationUuid": organization}}).to_string();
        fs::write(dir.join(".claude.json"), text).unwrap();
    };
    let other = home.join("other-account");
    account(&home, "org_a");
    account(&other, "org_b");
    sync(&rig);
    let stop = |session: &str, extra: &[(&str, &str)]| {
        *rig.system.stdin.borrow_mut() = Some(
            json!({"hook_event_name": "Stop", "session_id": session, "cwd": "/w"})
                .to_string()
                .into_bytes(),
        );
        let out = rig.run_with(&["hook", "claude-code"], "", false, extra);
        assert_eq!((out.code, out.text.as_str()), (0, ""));
    };
    stop("mine", &[]);
    stop("theirs", &[("CLAUDE_CONFIG_DIR", other.to_str().unwrap())]);
    for (session, request) in [("mine", "r1"), ("theirs", "r2"), ("unseen", "r3")] {
        let mut line = claude(request, "/w", MINUTE);
        line["sessionId"] = json!(session);
        append(&claude_file(&rig, session), &[line]);
    }
    sync(&rig);
    let stored = rig.server.state.lock().unwrap().stored.clone();
    let mut paid: Vec<_> = stored
        .iter()
        .map(|o| {
            let id = o["externalSessionId"].as_str().unwrap().to_owned();
            (id, o["payerAccountRef"].as_str().map(str::to_owned))
        })
        .collect();
    paid.sort();
    assert_eq!(
        paid,
        [
            ("mine".to_owned(), Some("org_a".to_owned())),
            ("theirs".to_owned(), Some("org_b".to_owned())),
            ("unseen".to_owned(), None),
        ]
    );
}

#[test]
fn a_folder_used_again_by_another_repository_is_remembered_as_the_new_one() {
    let rig = Rig::ready();
    let Some(tree) = repository(&rig, "work") else {
        return;
    };
    stop_in(&rig, &tree);
    let moved = std::process::Command::new("git")
        .args(["remote", "set-url", "origin"])
        .arg("https://github.com/acme/other.git")
        .current_dir(&tree)
        .output()
        .unwrap();
    assert!(moved.status.success());
    stop_in(&rig, &tree);
    let kept: String = rusqlite::Connection::open(rig.dir.path().join("state.db"))
        .unwrap()
        .query_row("SELECT repository FROM folder_repository", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, "github.com/acme/other");
}

#[test]
fn a_folder_left_out_is_not_remembered_and_changing_the_filter_forgets() {
    let rig = Rig::ready();
    let (Some(work), Some(play)) = (repository(&rig, "work"), repository(&rig, "play")) else {
        return;
    };
    let play_text = play.to_str().unwrap().to_owned();
    assert_eq!(rig.run(&["projects", "exclude", &play_text]).code, 0);
    stop_in(&rig, &play);
    assert_eq!(remembered(&rig), 0);
    stop_in(&rig, &work);
    assert_eq!(remembered(&rig), 1);
    let work_text = work.to_str().unwrap().to_owned();
    assert_eq!(rig.run(&["projects", "exclude", &work_text]).code, 0);
    assert_eq!(remembered(&rig), 0);
}

#[test]
fn the_hook_remembers_nothing_of_an_agent_that_is_off() {
    let rig = Rig::ready();
    let Some(work) = repository(&rig, "work") else {
        return;
    };
    assert_eq!(rig.run(&["disable", "claude-code"]).code, 0);
    stop_in(&rig, &work);
    assert_eq!(remembered(&rig), 0);
}

#[test]
fn turning_an_agent_off_or_logging_out_forgets_the_repositories() {
    for command in [&["disable", "claude-code"][..], &["logout"]] {
        let rig = Rig::ready();
        let Some(work) = repository(&rig, "work") else {
            return;
        };
        stop_in(&rig, &work);
        assert_eq!(remembered(&rig), 1);
        assert_eq!(rig.run(command).code, 0);
        assert_eq!(remembered(&rig), 0, "{command:?}");
    }
}

#[test]
fn a_folder_used_again_without_an_origin_is_forgotten() {
    let rig = Rig::ready();
    let Some(tree) = repository(&rig, "work") else {
        return;
    };
    for by_hook in [true, false] {
        let git = |args: &[&str]| {
            let done = std::process::Command::new("git")
                .args(args)
                .current_dir(&tree)
                .output()
                .unwrap();
            assert!(done.status.success());
        };
        stop_in(&rig, &tree);
        assert_eq!(remembered(&rig), 1);
        git(&["remote", "remove", "origin"]);
        if by_hook {
            stop_in(&rig, &tree);
        } else {
            let cwd = tree.to_str().unwrap();
            append(&claude_file(&rig, "sess-1"), &[claude("r1", cwd, MINUTE)]);
            sync(&rig);
        }
        assert_eq!(remembered(&rig), 0, "by the hook: {by_hook}");
        git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/portal.git",
        ]);
    }
}

#[test]
fn a_busy_database_does_not_hold_the_agent() {
    let rig = Rig::ready();
    let Some(work) = repository(&rig, "work") else {
        return;
    };
    sync(&rig);
    let other = rusqlite::Connection::open(rig.dir.path().join("state.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = std::time::Instant::now();
    stop_in(&rig, &work);
    let took = started.elapsed();
    other.execute_batch("ROLLBACK").unwrap();
    assert!(took < Duration::from_secs(2), "took {took:?}");
}

#[test]
fn projects_and_status_say_when_the_worktrees_of_orca_are_left_out() {
    let rig = Rig::ready();
    let orca = rig.dir.path().join("orca/workspaces");
    let work = rig.dir.path().join("work");
    fs::create_dir_all(&work).unwrap();
    let work = work.to_str().unwrap().to_owned();
    let hint = "Orca keeps its worktrees in";
    let only = projects(&rig, &["only", &work]);
    assert!(!only.text.contains(hint), "no Orca here: {}", only.text);
    fs::create_dir_all(&orca).unwrap();
    for args in [&["projects"][..], &["status"]] {
        let out = rig.run(args);
        assert!(out.text.contains(hint), "{args:?}: {}", out.text);
    }
    let orca = orca.to_str().unwrap().to_owned();
    assert!(!projects(&rig, &["include", &orca]).text.contains(hint));
    // Left out by name: the person already knows.
    assert!(!projects(&rig, &["except", &orca]).text.contains(hint));
}
