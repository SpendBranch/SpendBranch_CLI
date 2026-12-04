//! `sync`: read what is new from the sources that are on, then send the buffer in batches.
//! Nothing leaves the buffer until the server answered for it, so a crash loses nothing.
use super::account::{self, Loaded, now, open};
use super::{Ctx, Result, captured, say, show_step};
use crate::cli::messages as m;
use crate::contract::Source;
use crate::infra::{clock, hook_log, lock};
use std::collections::BTreeMap;

pub(super) const INGEST: &str = "/api/ingest/v1/events";
pub(super) const MAX_PASSES: usize = 100_000;
pub(super) const BOTH: [Source; 2] = [Source::ClaudeCode, Source::Codex];

/// What this run did, for the last lines.
#[derive(Default)]
pub(super) struct Tally {
    pub(super) collected: u64,
    pub(super) accepted: u64,
    pub(super) sent_any: bool,
    pub(super) rejected: BTreeMap<String, u64>,
    /// Observations of a source the company has not (or no longer) authorized: kept, not sent.
    pub(super) held: BTreeMap<&'static str, u64>,
    /// Items the server kept failing on even alone: kept, at the end of the queue.
    pub(super) stuck: u64,
    /// Each source that is on, and what reading it gave.
    pub(super) read: Vec<(Source, Read)>,
    /// Batches sent so far, for the line that turns while one goes.
    pub(super) batches: u64,
    /// Something a source that is on should have given could not be read or saved.
    pub(super) read_failed: bool,
    /// The upload ended with nothing left that could be sent.
    pub(super) drained: bool,
}

/// What reading a source gave.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Read {
    /// Observations saved to the buffer.
    New(u64),
    /// The buffer had no room: nothing was saved.
    Full,
    /// The agent's folder is not on this machine.
    NoFolder,
}

impl Tally {
    pub(super) fn add(&mut self, code: &str, n: u64) {
        *self.rejected.entry(code.to_owned()).or_default() += n;
    }
}

pub(super) fn random() -> f64 {
    let mut bytes = [0u8; 8];
    // Without entropy the jitter is just the middle of the range: a wait is still a wait.
    if getrandom::fill(&mut bytes).is_err() {
        return 0.5;
    }
    u64::from_le_bytes(bytes) as f64 / u64::MAX as f64
}

pub(super) fn ms() -> i64 {
    clock::now_ms()
}

pub fn run(ctx: &mut Ctx) -> Result<i32> {
    let dir = crate::infra::paths::data_dir(ctx.env)?;
    let Some(_lock) = lock::try_acquire(&dir)? else {
        return say(ctx, m::SYNC_RUNNING, 0);
    };
    let mut account = open(ctx)?;
    // Before anything can end the run early: the hook's interval counts from the attempt, so a
    // sync that keeps failing is not started again on every Stop.
    let attempt = now().to_string();
    account.store.sync_set("lastSyncAttemptAt", &attempt)?;
    let _ = hook_log::write_attempt(&dir, &attempt);
    let connection = match account::load(&account)? {
        Loaded::NotConnected => return say(ctx, m::NOT_CONNECTED, 1),
        Loaded::Broken(text) => return say(ctx, &text, 1),
        Loaded::Ready(c) => c,
    };
    let mut tally = Tally::default();
    if ctx.style.tty {
        return steps(ctx, &mut account.store, &connection, &mut tally);
    }
    collect(ctx, &mut account.store, &mut tally)?;
    // `Some` is a run that ended early: what to say is already on the screen.
    if let Some(code) = send_and_check_in(ctx, &mut account.store, &connection, &mut tally)? {
        return Ok(code);
    }
    account.store.sync_set("lastSyncAt", &now().to_string())?;
    summary(ctx, &tally)?;
    Ok(0)
}

/// The same run on a terminal, as two steps: each one's line says how it ended, and what it
/// printed goes nested under it. Off a terminal (the schedule, the hooks) the lines stay as
/// they were, for logs and grep.
fn steps(
    ctx: &mut Ctx,
    store: &mut crate::infra::store::Store,
    connection: &account::Connection,
    tally: &mut Tally,
) -> Result<i32> {
    let ((), said) = captured(ctx, |ctx| collect(ctx, store, tally))?;
    let (mark, detail) = read_step(tally);
    show_step(ctx, mark, "Read", &detail, &said, true)?;
    let (code, said) = captured(ctx, |ctx| send_and_check_in(ctx, store, connection, tally))?;
    if code.is_none() {
        store.sync_set("lastSyncAt", &now().to_string())?;
    }
    let (mark, detail, more) = upload_step(tally, code);
    let said = more.iter().fold(said, |all, l| all + l + "\n");
    show_step(ctx, mark, "Upload", &detail, &said, false)?;
    Ok(code.unwrap_or(0))
}

/// The upload and, after one that got to the end, the check-in. `Some` is a run that ends here
/// with that exit code.
fn send_and_check_in(
    ctx: &mut Ctx,
    store: &mut crate::infra::store::Store,
    connection: &account::Connection,
    tally: &mut Tally,
) -> Result<Option<i32>> {
    match upload(ctx, store, connection, tally)? {
        None => check_in(ctx, store, connection, tally),
        early => Ok(early),
    }
}

mod checkin;
mod collect;
mod report;
mod send;

use checkin::check_in;
use collect::collect;
use report::{read_step, summary, upload_step};
use send::upload;
