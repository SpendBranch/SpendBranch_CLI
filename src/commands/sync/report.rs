//! What `sync` says about the run.
use super::super::{Ctx, Mark, Result};
use super::{BOTH, Read, Tally};
use crate::cli::{messages as m, render};
use crate::contract::Source;
use crate::infra::store::Store;

/// `Dropped N item(s) so far`, said on the first drop and then every 50th. Each drop is one
/// item: a refused batch is narrowed down until the item at fault is alone.
pub(super) fn dropped_item(ctx: &mut Ctx, store: &Store) -> Result<()> {
    let n = store
        .sync_get("droppedItems")?
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0)
        + 1;
    store.sync_set("droppedItems", &n.to_string())?;
    if m::report_drop(n) {
        writeln!(
            ctx.out,
            "Dropped {n} item(s) so far: the server said they were out of contract."
        )?;
    }
    Ok(())
}

pub(super) fn summary(ctx: &mut Ctx, tally: &Tally) -> Result<()> {
    for line in not_read(tally).into_iter().chain(warnings(tally)) {
        writeln!(ctx.out, "{line}")?;
    }
    let line = if tally.accepted > 0 {
        format!("Uploaded {} usage events.", tally.accepted)
    } else if tally.sent_any {
        "No events accepted.".to_owned()
    } else {
        "Nothing new to upload.".to_owned()
    };
    writeln!(ctx.out, "{line}")?;
    Ok(())
}

/// The files this run could not read, by agent.
pub(super) fn not_read(tally: &Tally) -> Vec<String> {
    tally
        .unread
        .iter()
        .map(|(source, n)| m::files_not_read(render::agent_name(*source), *n))
        .collect()
}

/// What did not go: refused, held back for want of authorization, or stuck on the server.
fn warnings(tally: &Tally) -> Vec<String> {
    let mut out = Vec::new();
    for (code, n) in &tally.rejected {
        if *n > 0 {
            out.push(m::rejected_line(code, *n));
        }
    }
    for (name, n) in &tally.held {
        let source = match *name {
            "codex" => Source::Codex,
            "cursor" => Source::Cursor,
            "copilot" => Source::Copilot,
            _ => Source::ClaudeCode,
        };
        let agent = render::agent_name(source);
        out.push(format!(
            "{n} {agent} items stay in the buffer: the company has not authorized {agent} collection."
        ));
    }
    for source in BOTH {
        // Said while reading, unless the answer that holds it came after that.
        if tally.outdated.contains(source.name()) && !tally.read.contains(&(source, Read::Outdated))
        {
            out.push(m::different_fields(render::agent_name(source)));
        }
    }
    if tally.stuck > 0 {
        out.push(m::stuck_line(tally.stuck));
    }
    out
}

/// The reading step on a terminal: "Claude Code 120 new · Codex off".
pub(super) fn read_step(tally: &Tally) -> (Mark, String) {
    if tally.read.is_empty() {
        return (Mark::Warn, "no agent is on".into());
    }
    let mut mark = Mark::Ok;
    let parts: Vec<String> = BOTH
        .iter()
        .filter_map(|&source| {
            let name = render::agent_name(source);
            match tally.read.iter().find(|(s, _)| *s == source).map(|r| r.1) {
                Some(Read::New(n)) => {
                    match tally.unread.iter().find(|(s, _)| *s == source).map(|u| u.1) {
                        None => Some(format!("{name} {n} new")),
                        Some(files) => {
                            mark = Mark::Warn;
                            let s = if files == 1 { "" } else { "s" };
                            Some(format!("{name} {n} new, {files} file{s} not read"))
                        }
                    }
                }
                Some(Read::Full) => {
                    mark = Mark::Warn;
                    Some(format!("{name} buffer full"))
                }
                Some(Read::NoFolder) => {
                    mark = Mark::Warn;
                    Some(format!("{name} not found"))
                }
                Some(Read::Outdated) => {
                    mark = Mark::Warn;
                    Some(format!("{name} not authorized"))
                }
                None if matches!(source, Source::Cursor | Source::Copilot) => None,
                None => Some(format!("{name} off")),
            }
        })
        .collect();
    (mark, parts.join(" · "))
}

/// The upload step on a terminal: how it ended, its line, and the warnings to nest under it.
/// `code` is that of a run that ended early (`Some(0)`: deferred to later).
pub(super) fn upload_step(tally: &Tally, code: Option<i32>) -> (Mark, String, Vec<String>) {
    match code {
        Some(0) => return (Mark::Warn, "deferred".into(), Vec::new()),
        Some(_) => return (Mark::Bad, "stopped".into(), Vec::new()),
        None => {}
    }
    let warnings = warnings(tally);
    let (mark, detail) = match tally.accepted {
        1 => (Mark::Ok, "1 event accepted".to_owned()),
        n if n > 0 => (Mark::Ok, format!("{n} events accepted")),
        _ if tally.sent_any => (Mark::Warn, "no events accepted".to_owned()),
        _ if !warnings.is_empty() => (Mark::Warn, "nothing sent".to_owned()),
        _ => (Mark::Ok, "nothing new".to_owned()),
    };
    let mark = if warnings.is_empty() {
        mark
    } else {
        Mark::Warn
    };
    (mark, detail, warnings)
}
