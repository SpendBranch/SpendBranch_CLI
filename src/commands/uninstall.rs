//! `uninstall`: everything `setup` and the install script put on this computer, removed, one
//! step per line like `setup`. Each step runs even when one before it failed; the last line says
//! whether something is left.
use super::account::{self, Disconnected, Revoked};
use super::hooks::{self, Removal};
use super::{Ctx, Mark, Result, confirm, repair, spinning};
use crate::cli::{messages as m, render, screen};
use crate::infra::{
    agent_files, paths, scheduler,
    system::Platform,
    uninstall::{self as files, DataDir},
};
use crate::sources::Source;
use crate::uninstall as rules;

/// One step: how it ended and its line of detail.
type Step = fn(&mut Ctx) -> Result<(Mark, String)>;

pub(super) fn run(ctx: &mut Ctx, yes: bool) -> Result<i32> {
    if !yes && !ctx.interactive {
        writeln!(ctx.out, "{}", m::UNINSTALL_NEEDS_YES)?;
        return Ok(2);
    }
    writeln!(ctx.out, "{}\n", screen::title(ctx.style, m::UNINSTALL_WHAT))?;
    if !yes {
        if !confirm(ctx, m::UNINSTALL_ASK)? {
            writeln!(ctx.out, "{}", m::UNINSTALL_CANCELLED)?;
            return Ok(1);
        }
        writeln!(ctx.out)?;
    }
    let steps: [(&str, Step); 6] = [
        ("Disconnect", disconnect),
        ("Hooks", hooks),
        ("Schedule", schedule),
        (path_label(ctx), path_lines),
        ("Data", data),
        ("Program", program),
    ];
    let (mut left, mut hooks_left) = (false, false);
    for (i, (label, run)) in steps.into_iter().enumerate() {
        let (mark, detail) = match label {
            // A hook that stayed would call a program that is gone, in every session. The next
            // `uninstall` needs the command to be found, and the note of where the hook is.
            "PATH" | "Path" | "Data" | "Program" if hooks_left => {
                (Mark::Warn, m::UNINSTALL_KEPT.into())
            }
            _ => run(ctx).unwrap_or_else(|e| (Mark::Bad, e.to_string())),
        };
        left |= mark != Mark::Ok;
        hooks_left |= label == "Hooks" && mark == Mark::Bad;
        let st = ctx.style;
        writeln!(
            ctx.out,
            "{}",
            screen::step(st, &mark.glyph(st), label, &detail)
        )?;
        if i + 1 < steps.len()
            && let Some(joint) = screen::joint(st)
        {
            writeln!(ctx.out, "{joint}")?;
        }
    }
    writeln!(ctx.out)?;
    if hooks_left {
        writeln!(ctx.out, "{}", m::UNINSTALL_FIX_HOOK)?;
        Ok(1)
    } else if left {
        writeln!(ctx.out, "{}", m::UNINSTALL_PARTIAL)?;
        Ok(1)
    } else {
        writeln!(ctx.out, "{}", m::UNINSTALL_DONE)?;
        Ok(0)
    }
}

fn path_label(ctx: &Ctx) -> &'static str {
    if ctx.system.platform() == Platform::Windows {
        "Path"
    } else {
        "PATH"
    }
}

/// A path for the screen: `~` for the home folder.
pub(super) fn shown(ctx: &Ctx, path: &str) -> String {
    let home = if ctx.system.platform() == Platform::Windows {
        (ctx.env)("USERPROFILE")
    } else {
        (ctx.env)("HOME")
    };
    rules::tilde(path, home.as_deref())
}

/// Revokes the device when it is connected, a spinner turning while the server answers. Never
/// creates the data folder to find out.
fn disconnect(ctx: &mut Ctx) -> Result<(Mark, String)> {
    let exists = paths::data_dir(ctx.env).is_ok_and(|dir| files::exists(&dir));
    if !exists {
        return Ok((Mark::Ok, m::UNINSTALL_NOT_CONNECTED.into()));
    }
    let done = account::disconnect(ctx, &mut |ctx, request| {
        spinning(ctx, "Disconnect", m::UNINSTALL_REVOKING, request)
    })?;
    let (Disconnected::Done { kept, .. } | Disconnected::NotConnected { kept }) = &done;
    if let Some(why) = kept.first() {
        let left = why == m::KEY_LEFT_IN_KEYCHAIN;
        let said = m::uninstall_key_kept(if left { m::KEY_LEFT_FOR_GOOD } else { why });
        let known = matches!(
            done,
            Disconnected::NotConnected { .. }
                | Disconnected::Done {
                    revoked: Revoked::Yes | Revoked::Already,
                    ..
                }
        );
        return Ok((
            Mark::Warn,
            if known {
                said
            } else {
                format!("{said}; {}", m::UNINSTALL_NOT_REVOKED)
            },
        ));
    }
    let Disconnected::Done { revoked, .. } = done else {
        return Ok((Mark::Ok, m::UNINSTALL_NOT_CONNECTED.into()));
    };
    Ok(match revoked {
        Revoked::Yes => (Mark::Ok, m::UNINSTALL_REVOKED.into()),
        Revoked::Already => (Mark::Ok, m::UNINSTALL_ALREADY_REVOKED.into()),
        Revoked::No | Revoked::NotTried(_) => (Mark::Warn, m::UNINSTALL_NOT_REVOKED.into()),
    })
}

fn hooks(ctx: &mut Ctx) -> Result<(Mark, String)> {
    let (mut removed, mut failed, mut copies) = (Vec::new(), Vec::new(), Vec::new());
    for source in [Source::ClaudeCode, Source::Codex] {
        let agent = render::agent_name(source);
        let files = hooks::hook_files(ctx, source);
        match hooks::remove(source, &files) {
            Removal::Removed(_) => removed.push(agent),
            Removal::Absent => {}
            // Its backup stays: beside a file that could not be edited, it may be of use.
            Removal::Failed(why) => {
                repair::hook_left(ctx, source, &files);
                failed.push(why);
                continue;
            }
        }
        for file in &files {
            if let Err(e) = agent_files::remove_backup(file) {
                let copy = agent_files::backup_of(file);
                copies.push(m::uninstall_failed(&shown(ctx, &copy), &e.to_string()));
            }
        }
    }
    let gone = (!removed.is_empty()).then(|| m::uninstall_hooks_removed(&removed.join(" · ")));
    let mark = match (failed.is_empty(), copies.is_empty()) {
        (false, _) => Mark::Bad,
        // Only a copy stayed: nothing will start the program.
        (true, false) => Mark::Warn,
        (true, true) => return Ok((Mark::Ok, gone.unwrap_or(m::UNINSTALL_NO_HOOKS.into()))),
    };
    failed.extend(copies);
    failed.extend(gone);
    Ok((mark, failed.join("; ")))
}

fn schedule(ctx: &mut Ctx) -> Result<(Mark, String)> {
    Ok(
        match scheduler::remove(ctx.system, ctx.env, ctx.system.platform()) {
            Ok(true) => (Mark::Ok, m::UNINSTALL_SCHEDULE_REMOVED.into()),
            Ok(false) => (Mark::Ok, m::UNINSTALL_NO_SCHEDULE.into()),
            Err(why) => (Mark::Bad, m::scheduler_not_removed(&why)),
        },
    )
}

/// The PATH the install script set: the marked lines in the shell files, or on Windows the
/// program's folder in the user Path (only a folder named `spendbranch`).
fn path_lines(ctx: &mut Ctx) -> Result<(Mark, String)> {
    if ctx.system.platform() != Platform::Windows {
        let (mut changed, mut failed) = (Vec::new(), Vec::new());
        for file in files::shell_files(ctx.env) {
            let name = shown(ctx, &file.display().to_string());
            match files::strip_path_lines(&file) {
                Ok(true) => changed.push(name),
                Ok(false) => {}
                Err(e) => failed.push(m::uninstall_failed(&name, &e.to_string())),
            }
        }
        let gone = (!changed.is_empty()).then(|| m::uninstall_path_files(&changed.join(", ")));
        return Ok(if !failed.is_empty() {
            failed.extend(gone);
            (Mark::Bad, failed.join("; "))
        } else {
            (Mark::Ok, gone.unwrap_or(m::UNINSTALL_NOTHING.into()))
        });
    }
    let Some(dir) = ctx.system.exe().ok().and_then(|exe| {
        exe.to_str()
            .and_then(rules::windows_folder_of)
            .map(str::to_owned)
    }) else {
        return Ok((Mark::Ok, m::UNINSTALL_NOTHING.into()));
    };
    let script = rules::powershell_encoded(&rules::windows_path_script(&dir));
    let args = ["-NoProfile", "-NonInteractive", "-EncodedCommand", &script];
    Ok(match ctx.system.run("powershell", &args, None) {
        Ok(ran) if ran.code == 0 && ran.stdout.trim() == "removed" => {
            (Mark::Ok, m::uninstall_path_entry(&shown(ctx, &dir)))
        }
        Ok(ran) if ran.code == 0 => (Mark::Ok, m::UNINSTALL_NOTHING.into()),
        Ok(ran) => {
            let why = format!("{} {}", ran.stderr.trim(), ran.stdout.trim());
            (
                Mark::Bad,
                m::uninstall_failed(&shown(ctx, &dir), why.trim()),
            )
        }
        Err(e) => (
            Mark::Bad,
            m::uninstall_failed(&shown(ctx, &dir), &e.to_string()),
        ),
    })
}

fn data(ctx: &mut Ctx) -> Result<(Mark, String)> {
    let dir = match paths::data_dir(ctx.env) {
        Ok(dir) => dir,
        Err(e) => return Ok((Mark::Bad, e.to_string())),
    };
    let name = shown(ctx, &dir.display().to_string());
    Ok(match files::remove_data_dir(&dir) {
        Ok(DataDir::Removed) => (Mark::Ok, m::uninstall_deleted(&name)),
        Ok(DataDir::Absent) => (Mark::Ok, m::UNINSTALL_NOTHING.into()),
        Ok(DataDir::NotOurs) => (Mark::Warn, m::uninstall_data_not_ours(&name)),
        Err(e) => (Mark::Bad, m::uninstall_failed(&name, &e.to_string())),
    })
}

/// Last, so every step before it could still run from this file.
fn program(ctx: &mut Ctx) -> Result<(Mark, String)> {
    let exe = match ctx.system.exe() {
        Ok(exe) => exe,
        Err(e) => return Ok((Mark::Bad, e.to_string())),
    };
    let path = exe.display().to_string();
    if rules::installed_by_homebrew(&path) {
        return Ok((Mark::Warn, m::UNINSTALL_HOMEBREW.into()));
    }
    let name = shown(ctx, &path);
    Ok(match ctx.system.remove_program(&exe) {
        Ok(()) => (Mark::Ok, m::uninstall_deleted(&name)),
        Err(e) => (Mark::Bad, m::uninstall_failed(&name, &e.to_string())),
    })
}
