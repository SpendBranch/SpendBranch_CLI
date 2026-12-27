//! What a batch the server refuses, or keeps failing on, is cut down to.
use super::super::super::{Ctx, Result};
use super::super::Tally;
use super::super::report::dropped_item;
use super::batch::{Sent, queued};
use super::retry::stop;
use super::{Pass, Run};
use crate::api::ApiFailure;
use crate::infra::store::{Change, Store};
use crate::sync::{self as rules, Failed, Narrow};

/// What to do after a batch the server refused.
pub(super) enum Flow {
    /// Go round again (the batch left the buffer, or will be smaller).
    Again,
    /// Leave `upload` with this exit code.
    Stop(Option<i32>),
}

/// How many batches of one, in a row, the server refused and were dropped (`sync_state`).
pub(super) const REFUSED: &str = "refusedInARow";
/// The coverage waits until the observations have gone without it (`sync_state`).
pub(super) const HELD: &str = "coverageHeld";

pub(super) fn refused(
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
pub(super) const STRIKES: &str = "serverStrikes";
/// The items the server kept failing on even alone, by `item_key`, with its code.
pub(super) const STUCK: &str = "stuckItems";

/// The server failed on the batch again and again: it is narrowed like a refused one, but
/// nothing is dropped. An item that fails alone goes back to the end of the queue, so the rest
/// can go, and `status` says it is there.
pub(super) fn server_failing(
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
