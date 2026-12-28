//! The command line: argv in, exit code out.
pub mod args;
pub mod mascot;
pub mod messages;
pub mod render;
pub mod screen;

use crate::commands::{self, Ctx};
use crate::env::Env;
use crate::infra::{store, system::System};
use args::Parsed;
use screen::{Colors, Style};
use std::{
    io::{BufRead, Write},
    time::Duration,
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// What a run needs from the outside world besides the environment. The real ones are made
/// in `main`; tests pass their own.
pub struct Io<'a> {
    pub out: &'a mut dyn Write,
    pub input: &'a mut dyn BufRead,
    pub sleep: &'a dyn Fn(Duration),
    pub open_url: &'a dyn Fn(&str),
    pub interactive: bool,
    /// The terminal's width, when it says.
    pub columns: Option<u16>,
    pub system: &'a dyn System,
    /// Overrides the brief timeout used for fetching the member name during `login`; `None` uses the default (`5 s`).
    pub name_wait: Option<Duration>,
}

/// Exit codes: 0 success, 1 failure, 2 wrong usage.
/// The one place that decides color, from what the terminal says it shows: truecolor
/// (`COLORTERM`, or Windows Terminal's `WT_SESSION`), 256 colors (`TERM=*-256color`), or the 16
/// standard ones (any other `TERM`). None with `NO_COLOR`, `TERM=dumb`, or no `TERM` at all
/// (the old Windows console shows escape codes as text).
pub fn colors(env: Env) -> Colors {
    let term = env("TERM").unwrap_or_default();
    if env("NO_COLOR").is_some_and(|v| !v.is_empty()) || term == "dumb" {
        Colors::None
    } else if matches!(env("COLORTERM").as_deref(), Some("truecolor" | "24bit"))
        // Windows Terminal shows truecolor but sets no COLORTERM.
        || env("WT_SESSION").is_some_and(|v| !v.is_empty())
    {
        Colors::True
    } else if term.contains("256color") {
        Colors::Ansi256
    } else if !term.is_empty() {
        Colors::Basic
    } else {
        Colors::None
    }
}

pub fn run_with(args: &[String], env: Env, io: &mut Io) -> i32 {
    match dispatch(args, env, io) {
        Ok(code) => code,
        Err(e) => {
            if let Some(refused) = e.downcast_ref::<commands::Refused>() {
                let _ = writeln!(io.out, "{refused}");
                return 1;
            }
            // Whoever was reading closed the pipe (`spendbranch status | head`): nothing to say.
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe)
            {
                return 1;
            }
            // `eprintln!` panics when stderr cannot be written; a failed message is no reason to crash.
            let what = match e.downcast_ref::<store::Error>() {
                Some(
                    store::Error::Sqlite(_)
                    | store::Error::NewerSchema { .. }
                    | store::Error::BadSchemaVersion(_),
                ) => "Could not use the local state",
                _ => "unexpected error",
            };
            let _ = writeln!(std::io::stderr(), "{what}: {e}");
            1
        }
    }
}

fn ctx<'b>(env: Env<'b>, io: &'b mut Io, style: Style) -> Ctx<'b> {
    Ctx {
        style,
        env,
        out: &mut *io.out,
        input: &mut *io.input,
        sleep: io.sleep,
        open_url: io.open_url,
        interactive: io.interactive,
        system: io.system,
        name_wait: io.name_wait,
    }
}

fn dispatch(args: &[String], env: Env, io: &mut Io) -> Result<i32, Box<dyn std::error::Error>> {
    // Borders, the owl and spinners only on a terminal at least as wide as the screens (a
    // narrower one would break them across lines); color as far as the terminal says it goes.
    let st = Style {
        colors: if io.interactive {
            colors(env)
        } else {
            Colors::None
        },
        tty: io.interactive && io.columns.is_none_or(|c| usize::from(c) >= screen::WIDTH),
    };
    let command = match args::parse(args) {
        Ok(c) => c,
        Err(why) => {
            writeln!(io.out, "{}", screen::usage_error(st, &why, None))?;
            return Ok(2);
        }
    };
    let text = match command {
        Parsed::Version => VERSION.to_owned(),
        // The start screen is a box with the owl: only where boxes are drawn.
        Parsed::Home if st.tty => screen::home(st, &commands::home(&ctx(env, io, st))),
        Parsed::Home | Parsed::Help => screen::help(st),
        Parsed::CommandHelp(name) => match messages::command_help(name) {
            Some(h) => screen::command_help(st, h),
            None => screen::help(st),
        },
        Parsed::Unknown(name) => {
            let what = messages::unknown_command(&name);
            writeln!(
                io.out,
                "{}",
                screen::usage_error(st, &what, args::suggest(&name))
            )?;
            return Ok(2);
        }
        Parsed::Run(command) => return commands::run(command, &mut ctx(env, io, st)),
    };
    writeln!(io.out, "{text}")?;
    Ok(0)
}
