//! What `sync` puts back on its own: the schedule and the hooks this program installed, when they
//! are gone or were written by another version. `setup` and `hooks install` leave a note of what
//! they installed, and what the person takes out (`hooks uninstall`, `logout`) loses its note:
//! only what has a note is ever put back. A schedule turned off with the system's own tools stays off.
use super::{Ctx, Result, account, hooks};
use crate::cli::VERSION;
use crate::contract::Source;
use crate::env::{moved_agents, moves_an_agent};
use crate::hooks::State;
use crate::infra::{paths, scheduler, store::Store};
use std::path::{Path, PathBuf};

const SCHEDULE: &str = "installed_schedule";
const SCHEDULE_AGENTS: &str = "installed_schedule_agents";

fn hook_key(source: Source) -> String {
    format!("installed_hook_{}", source.name())
}

/// Without its note a thing is only not repaired: failing to write one is not worth a word.
fn note(ctx: &Ctx, key: &str, value: &str) {
    if let Ok(dir) = account::data_dir(ctx)
        && let Ok(store) = Store::open(&dir)
    {
        let _ = store.meta_set(key, value);
    }
}

/// Never creates the database to find out that nothing was noted.
fn forget(ctx: &Ctx, key: &str) -> Result<()> {
    let dir = paths::data_dir(ctx.env)?;
    if Store::exists(&dir) {
        Store::open(&dir)?.meta_delete(key)?;
    }
    Ok(())
}

/// The note of the schedule: this program, at this version. Another version may write it
/// differently, so it is installed again once.
fn schedule_note(exe: &str) -> String {
    format!("{VERSION} {exe}")
}

/// The agents' folders the schedule was told, one `NAME=folder` a line. An empty `PATH` says that
/// `setup` looked for git and had nothing to tell; none at all, that no one looked yet.
fn agents_note(agents: &[scheduler::AgentFolder]) -> String {
    let lines: Vec<String> = agents
        .iter()
        .map(|(var, dir)| format!("{var}={dir}"))
        .collect();
    lines.join("\n")
}

/// The agents' folders for a schedule written again: the ones noted when `setup` wrote it. The
/// environment of this run may be another profile's, and only `setup` changes them. It counts
/// for a schedule from before the note, or from before the one of where git is.
fn agents_again(ctx: &Ctx, store: &Store) -> Vec<scheduler::AgentFolder> {
    let Some(noted) = store.meta_get(SCHEDULE_AGENTS).ok().flatten() else {
        let git = scheduler::path_to_git(ctx.env, ctx.system.platform());
        return moved_agents(ctx.env).into_iter().chain(git).collect();
    };
    let noted = |var: &str| {
        let line = noted
            .lines()
            .find_map(|l| l.strip_prefix(var)?.strip_prefix('='));
        line.map(str::to_owned)
    };
    let agents = moved_agents(&|var| {
        if moves_an_agent(var) {
            noted(var)
        } else {
            (ctx.env)(var)
        }
    });
    let path = noted("PATH")
        .map(|path| ("PATH", path))
        .or_else(|| scheduler::path_to_git(ctx.env, ctx.system.platform()));
    agents.into_iter().chain(path).collect()
}

pub(super) fn install_schedule(ctx: &Ctx) -> std::result::Result<scheduler::Method, String> {
    let exe = hooks::exe_text(ctx).map_err(|e| e.to_string())?;
    let mut agents = moved_agents(ctx.env);
    let git = scheduler::path_to_git(ctx.env, ctx.system.platform());
    agents.push(git.unwrap_or(("PATH", String::new())));
    let method = scheduler::install(ctx.system, ctx.env, ctx.system.platform(), &exe, &agents)?;
    note(ctx, SCHEDULE, &schedule_note(&exe));
    note(ctx, SCHEDULE_AGENTS, &agents_note(&agents));
    Ok(method)
}

pub(super) fn schedule_removed(ctx: &Ctx) -> Result<()> {
    forget(ctx, SCHEDULE_AGENTS)?;
    forget(ctx, SCHEDULE)
}

/// The note of a hook: this program, then every file it was put in, the last one first. The
/// agent's folder may come from a variable that only one terminal has (`CLAUDE_CONFIG_DIR`).
fn hook_note(exe: &str, files: &[PathBuf]) -> String {
    let files = files.iter().map(|f| f.display().to_string());
    [exe.to_owned()]
        .into_iter()
        .chain(files)
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn hook_installed(ctx: &Ctx, source: Source, exe: &str, file: &Path) {
    let mut files = vec![file.to_path_buf()];
    files.extend(
        noted_hook_files(ctx, source)
            .into_iter()
            .filter(|f| f != file),
    );
    note(ctx, &hook_key(source), &hook_note(exe, &files));
}

/// The files the hook was put in, which may not be where this environment looks.
pub(super) fn noted_hook_files(ctx: &Ctx, source: Source) -> Vec<PathBuf> {
    let noted = || {
        let dir = paths::data_dir(ctx.env).ok()?;
        if !Store::exists(&dir) {
            return None;
        }
        Store::open(&dir).ok()?.meta_get(&hook_key(source)).ok()?
    };
    let noted = noted().unwrap_or_default();
    noted.lines().skip(1).map(PathBuf::from).collect()
}

pub(super) fn hook_removed(ctx: &Ctx, source: Source) -> Result<()> {
    forget(ctx, &hook_key(source))
}

/// The hook was to be removed and these files could not be edited: they are remembered under no
/// program, so the next removal finds them and nothing is put back.
pub(super) fn hook_left(ctx: &Ctx, source: Source, files: &[PathBuf]) {
    note(ctx, &hook_key(source), &hook_note("", files));
}

/// Puts back what is missing or old. Says nothing and never fails: the sync goes on either way,
/// and the next one tries again.
pub(super) fn run(ctx: &mut Ctx, store: &Store) {
    let Ok(exe) = hooks::exe_text(ctx) else {
        return;
    };
    let on = |source: &Source| {
        store
            .source_facts(*source)
            .is_ok_and(|f| f.enabled_since.is_some())
    };
    let on: Vec<Source> = Source::ALL.into_iter().filter(on).collect();
    for &source in &on {
        let Some(file) = hooks::hook_file(ctx, source) else {
            continue;
        };
        // The note names the program: another copy of it, run by hand, takes nothing over. And an
        // agent whose folder is gone was removed: the folder does not come back for a hook.
        let noted = store.meta_get(&hook_key(source)).ok().flatten();
        let here = |noted: String| {
            let mut lines = noted.lines();
            lines.next() == Some(&exe) && lines.next().map(Path::new) == Some(&file)
        };
        if noted.is_some_and(here)
            && file.parent().is_some_and(Path::is_dir)
            && matches!(
                hooks::state(ctx, source),
                State::NotInstalled | State::Outdated
            )
        {
            let _ = hooks::put(ctx, source, &exe);
        }
    }
    let Some(note) = store.meta_get(SCHEDULE).ok().flatten() else {
        return;
    };
    let ours = note.split_once(' ').is_some_and(|(_, path)| path == exe);
    let platform = ctx.system.platform();
    if on.is_empty() || !ours {
        return;
    }
    let agents = agents_again(ctx, store);
    let noted = store.meta_get(SCHEDULE_AGENTS).ok().flatten();
    let untold = agents.iter().any(|(var, _)| *var == "PATH")
        && !noted.is_some_and(|noted| noted.lines().any(|line| line.starts_with("PATH=")));
    // One the person turned off keeps the note of the other version: it is written again when it
    // is on again.
    if scheduler::installed(ctx.system, ctx.env, platform)
        && ((note == schedule_note(&exe) && !untold)
            || scheduler::turned_off(ctx.system, ctx.env, platform))
    {
        return;
    }
    if scheduler::reinstall(ctx.system, ctx.env, platform, &exe, &agents).is_ok() {
        let _ = store.meta_set(SCHEDULE_AGENTS, &agents_note(&agents));
        let _ = store.meta_set(SCHEDULE, &schedule_note(&exe));
    }
}
