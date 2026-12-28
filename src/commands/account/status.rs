//! `status`: what is local, then what the server says.
use super::super::{Ctx, Result, say};
use super::{Loaded, fetch_status, load, now, open};
use crate::cli::{messages as m, render};
use crate::contract::Source;
use crate::infra::{keys::Backend, scheduler, store::Store};
use crate::readers::{claude_code, codex, copilot, cursor};

pub(super) fn folder_of(source: Source, ctx: &Ctx) -> String {
    let folder = match source {
        Source::ClaudeCode => claude_code::Config::from_env(ctx.env).map(|c| c.projects_dir),
        Source::Codex => codex::Config::from_env(ctx.env).map(|c| c.root),
        Source::Cursor => cursor::Config::from_env(ctx.env).map(|c| c.state_db.unwrap_or(c.root)),
        Source::Copilot => copilot::Config::from_env(ctx.env).map(|c| {
            let editor = c.chat_roots.into_iter().chain(c.empty_window_roots);
            std::iter::once(c.root.clone())
                .chain(editor)
                .find(|p| p.is_dir())
                .unwrap_or(c.root)
        }),
    };
    folder.map_or_else(|| "unknown".into(), |p| p.display().to_string())
}

pub(super) fn local_status(ctx: &Ctx, store: &Store) -> Result<render::Local> {
    let (items, coverage) = store.pending_counts()?;
    let mut sources = Vec::new();
    for source in Source::ALL {
        sources.push(render::LocalSource {
            source,
            facts: store.source_facts(source)?,
            last_used: store.last_used(source)?,
            hook: super::super::hooks::view(ctx, source),
        });
    }
    Ok(render::Local {
        items,
        ahead: store.ahead_count(crate::sync::latest_sent(now()))?,
        coverage,
        rejected: store.rejected_counts()?,
        last_sent: store.sync_get("lastSentAt")?,
        last_error: store.sync_get("lastError")?,
        next_attempt: store.sync_get("nextAttemptAt")?,
        next_why: store.sync_get(crate::commands::sync::NEXT_WHY)?,
        stuck: crate::sync::stuck_summary(store.sync_get("stuckItems")?.as_deref()),
        sources,
        scheduled: scheduler::installed(ctx.system, ctx.env, ctx.system.platform()),
        git: super::super::has_git(ctx),
        folders: store
            .folder_filter()?
            .current()
            .cloned()
            .unwrap_or_default(),
    })
}

pub fn status(ctx: &mut Ctx) -> Result<i32> {
    let account = open(ctx)?;
    let local = local_status(ctx, &account.store)?;
    let connection = match load(&account)? {
        Loaded::NotConnected => return say(ctx, m::NOT_CONNECTED, 1),
        Loaded::Broken(text) => return local_only(ctx, &text, &local),
        Loaded::Ready(c) => c,
    };
    match fetch_status(&connection) {
        Ok(view) => {
            crate::commands::sync::refresh_authorization(&account.store, &view)?;
            let remote = render::Remote {
                view: &view,
                server: &connection.server.base(),
                local_fingerprint: &connection.key.fingerprint(),
                key_in_file: account.keys.backend() == Backend::File,
            };
            let screen = render::status(ctx.style, Some(&remote), &local, now());
            say(ctx, &screen, 0)?;
            crate::commands::projects::say_orca_left_out(ctx, &local.folders)
        }
        Err(text) => local_only(ctx, &text, &local),
    }
}

/// The server could not be asked: why, then what this device knows.
fn local_only(ctx: &mut Ctx, why: &str, local: &render::Local) -> Result<i32> {
    say(ctx, why, 0)?;
    let screen = render::status(ctx.style, None, local, now());
    say(ctx, &screen, 1)
}
