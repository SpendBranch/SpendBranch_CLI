//! The next batch: what is taken from the buffer, what is dropped on the way, and what a run would
//! send without sending it.
use super::super::super::Result;
use super::super::super::account::now;
use super::super::authorization::{Answer, saved};
use super::super::{MAX_PASSES, Tally};
use super::{Granted, granted};
use crate::contract::CoverageReport;
use crate::infra::store::{Change, LAST_GRANTS, Queued, Store};
use crate::sync::{self as rules, Unpacked};

/// What `upload` would send now.
pub(in super::super) struct Preview {
    /// When the answer it went by was given (unix ms); `None` when none is saved.
    pub(in super::super) authorized_at: Option<i64>,
    /// The bodies, byte for byte as they would go.
    pub(in super::super) bodies: Vec<Vec<u8>>,
    pub(in super::super) events: usize,
}

/// The uploads `store` would make, going by the last answer saved. `store` must be a scratch
/// copy: building one batch after another empties it. `None` when no batch can be built.
pub(in super::super) fn preview(store: &mut Store, tally: &mut Tally) -> Result<Option<Preview>> {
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
pub(super) struct Next {
    pub(super) items: Vec<rules::Item>,
    pub(super) reports: Vec<(i64, CoverageReport)>,
    /// `Err` when there is nothing to send (or one item alone is too big and was removed), or
    /// no batch can be built.
    pub(super) packed: std::result::Result<rules::Packed, Unpacked>,
    /// Rows left the buffer without being sent.
    pub(super) removed: bool,
    /// The answer in use is reused and would remove items as before the window: nothing was
    /// done, and the server is to be asked first.
    pub(super) stale: bool,
}

/// Reads the oldest rows, drops what is broken or from before the collection window (counted,
/// never sent), and packs what is left.
pub(super) fn next_batch(
    store: &mut Store,
    granted: &Granted,
    installation: uuid::Uuid,
    end: i64,
    max_items: usize,
    strikes: Option<rules::Strikes>,
    tally: &mut Tally,
) -> Result<Next> {
    let rows = store.queued(&granted.active, end, rules::latest_sent(now()), max_items)?;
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
pub(super) struct Sent<'a> {
    pub(super) items: &'a [rules::Item],
    pub(super) coverage: Vec<i64>,
}

pub(super) fn queued(item: &rules::Item) -> Queued {
    Queued {
        id: item.id,
        payload: item.payload.clone(),
        queued_at: item.queued_at,
    }
}
