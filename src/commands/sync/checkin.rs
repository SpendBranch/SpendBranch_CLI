//! The check-in: after a run that read everything and left nothing to send, the server is told
//! that the collector is running. It carries no data and, short of the device being revoked,
//! nothing that goes wrong with it changes how the `sync` ends.
use super::super::account::{self, Connection, now};
use super::super::{Ctx, Result, spinning};
use super::Tally;
use super::report::summary;
use super::send::stop;
use crate::contract::Iso;
use crate::infra::store::{CHECKIN_ACCEPTED, CHECKIN_TRIED, Store};
use crate::sync as rules;

/// When the time kept under `key` was.
fn saved(store: &Store, key: &str) -> Result<Option<i64>> {
    Ok(store
        .sync_get(key)?
        .and_then(|t| Iso::parse(&t))
        .map(|t| t.millis()))
}

/// Sends the check-in when this run earned one: at once after an upload, otherwise when the last
/// is old enough. `Some` is the exit code of a device the server no longer takes.
pub(super) fn check_in(
    ctx: &mut Ctx,
    store: &Store,
    c: &Connection,
    tally: &Tally,
) -> Result<Option<i32>> {
    if !tally.drained || tally.read_failed {
        return Ok(None);
    }
    let at = now();
    if !rules::checkin_due(
        tally.sent_any,
        saved(store, CHECKIN_ACCEPTED)?,
        saved(store, CHECKIN_TRIED)?,
        at.millis(),
    ) {
        return Ok(None);
    }
    // Written before the call: one cut short still counts against the next run with nothing new.
    store.sync_set(CHECKIN_TRIED, &at.to_string())?;
    match spinning(ctx, "Upload", "checking in", &|| account::check_in(c))? {
        Ok(()) => {
            store.sync_set(CHECKIN_ACCEPTED, &now().to_string())?;
            // The server takes this device and nothing waits: what stopped an earlier run is over.
            store.sync_delete(&["lastError"])?;
            Ok(None)
        }
        Err(f) if f.code == "UNAUTHENTICATED" => {
            if tally.sent_any {
                summary(ctx, tally)?;
            }
            stop(ctx, store, &f)
        }
        // One try, no wait saved, nothing said: another goes after an upload, or when this one is
        // old enough.
        Err(_) => Ok(None),
    }
}
