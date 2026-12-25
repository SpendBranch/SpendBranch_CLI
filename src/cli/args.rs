//! Turns argv into a `Command`. Pure: no I/O, no process exit.
use lexopt::prelude::*;

/// What the command line asked for.
#[derive(Debug, PartialEq, Eq)]
pub enum Parsed {
    /// No arguments at all: the start screen on a terminal, the help otherwise.
    Home,
    Help,
    /// `<command> --help`.
    CommandHelp(&'static str),
    Version,
    /// A word that is not a command.
    Unknown(String),
    Run(Command),
}

/// A command that does work. Help, version and unknown words are not commands.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Setup {
        server: Option<String>,
        source: Option<String>,
        relogin: bool,
    },
    Login {
        server: Option<String>,
    },
    Status,
    Projects {
        action: Option<String>,
        folders: Vec<String>,
    },
    /// `--dry-run`: show what would be uploaded, send nothing. `--path`: also import one
    /// transcript kept outside the agent's folder.
    Sync {
        dry_run: bool,
        path: Option<String>,
    },
    Enable(Option<String>),
    Disable(Option<String>),
    Hooks {
        action: Option<String>,
        source: Option<String>,
    },
    Hook {
        agent: Option<String>,
        event: Option<String>,
    },
    Otel(Option<String>),
    Relay {
        port: Option<u16>,
    },
    Logout,
    Update,
    /// `--yes`: no question first (for scripts).
    Uninstall {
        yes: bool,
    },
}

/// `Err` carries what was wrong; the caller prints it as a usage error and exits 2.
pub fn parse(args: &[String]) -> Result<Parsed, String> {
    let (mut server, mut source, mut port, mut path) = (None, None, None, None);
    let (mut relogin, mut version, mut help, mut yes) = (false, false, false, false);
    let mut dry_run = false;
    let mut positionals = Vec::new();
    // Every option given, to refuse the ones the command does not take.
    let mut given: Vec<&'static str> = Vec::new();
    let mut p = lexopt::Parser::from_args(args);
    let e = |e: lexopt::Error| e.to_string();
    while let Some(arg) = p.next().map_err(e)? {
        given.extend(match &arg {
            Long(name) => OPTIONS.into_iter().find(|o| o[2..] == **name),
            Short('y') => Some("--yes"),
            _ => None,
        });
        match arg {
            Long("server") => server = Some(p.value().map_err(e)?.string().map_err(e)?),
            Long("source") => source = Some(p.value().map_err(e)?.string().map_err(e)?),
            Long("port") => port = Some(p.value().map_err(e)?.string().map_err(e)?),
            Long("path") => path = Some(p.value().map_err(e)?.string().map_err(e)?),
            Long("relogin") => relogin = true,
            Long("dry-run") => dry_run = true,
            Short('y') | Long("yes") => yes = true,
            Short('v') | Long("version") => version = true,
            Short('h') | Long("help") => help = true,
            Value(v) => positionals.push(v.string().map_err(e)?),
            other => return Err(other.unexpected().to_string()),
        }
    }
    if version {
        return Ok(Parsed::Version);
    }
    let extra = |most: usize| positionals.get(most + 1).cloned();
    let refused = refused(positionals.first().map(String::as_str), &given, extra);
    let mut pos = positionals.into_iter();
    let (command, a1, a2) = (pos.next(), pos.next(), pos.next());
    if help {
        return Ok(command
            .and_then(|c| COMMANDS.into_iter().find(|k| *k == c))
            .map_or(Parsed::Help, Parsed::CommandHelp));
    }
    if let Some(why) = refused {
        return Err(why);
    }
    let run = match command.as_deref() {
        Some("login") => Command::Login { server },
        Some("setup") => Command::Setup {
            server,
            source,
            relogin,
        },
        Some("status") => Command::Status,
        Some("projects") => Command::Projects {
            action: a1,
            folders: a2.into_iter().chain(pos).collect(),
        },
        Some("sync") => Command::Sync { dry_run, path },
        Some("enable") => Command::Enable(a1),
        Some("disable") => Command::Disable(a1),
        Some("hooks") => Command::Hooks {
            action: a1,
            source: a2,
        },
        Some("hook") => Command::Hook {
            agent: a1,
            event: a2,
        },
        Some("otel") => Command::Otel(a1),
        Some("relay") => Command::Relay {
            port: port
                .map(|p| p.parse::<u16>().map_err(|_| format!("invalid port '{p}'")))
                .transpose()?,
        },
        Some("logout") => Command::Logout,
        Some("update") => Command::Update,
        Some("uninstall") => Command::Uninstall { yes },
        Some(other) => return Ok(Parsed::Unknown(other.to_string())),
        None => return Ok(Parsed::Home),
    };
    Ok(Parsed::Run(run))
}

const OPTIONS: [&str; 7] = [
    "--server",
    "--source",
    "--port",
    "--path",
    "--relogin",
    "--dry-run",
    "--yes",
];

/// What the command would leave unused: `sync --source codex` must not look like a filter, nor
/// `setup --dry-run` do for real what was only to be shown. `extra(n)` is the first word past
/// the `n` the command takes. `hook` takes anything: the agents run it, and it never fails.
fn refused(
    command: Option<&str>,
    given: &[&'static str],
    extra: impl Fn(usize) -> Option<String>,
) -> Option<String> {
    let Some(command) = command else {
        return given.first().map(|o| format!("`{o}` needs a command"));
    };
    let (options, words): (&[&str], usize) = match command {
        "setup" => (&["--server", "--source", "--relogin"], 0),
        "login" => (&["--server"], 0),
        "sync" => (&["--dry-run", "--path"], 0),
        "uninstall" => (&["--yes"], 0),
        "relay" => (&["--port"], 0),
        "status" | "logout" | "update" => (&[], 0),
        "enable" | "disable" | "otel" => (&[], 1),
        "hooks" => (&[], 2),
        "projects" => (&[], usize::MAX - 1),
        _ => return None,
    };
    let wrong = given
        .iter()
        .find(|o| !options.contains(o))
        .map(|o| (*o).to_owned())
        .or_else(|| extra(words))?;
    Some(format!("`{command}` does not take `{wrong}`"))
}

/// The commands a person types (`hook` is the agents' own, so it is left out).
pub const COMMANDS: [&str; 13] = [
    "setup",
    "projects",
    "login",
    "status",
    "sync",
    "enable",
    "disable",
    "hooks",
    "otel",
    "relay",
    "logout",
    "update",
    "uninstall",
];

/// The command a typo most likely meant: at most 2 edits away.
pub fn suggest(word: &str) -> Option<&'static str> {
    COMMANDS
        .into_iter()
        .map(|c| (distance(word, c), c))
        .filter(|(d, _)| *d <= 2)
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| c)
}

/// Levenshtein distance, one row at a time.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (diagonal + usize::from(ca != *cb))
                .min(row[j] + 1)
                .min(above + 1);
            diagonal = above;
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typo_suggests_the_nearest_command_and_nonsense_suggests_nothing() {
        assert_eq!(suggest("stauts"), Some("status"));
        assert_eq!(suggest("setpu"), Some("setup"));
        assert_eq!(suggest("logot"), Some("logout"));
        assert_eq!(suggest("frobnicate"), None);
        assert_eq!(distance("", "sync"), 4);
    }
}
