//! `hook claude-code` / `hook codex <Event>`: what the agents run. Never writes a word, never
//! fails: whatever goes wrong here must not reach the agent. It reads nothing but the event,
//! the session id, the folder and the account logged in, and starts a `sync` that outlives it.
use super::{
    Ctx, Result,
    account::{self, now},
};
use crate::contract::{Iso, Source};
use crate::env::user_home;
use crate::hooks;
use crate::infra::{hook_log, store::Store};
use crate::readers::{
    account::read_local_account, claude_code::Config, folder_on_disk, git::RepoResolver,
};
use std::time::Duration;

/// How long to wait for a busy database, and for git (a remote on a name of the SSH
/// configuration adds half a second). All together leave room in the
/// three seconds the agent gives the end of a session; what is missed here, a sync still sees.
const DATABASE_WAIT: Duration = Duration::from_millis(250);
const GIT_WAIT: Duration = Duration::from_secs(1);

pub(super) fn run(ctx: &mut Ctx, agent: Option<&str>, event: Option<&str>) -> Result<i32> {
    // Only the spellings the hook lines write: an agent never says `claude_code`.
    let Some(source) = [Source::ClaudeCode, Source::Codex]
        .into_iter()
        .find(|s| agent == Some(s.arg()))
    else {
        return Ok(2);
    };
    let at = now();
    // Codex's stdin carries the last answer of the assistant: it is never read.
    let input = (source == Source::ClaudeCode)
        .then(|| ctx.system.stdin_brief())
        .flatten()
        .map(|bytes| hooks::Input::parse(&bytes))
        .unwrap_or_default();
    let cwd = input.folder.as_deref();
    let mut known = cwd.and_then(|cwd| collecting(ctx, source, cwd, at).ok().flatten());
    // Before the sync, which would lay the session on the account of its own environment.
    if let (Some((store, filter)), Some(session)) = (&mut known, input.session.as_deref()) {
        let _ = remember_account(ctx, store, *filter, session, at);
    }
    let open = known.as_ref().map(|(store, _)| store);
    let _ = fire(ctx, source, event, &input, open, at);
    // Last: the agent gives the end of a session three seconds, and the sync matters more.
    if let (Some((store, filter)), Some(cwd)) = (&mut known, cwd) {
        let _ = remember_repository(ctx, source, store, *filter, cwd, at);
    }
    Ok(0)
}

/// The database and the version of its folder filter, when what is done in `cwd` is collected.
fn collecting(ctx: &Ctx, source: Source, cwd: &str, at: Iso) -> Result<Option<(Store, i64)>> {
    let dir = account::data_dir(ctx)?;
    if !Store::exists(&dir) {
        return Ok(None);
    }
    let store = Store::open_waiting(&dir, DATABASE_WAIT)?;
    let filter = store.folder_filter()?;
    let collects = store.is_connected()?
        && store.source_enabled(source)?
        && filter.takes(Some(&folder_on_disk(cwd)), at.millis());
    Ok(collects.then(|| (store, filter.version())))
}

/// Keeps the account the session runs under: the hook runs in the environment of the session,
/// and a later `sync` may not.
fn remember_account(
    ctx: &Ctx,
    store: &mut Store,
    filter_version: i64,
    session: &str,
    at: Iso,
) -> Result<()> {
    let account = Config::from_env(ctx.env).and_then(|c| read_local_account(&c.account_file));
    if let Some(account) = account {
        store.remember_session_account(filter_version, session, &account, at)?;
    }
    Ok(())
}

/// Keeps the repository of the folder while it is there: a worktree may be removed before the
/// next `sync` reads the session.
fn remember_repository(
    ctx: &Ctx,
    source: Source,
    store: &mut Store,
    filter_version: i64,
    cwd: &str,
    at: Iso,
) -> Result<()> {
    let mut git = RepoResolver::with_program("git".into(), user_home(ctx.env), GIT_WAIT);
    // Asked every time: another project may have taken the folder. Only news is written.
    git.resolve(cwd);
    let known = store.repositories()?;
    if git
        .found
        .iter()
        .any(|(hash, now)| known.get(hash) != now.as_ref())
    {
        store.remember_repositories(source, filter_version, &git.found, at)?;
    }
    Ok(())
}

/// Logs the event and starts a `sync` when one is due. `open` is the database, when it is
/// already open.
fn fire(
    ctx: &Ctx,
    source: Source,
    argv_event: Option<&str>,
    input: &hooks::Input,
    open: Option<&Store>,
    at: Iso,
) -> Result<()> {
    let dir = account::data_dir(ctx)?;
    let event = match source {
        Source::Codex => Some(format!(
            "codex:{}",
            argv_event
                .and_then(hooks::plain)
                .unwrap_or_else(|| "?".into())
        )),
        _ => input.event.clone(),
    };
    let label = event.clone().unwrap_or_else(|| "unknown".into());
    let _ = hook_log::append(&dir, &hooks::log_line(at, &label, input.session.as_deref()));
    let bare = event
        .as_deref()
        .map(|e| e.strip_prefix("codex:").unwrap_or(e));
    // Most events come too soon after the last sync: the small file says so without opening
    // the database.
    let stamp = hook_log::read_attempt(&dir).and_then(|t| Iso::parse(t.trim()));
    if stamp.is_some() && !hooks::due(bare, stamp, at) {
        return Ok(());
    }
    let opened;
    let store = match open {
        Some(store) => store,
        // Nothing to send before the first login, and no reason to create the database here.
        None if !Store::exists(&dir) => return Ok(()),
        None => {
            opened = Store::open_waiting(&dir, DATABASE_WAIT)?;
            &opened
        }
    };
    if !store.is_connected()? {
        return Ok(());
    }
    // The last attempt, finished or not (a database from before it was kept: the last success).
    let last = match store.sync_get("lastSyncAttemptAt")? {
        Some(t) => Some(t),
        None => store.sync_get("lastSyncAt")?,
    }
    .and_then(|t| Iso::parse(&t));
    if hooks::due(bare, last, at) {
        ctx.system
            .spawn_detached(&ctx.system.exe()?, &["sync"], &hook_log::path(&dir))?;
    }
    Ok(())
}
