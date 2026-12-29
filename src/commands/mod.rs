//! One function per command; they orchestrate, the business rules live elsewhere. Files,
//! sockets, processes and SQLite are reached only through `infra`.
mod account;
mod home;
mod hook;
mod hooks;
mod otel;
mod projects;
mod relay;
mod repair;
mod setup;
mod sync;
mod uninstall;
mod update;

use crate::cli::{args::Command, messages as m, screen};
use crate::env::Env;
use crate::infra::system::System;
use crate::sources::Source;
use std::{
    error::Error,
    io::{BufRead, Write},
    time::Duration,
};

/// Everything a command touches besides the data folder: the screen, the keyboard, the clock's
/// sleep and the browser. Tests give their own, so nothing waits and nothing opens.
pub struct Ctx<'a> {
    pub env: Env<'a>,
    pub out: &'a mut dyn Write,
    pub input: &'a mut dyn BufRead,
    pub sleep: &'a dyn Fn(Duration),
    pub open_url: &'a dyn Fn(&str),
    /// Standard output is a terminal: the browser may be opened.
    pub interactive: bool,
    /// Processes and system tools.
    pub system: &'a dyn System,
    /// How screens are drawn: color, borders and marks.
    pub style: crate::cli::screen::Style,
    /// Optional override for `login`'s member-name fetch timeout (`None` uses production `5 s`).
    pub name_wait: Option<Duration>,
}

pub use home::home;

pub(super) type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// The command cannot go on, for a reason the person can act on: shown as it is.
#[derive(Debug)]
pub struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for Refused {}

pub fn run(command: Command, ctx: &mut Ctx) -> Result<i32> {
    match command {
        Command::Setup {
            server,
            source,
            relogin,
        } => match source.as_deref().map(Source::parse) {
            Some(None) => say(ctx, m::USAGE_SETUP, 2),
            parsed => setup::run(ctx, server, parsed.flatten(), relogin),
        },
        // A person ends up collecting whichever word they typed; a script only connects.
        Command::Login { server } if ctx.interactive => setup::run(ctx, server, None, true),
        Command::Login { server } => account::login(ctx, server),
        Command::Status => account::status(ctx),
        Command::Projects { action, folders } => projects::run(ctx, action.as_deref(), &folders),
        Command::Relay { port } => relay::run(ctx, port),
        Command::Sync { dry_run, path } => match path.as_deref().map(sync::Import::of) {
            Some(Err(why)) => say(ctx, &why, 2),
            Some(Ok(import)) if dry_run => sync::dry_run(ctx, Some(&import)),
            Some(Ok(import)) => sync::run(ctx, Some(&import)),
            None if dry_run => sync::dry_run(ctx, None),
            None => sync::run(ctx, None),
        },
        Command::Enable(s) => match s.as_deref().and_then(Source::parse) {
            Some(source) => account::enable(ctx, source),
            None => say(ctx, m::USAGE_ENABLE, 2),
        },
        Command::Disable(s) => match s.as_deref().and_then(Source::parse) {
            Some(source) => account::disable(ctx, source),
            None => say(ctx, m::USAGE_DISABLE, 2),
        },
        Command::Hooks { action, source } => {
            match (action.as_deref(), source.as_deref().and_then(Source::parse)) {
                (Some("install"), Some(s)) => hooks::install(ctx, s),
                (Some("uninstall"), Some(s)) => hooks::uninstall(ctx, s),
                _ => say(ctx, m::USAGE_HOOKS, 2),
            }
        }
        Command::Hook { agent, event } => hook::run(ctx, agent.as_deref(), event.as_deref()),
        Command::Otel(s) => otel(ctx, s),
        Command::Logout => account::logout(ctx),
        Command::Update => update::run(ctx),
        Command::Uninstall { yes } => uninstall::run(ctx, yes),
    }
}

/// Runs `work` on its own thread while a spinner turns on the terminal (`label`, `detail`),
/// then wipes the spinner's line. Off a terminal it just runs `work`.
pub(super) fn spinning<T: Send>(
    ctx: &mut Ctx,
    label: &str,
    detail: &str,
    work: &(dyn Fn() -> T + Sync),
) -> Result<T> {
    spinning_with(ctx, label, "", detail, work)
}

/// [`spinning`] with a bar before the detail (`bar` as `screen::bar` draws it; empty for none).
pub(super) fn spinning_with<T: Send>(
    ctx: &mut Ctx,
    label: &str,
    bar: &str,
    detail: &str,
    work: &(dyn Fn() -> T + Sync),
) -> Result<T> {
    if !ctx.style.tty {
        return Ok(work());
    }
    std::thread::scope(|scope| {
        let running = scope.spawn(work);
        let mut tick = 0;
        let mut shown = 0;
        while !running.is_finished() {
            let line = if bar.is_empty() {
                screen::spinner(ctx.style, tick, label, detail)
            } else {
                screen::spinner_bar(ctx.style, tick, label, bar, detail)
            };
            redraw(ctx.out, &line, &mut shown)?;
            (ctx.sleep)(TICK);
            tick += 1;
        }
        wipe(ctx.out, &mut shown)?;
        running
            .join()
            .map_err(|_| Box::<dyn Error>::from("the work behind the spinner stopped"))
    })
}

/// How often a spinner turns.
const TICK: Duration = Duration::from_millis(100);

/// Waits `wait`: on a terminal with a spinner counting down (`label`, then `what` and the
/// seconds left), elsewhere in one sleep.
pub(super) fn pause(ctx: &mut Ctx, label: &str, what: &str, wait: Duration) -> Result<()> {
    if !ctx.style.tty {
        (ctx.sleep)(wait);
        return Ok(());
    }
    let (mut left, mut tick, mut shown) = (wait, 0, 0);
    while !left.is_zero() {
        let secs = left.as_millis().div_ceil(1000);
        let line = screen::spinner(ctx.style, tick, label, &format!("{what} in {secs} s"));
        redraw(ctx.out, &line, &mut shown)?;
        let step = left.min(TICK);
        (ctx.sleep)(step);
        left -= step;
        tick += 1;
    }
    wipe(ctx.out, &mut shown)?;
    Ok(())
}

/// Draws `line` over the one drawn before it (`shown` columns wide), in a single write that
/// starts with `\r`: that is how [`captured`] tells it from the lines it holds back.
pub(super) fn redraw(out: &mut dyn Write, line: &str, shown: &mut usize) -> Result<()> {
    let w = screen::width(line);
    let pad = " ".repeat(shown.saturating_sub(w));
    out.write_all(format!("\r{line}{pad}").as_bytes())?;
    out.flush()?;
    *shown = w;
    Ok(())
}

/// Clears what [`redraw`] drew, and puts the cursor back at the start of the line.
pub(super) fn wipe(out: &mut dyn Write, shown: &mut usize) -> Result<()> {
    if *shown > 0 {
        out.write_all(format!("\r{}\r", " ".repeat(*shown)).as_bytes())?;
        out.flush()?;
    }
    *shown = 0;
    Ok(())
}

/// How a step ended.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Mark {
    Ok,
    /// Done, but something is left for the person to do.
    Warn,
    Bad,
}

impl Mark {
    /// All of `done` out of `total`.
    pub(super) fn of(done: usize, total: usize) -> Self {
        match done {
            0 => Self::Bad,
            d if d == total => Self::Ok,
            _ => Self::Warn,
        }
    }
    fn glyph(self, st: screen::Style) -> String {
        match self {
            Self::Ok => st.ok(),
            Self::Warn => st.warn(),
            Self::Bad => st.bad(),
        }
    }
}

/// A step's line, then what it said nested under it (wrapped to the screen), then (`joint`)
/// the line down to the next step.
pub(super) fn show_step(
    ctx: &mut Ctx,
    mark: Mark,
    label: &str,
    detail: &str,
    said: &str,
    joint: bool,
) -> Result<()> {
    let st = ctx.style;
    writeln!(
        ctx.out,
        "{}",
        screen::step(st, &mark.glyph(st), label, detail)
    )?;
    let nest = screen::nest(st);
    for line in said.lines() {
        let parts = if st.tty {
            screen::wrap(line, screen::WIDTH - 4)
        } else {
            vec![line.to_owned()]
        };
        for part in parts {
            writeln!(ctx.out, "{nest}{part}")?;
        }
    }
    if joint && let Some(joint) = screen::joint(st) {
        writeln!(ctx.out, "{joint}")?;
    }
    Ok(())
}

/// Runs `f` and hands back what it printed, to show after the step's line. A line that draws
/// itself over and over (a spinner, see [`redraw`]) still goes to the screen as it comes.
pub(super) fn captured<T>(
    ctx: &mut Ctx,
    f: impl FnOnce(&mut Ctx) -> Result<T>,
) -> Result<(T, String)> {
    let mut held = Held {
        screen: &mut *ctx.out,
        held: Vec::new(),
    };
    let value = f(&mut Ctx {
        env: ctx.env,
        out: &mut held,
        input: &mut *ctx.input,
        sleep: ctx.sleep,
        open_url: ctx.open_url,
        interactive: ctx.interactive,
        system: ctx.system,
        style: ctx.style,
        name_wait: ctx.name_wait,
    })?;
    Ok((value, String::from_utf8_lossy(&held.held).into_owned()))
}

/// Holds back what is written through it, except a redrawn line.
struct Held<'a> {
    screen: &'a mut dyn Write,
    held: Vec<u8>,
}

impl Write for Held<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.first() == Some(&b'\r') && !buf.contains(&b'\n') {
            self.screen.write_all(buf)?;
        } else {
            self.held.extend_from_slice(buf);
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.screen.flush()
    }
}

/// Asks a yes/no question (`text` ends in `[y/N] `): only `y` or `yes` is yes. On a terminal an
/// answer that is neither yes, no nor empty is asked again, up to three times in all; anywhere
/// else, and at the end of input, it is no.
pub(super) fn confirm(ctx: &mut Ctx, text: &str) -> Result<bool> {
    Ok(ask_yes_no(ctx, text, true)?.unwrap_or(false))
}

/// [`confirm`], where a lone Enter on a terminal is asked again instead of taken as no: for a
/// no that undoes what the person just did. It is never a yes. `None` when the input ended first.
pub(super) fn confirm_typed(ctx: &mut Ctx, text: &str) -> Result<Option<bool>> {
    ask_yes_no(ctx, text, false)
}

fn ask_yes_no(ctx: &mut Ctx, text: &str, enter_is_no: bool) -> Result<Option<bool>> {
    const TRIES: usize = 3;
    let st = ctx.style;
    let mut asking = screen::question(st, text);
    for _ in 0..TRIES {
        write!(ctx.out, "{asking}")?;
        ctx.out.flush()?;
        let mut answer = String::new();
        if ctx.input.read_line(&mut answer)? == 0 {
            return Ok(None);
        }
        match answer.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => return Ok(Some(true)),
            "n" | "no" => return Ok(Some(false)),
            "" if enter_is_no => return Ok(Some(false)),
            _ if !ctx.interactive => return Ok(Some(false)),
            _ => {}
        }
        writeln!(ctx.out, "{}", screen::answer_hint(st, enter_is_no))?;
        // Again, the question line alone.
        asking = screen::question(st, text.rsplit('\n').next().unwrap_or(text));
    }
    Ok(Some(false))
}

/// Whether git runs. A Mac without the developer tools has a `git` that only ends with an error.
pub(super) fn has_git(ctx: &Ctx) -> bool {
    ctx.system
        .run("git", &["--version"], None)
        .is_ok_and(|ran| ran.code == 0)
}

pub(super) fn say(ctx: &mut Ctx, text: &str, code: i32) -> Result<i32> {
    writeln!(ctx.out, "{text}")?;
    Ok(code)
}

fn otel(ctx: &mut Ctx, source: Option<String>) -> Result<i32> {
    match source.map(|s| s.replace('-', "_")).as_deref() {
        Some("claude_code") => otel::run(ctx),
        Some("codex") => say(ctx, m::OTEL_CODEX_REFUSED, 2),
        _ => say(ctx, m::USAGE_OTEL, 2),
    }
}
