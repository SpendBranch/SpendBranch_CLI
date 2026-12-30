//! Command line behaviour: help, exit codes and the answers that need no network.
//! Everything runs against a temporary data folder, never the real one.
use spendbranch::cli::{self, Io, messages};
use spendbranch::infra::system::{Platform, Ran, System};
use spendbranch::infra::{lock, paths, store::Store};
use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
};

/// A system that never starts anything: no tools, no executable path, no keyboard.
struct Inert;

impl System for Inert {
    fn platform(&self) -> Platform {
        Platform::current()
    }
    fn exe(&self) -> io::Result<PathBuf> {
        Err(io::Error::other("no executable path in this mode"))
    }
    fn stdin_brief(&self) -> Option<Vec<u8>> {
        None
    }
    fn spawn_detached(&self, _: &Path, _: &[&str], _: &Path) -> io::Result<()> {
        Ok(())
    }
    fn remove_program(&self, _: &Path) -> io::Result<()> {
        Err(io::Error::other("nothing is removed in this mode"))
    }
    fn run(&self, _: &str, _: &[&str], _: Option<&str>) -> io::Result<Ran> {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no tools in this mode",
        ))
    }
    fn stopped(&self) -> bool {
        true
    }
}

/// Runs the command line with only these variables set; `tty` says whether it is a terminal.
fn run_env(args: &[&str], vars: &[(&str, &str)], tty: bool) -> (i32, String) {
    run_sized(args, vars, tty, None)
}

/// The same, on a terminal `columns` wide (`None`: it does not say).
fn run_sized(
    args: &[&str],
    vars: &[(&str, &str)],
    tty: bool,
    columns: Option<u16>,
) -> (i32, String) {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let vars: Vec<(String, String)> = vars
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    // The key in a file, unless a test says otherwise: the real keychain is never touched.
    let env = move |k: &str| {
        let set = vars.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        set.or_else(|| (k == "SPENDBRANCH_KEY_STORE").then(|| "file".to_owned()))
    };
    let mut out = Vec::new();
    let code = cli::run_with(
        &args,
        &env,
        &mut Io {
            out: &mut out,
            input: &mut io::empty(),
            sleep: &|_| {},
            open_url: &|_| {},
            interactive: tty,
            columns,
            system: &Inert,
            name_wait: None,
        },
    );
    (code, String::from_utf8(out).unwrap())
}

fn run_in(home: &Path, args: &[&str]) -> (i32, String) {
    // On Windows the data folder is only used inside the profile.
    let home = home.to_str().unwrap();
    let vars = [
        ("SPENDBRANCH_HOME", home),
        ("USERPROFILE", home),
        ("HOME", home),
    ];
    run_env(args, &vars, false)
}

/// `spendbranch` alone, on a terminal, with a fresh data folder.
fn home_screen(vars: &[(&str, &str)]) -> String {
    let dir = tempfile::tempdir().unwrap();
    let mut vars = vars.to_vec();
    vars.push(("SPENDBRANCH_HOME", dir.path().to_str().unwrap()));
    let (code, out) = run_env(&[], &vars, true);
    assert_eq!(code, 0);
    out
}

#[test]
fn color_goes_as_far_as_the_terminal_says_it_shows() {
    let screen = |vars: &[(&str, &str)]| home_screen(vars);
    let truecolor = |vars: &[(&str, &str)]| screen(vars).contains("\x1b[38;2;");
    assert!(truecolor(&[("COLORTERM", "truecolor")]));
    assert!(truecolor(&[
        ("COLORTERM", "24bit"),
        ("TERM", "xterm-256color")
    ]));
    assert!(truecolor(&[("WT_SESSION", "0c1d2e3f")]), "Windows Terminal");
    // macOS Terminal: 256 colors, no COLORTERM. The owl and the amber in the nearest of them.
    let near = screen(&[("TERM", "xterm-256color")]);
    assert!(near.contains("\x1b[38;5;") && !near.contains("\x1b[38;2;"));
    // Any other terminal: the 16 standard colors, and the owl without them.
    let basic = screen(&[("TERM", "xterm")]);
    assert!(basic.contains("\x1b[1;33m") && !basic.contains("\x1b[38;"));
    assert!(
        basic.contains("( @ )") && basic.contains('✗'),
        "glyphs, not [x] marks"
    );
    // No TERM (the old Windows console), `dumb` or `NO_COLOR`: no escape at all.
    for vars in [
        &[][..],
        &[("COLORTERM", "truecolor"), ("TERM", "dumb")],
        &[("COLORTERM", "truecolor"), ("NO_COLOR", "1")],
        &[("TERM", "xterm-256color"), ("NO_COLOR", "1")],
    ] {
        assert!(!screen(vars).contains('\x1b'), "{vars:?}");
    }
    let plain = home_screen(&[]);
    assert!(
        plain.contains("( @ )"),
        "the owl keeps its shape without color"
    );
}

#[test]
fn a_terminal_narrower_than_the_screens_gets_them_without_borders_but_with_color() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().to_str().unwrap();
    let vars = [("SPENDBRANCH_HOME", home), ("TERM", "xterm")];
    let screen = |columns| run_sized(&[], &vars, true, columns).1;
    for wide in [None, Some(80), Some(200)] {
        assert!(screen(wide).contains('╭'), "{wide:?}: the box");
    }
    for narrow in [Some(79), Some(40)] {
        let text = screen(narrow);
        assert!(
            !text.contains('╭') && !text.contains('│'),
            "{narrow:?}: {text}"
        );
        assert!(
            !text.contains("( @ )"),
            "{narrow:?}: no owl, the help instead"
        );
        assert!(
            text.contains("[1;33mspendbranch"),
            "{narrow:?}: color stays"
        );
    }
    let (_, help) = run_sized(&["--help"], &vars, true, Some(60));
    assert!(!help.contains("──"), "no rules: {help}");
}

#[test]
fn the_start_screen_points_to_setup_and_to_the_help_without_creating_the_data_folder() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("data");
    let (code, out) = run_env(&[], &[("SPENDBRANCH_HOME", home.to_str().unwrap())], true);
    assert_eq!(code, 0);
    assert!(
        out.contains("Not connected") && out.contains("spendbranch setup"),
        "{out}"
    );
    assert!(out.contains("--help` for all commands"), "{out}");
    assert!(
        !home.exists(),
        "looking at the start screen created the data folder"
    );
}

#[test]
fn the_help_does_not_point_to_itself_and_has_no_owl() {
    let (_, out) = run_env(&["--help"], &[("COLORTERM", "truecolor")], true);
    assert!(!out.contains("for all commands"), "{out}");
    assert!(!out.contains("( @ )"), "{out}");
    assert!(out.contains("─"), "a terminal gets the rules");
}

fn run(args: &[&str]) -> (i32, String) {
    run_in(tempfile::tempdir().unwrap().path(), args)
}

#[test]
fn no_command_or_help_flag_prints_the_help_and_exits_0() {
    for args in [
        &[][..],
        &["--help"],
        &["-h"],
        &["nope", "--help"],
        &["hook", "--help"],
    ] {
        let (code, out) = run(args);
        assert_eq!(code, 0, "{args:?}");
        assert!(
            out.starts_with(&format!("spendbranch {} ", cli::VERSION)),
            "{out}"
        );
        for line in [
            "GET STARTED",
            "  setup                    connect this device",
            "  hooks uninstall <agent>",
            "  otel claude-code",
            "  relay [--port N]",
            "Prompts, responses, code, and paths",
            "Run `spendbranch <command> --help` for details.",
        ] {
            assert!(out.contains(line), "help lacks: {line}");
        }
        assert!(
            !out.contains('\x1b') && !out.contains('─'),
            "piped help is plain"
        );
    }
}

#[test]
fn a_command_with_help_shows_its_own_help_and_runs_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (code, out) = run_in(dir.path(), &["setup", "--help"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("spendbranch setup [--server URL]"), "{out}");
    assert!(out.contains("--relogin"), "{out}");
    assert!(!dir.path().join("state.db").exists(), "setup ran");
    let (_, out) = run(&["logout", "-h"]);
    assert!(out.starts_with("spendbranch logout\n"), "{out}");
}

#[test]
fn version_wins_over_everything() {
    assert_eq!(run(&["--version"]), (0, format!("{}\n", cli::VERSION)));
    assert_eq!(run(&["status", "-v"]), (0, format!("{}\n", cli::VERSION)));
}

#[test]
fn unknown_command_option_or_bad_value_is_a_short_usage_error() {
    let (code, out) = run(&["stauts"]);
    assert_eq!(code, 2);
    assert_eq!(
        out,
        "error: unknown command 'stauts'\n  Did you mean `spendbranch status`?\n\nRun `spendbranch --help` to see all commands.\n"
    );
    let (code, out) = run(&["frobnicate"]);
    assert_eq!(code, 2);
    assert!(!out.contains("Did you mean"), "{out}");
    for args in [
        &["--nope"][..],
        &["login", "--server"],
        &["relay", "--port", "abc"],
        &["relay", "--port", "70000"],
    ] {
        let (code, out) = run(args);
        assert_eq!(code, 2, "{args:?}");
        assert!(out.starts_with("error: "), "{args:?}: {out}");
        assert!(out.contains("`spendbranch --help`"), "{args:?}: {out}");
        assert!(out.lines().count() <= 3, "{args:?}: the help is not dumped");
    }
}

#[test]
fn bad_arguments_exit_2_with_the_usage_line() {
    for (args, usage) in [
        (&["enable"][..], messages::USAGE_ENABLE),
        (&["enable", "gemini"], messages::USAGE_ENABLE),
        (&["disable"], messages::USAGE_DISABLE),
        (&["hooks"], messages::USAGE_HOOKS),
        (&["hooks", "install"], messages::USAGE_HOOKS),
        (&["hooks", "wipe", "codex"], messages::USAGE_HOOKS),
        (&["hooks", "install", "gemini"], messages::USAGE_HOOKS),
        (&["setup", "--source", "gemini"], messages::USAGE_SETUP),
        (&["otel"], messages::USAGE_OTEL),
        (&["otel", "gemini"], messages::USAGE_OTEL),
        (&["otel", "codex"], messages::OTEL_CODEX_REFUSED),
    ] {
        assert_eq!(run(args), (2, format!("{usage}\n")), "{args:?}");
    }
}

#[test]
fn what_a_command_does_not_take_is_refused_before_it_runs() {
    for (args, wrong) in [
        (&["sync", "--source", "codex"][..], "--source"),
        (&["sync", "now"], "now"),
        (&["status", "--server", "https://a.example"], "--server"),
        (&["status", "codex"], "codex"),
        (&["login", "--relogin"], "--relogin"),
        (&["setup", "--yes"], "--yes"),
        (&["setup", "codex"], "codex"),
        (&["enable", "codex", "claude-code"], "claude-code"),
        (&["hooks", "install", "codex", "now"], "now"),
        (&["logout", "-y"], "--yes"),
        (&["relay", "--dry-run"], "--dry-run"),
        (&["status", "--path", "a.jsonl"], "--path"),
        (&["uninstall", "--port", "1"], "--port"),
        (&["update", "0.3.0"], "0.3.0"),
    ] {
        let (code, out) = run(args);
        assert_eq!(code, 2, "{args:?}: {out}");
        assert!(
            out.starts_with(&format!("error: `{}` does not take `{wrong}`", args[0])),
            "{args:?}: {out}"
        );
    }
}

#[test]
fn no_text_sends_a_person_to_login() {
    fn texts(path: &std::path::Path) -> String {
        if path.is_dir() {
            let inside = std::fs::read_dir(path).unwrap();
            return inside.map(|e| texts(&e.unwrap().path())).collect();
        }
        std::fs::read_to_string(path).unwrap()
    }
    let texts = texts(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
    assert!(!texts.contains("`spendbranch login`"));
}

#[test]
fn without_a_server_the_text_gives_the_command_and_where_to_copy_it() {
    let text = messages::NO_SERVER;
    assert!(
        text.contains("spendbranch setup --server https://"),
        "{text}"
    );
    assert!(text.contains("\"My devices\""), "{text}");
    assert!(text.lines().all(|l| l.len() <= 80), "{text}");
}

#[test]
fn source_aliases_are_accepted() {
    for args in [
        &["enable", "claude-code"][..],
        &["enable", "claude_code"],
        &["otel", "claude-code"],
        &["otel", "claude_code"],
    ] {
        assert_eq!(
            run(args),
            (1, format!("{}\n", messages::NOT_CONNECTED)),
            "{args:?}"
        );
    }
}

#[test]
fn commands_that_need_a_connection_say_so() {
    for args in [
        &["status"][..],
        &["sync"],
        &["enable", "codex"],
        &["disable", "codex"],
        &["relay"],
    ] {
        assert_eq!(
            run(args),
            (1, format!("{}\n", messages::NOT_CONNECTED)),
            "{args:?}"
        );
    }
}

#[test]
fn logout_when_not_connected_is_a_success() {
    assert_eq!(
        run(&["logout"]),
        (0, format!("{}\n", messages::ALREADY_DISCONNECTED))
    );
}

#[test]
fn hook_always_exits_0_and_writes_nothing() {
    for args in [
        &["hook", "claude-code"][..],
        &["hook", "codex", "Stop"],
        &["hook", "codex", "SessionEnd"],
    ] {
        assert_eq!(run(args), (0, String::new()), "{args:?}");
    }
    assert_eq!(run(&["hook", "gemini"]).0, 2);
}

#[test]
fn a_paired_device_gets_past_the_connection_check() {
    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path())
        .unwrap()
        .meta_set("device_id", "dev_synthetic")
        .unwrap();
    // status, logout and sync work on what is saved: a device id with no server or key is not usable
    let (code, out) = run_in(dir.path(), &["sync"]);
    assert_eq!(code, 1);
    assert!(
        out.starts_with("The saved connection is not valid."),
        "{out}"
    );
    let (code, out) = run_in(dir.path(), &["status"]);
    assert_eq!(code, 1);
    assert!(
        out.starts_with("The saved connection is not valid."),
        "{out}"
    );
    let (code, out) = run_in(dir.path(), &["logout"]);
    assert_eq!(code, 0);
    assert!(out.contains(messages::LOGOUT_LOCAL_DELETED), "{out}");
}

#[cfg(unix)]
#[test]
fn a_logout_that_could_not_remove_the_schedule_is_not_a_success() {
    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path())
        .unwrap()
        .meta_set("device_id", "dev_synthetic")
        .unwrap();
    // With no home folder, where the schedule is kept cannot be known.
    let vars = [("SPENDBRANCH_HOME", dir.path().to_str().unwrap())];
    // Nor is trying again, with the device already disconnected.
    for _ in 0..2 {
        let (code, out) = run_env(&["logout"], &vars, false);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("Could not remove the scheduled sync"), "{out}");
    }
}

#[test]
fn sync_yields_when_another_process_holds_the_lock() {
    let dir = tempfile::tempdir().unwrap();
    let _held = lock::try_acquire(dir.path()).unwrap().unwrap();
    assert_eq!(
        run_in(dir.path(), &["sync"]),
        (0, format!("{}\n", messages::SYNC_RUNNING))
    );
}

#[test]
fn an_unusable_data_folder_is_an_unexpected_error() {
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("a-file");
    std::fs::write(&blocker, "x").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_spendbranch"))
        .env("SPENDBRANCH_KEY_STORE", "file")
        .arg("status")
        .env("SPENDBRANCH_HOME", &blocker)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("unexpected error: "));
    assert!(out.stdout.is_empty());
}

#[test]
fn a_state_from_a_newer_version_says_which_command_updates_this_one() {
    let dir = tempfile::tempdir().unwrap();
    drop(Store::open(dir.path()).unwrap());
    rusqlite::Connection::open(dir.path().join("state.db"))
        .unwrap()
        .pragma_update(None, "user_version", 999)
        .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_spendbranch"))
        .env("SPENDBRANCH_KEY_STORE", "file")
        .env("SPENDBRANCH_HOME", dir.path())
        .arg("status")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        said.starts_with("Could not use the local state: "),
        "{said}"
    );
    assert!(said.contains("Run `spendbranch update`"), "{said}");
}

#[cfg(unix)]
#[test]
fn a_reader_that_closes_the_pipe_early_gets_no_error_message() {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let out = Command::new(env!("CARGO_BIN_EXE_spendbranch"))
        .arg("--help")
        .stdout(writer)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
}

#[test]
fn a_clock_one_minute_off_is_said_in_the_singular() {
    let failure = spendbranch::api::ApiFailure {
        server_time_ms: Some(0),
        ..spendbranch::api::ApiFailure::plain(400, "CLOCK_SKEW")
    };
    let said = messages::failure_text(&failure, 60_000);
    assert!(said.contains("about 1 minute ahead of"), "{said}");
}

#[test]
fn a_rejected_line_ends_without_a_period_of_its_own() {
    assert!(!messages::rejected_line("SESSION_OWNED", 2).ends_with('.'));
}

#[test]
fn failure_messages_are_english_and_never_echo_unknown_input_verbatim_as_a_code_name() {
    for (code, text) in [
        (
            "NETWORK",
            "Could not reach the server. Check your network. To use another address, run `spendbranch setup --relogin --server <URL>`.",
        ),
        (
            "UNAUTHENTICATED",
            "This device was revoked, expired, or lost access. Run `spendbranch setup`.",
        ),
        (
            "VALIDATION_FAILED",
            "The server refused the data as out of contract. Run `spendbranch update`; if it keeps happening, report it.",
        ),
        (
            "PAYLOAD_TOO_LARGE",
            "The data sent was too large for the server.",
        ),
        (
            "UNSUPPORTED_MEDIA_TYPE",
            "The server did not accept the upload format. A proxy in between may be changing requests. To use another address, run `spendbranch setup --relogin --server <URL>`.",
        ),
        (
            "UNAVAILABLE",
            "The server is temporarily unavailable. Try again later.",
        ),
        (
            "PLAN_REQUIRED",
            "The organization has no active plan. Ask the organization owner to choose one.",
        ),
        (
            "PLAN_USER_PAUSED",
            "Your access to this organization is paused. Ask the owner or an admin to resume it, under Members. Usage not sent yet stays on this computer.",
        ),
        ("RATE_LIMITED", "The server requested a pause (rate limit)."),
        (
            "INTERNAL",
            "The server failed to receive the data. Try again later.",
        ),
        (
            "SOMETHING_NEW",
            "The server rejected the request (SOMETHING_NEW).",
        ),
    ] {
        assert_eq!(messages::failure_message(code), text);
    }
    for code in [
        "COLLECTION_NOT_AUTHORIZED",
        "FIELDS_NOT_AUTHORIZED",
        "FORBIDDEN",
        "BEFORE_COLLECTION_WINDOW",
        "SESSION_OWNED",
    ] {
        let m = messages::failure_message(code);
        assert!(m.is_ascii() && !m.contains(code), "{code}: {m}");
    }
}

#[test]
fn data_folder_precedence() {
    let env = |pairs: &[(&str, &str)]| {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k: &str| map.get(k).cloned()
    };
    // absolute on every platform (`/sb` has no drive letter on Windows)
    let root = std::env::temp_dir();
    let p = |name: &str| root.join(name).to_string_lossy().into_owned();
    let (sb, xdg_dir, h, ad) = (p("sb"), p("xdg"), p("h"), p("ad"));
    let all = env(&[
        ("SPENDBRANCH_HOME", &sb),
        ("XDG_CONFIG_HOME", &xdg_dir),
        ("HOME", &h),
        ("APPDATA", &ad),
    ]);
    assert_eq!(paths::data_dir(&all).unwrap(), Path::new(&sb));
    let xdg = env(&[("XDG_CONFIG_HOME", &xdg_dir), ("HOME", &h)]);
    assert_eq!(
        paths::data_dir(&xdg).unwrap(),
        Path::new(&xdg_dir).join("spendbranch")
    );
    let empty_is_unset = env(&[
        ("SPENDBRANCH_HOME", ""),
        ("XDG_CONFIG_HOME", ""),
        ("HOME", &h),
        ("APPDATA", &ad),
    ]);
    let expected = if cfg!(windows) {
        Path::new(&ad).join("spendbranch")
    } else {
        Path::new(&h).join(".config/spendbranch")
    };
    assert_eq!(paths::data_dir(&empty_is_unset).unwrap(), expected);
    // a relative SPENDBRANCH_HOME is refused; a relative XDG_CONFIG_HOME is ignored
    let relative = env(&[
        ("SPENDBRANCH_HOME", "state"),
        ("HOME", &h),
        ("APPDATA", &ad),
    ]);
    assert!(
        paths::data_dir(&relative)
            .unwrap_err()
            .to_string()
            .contains("absolute")
    );
    let relative_xdg = env(&[("XDG_CONFIG_HOME", "cfg"), ("HOME", &h), ("APPDATA", &ad)]);
    assert_eq!(paths::data_dir(&relative_xdg).unwrap(), expected);
    assert!(paths::data_dir(&env(&[])).is_err());
}

#[test]
fn a_code_from_the_server_is_echoed_only_if_it_looks_like_a_code() {
    // The server's text is not ours: a terminal would obey an escape sequence hidden in it.
    assert_eq!(
        messages::failure_message("NEW_CODE_42"),
        "The server rejected the request (NEW_CODE_42)."
    );
    for hostile in [
        "\u{1b}[31mred",
        "line\nbreak",
        "lower_case",
        "has space",
        "",
        &"A".repeat(65),
        "\u{202e}RTL",
        "ÉCOLE",
    ] {
        let m = messages::failure_message(hostile);
        assert_eq!(m, "The server rejected the request.", "{hostile:?}");
        assert!(!m.contains(hostile) || hostile.is_empty());
    }
}

#[cfg(unix)]
#[test]
fn an_argument_that_is_not_text_is_a_usage_error_not_a_crash() {
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    for args in [
        &[b"\xff\xfe".as_slice()][..],
        &[b"status", b"\xff"],
        &[b"--server", b"\xc3\x28"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_spendbranch"))
            .env("SPENDBRANCH_KEY_STORE", "file")
            .args(args.iter().map(|a| std::ffi::OsStr::from_bytes(a)))
            .env("SPENDBRANCH_HOME", dir.path().join("data"))
            .output()
            .unwrap();
        let code = out.status.code();
        assert!(
            matches!(code, Some(0..=2)),
            "{args:?} exited with {code:?} (101 would be a panic)"
        );
        assert!(
            out.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn setup_takes_the_same_source_spellings_as_enable() {
    // A bad server stops it before any network call; what matters is that the source is not
    // the reason (that would be the usage text).
    for source in ["claude-code", "claude_code", "codex"] {
        let (code, out) = run(&["setup", "--source", source, "--server", "not a url"]);
        assert_eq!(code, 2, "{source}");
        assert!(out.contains(messages::INVALID_SERVER), "{source}: {out}");
        assert!(!out.contains(messages::USAGE_SETUP), "{source}: {out}");
    }
    assert_eq!(
        run(&["setup", "--source", "gemini"]),
        (2, format!("{}\n", messages::USAGE_SETUP))
    );
}

/// `eprintln!` panics (exit 101) when stderr cannot be written; `/dev/full` fails every write.
#[cfg(target_os = "linux")]
#[test]
fn an_unwritable_stderr_does_not_turn_an_error_into_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("a-file");
    std::fs::write(&blocker, "x").unwrap();
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_spendbranch"))
        .env("SPENDBRANCH_KEY_STORE", "file")
        .arg("status")
        .env("SPENDBRANCH_HOME", &blocker)
        .stderr(full)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(1));
}

#[test]
fn a_relative_data_folder_is_refused_with_a_clear_message() {
    let out = Command::new(env!("CARGO_BIN_EXE_spendbranch"))
        .env("SPENDBRANCH_KEY_STORE", "file")
        .arg("status")
        .env("SPENDBRANCH_HOME", "state")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("SPENDBRANCH_HOME must be an absolute path")
    );
}
