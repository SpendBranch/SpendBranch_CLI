//! `sync`: read what is new from the sources that are on, then send the buffer in batches.
//! Nothing leaves the buffer until the server answered for it, so a crash loses nothing.
use super::account::{self, Loaded, now, open};
use super::{Ctx, Mark, Result, captured, repair, say, show_step};
use crate::cli::{messages as m, render};
use crate::contract::{Iso, Source};
use crate::infra::{
    clock, hook_log, lock,
    store::{LAST_GRANTS, Store},
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const INGEST: &str = "/api/ingest/v1/events";
pub(super) const MAX_PASSES: usize = 100_000;

/// What this run did, for the last lines.
#[derive(Default)]
pub(super) struct Tally {
    pub(super) accepted: u64,
    pub(super) sent_any: bool,
    pub(super) rejected: BTreeMap<String, u64>,
    /// Observations of a source the company has not (or no longer) authorized: kept, not sent.
    pub(super) held: BTreeMap<&'static str, u64>,
    /// Sources with observations waiting under an authorization for something else than this
    /// build reads.
    pub(super) outdated: BTreeSet<&'static str>,
    /// Events dated ahead of this computer's clock: kept until it is right.
    pub(super) ahead: u64,
    /// Items the server kept failing on even alone: kept, at the end of the queue.
    pub(super) stuck: u64,
    /// Each source that is on, and what reading it gave.
    pub(super) read: Vec<(Source, Read)>,
    /// Files of each source that could not be read, when there are any.
    pub(super) unread: Vec<(Source, u64)>,
    /// Batches sent so far, for the line that turns while one goes.
    pub(super) batches: u64,
    /// The file of `--path`, read after the agents' folders.
    pub(super) import: Option<Import>,
    /// That file did not fit in the buffer.
    pub(super) import_full: bool,
    /// Only these agents are read: the ones that did not fit the first time. `None` is all.
    pub(super) rest: Option<Vec<Source>>,
}

/// One transcript kept outside the agent's folder (`sync --path`), and whose it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Import {
    pub(super) path: std::path::PathBuf,
    pub(super) source: Source,
}

impl Import {
    /// Whose file it is, by its name: Codex names its rollouts `rollout-*.jsonl` (`.zst` once
    /// archived); any other `.jsonl` is taken for a Claude Code transcript. `Err` is what to say.
    pub fn of(path: &str) -> std::result::Result<Self, String> {
        let file = std::path::Path::new(path);
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let source = if name.starts_with("rollout-")
            && (name.ends_with(".jsonl") || name.ends_with(".jsonl.zst"))
        {
            Source::Codex
        } else if name.ends_with(".jsonl") {
            Source::ClaudeCode
        } else {
            return Err(m::IMPORT_KIND.to_owned());
        };
        if !file.is_file() {
            return Err(m::import_missing(path));
        }
        Ok(Self {
            path: file.to_path_buf(),
            source,
        })
    }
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
    /// The company authorized something else than what this build reads: not read.
    Outdated,
}

impl Tally {
    /// Whether something was left unread for want of room and something was sent since. The
    /// reading starts over, and the numbers of the upload go on.
    pub(super) fn again(&mut self) -> bool {
        let rest: Vec<Source> = self
            .read
            .iter()
            .filter(|(_, read)| *read == Read::Full)
            .map(|(source, _)| *source)
            .collect();
        if !self.sent_any || (rest.is_empty() && !self.import_full) {
            return false;
        }
        self.read.clear();
        self.unread.clear();
        if !self.import_full {
            self.import = None;
        }
        self.import_full = false;
        self.rest = Some(rest);
        true
    }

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

/// What a run works on: the lock, held for as long as this lives, the state and the device.
struct Opened {
    _lock: lock::SyncLock,
    account: account::Account,
    connection: Box<account::Connection>,
}

/// `Err` is the exit code of a run that cannot start: why is already on the screen.
fn start(ctx: &mut Ctx) -> Result<std::result::Result<Opened, i32>> {
    let dir = account::data_dir(ctx)?;
    let Some(_lock) = lock::try_acquire(&dir)? else {
        return say(ctx, m::SYNC_RUNNING, 0).map(Err);
    };
    let account = open(ctx)?;
    // Before anything can end the run early: the hook's interval counts from the attempt, so a
    // sync that keeps failing is not started again on every Stop.
    let attempt = now().to_string();
    account.store.sync_set("lastSyncAttemptAt", &attempt)?;
    let _ = hook_log::write_attempt(&dir, &attempt);
    if ctx.interactive {
        end_own_wait(&account.store)?;
    }
    let connection = match account::load(&account)? {
        Loaded::NotConnected => return say(ctx, m::NOT_CONNECTED, 1).map(Err),
        Loaded::Broken(text) => return say(ctx, &text, 1).map(Err),
        Loaded::Ready(c) => c,
    };
    Ok(Ok(Opened {
        _lock,
        account,
        connection,
    }))
}

/// Reads, then sends; once more when the buffer had no room for all of it: a first run with a
/// long history does not leave the second agent for the next one. `Some` is a run that ended
/// early: what to say is already on the screen.
fn read_and_send(ctx: &mut Ctx, opened: &mut Opened, tally: &mut Tally) -> Result<Option<i32>> {
    let code = read_and_send_once(ctx, opened, tally)?;
    if code.is_some() {
        return Ok(code);
    }
    let last = if tally.again() {
        read_and_send_once(ctx, opened, tally)
    } else {
        Ok(None)
    };
    renew(opened);
    last
}

fn read_and_send_once(
    ctx: &mut Ctx,
    opened: &mut Opened,
    tally: &mut Tally,
) -> Result<Option<i32>> {
    let store = &mut opened.account.store;
    let known = known(ctx, store, &opened.connection)?;
    collect(ctx, store, tally, known.answer.as_ref())?;
    // Before the upload, which may end the run.
    for line in not_read(tally) {
        writeln!(ctx.out, "{line}")?;
    }
    let code = upload(ctx, store, &opened.connection, tally, known)?;
    if code.is_none() {
        sent(&opened.account.store)?;
    }
    Ok(code)
}

/// The end of a run that went through.
fn sent(store: &Store) -> Result<()> {
    store.sync_set("lastSyncAt", &now().to_string())?;
    // Why an upload failed once says nothing any more.
    store.sync_delete(&["lastError"])?;
    Ok(())
}

/// The very last thing of a run that went through: whatever came after it would still sign with
/// the old key. It failing is not the run failing: the next one tries again, long before the key
/// expires.
fn renew(opened: &Opened) {
    let _ = account::renew(&opened.account, &opened.connection);
}

pub fn run(ctx: &mut Ctx, import: Option<&Import>) -> Result<i32> {
    let mut opened = match start(ctx)? {
        Ok(opened) => opened,
        Err(code) => return Ok(code),
    };
    let mut tally = Tally {
        import: import.cloned(),
        ..Tally::default()
    };
    if ctx.style.tty {
        return steps(ctx, &mut opened, &mut tally);
    }
    // The schedule and the hooks run it like this, with nobody there to see what is missing.
    repair::run(ctx, &opened.account.store);
    if let Some(code) = read_and_send(ctx, &mut opened, &mut tally)? {
        return Ok(code);
    }
    summary(ctx, &tally)?;
    Ok(0)
}

/// The first run, as the last step of `setup`: how it ended, its line, and what to nest under
/// it. Nothing here fails `setup`: the schedule, if there is one (`scheduled`), sends what this
/// run did not.
pub(super) fn first(ctx: &mut Ctx, scheduled: bool) -> (Mark, String, String) {
    let mut tally = Tally::default();
    let ran = captured(ctx, |ctx| match start(ctx)? {
        Ok(mut opened) => read_and_send(ctx, &mut opened, &mut tally),
        Err(code) => Ok(Some(code)),
    });
    let (mark, detail, mut said, done) = match ran {
        Ok((code, said)) => {
            let (mark, detail, more) = upload_step(&tally, code);
            let said = more.into_iter().fold(said, |all, l| all + &l + "\n");
            (mark, detail, said, code.is_none())
        }
        Err(e) => (Mark::Warn, String::new(), format!("{e}\n"), false),
    };
    if done {
        return (mark, detail, said);
    }
    said.push_str(if scheduled {
        m::SETUP_SYNC_LATER
    } else {
        m::SETUP_SYNC_YOURSELF
    });
    (Mark::Warn, "not sent yet".into(), said)
}

/// `sync --dry-run`: the same reading and the same batches, over a copy of the state held in
/// memory, and no request at all.
pub fn dry_run(ctx: &mut Ctx, import: Option<&Import>) -> Result<i32> {
    let dir = account::data_dir(ctx)?;
    let mut copy = {
        let store = crate::infra::store::Store::open(&dir)?;
        if !store.is_connected()? {
            return say(ctx, m::NOT_CONNECTED, 1);
        }
        store.scratch_copy()?
    };
    say(ctx, m::DRY_RUN, 0)?;
    let mut tally = Tally {
        import: import.cloned(),
        ..Tally::default()
    };
    let last = saved(&copy, LAST_GRANTS)?;
    collect(ctx, &mut copy, &mut tally, last.as_ref())?;
    let latest = crate::sync::latest_sent(now());
    let dropped = copy.drop_ahead(latest, ms(), crate::sync::AHEAD_KEEP_MS)?;
    if dropped > 0 {
        tally.add("INVALID_LOCAL", dropped);
    }
    let Some(preview) = preview(&mut copy, &mut tally)? else {
        return say(ctx, m::BAD_INSTALLATION_ID, 1);
    };
    match preview.authorized_at.and_then(Iso::from_millis) {
        Some(at) => say(ctx, &m::dry_run_authorization(&render::ago(at, now())), 0)?,
        None => say(ctx, m::DRY_RUN_NO_AUTHORIZATION, 0)?,
    };
    for body in &preview.bodies {
        say(ctx, &String::from_utf8_lossy(body), 0)?;
    }
    for source in Source::ALL {
        if let Some(n) = tally.held.get(source.name()) {
            say(ctx, &m::dry_run_held(render::agent_name(source), *n), 0)?;
        }
    }
    let ahead = copy.ahead_count(latest)?;
    if ahead > 0 {
        say(ctx, &m::events_ahead(ahead), 0)?;
    }
    for (code, n) in &tally.rejected {
        say(ctx, &m::dry_run_dropped(code, *n), 0)?;
    }
    say(
        ctx,
        &m::dry_run_end(preview.bodies.len() as u64, preview.events as u64),
        0,
    )
}

/// The same run on a terminal, as two steps: each one's line says how it ended, and what it
/// printed goes nested under it. Off a terminal (the schedule, the hooks) the lines stay as
/// they were, for logs and grep.
fn steps(ctx: &mut Ctx, opened: &mut Opened, tally: &mut Tally) -> Result<i32> {
    let code = steps_once(ctx, opened, tally)?;
    if code.is_some() || !tally.again() {
        if code.is_none() {
            renew(opened);
        }
        return Ok(code.unwrap_or(0));
    }
    writeln!(ctx.out)?;
    // On a terminal each upload has its own line: the first one's numbers were told there.
    *tally = Tally {
        import: tally.import.take(),
        rest: tally.rest.take(),
        ..Tally::default()
    };
    let last = steps_once(ctx, opened, tally);
    renew(opened);
    Ok(last?.unwrap_or(0))
}

fn steps_once(ctx: &mut Ctx, opened: &mut Opened, tally: &mut Tally) -> Result<Option<i32>> {
    let store = &mut opened.account.store;
    let connection = &opened.connection;
    let (known, said) = captured(ctx, |ctx| {
        let known = known(ctx, store, connection)?;
        collect(ctx, store, tally, known.answer.as_ref())?;
        Ok(known)
    })?;
    let (mark, detail) = read_step(tally);
    let said = not_read(tally).iter().fold(said, |all, l| all + l + "\n");
    show_step(ctx, mark, "Read", &detail, &said, true)?;
    let (code, said) = captured(ctx, |ctx| upload(ctx, store, connection, tally, known))?;
    if code.is_none() {
        sent(store)?;
    }
    let (mark, detail, more) = upload_step(tally, code);
    let said = more.iter().fold(said, |all, l| all + l + "\n");
    show_step(ctx, mark, "Upload", &detail, &said, false)?;
    Ok(code)
}

mod authorization;
mod collect;
mod report;
mod send;

pub(in crate::commands) use authorization::{
    inactive_here, outdated_here, refresh_authorization, remember_authorization,
};
use authorization::{known, saved};
use collect::collect;
use report::{not_read, read_step, summary, upload_step};
pub(in crate::commands) use send::NEXT_WHY;
use send::{end_own_wait, preview, upload};
