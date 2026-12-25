//! `enable` / `disable`: which agents are collected.
use super::super::{Ctx, Result, say};
use super::status::folder_of;
use super::{Loaded, fetch_status, load, now, open};
use crate::api::SourceState;
use crate::cli::{messages as m, render};
use crate::contract::Source;

pub fn enable(ctx: &mut Ctx, source: Source) -> Result<i32> {
    Ok(i32::from(enable_with(ctx, source, true)? != Enabled::On))
}

/// How turning an agent on ended; what went wrong is on the screen.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(in crate::commands) enum Enabled {
    On,
    /// The company does not collect this agent: its choice, nothing for the person to fix.
    NotAuthorized,
    Failed,
}

/// `hint`: say how to install the hook, and list the fields one per line. `setup` installs the
/// hook right after and lists the fields on one line.
pub(in crate::commands) fn enable_with(
    ctx: &mut Ctx,
    source: Source,
    hint: bool,
) -> Result<Enabled> {
    let failed = |ctx: &mut Ctx, text: &str| say(ctx, text, 1).map(|_| Enabled::Failed);
    let account = open(ctx)?;
    let connection = match load(&account)? {
        Loaded::NotConnected => return failed(ctx, m::NOT_CONNECTED),
        Loaded::Broken(text) => return failed(ctx, &text),
        Loaded::Ready(c) => c,
    };
    let view = match fetch_status(&connection) {
        Ok(v) => v,
        Err(text) => return failed(ctx, &text),
    };
    // Whatever the answer is, it is what the company authorizes now.
    account.store.forget_grants()?;
    crate::commands::sync::remember_authorization(&account.store, &view)?;
    let agent = render::agent_name(source);
    let Some(granted) = view
        .sources
        .iter()
        .find(|s| s.source == source && s.state == SourceState::Active)
    else {
        say(ctx, &m::not_authorized(agent), 1)?;
        return Ok(Enabled::NotAuthorized);
    };
    // Every field this reader reads must be on the company's list, the same names in the same
    // order: anything else is refused at upload (`FIELDS_NOT_AUTHORIZED`).
    let (_, fields) = source.reader();
    if !source.is_authorized_by(granted.parser_version.as_str(), &granted.fields) {
        return failed(ctx, &m::different_fields(agent));
    }
    if hint {
        writeln!(ctx.out, "Fields read from {agent} sessions:")?;
        for field in fields {
            writeln!(ctx.out, "  {field}")?;
        }
    } else {
        writeln!(ctx.out, "{}", m::fields_line(agent, source.arg(), fields))?;
    }
    // Already on: keep the date it started, or the first days would fall out of the window.
    if account.store.source_facts(source)?.enabled_since.is_none() {
        account.store.enable_source(source, now())?;
    }
    writeln!(
        ctx.out,
        "Collection on for {agent}. Reading: {}",
        folder_of(source, ctx)
    )?;
    if hint
        && super::super::hooks::supports_hooks(source)
        && super::super::hooks::state(ctx, source) != crate::hooks::State::Installed
    {
        writeln!(ctx.out, "{}", m::hook_hint(agent, source.arg()))?;
    }
    Ok(Enabled::On)
}

pub fn disable(ctx: &mut Ctx, source: Source) -> Result<i32> {
    let mut account = open(ctx)?;
    // Logged out, an agent still on can be turned off: the next login would read it.
    if !account.store.is_connected()? && !account.store.source_enabled(source)? {
        return say(ctx, m::NOT_CONNECTED, 1);
    }
    account.store.pause_source(source)?;
    account.store.forget_grants()?;
    say(ctx, m::DISABLED, 0)
}
