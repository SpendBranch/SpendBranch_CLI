//! The sending half of `sync`: batches, answers, retries and what each answer does to the buffer.
mod batch;
mod refusal;
mod retry;

use super::super::account::{Connection, now, status_of};
use super::super::{Ctx, Result, say};
use super::authorization::{Answer, Known, heard};
use super::report::summary;
use super::{INGEST, MAX_PASSES, Tally, ms};
use crate::api::{ApiFailure, IngestResults};
use crate::cli::{VERSION, messages as m};
use crate::contract::{Iso, Source};
use crate::infra::{
    http::{Client, Signer},
    store::{Change, Queued, Store},
};
use crate::sync::{self as rules, Unpacked};
use batch::{Sent, next_batch, queued};
use refusal::{Flow, HELD, REFUSED, STRIKES, STUCK, refused, server_failing};
use retry::{Final, NEXT_ASKED, deferred, stop, with_retries};
use std::collections::BTreeMap;

pub(super) use batch::preview;
pub(in crate::commands) use retry::NEXT_WHY;
pub(super) use retry::{end_own_wait, waiting_until};

/// What the company authorizes now: which sources are on, and from when each one counts.
struct Granted {
    window: BTreeMap<&'static str, Iso>,
    active: Vec<&'static str>,
    /// Asked in this run. A reused answer never removes anything: what it would remove is
    /// asked again first.
    fresh: bool,
    /// The coverage stays for the next run: the server takes none of it now.
    hold_coverage: bool,
}

/// Nothing outside it leaves the machine; what a source not granted holds stays in the buffer.
/// An authorization for something else than this build reads grants nothing.
fn granted(store: &Store, answer: &Answer, fresh: bool, tally: &mut Tally) -> Result<Granted> {
    let mut granted = Granted {
        window: BTreeMap::new(),
        active: Vec::new(),
        fresh,
        hold_coverage: false,
    };
    tally.held.clear();
    tally.outdated.clear();
    for source in Source::ALL {
        let outdated = answer.outdated(source);
        if let Some(window) = answer.active.get(source.name()).filter(|_| !outdated) {
            granted.active.push(source.name());
            if let Some(w) = window {
                granted.window.insert(source.name(), *w);
            }
            continue;
        }
        let waiting = store.queued_count(source.name())?;
        if waiting == 0 {
            continue;
        }
        if outdated {
            tally.outdated.insert(source.name());
        } else {
            tally.held.insert(source.name(), waiting);
        }
    }
    Ok(granted)
}

/// Asks the server what the company authorizes, and keeps the answer for the next runs.
/// `Err` is the exit code of a run that ends here.
fn ask(
    ctx: &mut Ctx,
    store: &Store,
    c: &Connection,
    tally: &mut Tally,
) -> Result<std::result::Result<Granted, Option<i32>>> {
    let view = match with_retries(
        ctx,
        store,
        "",
        "asking what the company authorizes",
        &|| status_of(c),
        &mut |_| Ok(false),
        &|store| same_device(store, c),
    )? {
        Ok(v) => v,
        Err(Final::Deferred) => return Ok(Err(Some(1))),
        Err(Final::Changed) => return Ok(Err(say(ctx, m::NOT_CONNECTED, 1).map(Some)?)),
        Err(Final::Failure(f) | Final::Narrow(f)) => return Ok(Err(stop(ctx, store, &f)?)),
    };
    let answer = heard(store, c, &view)?;
    Ok(Ok(granted(store, &answer, true, tally)?))
}

/// Applies the server's answer to the buffer and to the numbers of the run, in one transaction.
fn record(
    store: &mut Store,
    tally: &mut Tally,
    sent: Sent,
    applied: &rules::Applied,
) -> Result<()> {
    let requeue: Vec<Queued> = sent
        .items
        .iter()
        .filter(|i| applied.requeue.contains(&i.id))
        .map(queued)
        .collect();
    store.apply(&Change {
        remove_items: applied.delete.clone(),
        requeue,
        remove_coverage: sent.coverage.clone(),
        rejected: applied
            .rejected
            .iter()
            .map(|(c, n)| (c.clone(), *n))
            .collect(),
        discard_sessions: applied.sessions_owned.clone(),
    })?;
    for (code, n) in &applied.rejected {
        tally.add(code, *n);
    }
    tally.accepted += applied.accepted;
    tally.sent_any = true;
    store.sync_delete(&[
        "failures",
        "nextAttemptAt",
        NEXT_WHY,
        NEXT_ASKED,
        "lastError",
        STRIKES,
        REFUSED,
        HELD,
    ])?;
    let stuck = store.sync_get(STUCK)?;
    if stuck.is_some() {
        match rules::stuck_remove(stuck.as_deref(), sent.items.iter().map(rules::item_key)) {
            Some(left) => store.sync_set(STUCK, &left)?,
            None => store.sync_delete(&[STUCK])?,
        }
    }
    store.sync_set("lastSentAt", &now().to_string())?;
    Ok(())
}

/// What one upload run holds on to while it goes batch by batch.
struct Run<'a> {
    granted: Granted,
    connection: &'a Connection,
    installation: uuid::Uuid,
    signer: Signer<'a>,
    client: Client,
    /// Rows put back during this run are past this and wait for the next one.
    end: i64,
    /// What was waiting when the run started (observations and coverage reports): the bar
    /// that fills while batches go counts against it.
    total: u64,
}

/// How a batch went.
enum Pass {
    Next,
    Done(Option<i32>),
}

pub(super) fn upload(
    ctx: &mut Ctx,
    store: &mut Store,
    c: &Connection,
    tally: &mut Tally,
    known: Known,
) -> Result<Option<i32>> {
    if deferred(ctx, store)? {
        return Ok(Some(0));
    }
    let latest = rules::latest_sent(now());
    let dropped = store.drop_ahead(latest, ms(), rules::AHEAD_KEEP_MS)?;
    tally.ahead = store.ahead_count(latest)?;
    if dropped > 0 {
        tally.add("INVALID_LOCAL", dropped);
    }
    let (waiting, coverage) = store.pending_counts()?;
    if waiting + coverage == 0 {
        store.sync_delete(&[STUCK, STRIKES])?;
        return Ok(None);
    }
    let Some(installation) = uuid::Uuid::parse_str(&store.installation_id()?)
        .ok()
        .filter(|id| rules::installation_ok(*id))
    else {
        return say(ctx, m::BAD_INSTALLATION_ID, 1).map(Some);
    };
    // What the company authorized now, and from when: known since before reading, or asked.
    let granted = match known.answer.zip(known.asked) {
        Some((answer, fresh)) => granted(store, &answer, fresh, tally)?,
        None => match ask(ctx, store, c, tally)? {
            Ok(g) => g,
            Err(code) => return Ok(code),
        },
    };
    let mut run = Run {
        granted: Granted {
            hold_coverage: store.sync_get(HELD)?.is_some(),
            ..granted
        },
        connection: c,
        installation,
        signer: Signer {
            device: &c.device,
            key: &c.key,
        },
        client: Client::new(c.server.clone(), VERSION),
        end: store.queue_end()?,
        total: (waiting + coverage).saturating_sub(tally.ahead),
    };
    let mut max_items = crate::contract::MAX_BATCH_OBSERVATIONS;
    // Every pass removes or sends something, so this is never reached; it is a stop for a
    // process that holds the lock if that ever stops being true.
    for _ in 0..MAX_PASSES {
        match pass(ctx, store, tally, &mut run, &mut max_items)? {
            Pass::Next => {}
            Pass::Done(code) => {
                if code.is_none() {
                    // Nothing is left to go before the coverage.
                    store.sync_delete(&[HELD])?;
                }
                return Ok(code);
            }
        }
    }
    Ok(None)
}

/// One batch: pack it, send it, and apply what the server said.
fn pass(
    ctx: &mut Ctx,
    store: &mut Store,
    tally: &mut Tally,
    run: &mut Run,
    max_items: &mut usize,
) -> Result<Pass> {
    if !same_device(store, run.connection)? {
        return Ok(Pass::Done(say(ctx, m::NOT_CONNECTED, 1).map(Some)?));
    }
    let strikes = store
        .sync_get(STRIKES)?
        .and_then(|t| rules::Strikes::parse(&t));
    let next = next_batch(
        store,
        &run.granted,
        run.installation,
        run.end,
        *max_items,
        strikes,
        tally,
    )?;
    if next.stale {
        return refresh(ctx, store, tally, run);
    }
    let packed = match next.packed {
        Ok(packed) => packed,
        // Not the fault of any observation: the run stops and the buffer stays.
        Err(Unpacked::Invalid) => {
            return Ok(Pass::Done(say(ctx, m::BAD_INSTALLATION_ID, 1).map(Some)?));
        }
        // What was behind the removed rows is next; with nothing removed, nothing is left.
        Err(_) => {
            return Ok(if next.removed {
                Pass::Next
            } else {
                Pass::Done(None)
            });
        }
    };
    let sent = || Sent {
        items: &next.items[..packed.items],
        coverage: next.reports[..packed.coverage]
            .iter()
            .map(|(id, _)| *id)
            .collect(),
    };
    let head = next.items.first().map(|i| i.id);
    tally.batches += 1;
    let what = match tally.batches {
        1 => "sending".to_owned(),
        n => format!("batch {n} · {} accepted", tally.accepted),
    };
    let (left, coverage_left) = store.pending_counts()?;
    let bar = crate::cli::screen::bar(
        ctx.style,
        (run.total + tally.ahead).saturating_sub(left + coverage_left),
        run.total,
        12,
    );
    let answer = with_retries(
        ctx,
        store,
        &bar,
        &what,
        &|| {
            run.client
                .post_json_gzip::<IngestResults>(INGEST, &packed.json, Some(&run.signer))
        },
        &mut |_| {
            // Coverage with no observation behind it holds nothing back: it only waits.
            let Some(head) = head else { return Ok(false) };
            let previous = store
                .sync_get(STRIKES)?
                .and_then(|t| rules::Strikes::parse(&t));
            let now = rules::Strikes::add(previous, head, packed.items);
            store.sync_set(STRIKES, &now.text())?;
            Ok(now.count >= rules::SERVER_ERRORS_TO_NARROW)
        },
        &|store| same_batch(store, run.connection, &sent()),
    )?;
    let raw = match answer {
        Ok(raw) => raw,
        Err(Final::Deferred) => return Ok(Pass::Done(Some(1))),
        Err(Final::Narrow(f)) => {
            let pass = server_failing(store, tally, run, &f, sent())?;
            return Ok(match waiting_until(store)? {
                Some(_) => Pass::Done(Some(1)),
                None => pass,
            });
        }
        Err(Final::Changed) => return Ok(Pass::Next),
        Err(Final::Failure(f)) => {
            return Ok(
                match refused(ctx, store, tally, run, &f, sent(), max_items)? {
                    Flow::Again => Pass::Next,
                    Flow::Stop(code) => Pass::Done(code),
                },
            );
        }
    };
    let Some(outcomes) = raw.checked(packed.items) else {
        // Not the answer the contract promises: the buffer stays, nothing is guessed.
        return Ok(Pass::Done(stop(
            ctx,
            store,
            &ApiFailure::bad_response(200),
        )?));
    };
    let mut applied = rules::apply_results(sent().items, &outcomes, ms());
    let out_of_date = rules::grant_refused(&outcomes);
    if out_of_date {
        store.forget_grants()?;
        if !run.granted.fresh {
            rules::spare_grant_refusals(sent().items, &outcomes, &mut applied);
        }
    }
    record(store, tally, sent(), &applied)?;
    // Whatever was cut down to get this batch through (the coverage alone, a half after a
    // refusal) was about this batch: the next one starts full again.
    *max_items = crate::contract::MAX_BATCH_OBSERVATIONS;
    if !applied.sessions_owned.is_empty() {
        // A session that is not this member's: its buffer is gone, and the run stops here.
        summary(ctx, tally)?;
        return Ok(Pass::Done(say(ctx, m::SESSION_OWNED_STOP, 1).map(Some)?));
    }
    if out_of_date && !run.granted.fresh {
        return refresh(ctx, store, tally, run);
    }
    Ok(Pass::Next)
}

/// Whether this device is still the one connected: another process may have logged out.
pub(super) fn same_device(store: &Store, c: &Connection) -> Result<bool> {
    Ok(store.meta_get("device_id")?.as_deref() == Some(c.device.as_str()))
}

/// Whether the batch may still go: this device is the one connected, and nothing of it was taken
/// out of the buffer (an agent turned off, a folder left out).
fn same_batch(store: &Store, c: &Connection, sent: &Sent) -> Result<bool> {
    let ids: Vec<i64> = sent.items.iter().map(|i| i.id).collect();
    Ok(same_device(store, c)? && store.holds(&ids, &sent.coverage)?)
}

/// The reused answer is out of date: ask the server, and go on with what it says.
fn refresh(ctx: &mut Ctx, store: &Store, tally: &mut Tally, run: &mut Run) -> Result<Pass> {
    Ok(match ask(ctx, store, run.connection, tally)? {
        Ok(granted) => {
            run.granted = Granted {
                hold_coverage: run.granted.hold_coverage,
                ..granted
            };
            Pass::Next
        }
        Err(code) => Pass::Done(code),
    })
}
