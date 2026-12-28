//! A call tried again, the wait saved for the next run, and the end of a run.
use super::super::super::account::now;
use super::super::super::{Ctx, Result, pause, say, spinning_with};
use super::super::{ms, random};
use crate::api::ApiFailure;
use crate::cli::{messages as m, render};
use crate::contract::Iso;
use crate::infra::store::Store;
use crate::sync::{self as rules, Failed, TRIES_PER_RUN};
use std::time::Duration;

/// The code of the failure that `nextAttemptAt` waits for: `status` says it.
pub(in crate::commands) const NEXT_WHY: &str = "nextAttemptWhy";
/// The wait is this program's own backoff: the server did not ask for it.
pub(super) const NEXT_OURS: &str = "nextAttemptOurs";

/// A call to the server, tried again while the trouble looks passing. `Err(Final)` is what is
/// left when it is not.
pub(super) enum Final {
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
pub(super) fn with_retries<T: Send>(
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
    if crate::api::is_plain_code(&f.code) {
        store.sync_set(NEXT_WHY, &f.code)?;
    }
    if f.retry_after_secs.is_some() {
        store.sync_delete(&[NEXT_OURS])?;
    } else {
        store.sync_set(NEXT_OURS, "1")?;
    }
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
pub(super) fn stop(ctx: &mut Ctx, store: &Store, f: &ApiFailure) -> Result<Option<i32>> {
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

/// `nextAttemptAt`, while it is still in the future. One further out than any server may ask
/// for was saved under a clock that ran ahead: it is forgotten, or uploads would stop for as
/// long as the clock was wrong.
pub(in super::super) fn waiting_until(store: &Store) -> Result<Option<Iso>> {
    let now = ms();
    let Some(next) = store
        .sync_get("nextAttemptAt")?
        .and_then(|t| Iso::parse(&t))
        .filter(|t| t.millis() > now)
    else {
        return Ok(None);
    };
    if next.millis() - now > rules::MAX_DEFER_MS {
        store.sync_delete(&["nextAttemptAt", NEXT_WHY, NEXT_OURS])?;
        return Ok(None);
    }
    Ok(Some(next))
}

/// `true`, after saying so, while the run waits for the next try. A person at a terminal does not
/// wait out this program's own backoff, only a pause the server asked for.
pub(super) fn deferred(ctx: &mut Ctx, store: &Store) -> Result<bool> {
    let Some(next) = waiting_until(store)? else {
        return Ok(false);
    };
    if ctx.interactive && store.sync_get(NEXT_OURS)?.is_some() {
        return Ok(false);
    }
    let (waiting, _) = store.pending_counts()?;
    let why = store
        .sync_get(NEXT_WHY)?
        .map(|code| format!(" {}", m::failure_message(&code)))
        .unwrap_or_default();
    writeln!(
        ctx.out,
        "Upload deferred: next try {}.{why} {}.",
        render::ahead(next, now()),
        m::remain_buffered(waiting)
    )?;
    Ok(true)
}
