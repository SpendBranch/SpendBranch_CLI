//! Every screen of the CLI, drawn in this terminal as the commands draw them, from made-up
//! data: no server, no data folder, nothing written anywhere.
//!
//!     cargo run --example screens                 # what this terminal gets
//!     cargo run --example screens -- --all        # then again in every color level and layout
//!
//! Options:
//!     --level true|256|16|none   force a color level instead of the one this terminal says
//!     --plain                    as off a terminal (a pipe, the schedule): no borders, no color
//!     --narrow                   as on a terminal narrower than 80 columns
//!     --still                    no animation (one frame of each spinner)
//!     --ask                      really ask the yes/no questions (try an answer that is not y/n)
//!     --only <name>              one section: detect, home, help, errors, status, setup, sync,
//!                                login, uninstall
use spendbranch::api::{CliStatus, StatusView};
use spendbranch::cli::{
    self, messages as m,
    render::{self, HookView, Local, LocalSource, Remote},
    screen::{self, Colors, Home, HomeAgent, Style, WIDTH},
};
use spendbranch::contract::{Iso, Source};
use spendbranch::hooks::State;
use spendbranch::scheduler::Schedule;
use spendbranch::sources::{claude_code, codex, folders::Rule, outcome::SourceFacts};
use std::io::{BufRead, IsTerminal, Write};
use std::time::Duration;

const SECTIONS: [&str; 9] = [
    "detect",
    "home",
    "help",
    "errors",
    "status",
    "setup",
    "sync",
    "login",
    "uninstall",
];

struct Options {
    level: Option<Colors>,
    plain: bool,
    narrow: bool,
    still: bool,
    ask: bool,
    all: bool,
    only: Option<String>,
}

fn options() -> Options {
    let mut o = Options {
        level: None,
        plain: false,
        narrow: false,
        still: false,
        ask: false,
        all: false,
        only: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--level" => {
                o.level = Some(match args.next().as_deref() {
                    Some("true") => Colors::True,
                    Some("256") => Colors::Ansi256,
                    Some("16") => Colors::Basic,
                    Some("none") => Colors::None,
                    other => fail(&format!(
                        "--level takes true, 256, 16 or none, not {other:?}"
                    )),
                })
            }
            "--plain" => o.plain = true,
            "--narrow" => o.narrow = true,
            "--still" => o.still = true,
            "--ask" => o.ask = true,
            "--all" => o.all = true,
            "--only" => match args.next() {
                Some(name) if SECTIONS.contains(&name.as_str()) => o.only = Some(name),
                other => fail(&format!("--only takes one of {SECTIONS:?}, not {other:?}")),
            },
            "-h" | "--help" => {
                println!(
                    "cargo run --example screens -- [--all] [--level true|256|16|none] [--plain] [--narrow] [--still] [--ask] [--only <name>]"
                );
                std::process::exit(0);
            }
            other => fail(&format!("unknown option {other}; try --help")),
        }
    }
    o
}

fn fail(why: &str) -> ! {
    eprintln!("{why}");
    std::process::exit(2)
}

/// What this terminal says about itself, and the style the CLI would pick from it.
struct Terminal {
    is_terminal: bool,
    columns: Option<u16>,
    detected: Colors,
}

fn terminal() -> Terminal {
    let env = |k: &str| std::env::var(k).ok();
    Terminal {
        is_terminal: std::io::stdout().is_terminal(),
        columns: terminal_size::terminal_size().map(|(w, _)| w.0),
        detected: cli::colors(&env),
    }
}

/// The same rule as `cli::dispatch`, with the options on top.
fn style(t: &Terminal, o: &Options) -> Style {
    if o.plain {
        return Style {
            colors: Colors::None,
            tty: false,
        };
    }
    let wide = t.columns.is_none_or(|c| usize::from(c) >= WIDTH);
    Style {
        colors: o.level.unwrap_or(if t.is_terminal {
            t.detected
        } else {
            Colors::None
        }),
        tty: (t.is_terminal || o.level.is_some()) && wide && !o.narrow,
    }
}

fn main() {
    let o = options();
    let t = terminal();
    let st = style(&t, &o);
    gallery(&t, &o, st);
    if o.all {
        let layouts = [
            ("truecolor", Colors::True, true),
            ("256 colors", Colors::Ansi256, true),
            ("16 colors", Colors::Basic, true),
            ("terminal without color", Colors::None, true),
            ("narrower than 80 columns, 16 colors", Colors::Basic, false),
            ("off a terminal", Colors::None, false),
        ];
        for (name, colors, tty) in layouts {
            println!("\n\n{}", banner(st, &format!("Again: {name}")));
            gallery(&t, &o, Style { colors, tty });
        }
    }
}

fn banner(st: Style, title: &str) -> String {
    let line = "═".repeat(WIDTH.saturating_sub(title.chars().count() + 4));
    format!("{} {} {}", st.line("══"), st.accent(title), st.line(&line))
}

fn gallery(t: &Terminal, o: &Options, st: Style) {
    let show = |name: &str| o.only.as_deref().is_none_or(|only| only == name);
    let run: [(&str, &dyn Fn(Style)); 9] = [
        ("detect", &|st| detect(t, st)),
        ("home", &home),
        ("help", &help),
        ("errors", &errors),
        ("status", &status),
        ("setup", &|st| setup(st, o)),
        ("sync", &|st| sync(st, o)),
        ("login", &|st| login(st, o)),
        ("uninstall", &|st| uninstall(st, o)),
    ];
    for (i, (name, draw)) in run.iter().enumerate() {
        if show(name) {
            println!("\n{}\n", section(st, i + 1, name));
            draw(st);
        }
    }
}

/// `── 3. help ─────────`, full width.
fn section(st: Style, n: usize, name: &str) -> String {
    let head = format!("{n}. {name}");
    let rule = "─".repeat(WIDTH.saturating_sub(head.chars().count() + 4));
    format!("{} {} {}", st.line("──"), st.bold(&head), st.line(&rule))
}

// --- 1. detect -----------------------------------------------------------------------------

fn detect(t: &Terminal, st: Style) {
    let var = |k: &str| std::env::var(k).unwrap_or_else(|_| "(not set)".into());
    let level = |c: Colors| match c {
        Colors::True => "truecolor",
        Colors::Ansi256 => "256 colors",
        Colors::Basic => "16 colors",
        Colors::None => "none",
    };
    let rows = [
        ("TERM", var("TERM")),
        ("COLORTERM", var("COLORTERM")),
        (
            "WT_SESSION",
            if std::env::var_os("WT_SESSION").is_some() {
                "(set)".into()
            } else {
                "(not set)".into()
            },
        ),
        ("TERM_PROGRAM", var("TERM_PROGRAM")),
        ("NO_COLOR", var("NO_COLOR")),
        (
            "stdout",
            if t.is_terminal {
                "a terminal".into()
            } else {
                "not a terminal".into()
            },
        ),
        (
            "columns",
            t.columns
                .map_or("unknown (counts as wide)".into(), |c| c.to_string()),
        ),
        ("colors found", level(t.detected).into()),
        (
            "drawn here",
            format!(
                "{} · {}",
                level(st.colors),
                if st.tty {
                    "borders and spinners"
                } else {
                    "plain layout"
                }
            ),
        ),
    ];
    for (k, v) in rows {
        println!("  {}{}", st.dim(&format!("{k:<14}")), v);
    }
    println!();
    println!(
        "  {} {} {}   {}   {}",
        st.ok(),
        st.warn(),
        st.bad(),
        st.accent("accent"),
        st.line("line ─│╭╮")
    );
}

// --- 2. home -------------------------------------------------------------------------------

fn home(st: Style) {
    if !st.tty {
        println!(
            "{}",
            st.dim("(`spendbranch` alone shows the help here: the start screen needs borders)")
        );
        println!("{}", screen::help(st));
        return;
    }
    let agent = |name, reading, hooked| HomeAgent {
        name,
        reading,
        hooked,
    };
    let screens = [
        ("not connected", Home::NotConnected),
        (
            "connected, Codex without its hook",
            Home::Connected {
                organization: "Acme Inc.".into(),
                agents: vec![
                    agent("Claude Code", true, Some(true)),
                    agent("Codex", true, Some(false)),
                    agent("Cursor", true, None),
                ],
                waiting: 12,
                last_sent: Some("3 h ago".into()),
            },
        ),
        ("the data folder cannot be read", Home::Unreadable),
    ];
    for (what, h) in screens {
        println!("{}", st.dim(&format!("· {what}")));
        println!("{}\n", screen::home(st, &h));
    }
}

// --- 3. help -------------------------------------------------------------------------------

fn help(st: Style) {
    println!("{}\n", screen::help(st));
    for h in &m::COMMAND_HELP {
        println!("{}\n", screen::command_help(st, h));
    }
}

// --- 4. errors -----------------------------------------------------------------------------

fn errors(st: Style) {
    println!(
        "{}\n",
        screen::usage_error(st, &m::unknown_command("snyc"), Some("sync"))
    );
    println!(
        "{}",
        screen::usage_error(st, &m::unknown_command("xyz"), None)
    );
}

// --- 5. status -----------------------------------------------------------------------------

const FINGERPRINT: &str = "a1b2-c3d4-e5f6-0718";

fn now() -> Iso {
    Iso::parse("2026-11-30T12:00:00Z").expect("a valid instant")
}

fn view(expires: &str, codex_state: &str, gap: bool) -> StatusView {
    let grant = |source, parser, fields: &[&str], state| {
        serde_json::json!({"source": source, "state": state, "parserVersion": parser,
                           "fields": fields, "windowStart": "2026-11-01T00:00:00Z"})
    };
    let gaps = if gap {
        serde_json::json!([{"startsAt": "2026-11-28T09:00:00Z", "endsAt": "2026-11-28T15:00:00Z",
                            "reason": "unreadable_file"}])
    } else {
        serde_json::json!([])
    };
    let raw = serde_json::json!({
        "organizationName": "Acme Inc.",
        "memberName": "Jane Doe",
        "device": {"label": "jane-laptop", "keyFingerprint": FINGERPRINT,
                   "createdAt": "2026-11-01T10:00:00Z", "expiresAt": expires},
        "sources": [grant("claude_code", claude_code::PARSER, &claude_code::FIELDS, "active"),
                    grant("codex", codex::PARSER, &codex::FIELDS, codex_state)],
        "collection": [
            {"source": "claude_code", "lastSeenAt": "2026-11-30T10:40:00Z",
             "observedUntil": "2026-11-30T10:35:00Z", "openGaps": gaps},
            {"source": "codex", "lastSeenAt": "2026-11-29T18:00:00Z",
             "observedUntil": null, "openGaps": []}
        ],
        "usage": {"month": "2026-11-01", "sessions": 42, "unpriced": 0,
                  "estimatedNanoUsd": "18734500000",
                  "today": {"day": "2026-11-30", "sessions": 3, "unpriced": 1,
                            "estimatedNanoUsd": "1204500000"}},
        "cli": {"latestVersion": if gap { "99.0.0" } else { "0.1.0" }}
    });
    serde_json::from_value::<CliStatus>(raw)
        .expect("a status answer")
        .checked()
        .expect("a valid status answer")
}

fn local(codex_hook: State, scheduled: bool, problems: bool) -> Local {
    let facts = |read: &str| SourceFacts {
        enabled_since: Some("2026-11-01T10:00:00Z".into()),
        last_read_at: Some(read.into()),
        untested_version: None,
        tracked_files: 7,
        unreadable_files: u64::from(problems) * 2,
    };
    Local {
        items: if problems { 37 } else { 0 },
        ahead: 0,
        coverage: if problems { 2 } else { 0 },
        rejected: Vec::new(),
        last_sent: Some("2026-11-30T10:41:00Z".into()),
        last_error: problems.then(|| "UNAVAILABLE".into()),
        next_attempt: problems.then(|| "2026-11-30T12:15:00Z".into()),
        next_why: None,
        git: true,
        stuck: None,
        sources: vec![
            LocalSource {
                source: Source::ClaudeCode,
                facts: facts("2026-11-30T10:40:00Z"),
                last_used: None,
                hook: HookView {
                    state: State::Installed,
                    last_firing: None,
                },
            },
            LocalSource {
                source: Source::Codex,
                facts: facts("2026-11-30T09:00:00Z"),
                last_used: None,
                hook: HookView {
                    state: codex_hook,
                    last_firing: Iso::parse("2026-11-30T09:00:00Z"),
                },
            },
        ],
        schedule: if scheduled {
            Schedule::On
        } else {
            Schedule::Missing
        },
        folders: Rule::default(),
    }
}

fn status(st: Style) {
    let remote = |v| Remote {
        view: v,
        server: "http://localhost:5173",
        local_fingerprint: FINGERPRINT,
        key_in_file: false,
    };
    let fine = view("2027-02-08T10:00:00Z", "active", false);
    println!("{}", st.dim("· all well"));
    println!(
        "{}\n",
        render::status(
            st,
            Some(&remote(&fine)),
            &local(State::Installed, true, false),
            now()
        )
    );

    let worried = view("2026-12-04T10:00:00Z", "revoked", true);
    println!(
        "{}",
        st.dim("· things to fix (each warning says what to do)")
    );
    println!(
        "{}\n",
        render::status(
            st,
            Some(&remote(&worried)),
            &local(State::NotInstalled, false, true),
            now()
        )
    );

    println!(
        "{}",
        st.dim("· the server could not be asked: the local part alone")
    );
    println!(
        "{}",
        render::status(st, None, &local(State::Installed, true, false), now())
    );
}

// --- the turning lines --------------------------------------------------------------------

/// Draws `frames` lines over each other, 100 ms apart, then wipes them: on a terminal, as the
/// commands do. Without animation (or off a terminal) one frame stays on its own line.
/// The code's seconds left on `tick` of the gallery: a minute goes by per second here, so the
/// bar is seen draining (the real line loses one second per second).
fn drained(tick: usize) -> u64 {
    600u64.saturating_sub(tick as u64 * 6)
}

fn turn(st: Style, o: &Options, frames: usize, line: impl Fn(usize) -> String) {
    if o.still || !st.tty {
        println!("{}  {}", line(0), st.dim("(spinner, one frame)"));
        return;
    }
    let mut out = std::io::stdout();
    let mut shown: usize = 0;
    for tick in 0..frames {
        let l = line(tick);
        let w = screen::width(&l);
        let _ = write!(out, "\r{l}{}", " ".repeat(shown.saturating_sub(w)));
        let _ = out.flush();
        shown = w;
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = write!(out, "\r{}\r", " ".repeat(shown));
    let _ = out.flush();
}

fn nested(st: Style, lines: &[&str]) {
    for line in lines {
        let parts = if st.tty {
            screen::wrap(line, WIDTH - 4)
        } else {
            vec![(*line).to_owned()]
        };
        for part in parts {
            println!("{}{part}", screen::nest(st));
        }
    }
}

fn joint(st: Style) {
    if let Some(j) = screen::joint(st) {
        println!("{j}");
    }
}

/// A yes/no question; with `--ask` it really waits for an answer, as `commands::confirm` does.
fn ask(st: Style, o: &Options, text: &str, typed: &str) -> bool {
    let line = text.rsplit('\n').next().unwrap_or(text);
    let mut asking = screen::question(st, text);
    if !o.ask {
        println!("{asking}{typed}");
        return typed == "y";
    }
    let stdin = std::io::stdin();
    for _ in 0..3 {
        print!("{asking}");
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        if stdin.lock().read_line(&mut answer).unwrap_or(0) == 0 {
            return false;
        }
        match answer.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => return true,
            "" | "n" | "no" => return false,
            _ if !st.tty => return false,
            _ => println!("{}", screen::answer_hint(st, true)),
        }
        asking = screen::question(st, line);
    }
    false
}

// --- 6. setup ------------------------------------------------------------------------------

fn setup(st: Style, o: &Options) {
    println!("{}", screen::step_start(st, "Connect"));
    for line in screen::pairing(
        st,
        "http://localhost:5173/devices/pair?code=BCDF-GHJK",
        "BCDF-GHJK",
        10,
    )
    .lines()
    {
        println!("{}{line}", screen::nest(st));
    }
    turn(st, o, 25, |tick| {
        format!(
            "{}{}",
            screen::nest(st),
            screen::awaiting(st, tick, drained(tick), 600)
        )
    });
    nested(st, &["Organization: Acme Inc.", "Member: Jane Doe"]);
    // Every line of the question nested, as setup's writer does.
    let question = m::confirm_organization("Acme Inc.");
    let (about, line) = question.rsplit_once('\n').unwrap_or(("", &question));
    nested(st, &[about]);
    print!("{}", screen::nest(st));
    ask(st, o, line, "y");
    println!("{}", screen::step(st, &st.ok(), "Connect", "Acme Inc."));
    joint(st);
    println!(
        "{}",
        screen::step(st, &st.ok(), "Agents", "Claude Code, Codex found")
    );
    joint(st);
    println!("{}", screen::step_start(st, "Folders"));
    nested(st, &[m::FOLDERS_CHOOSE]);
    nested(st, &m::FOLDERS_OPTIONS);
    println!("{}{}", screen::nest(st), m::FOLDERS_ASK);
    println!(
        "{}",
        screen::step(
            st,
            &st.ok(),
            "Folders",
            &m::folders_summary(&Rule::default())
        )
    );
    nested(st, &[m::FOLDERS_CHANGE]);
    joint(st);
    println!(
        "{}",
        screen::step(st, &st.ok(), "Reading", "Claude Code · Codex off")
    );
    nested(st, &[&m::not_authorized("Codex")]);
    joint(st);
    println!("{}", screen::step(st, &st.ok(), "Hooks", "Claude Code"));
    nested(
        st,
        &[&m::hook_installed("Claude Code", "~/.claude/settings.json")],
    );
    joint(st);
    println!(
        "{}",
        screen::step(
            st,
            &st.ok(),
            "Schedule",
            &m::schedule_every("Task Scheduler")
        )
    );
    joint(st);
    println!(
        "{}",
        screen::step(st, &st.ok(), "Sync", "120 events accepted")
    );
    println!("\n{}", screen::card(st, &st.ok(), m::SETUP_READY));
    if st.tty {
        println!(
            "{}",
            st.dim("· and the last lines when the first sync has to wait, or a step failed")
        );
        println!("{}", screen::step(st, &st.warn(), "Sync", "not sent yet"));
        nested(st, &[m::SETUP_SYNC_LATER]);
        println!("\n{}", screen::card(st, &st.warn(), m::SETUP_PROBLEMS));
    }
}

// --- 7. sync -------------------------------------------------------------------------------

fn sync(st: Style, o: &Options) {
    if !st.tty {
        println!(
            "{}",
            st.dim("· off a terminal the lines stay as they were, for logs and grep:")
        );
        println!("Uploaded 340 usage events.");
        return;
    }
    println!(
        "{}",
        st.dim("· all sent (the spinner turns while each batch goes)")
    );
    turn(st, o, 8, |_| screen::spinner(st, 0, "Read", "Claude Code…"));
    println!(
        "{}",
        screen::step(st, &st.ok(), "Read", "Claude Code 120 new · Codex 14 new")
    );
    joint(st);
    // The bar fills as the buffer empties: 634 waiting, batches of 500.
    turn(st, o, 30, |t| {
        let (done, what) = if t < 15 {
            (t as u64 * 33, "sending")
        } else {
            (500 + (t as u64 - 15) * 9, "batch 2 · 500 accepted")
        };
        screen::spinner_bar(st, t, "Upload", &screen::bar(st, done, 634, 12), what)
    });
    turn(st, o, 30, |t| {
        screen::spinner(
            st,
            t,
            "Upload",
            &format!("trying again in {} s", 3 - t / 10),
        )
    });
    println!(
        "{}",
        screen::step(st, &st.ok(), "Upload", "634 events accepted")
    );

    println!(
        "\n{}",
        st.dim("· held back: the company has not authorized Codex")
    );
    println!(
        "{}",
        screen::step(st, &st.ok(), "Read", "Claude Code 0 new · Codex 2 new")
    );
    joint(st);
    println!("{}", screen::step(st, &st.warn(), "Upload", "nothing sent"));
    nested(
        st,
        &["2 Codex items stay in the buffer: the company has not authorized Codex collection."],
    );

    println!("\n{}", st.dim("· stopped: the server refused this device"));
    println!(
        "{}",
        screen::step(
            st,
            &st.warn(),
            "Read",
            "Claude Code buffer full · Codex off"
        )
    );
    nested(
        st,
        &["Claude Code: the local buffer is full; reading resumes when it has room."],
    );
    joint(st);
    println!("{}", screen::step(st, &st.bad(), "Upload", "stopped"));
    nested(st, &[&m::failure_message("UNAUTHENTICATED")]);
}

// --- 8. login ------------------------------------------------------------------------------

fn login(st: Style, o: &Options) {
    println!(
        "{}",
        screen::pairing(
            st,
            "http://localhost:5173/devices/pair?code=BCDF-GHJK",
            "BCDF-GHJK",
            10
        )
    );
    turn(st, o, 40, |tick| {
        screen::awaiting(st, tick, drained(tick), 600)
    });
    println!("Organization: Acme Inc.");
    println!("Member: Jane Doe");
    if ask(st, o, &m::confirm_organization("Acme Inc."), "y") {
        println!("{}", m::ready("Acme Inc."));
    } else {
        println!("{}", m::LOGIN_CANCELLED);
    }
}

// --- 9. uninstall --------------------------------------------------------------------------

fn uninstall(st: Style, o: &Options) {
    println!("{}\n", screen::title(st, m::UNINSTALL_WHAT));
    if !o.ask {
        // What a wrong answer looks like, then the question again.
        println!("{}maybe", screen::question(st, m::UNINSTALL_ASK));
        if st.tty {
            println!("{}", screen::answer_hint(st, true));
            println!("{}n", screen::question(st, "Continue? [y/N] "));
        }
        println!("{}", m::UNINSTALL_CANCELLED);
        return;
    }
    if ask(st, o, m::UNINSTALL_ASK, "n") {
        println!("{}", st.dim("(the gallery removes nothing)"));
    } else {
        println!("{}", m::UNINSTALL_CANCELLED);
    }
}
