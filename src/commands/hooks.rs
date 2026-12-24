//! `hooks install|uninstall`: edit the agent's own hook file, and read how it stands.
use super::{Ctx, Result, repair, say};
use crate::cli::{messages as m, render};
use crate::contract::Source;
use crate::env::agent_dir;
use crate::hooks::{self as rules, Plan, Problem, State};
use crate::infra::{agent_files, hook_log, paths, system::Platform};
use std::{io, path::PathBuf};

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

fn read(file: &std::path::Path) -> Result<Read> {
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
    let Read::Text(original) = read(&file)? else {
        return Ok(Put::Failed(Problem::NotJson));
    };
    Ok(
        match rules::install(source, original.as_deref(), exe, windows(ctx)) {
            Err(problem) => Put::Failed(problem),
            Ok(Plan::Unchanged) => Put::Unchanged,
            Ok(Plan::Write(text)) => {
                agent_files::write(&file, &text)?;
                Put::Written
            }
        },
    )
}

/// What taking our hook out of the agent's file did.
pub(super) enum Removal {
    /// Taken out of this file.
    Removed(String),
    Absent,
    /// Left as it was: why, in a sentence.
    Failed(String),
}

/// Takes our hook out of the agent's file; says nothing (`uninstall` prints it as a step).
pub(super) fn remove(ctx: &Ctx, source: Source) -> Result<Removal> {
    let Some(file) = hook_file(ctx, source) else {
        return Ok(Removal::Failed(m::NO_HOME.into()));
    };
    let shown = file.display().to_string();
    let Read::Text(original) = read(&file)? else {
        return Ok(Removal::Failed(m::hook_file_problem(&shown, false)));
    };
    match rules::uninstall(source, original.as_deref()) {
        Err(problem) => Ok(Removal::Failed(m::hook_file_problem(
            &shown,
            problem == Problem::Layout,
        ))),
        Ok(Plan::Unchanged) => Ok(Removal::Absent),
        Ok(Plan::Write(text)) => {
            agent_files::write(&file, &text)?;
            Ok(Removal::Removed(shown))
        }
    }
}

/// Deletes the backup kept beside the agent's file: for `uninstall`, which leaves nothing of ours.
pub(super) fn remove_backup(ctx: &Ctx, source: Source) -> std::io::Result<()> {
    hook_file(ctx, source).map_or(Ok(()), |file| agent_files::remove_backup(&file))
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
    // Before the file: even one that cannot be edited is not to be filled in again.
    repair::hook_removed(ctx, source)?;
    match remove(ctx, source)? {
        Removal::Failed(why) => say(ctx, &why, 1),
        Removal::Absent => say(ctx, &m::hook_absent(agent), 0),
        Removal::Removed(shown) => say(ctx, &m::hook_removed(agent, &shown), 0),
    }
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
