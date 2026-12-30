//! `hooks install|uninstall`: edit the agent's own hook file, and read how it stands.
use super::{Ctx, Result, repair, say};
use crate::cli::{messages as m, render};
use crate::contract::Source;
use crate::env::agent_dir;
use crate::hooks::{self as rules, Plan, Problem, State};
use crate::infra::{
    agent_files::{self, Written},
    hook_log, paths,
    system::Platform,
};
use std::{
    io,
    path::{Path, PathBuf},
};

pub(super) fn supports_hooks(source: Source) -> bool {
    matches!(source, Source::ClaudeCode | Source::Codex)
}

pub(super) fn hook_file(ctx: &Ctx, source: Source) -> Option<PathBuf> {
    let name = match source {
        Source::ClaudeCode => "settings.json",
        Source::Codex => "hooks.json",
        Source::Cursor | Source::Copilot => return None,
    };
    agent_dir(ctx.env, source).map(|d| d.join(name))
}

/// Hook lines are quoted for the shell of the system the agent runs on.
fn windows(ctx: &Ctx) -> bool {
    ctx.system.platform() == Platform::Windows
}

/// The absolute path of this program, as text (the hook and schedule lines are text), in the
/// form that survives an upgrade (`scheduler::stable_exe`).
/// Refused when it cannot go into a command line as it is (`scheduler::fits_a_command`).
pub(super) fn exe_text(ctx: &Ctx) -> Result<String> {
    let path = ctx.system.exe()?;
    let text = path
        .to_str()
        .ok_or("the path of this program is not valid text")?;
    let text = crate::scheduler::stable_exe(text);
    if !crate::scheduler::fits_a_command(&text, windows(ctx)) {
        return Err(m::EXE_PATH_UNSAFE.into());
    }
    Ok(text)
}

/// What the agent's file holds, for the rules to edit.
enum Read {
    /// Its text, or `None` when there is no file.
    Text(Option<String>),
    /// It exists but is not text we can read as JSON.
    Unusable,
}

fn read(file: &Path) -> Result<Read> {
    match agent_files::read(file) {
        Ok(text) => Ok(Read::Text(text)),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => Ok(Read::Unusable),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn install(ctx: &mut Ctx, source: Source) -> Result<i32> {
    if !supports_hooks(source) {
        let agent = render::agent_name(source);
        return say(
            ctx,
            &format!("{agent} uses the scheduled sync and has no hooks to install."),
            2,
        );
    }
    let agent = render::agent_name(source);
    let Some(file) = hook_file(ctx, source) else {
        return say(ctx, m::NO_HOME, 1);
    };
    let shown = file.display().to_string();
    let exe = match exe_text(ctx) {
        Ok(exe) => exe,
        Err(why) => return say(ctx, &why.to_string(), 1),
    };
    if windows(ctx) && source == Source::Codex && !rules::fits_codex(&exe) {
        return say(ctx, m::CODEX_PATH, 1);
    }
    match put(ctx, source, &exe)? {
        Put::Failed(problem) => {
            let layout = problem == Problem::Layout;
            return say(ctx, &m::hook_file_problem(&shown, layout), 1);
        }
        Put::Unchanged => {
            say(ctx, &m::hook_already(agent), 0)?;
        }
        Put::Written => {
            say(ctx, &m::hook_installed(agent, &shown), 0)?;
            if (ctx.env)("SPENDBRANCH_HOME").is_some_and(|h| !h.is_empty()) {
                say(ctx, m::HOME_NOT_CARRIED, 0)?;
            }
        }
    }
    repair::hook_installed(ctx, source, &exe, &file);
    if source == Source::Codex {
        say(ctx, m::CODEX_TRUST, 0)?;
    }
    Ok(0)
}

/// What putting our hook in the agent's file did.
pub(super) enum Put {
    Written,
    Unchanged,
    /// Left as it was.
    Failed(Problem),
}

/// Puts our hook in the agent's file, replacing an older one of ours; says nothing.
pub(super) fn put(ctx: &Ctx, source: Source, exe: &str) -> Result<Put> {
    let file = hook_file(ctx, source).ok_or(m::NO_HOME)?;
    for _ in 0..TRIES {
        let Read::Text(original) = read(&file)? else {
            return Ok(Put::Failed(Problem::NotJson));
        };
        match rules::install(source, original.as_deref(), exe, windows(ctx)) {
            Err(problem) => return Ok(Put::Failed(problem)),
            Ok(Plan::Unchanged) => return Ok(Put::Unchanged),
            Ok(Plan::Write(text)) => {
                if agent_files::write(&file, original.as_deref(), &text)? == Written::Done {
                    return Ok(Put::Written);
                }
            }
        }
    }
    Err(m::AGENT_FILE_BUSY.into())
}

/// How many times an edit starts over when the agent saves its file meanwhile.
const TRIES: usize = 3;

/// What taking our hook out of the agent's file did.
pub(super) enum Removal {
    /// Taken out of this file.
    Removed(String),
    Absent,
    /// Left as it was: why, in a sentence.
    Failed(String),
}

/// The files that may hold our hook: the one of this environment, and the others it was put in
/// (`CLAUDE_CONFIG_DIR` or `CODEX_HOME` set in one terminal only).
pub(super) fn hook_files(ctx: &Ctx, source: Source) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = hook_file(ctx, source).into_iter().collect();
    for noted in repair::noted_hook_files(ctx, source) {
        if !files.contains(&noted) {
            files.push(noted);
        }
    }
    files
}

/// Takes our hook out of each of `files`; says nothing (`uninstall` prints it as a step). One
/// that could not be edited does not keep it in the others.
pub(super) fn remove(source: Source, files: &[PathBuf]) -> Removal {
    if files.is_empty() {
        return Removal::Failed(m::NO_HOME.into());
    }
    let (mut removed, mut failed) = (Vec::new(), Vec::new());
    for file in files {
        match remove_from(source, file) {
            Ok(true) => removed.push(file.display().to_string()),
            Ok(false) => {}
            Err(why) => failed.push(why),
        }
    }
    if !failed.is_empty() {
        Removal::Failed(failed.join("; "))
    } else if removed.is_empty() {
        Removal::Absent
    } else {
        Removal::Removed(removed.join(", "))
    }
}

/// Whether there was a hook of ours in `file`, now gone.
fn remove_from(source: Source, file: &Path) -> std::result::Result<bool, String> {
    let shown = file.display().to_string();
    let failed = |e: String| m::uninstall_failed(&shown, &e);
    // A file that cannot be edited is only trouble when a hook of ours may be in it.
    let unusable = |layout| match agent_files::may_be_ours(file, "spendbranch") {
        Ok(false) => Ok(false),
        _ => Err(m::hook_file_problem(&shown, layout)),
    };
    for _ in 0..TRIES {
        let Read::Text(original) = read(file).map_err(|e| failed(e.to_string()))? else {
            return unusable(false);
        };
        match rules::uninstall(source, original.as_deref()) {
            Err(problem) => return unusable(problem == Problem::Layout),
            Ok(Plan::Unchanged) => return Ok(false),
            Ok(Plan::Write(text)) => {
                let written = agent_files::write(file, original.as_deref(), &text);
                if written.map_err(|e| failed(e.to_string()))? == Written::Done {
                    return Ok(true);
                }
            }
        }
    }
    Err(failed(m::AGENT_FILE_BUSY.into()))
}

pub(super) fn uninstall(ctx: &mut Ctx, source: Source) -> Result<i32> {
    if !supports_hooks(source) {
        let agent = render::agent_name(source);
        return say(
            ctx,
            &format!("{agent} uses the scheduled sync and has no hooks to remove."),
            0,
        );
    }
    let agent = render::agent_name(source);
    let files = hook_files(ctx, source);
    // Before the files: even one that cannot be edited is not to be filled in again.
    // A database that cannot be read does not keep the hook in place: its error comes after.
    let forgotten = repair::hook_removed(ctx, source);
    let code = match remove(source, &files) {
        Removal::Failed(why) => {
            repair::hook_left(ctx, source, &files);
            say(ctx, &why, 1)
        }
        Removal::Absent => say(ctx, &m::hook_absent(agent), 0),
        Removal::Removed(shown) => say(ctx, &m::hook_removed(agent, &shown), 0),
    }?;
    if forgotten.is_err() {
        say(ctx, &m::hook_not_forgotten(source.arg()), 1)?;
    }
    forgotten.map(|()| code)
}

/// How the hook stands, for `status` and the hint in `enable`. A file that cannot be read at
/// all is as unusable as one that is not JSON: `status` must not fail over it.
pub(super) fn state(ctx: &Ctx, source: Source) -> State {
    let Some(file) = hook_file(ctx, source) else {
        return State::Invalid;
    };
    let Ok(Read::Text(original)) = read(&file) else {
        return State::Invalid;
    };
    let exe = exe_text(ctx).unwrap_or_default();
    rules::state(source, original.as_deref(), &exe, windows(ctx))
}

/// The state plus, for Codex, when the hook last ran (Codex ignores hooks it does not trust).
pub(super) fn view(ctx: &Ctx, source: Source) -> render::HookView {
    let last_firing = (source == Source::Codex)
        .then(|| {
            let dir = paths::data_dir(ctx.env).ok()?;
            rules::last_firing(&hook_log::read(&dir)?, "codex:")
        })
        .flatten();
    render::HookView {
        state: state(ctx, source),
        last_firing,
    }
}
