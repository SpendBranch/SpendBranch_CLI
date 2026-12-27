//! The sending half of `sync`: batches, answers, retries and what each answer does to the buffer.
use super::super::account::{Connection, now, status_of};
use super::super::{Ctx, Result, pause, say, spinning_with};
use super::authorization::{Answer, Known, heard, saved};
use super::report::{dropped_item, summary};
use super::{INGEST, MAX_PASSES, Tally, ms, random};
use crate::api::{ApiFailure, IngestResults};
use crate::cli::{VERSION, messages as m};
use crate::contract::{CoverageReport, Iso, Source};
use crate::infra::{
    http::{Client, Signer},
    store::{Change, LAST_GRANTS, Queued, Store},
};
use crate::sync::{self as rules, Failed, Narrow, TRIES_PER_RUN, Unpacked};
use std::{collections::BTreeMap, time::Duration};

/// A call to the server, tried again while the trouble looks passing. `Err(Final)` is what is
/// left when it is not.
enum Final {
    /// Not passing: the caller decides (`401`, `400`, `413`...).
    Failure(ApiFailure),
    /// Passing, but not this run: `nextAttemptAt` is saved and the message is on the screen.
    Deferred,
    /// The server keeps failing (5xx) on this batch: it is narrowed instead of waited for.
    Narrow(ApiFailure),
    /// What was to be sent changed during a wait: it is not sent again.
    Changed,
}

/// `strike` is told of each server error (5xx) and says whether the batch should be narrowed
/// now instead of waited for. On a terminal a spinner turns while the call goes (`what`), and
/// counts down a wait before the next try. `bar` (empty for none) goes before `what`. After a
/// wait, `still` says whether the same call may be made again.
fn with_retries<T: Send>(
    ctx: &mut Ctx,
    store: &Store,
    bar: &str,
    what: &str,
    call: &(dyn Fn() -> std::result::Result<T, ApiFailure> + Sync),
    strike: &mut dyn FnMut(&ApiFailure) -> Result<bool>,
    still: &dyn Fn(&Store) -> Result<bool>,
) -> Result<std::result::Result<T, Final>> {
    let mut tries = 0;
    loop {
        match spinning_with(ctx, "Upload", bar, what, call)? {
            Ok(value) => {
                // The server answered: whatever failed before is over, and the backoff starts again.
                if store.sync_get("failures")?.is_some() {
                    store.sync_delete(&["failures"])?;
                }
                return Ok(Ok(value));
            }
            Err(f) if rules::classify(&f) == Failed::Transient => {
                tries += 1;
                let failures = store
                    .sync_get("failures")?
                    .and_then(|v| v.parse::<u32>().ok())
                    .unwrap_or(0)
                    .saturating_add(1);
                store.sync_set("failures", &failures.to_string())?;
                if f.status >= 500 && strike(&f)? {
                    // A smaller batch needs no backoff, but the pause the server asked for holds.
                    let asked = Duration::from_secs(f.retry_after_secs.unwrap_or(0));
                    if asked > rules::MAX_SLEEP {
                        put_off(ctx, store, &f, asked)?;
                    } else if !asked.is_zero() {
                        pause(ctx, "Upload", "trying again", asked)?;
                    }
                    return Ok(Err(Final::Narrow(f)));
                }
                let wait = rules::wait_after(failures, &f, random());
                if wait <= rules::MAX_SLEEP && tries < TRIES_PER_RUN {
                    pause(ctx, "Upload", "trying again", wait)?;
                    if !still(store)? {
                        return Ok(Err(Final::Changed));
                    }
                    continue;
                }
                put_off(ctx, store, &f, wait)?;
                return Ok(Err(Final::Deferred));
            }
            Err(f) => return Ok(Err(Final::Failure(f))),
        }
    }
}

/// Saves when the next try may be, and says so.
fn put_off(ctx: &mut Ctx, store: &Store, f: &ApiFailure, wait: Duration) -> Result<()> {
    let next = Iso::from_millis(ms() + wait.as_millis() as i64).unwrap_or(Iso::EPOCH);
    store.sync_set("nextAttemptAt", &next.to_string())?;
    let (waiting, _) = store.pending_counts()?;
    let why = m::failure_text(f, ms());
    say(
        ctx,
        &format!("{why} {} for the next upload.", m::remain_buffered(waiting)),
        1,
    )?;
    Ok(())
}

/// The run stops here, the buffer stays, and the reason is kept for `status`.
fn stop(ctx: &mut Ctx, store: &Store, f: &ApiFailure) -> Result<Option<i32>> {
    // Whatever stopped it may be a change in what the company authorized: the next run asks.
    store.forget_grants()?;
    if crate::api::is_plain_code(&f.code) {
        store.sync_set("lastError", &f.code)?;
    }
    let mut text = m::failure_text(f, ms());
    let (waiting, _) = store.pending_counts()?;
    if waiting > 0 {
        text = format!("{text} {}.", m::remain_buffered(waiting));
    }
    say(ctx, &text, 1).map(Some)
}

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

/// What `upload` would send now.
pub(super) struct Preview {
    /// When the answer it went by was given (unix ms); `None` when none is saved.
    pub(super) authorized_at: Option<i64>,
    /// The bodies, byte for byte as they would go.
    pub(super) bodies: Vec<Vec<u8>>,
    pub(super) events: usize,
}

/// The uploads `store` would make, going by the last answer saved. `store` must be a scratch
/// copy: building one batch after another empties it. `None` when no batch can be built.
pub(super) fn preview(store: &mut Store, tally: &mut Tally) -> Result<Option<Preview>> {
    let Some(installation) = uuid::Uuid::parse_str(&store.installation_id()?)
        .ok()
        .filter(|id| rules::installation_ok(*id))
    else {
        return Ok(None);
    };
    let last = saved(store, LAST_GRANTS)?;
    let mut preview = Preview {
        authorized_at: last.as_ref().map(|a| a.at),
        bodies: Vec::new(),
        events: 0,
    };
    let last = last.unwrap_or_else(Answer::everything);
    let granted = granted(store, &last, true, tally)?;
    let end = store.queue_end()?;
    let full = crate::contract::MAX_BATCH_OBSERVATIONS;
    for _ in 0..MAX_PASSES {
        let next = next_batch(store, &granted, installation, end, full, None, tally)?;
        match next.packed {
            Ok(packed) => {
                store.apply(&Change {
                    remove_items: next.items[..packed.items].iter().map(|i| i.id).collect(),
                    remove_coverage: next.reports[..packed.coverage]
                        .iter()
                        .map(|(id, _)| *id)
                        .collect(),
                    ..Change::default()
                })?;
                preview.events += packed.items;
                preview.bodies.push(packed.json);
            }
            Err(Unpacked::Invalid) => return Ok(None),
            Err(_) if next.removed => {}
            Err(_) => break,
        }
    }
    Ok(Some(preview))
}

/// The next batch, after the housekeeping that needs no answer from the server.
struct Next {
    items: Vec<rules::Item>,
    reports: Vec<(i64, CoverageReport)>,
    /// `Err` when there is nothing to send (or one item alone is too big and was removed), or
    /// no batch can be built.
    packed: std::result::Result<rules::Packed, Unpacked>,
    /// Rows left the buffer without being sent.
    removed: bool,
    /// The answer in use is reused and would remove items as before the window: nothing was
    /// done, and the server is to be asked first.
    stale: bool,
}

/// Reads the oldest rows, drops what is broken or from before the collection window (counted,
/// never sent), and packs what is left.
fn next_batch(
    store: &mut Store,
    granted: &Granted,
    installation: uuid::Uuid,
    end: i64,
    max_items: usize,
    strikes: Option<rules::Strikes>,
    tally: &mut Tally,
) -> Result<Next> {
    let rows = store.queued(&granted.active, end, max_items)?;
    let (mut items, invalid) =
        rules::parse_items(rows.into_iter().map(|q| (q.id, q.payload, q.queued_at)));
    let most = match granted.hold_coverage {
        true => 0,
        false => crate::contract::MAX_BATCH_COVERAGE,
    };
    let (reports, bad_coverage) =
        rules::parse_coverage(store.queued_coverage(&granted.active, most)?);
    let mut local = Change {
        remove_items: invalid.clone(),
        remove_coverage: bad_coverage,
        ..Change::default()
    };
    let mut broken = invalid.len() as u64;
    if !granted.fresh && items.iter().any(|i| before(i, granted)) {
        return Ok(Next {
            items: Vec::new(),
            reports: Vec::new(),
            packed: Err(Unpacked::Nothing),
            removed: false,
            stale: true,
        });
    }
    let early = drop_before_window(&mut items, granted, &mut local);
    let mut limit = rules::Strikes::limit(strikes, items.first().map(|i| i.id), max_items);
    if limit == 0 && reports.is_empty() {
        // The coverage that was to go alone is gone (sent, or its source no longer active).
        limit = crate::contract::MAX_BATCH_OBSERVATIONS;
    }
    let packed = rules::pack(installation, &items, &reports, limit);
    if packed.as_ref().err() == Some(&Unpacked::TooBig) && !items.is_empty() {
        // One observation alone is over the size limit: it can never be sent.
        local.remove_items.push(items[0].id);
        broken += 1;
    }
    for (code, n) in [
        ("INVALID_LOCAL", broken),
        ("BEFORE_COLLECTION_WINDOW", early),
    ] {
        if n > 0 {
            local.rejected.push((code.into(), n));
            tally.add(code, n);
        }
    }
    let removed = !local.remove_items.is_empty() || !local.remove_coverage.is_empty();
    if removed {
        store.apply(&local)?;
    }
    Ok(Next {
        items,
        reports,
        packed,
        removed,
        stale: false,
    })
}

fn before(item: &rules::Item, granted: &Granted) -> bool {
    granted
        .window
        .get(item.observation.source.name())
        .is_some_and(|w| rules::before_window(item, *w))
}

/// What is from before its source's collection window is never sent: it is taken out of the
/// batch and queued for removal. Returns how many.
fn drop_before_window(items: &mut Vec<rules::Item>, granted: &Granted, local: &mut Change) -> u64 {
    let mut early = 0;
    items.retain(|item| {
        let before = before(item, granted);
        if before {
            local.remove_items.push(item.id);
            early += 1;
        }
        !before
    });
    early
}

/// What was in the batch that went out.
struct Sent<'a> {
    items: &'a [rules::Item],
    coverage: Vec<i64>,
}

/// What to do after a batch the server refused.
enum Flow {
    /// Go round again (the batch left the buffer, or will be smaller).
    Again,
    /// Leave `upload` with this exit code.
    Stop(Option<i32>),
}

/// How many batches of one, in a row, the server refused and were dropped (`sync_state`).
const REFUSED: &str = "refusedInARow";
/// The coverage waits until the observations have gone without it (`sync_state`).
const HELD: &str = "coverageHeld";

fn refused(
    ctx: &mut Ctx,
    store: &mut Store,
    tally: &mut Tally,
    run: &mut Run,
    f: &ApiFailure,
    sent: Sent,
    max_items: &mut usize,
) -> Result<Flow> {
    // What is dropped once it is alone: an observation the server finds too big can never be
    // sent; one it calls out of contract is the one that spoiled the batch.
    let code = match rules::classify(f) {
        Failed::OutOfContract => "VALIDATION_FAILED",
        Failed::Split => "INVALID_LOCAL",
        _ => return Ok(Flow::Stop(stop(ctx, store, f)?)),
    };
    let full = crate::contract::MAX_BATCH_OBSERVATIONS;
    let in_a_row = store
        .sync_get(REFUSED)?
        .and_then(|n| n.parse::<u32>().ok())
        .unwrap_or(0);
    // So many in a row, with nothing taken: it is not about what is sent, and nothing more is
    // dropped until something goes through.
    let everything = in_a_row >= rules::REFUSALS_TO_STOP;
    let count = |store: &Store| store.sync_set(REFUSED, &(in_a_row + 1).to_string());
    match rules::narrow(sent.items.len(), sent.coverage.len()) {
        Narrow::CoverageAlone => *max_items = 0,
        Narrow::Halve(n) => *max_items = n,
        Narrow::DropItem if everything => {
            // To the end of the queue: the next run finds out with another one.
            store.apply(&Change {
                requeue: vec![queued(&sent.items[0])],
                ..Change::default()
            })?;
            return Ok(Flow::Stop(stop(ctx, store, f)?));
        }
        Narrow::DropCoverage if everything => {
            run.granted.hold_coverage = true;
            *max_items = full;
        }
        Narrow::DropItem => {
            count(store)?;
            tally.add(code, 1);
            store.apply(&Change {
                remove_items: vec![sent.items[0].id],
                rejected: vec![(code.into(), 1)],
                ..Change::default()
            })?;
            if code == "VALIDATION_FAILED" {
                dropped_item(ctx, store)?;
            }
            *max_items = full;
        }
        // Coverage alone the server refuses: it goes, or every run would fail on it again.
        Narrow::DropCoverage => {
            count(store)?;
            store.apply(&Change {
                remove_coverage: sent.coverage,
                ..Change::default()
            })?;
            *max_items = full;
        }
    }
    Ok(Flow::Again)
}

/// The batch the server keeps failing on (`Strikes`, as text).
const STRIKES: &str = "serverStrikes";
/// The items the server kept failing on even alone, by `item_key`, with its code.
const STUCK: &str = "stuckItems";

/// The server failed on the batch again and again: it is narrowed like a refused one, but
/// nothing is dropped. An item that fails alone goes back to the end of the queue, so the rest
/// can go, and `status` says it is there.
fn server_failing(
    store: &mut Store,
    tally: &mut Tally,
    run: &mut Run,
    f: &ApiFailure,
    sent: Sent,
) -> Result<Pass> {
    let Some(head) = sent.items.first() else {
        // The coverage alone: it waits, and the observations go without it, in the next run too
        // when this one has to stop here.
        run.granted.hold_coverage = true;
        store.sync_set(HELD, "1")?;
        store.sync_delete(&[STRIKES])?;
        return Ok(Pass::Next);
    };
    let narrowed = |size| rules::Strikes {
        head: head.id,
        size,
        count: 0,
    };
    match rules::narrow(sent.items.len(), sent.coverage.len()) {
        Narrow::CoverageAlone => store.sync_set(STRIKES, &narrowed(0).text())?,
        Narrow::Halve(n) => store.sync_set(STRIKES, &narrowed(n).text())?,
        Narrow::DropItem | Narrow::DropCoverage => {
            store.apply(&Change {
                requeue: vec![queued(head)],
                ..Change::default()
            })?;
            let code = if crate::api::is_plain_code(&f.code) {
                f.code.as_str()
            } else {
                "UNAVAILABLE"
            };
            let stuck = store.sync_get(STUCK)?;
            if let Some(list) = rules::stuck_add(stuck.as_deref(), rules::item_key(head), code) {
                store.sync_set(STUCK, &list)?;
            }
            store.sync_delete(&[STRIKES])?;
            tally.stuck += 1;
        }
    }
    Ok(Pass::Next)
}

fn queued(item: &rules::Item) -> Queued {
    Queued {
        id: item.id,
        payload: item.payload.clone(),
        queued_at: item.queued_at,
    }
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

/// `nextAttemptAt`, while it is still in the future. One further out than any server may ask
/// for was saved under a clock that ran ahead: it is forgotten, or uploads would stop for as
/// long as the clock was wrong.
pub(super) fn waiting_until(store: &Store) -> Result<Option<Iso>> {
    let now = ms();
    let Some(next) = store
        .sync_get("nextAttemptAt")?
        .and_then(|t| Iso::parse(&t))
        .filter(|t| t.millis() > now)
    else {
        return Ok(None);
    };
    if next.millis() - now > rules::MAX_DEFER_MS {
        store.sync_delete(&["nextAttemptAt"])?;
        return Ok(None);
    }
    Ok(Some(next))
}

/// `true`, after saying so, while the run waits for the next try.
fn deferred(ctx: &mut Ctx, store: &Store) -> Result<bool> {
    let Some(next) = waiting_until(store)? else {
        return Ok(false);
    };
    let (waiting, _) = store.pending_counts()?;
    writeln!(
        ctx.out,
        "Upload deferred until {next}. {}.",
        m::remain_buffered(waiting)
    )?;
    Ok(true)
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
        total: waiting + coverage,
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
        run.total.saturating_sub(left + coverage_left),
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
