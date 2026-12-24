//! The reading half of `sync`: the sources that are on, into the buffer.
use super::super::account::now;
use super::super::{Ctx, Result};
use super::super::{redraw, wipe};
use super::authorization::Answer;
use super::{BOTH, Import, Read, Tally};
use crate::cli::{messages as m, render};
use crate::contract::{Iso, Source};
use crate::infra::store::{Commit, SpoolLimits, Store};
use crate::readers::{claude_code, codex, copilot, cursor};
use crate::sync::{self as rules};

/// `authorized` is what is known of the authorization: a source it is outdated for is not read,
/// so nothing of it moves until the company renews.
pub(super) fn collect(
    ctx: &mut Ctx,
    store: &mut Store,
    tally: &mut Tally,
    authorized: Option<&Answer>,
) -> Result<()> {
    let at = now();
    let mut any_on = false;
    // On a terminal, which agent is being read (reading cannot leave this thread to spin).
    let mut shown = 0;
    for source in BOTH {
        let facts = store.source_facts(source)?;
        if facts.enabled_since.is_none() {
            continue;
        }
        any_on = true;
        if authorized.is_some_and(|a| a.outdated(source)) {
            let agent = render::agent_name(source);
            writeln!(ctx.out, "{}", m::different_fields(agent))?;
            tally.read.push((source, Read::Outdated));
            continue;
        }
        if ctx.style.tty {
            let line = crate::cli::screen::spinner(
                ctx.style,
                0,
                "Read",
                &format!("{}…", render::agent_name(source)),
            );
            redraw(ctx.out, &line, &mut shown)?;
        }
        let outcome = {
            let state = store.reader_state(source)?;
            match source {
                Source::ClaudeCode => claude_code::Config::from_env(ctx.env)
                    .map(|c| claude_code::read(&c, &state, at)),
                Source::Codex => {
                    codex::Config::from_env(ctx.env).map(|c| codex::read(&c, &state, at))
                }
                Source::Cursor => cursor::Config::from_env(ctx.env).map(|c| {
                    let (db, db_err) = match c.state_db.as_deref() {
                        Some(p) if !cursor::db_cursor_unchanged(&c, &state) => {
                            match crate::infra::cursor_db::try_read_state_db(p) {
                                Ok(data) => (data, false),
                                Err(_) => (Default::default(), true),
                            }
                        }
                        _ => (Default::default(), false),
                    };
                    cursor::read_all_checked(&c, &state, at, &db.bubbles, &db.composers, db_err)
                }),
                Source::Copilot => {
                    copilot::Config::from_env(ctx.env).map(|c| copilot::read(&c, &state, at))
                }
            }
        };
        let Some(outcome) = outcome else {
            tally.read.push((source, Read::NoFolder));
            continue;
        };
        match store.commit_read(&outcome, SpoolLimits::default())? {
            // Turned off, or the folder filter changed, while it was being read: nothing was
            // kept, and what is still to be collected is read again.
            Commit::Dropped => {}
            Commit::Stored => {
                let n = outcome.observations.len() as u64;
                tally.collected += n;
                tally.read.push((source, Read::New(n)));
                if !outcome.unsupported_files.is_empty() {
                    let files = outcome.unsupported_files.len() as u64;
                    tally.unread.push((source, files));
                }
            }
            Commit::Full => {
                tally.read.push((source, Read::Full));
                // Nothing was saved, so the same data is read again once there is room. The
                // time it covers is a gap, not zero spending.
                let last = facts.last_read_at.as_deref().and_then(Iso::parse);
                let gap = rules::full_gap(source, last, at);
                store.add_pending_coverage(&[gap])?;
                writeln!(
                    ctx.out,
                    "{}: the local buffer is full; reading resumes when it has room.",
                    render::agent_name(source)
                )?;
            }
        }
    }
    wipe(ctx.out, &mut shown)?;
    if let Some(import) = tally.import.clone() {
        return imported(ctx, store, tally, authorized, &import, at);
    }
    if !any_on {
        writeln!(ctx.out, "{}", m::NO_SOURCE_ON)?;
    }
    Ok(())
}

/// `--path`: the one file, under the same rules as the agent's folder (turned on, authorized,
/// folder filter, pause, window). It moves no cursor: the folder goes on where it was.
fn imported(
    ctx: &mut Ctx,
    store: &mut Store,
    tally: &mut Tally,
    authorized: Option<&Answer>,
    import: &Import,
    at: Iso,
) -> Result<()> {
    let source = import.source;
    let shown = import.path.display().to_string();
    if store.source_facts(source)?.enabled_since.is_none() {
        writeln!(
            ctx.out,
            "{}",
            m::import_off(render::agent_name(source), source.arg())
        )?;
        return Ok(());
    }
    if authorized.is_some_and(|a| a.outdated(source)) {
        return Ok(());
    }
    let outcome = {
        let state = store.reader_state(source)?;
        match source {
            Source::ClaudeCode => claude_code::Config::from_env(ctx.env)
                .and_then(|c| claude_code::read_one(&c, &state, &import.path, at)),
            _ => codex::Config::from_env(ctx.env)
                .and_then(|c| codex::read_one(&c, &state, &import.path, at)),
        }
    };
    let Some(outcome) = outcome else {
        writeln!(ctx.out, "{}", m::import_unreadable(&shown))?;
        return Ok(());
    };
    match store.commit_read(&outcome, SpoolLimits::default())? {
        Commit::Dropped => {}
        Commit::Stored => {
            let n = outcome.observations.len() as u64;
            tally.collected += n;
            writeln!(ctx.out, "{}", m::imported(&shown, n))?;
        }
        Commit::Full => writeln!(
            ctx.out,
            "{}: the local buffer is full; nothing was imported.",
            render::agent_name(source)
        )?,
    }
    Ok(())
}
