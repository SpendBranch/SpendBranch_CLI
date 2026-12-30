//! `login`: pair this device with the person's organization.
use super::super::{Ctx, Result, captured, confirm_typed, otel, redraw, say, wipe};
use super::renew::forget_next;
use super::status::local_status;
use super::{
    Account, Connection, IN_KEYCHAIN, KEY_IN, Loaded, failure, fetch_status, load, now, open,
    raw_status, revoke,
};
use crate::api::{
    ApiFailure, PairingStarted, PollOutcome, PollToken, Polled, ServerUrl, StartPairing,
};
use crate::auth::DeviceKey;
use crate::cli::{VERSION, messages as m, render, screen};
use crate::contract::Source;
use crate::infra::{
    http::Client,
    keys::{self, Backend, Slot},
    lock,
    store::Store,
};
use std::time::Duration;
/// The longest the polling interval grows to after repeated `slow_down` answers.
const MAX_INTERVAL_SECS: u64 = 120;
/// A passing network or server trouble while polling is tried again this many times in a row.
const POLL_RETRIES: u32 = 3;
const LOCK_TRIES: u32 = 60;
/// How long the question about the organization waits for the member's name.
const NAME_WAIT: Duration = Duration::from_secs(5);

enum Paired {
    Approved(crate::api::Approval),
    /// Said why on screen; this is the exit code.
    Stopped(i32),
}

/// The last server that handed out a code: an approval that did not happen must not make the
/// person type the address again.
const LAST_SERVER: &str = "last_server";

pub fn login(ctx: &mut Ctx, server: Option<String>) -> Result<i32> {
    login_with(ctx, server, true)
}

/// Where to connect: the address asked for, the last one that answered, the one this device was
/// connected to, the build's own. `None` when nobody ever said.
pub(in crate::commands) fn server_address(
    ctx: &Ctx,
    store: &Store,
    asked: Option<String>,
) -> Result<Option<String>> {
    if let Some(text) = asked.or_else(|| (ctx.env)("SPENDBRANCH_SERVER").filter(|s| !s.is_empty()))
    {
        return Ok(Some(text));
    }
    for key in [LAST_SERVER, "server"] {
        if let Some(text) = store.meta_get(key)? {
            return Ok(Some(text));
        }
    }
    Ok(
        crate::api::default_server(cfg!(debug_assertions), crate::api::RELEASE_SERVER)
            .map(Into::into),
    )
}

/// `show_status`: end with the status screen (`setup` shows its own steps instead).
pub(in crate::commands) fn login_with(
    ctx: &mut Ctx,
    server: Option<String>,
    show_status: bool,
) -> Result<i32> {
    let mut account = open(ctx)?;
    let Some(text) = server_address(ctx, &account.store, server)? else {
        return say(ctx, m::NO_SERVER, 2);
    };
    let server = match ServerUrl::parse(&text) {
        Ok(s) => s,
        Err(e) => return say(ctx, &format!("{}: {e}", m::INVALID_SERVER), 2),
    };
    // The new key waits in its own slot: a login that fails leaves the working key alone.
    let key = keys::generate()?;
    match account.keys.save(Slot::Pending, &key) {
        Ok(()) => {}
        // Refused before a byte is written or the server is asked: the text says how to fix it.
        Err(e @ keys::Error::OutsideProfile(_)) => return say(ctx, &e.to_string(), 1),
        Err(e) => return Err(e.into()),
    }
    let result = connect(ctx, &mut account, &server, &key, show_status);
    let _ = account.keys.delete(Slot::Pending);
    result
}

fn connect(
    ctx: &mut Ctx,
    account: &mut Account,
    server: &ServerUrl,
    key: &DeviceKey,
    show: bool,
) -> Result<i32> {
    let approval = match pair(ctx, server, key, &account.store)? {
        Paired::Approved(a) => a,
        Paired::Stopped(code) => return Ok(code),
    };
    let new = Connection {
        server: server.clone(),
        device: approval.device_id.clone(),
        key: DeviceKey::from_text(&key.to_text()).ok_or("the new key cannot be read back")?,
    };
    // One status, with a short wait: the person is looking at the prompt. Failing only means no
    // name to show (and saying so); the organization is still asked about.
    let raw = raw_status(
        &new,
        Client::with_timeout(server.clone(), VERSION, ctx.name_wait.unwrap_or(NAME_WAIT)),
    )
    .ok();
    let member = raw.as_ref().and_then(|r| r.member().map(str::to_owned));
    let view = raw.and_then(crate::api::CliStatus::checked);
    note_time_away(ctx, &account.store, &approval, server)?;
    let answer = confirmed(ctx, &approval.organization_name, member.as_deref())?;
    if answer != Some(true) {
        let gone = taken_back(&new); // the server already made the device: take it back
        account.store.meta_delete(LAST_SERVER)?; // nor is this address the next default
        say(ctx, m::LOGIN_CANCELLED, 1)?;
        if !gone {
            say(ctx, m::NEW_DEVICE_NOT_REVOKED, 1)?;
        }
        if answer.is_none() {
            say(ctx, m::NO_ANSWER, 1)?;
        }
        return Ok(1);
    }
    // Saving changes the database the `sync` works on: wait for it to finish.
    let Some(_lock) = wait_for_lock(ctx, &account.dir)? else {
        if !taken_back(&new) {
            say(ctx, m::NEW_DEVICE_NOT_REVOKED, 1)?;
        }
        return say(ctx, m::LOGIN_LOCK_BUSY, 1);
    };
    if leave_previous(ctx, account, &approval, server)? {
        account.store.discard_buffer()?;
        account.store.disable_all_sources()?;
        otel::forget(account)?;
        say(ctx, m::BUFFER_DISCARDED, 0)?;
        if show {
            say(ctx, m::ENABLE_AGAIN, 0)?;
        }
    }
    save(ctx, account, server, key, &approval)?;
    if show {
        show_status(ctx, account, server, &new, view)?;
    }
    Ok(0)
}

/// Back in the organization this device logged out of, the agents still on are read from where
/// they stopped: the person hears it while they can still say no.
fn note_time_away(
    ctx: &mut Ctx,
    store: &Store,
    approval: &crate::api::Approval,
    server: &ServerUrl,
) -> Result<()> {
    let same = store.meta_get("org_id")?.as_deref() == Some(&approval.organization_id)
        && store.meta_get("server")?.as_deref() == Some(&server.base());
    if store.is_connected()? || !same {
        return Ok(());
    }
    let mut on = Vec::new();
    for source in Source::ALL {
        if store.source_enabled(source)? {
            on.push(render::agent_name(source));
        }
    }
    if !on.is_empty() {
        writeln!(ctx.out, "{}", m::time_away(&on.join(", ")))?;
    }
    Ok(())
}

/// Phishing of the code (RFC 8628 5.4): the person says whether this is their organization, and
/// sees whose membership the device is paired to (the approver may be someone else).
fn confirmed(ctx: &mut Ctx, organization: &str, member: Option<&str>) -> Result<Option<bool>> {
    writeln!(ctx.out, "Organization: {organization}")?;
    match member {
        Some(member) => writeln!(ctx.out, "Member: {member}")?,
        None => writeln!(ctx.out, "{}", m::MEMBER_UNKNOWN)?,
    }
    confirm_typed(ctx, &m::confirm_organization(organization))
}

fn wait_for_lock(ctx: &mut Ctx, dir: &std::path::Path) -> Result<Option<lock::SyncLock>> {
    for attempt in 0..LOCK_TRIES {
        if let Some(held) = lock::try_acquire(dir)? {
            return Ok(Some(held));
        }
        if attempt + 1 < LOCK_TRIES {
            (ctx.sleep)(Duration::from_secs(1));
        }
    }
    Ok(None)
}

/// Takes the device this one replaces off the server. `true` when the account moved to another
/// organization or server, so what is buffered must not go to the new one.
fn leave_previous(
    ctx: &mut Ctx,
    account: &Account,
    approval: &crate::api::Approval,
    server: &ServerUrl,
) -> Result<bool> {
    let (old_device, old_org, old_server) = (
        account.store.meta_get("device_id")?,
        account.store.meta_get("org_id")?,
        account.store.meta_get("server")?,
    );
    if old_device.is_some_and(|d| d != approval.device_id.as_str()) {
        // "Already revoked" is fine: the server replaces the old device when the new one is approved.
        let gone = match load(account)? {
            Loaded::Ready(previous) => match revoke(&previous) {
                Ok(()) => true,
                Err(f) => f.code == "UNAUTHENTICATED",
            },
            _ => false,
        };
        if !gone {
            say(ctx, m::OLD_DEVICE_NOT_REVOKED, 0)?;
        }
    }
    // Compared by the organization's id, never its name.
    Ok(old_org.is_some_and(|o| o != approval.organization_id)
        || old_server.is_some_and(|s| s != server.base()))
}

/// The key and the pairing, written down: from here on the device is connected.
fn save(
    ctx: &mut Ctx,
    account: &mut Account,
    server: &ServerUrl,
    key: &DeviceKey,
    approval: &crate::api::Approval,
) -> Result<()> {
    // Of the device before.
    forget_next(account)?;
    let store = &account.store;
    // Never taken back here: without the keychain, the key an earlier login left in it stays.
    if account.keys.backend() == Backend::Keychain {
        store.meta_set(KEY_IN, IN_KEYCHAIN)?;
    }
    account.keys.save(Slot::Active, key)?;
    // Before the device: a relay that is running must never see the new one under the old name.
    store.meta_set("org_id", &approval.organization_id)?;
    store.meta_set("server", &server.base())?;
    store.meta_set("device_id", approval.device_id.as_str())?;
    store.meta_set("org_name", &approval.organization_name)?;
    store.meta_set("expires_at", &approval.expires_at.to_string())?;
    store.forget_grants()?;
    // Of the pairing before: it may be another organization.
    store.sync_delete(&[crate::infra::store::LAST_GRANTS])?;
    // The device it says was refused is not this one.
    if store.sync_get("lastError")?.as_deref() == Some("UNAUTHENTICATED") {
        store.sync_delete(&["lastError"])?;
    }
    if account.keys.backend() == Backend::File {
        say(ctx, m::KEY_IN_FILE, 0)?;
    }
    say(ctx, &m::ready(&approval.organization_name), 0)?;
    Ok(())
}

/// What the company authorized, as `status` shows it: the answer from before the question, else
/// asked again. A failure here does not undo the login.
fn show_status(
    ctx: &mut Ctx,
    account: &Account,
    server: &ServerUrl,
    new: &Connection,
    view: Option<crate::api::StatusView>,
) -> Result<()> {
    let Some(view) = view.or_else(|| fetch_status(new).ok()) else {
        return Ok(());
    };
    crate::commands::sync::remember_authorization(&account.store, &view)?;
    let local = local_status(ctx, &account.store)?;
    let remote = render::Remote {
        view: &view,
        server: &server.base(),
        local_fingerprint: &new.key.fingerprint(),
        key_in_file: account.keys.backend() == Backend::File,
    };
    let screen = render::status(ctx.style, Some(&remote), &local, now());
    writeln!(ctx.out, "{screen}")?;
    Ok(())
}

/// One answer to a poll: poll again, or the pairing is over.
enum Step {
    Again,
    Done(Paired),
}

fn pair(ctx: &mut Ctx, server: &ServerUrl, key: &DeviceKey, store: &Store) -> Result<Paired> {
    let installation_id = &store.installation_id()?;
    let client = Client::new(server.clone(), VERSION);
    let start = StartPairing {
        installation_id,
        cli_version: Some(VERSION),
        public_key: &key.public_key(),
    };
    let started: PairingStarted = match client.post("/api/cli/v1/device-codes", &start, None) {
        Ok(s) => s,
        Err(f) if f.from_another_site() => {
            return Ok(Paired::Stopped(say(ctx, m::LOGIN_NOT_SERVER, 1)?));
        }
        Err(f) => return Ok(Paired::Stopped(failure(ctx, &f)?)),
    };
    let Some(started) = started.checked(server) else {
        return Ok(Paired::Stopped(say(ctx, m::LOGIN_BAD_PAIRING, 1)?));
    };
    store.meta_set(LAST_SERVER, &server.base())?;
    writeln!(
        ctx.out,
        "{}",
        screen::pairing(
            ctx.style,
            &started.verification_uri_complete,
            &started.user_code,
            started.expires_in / 60
        )
    )?;
    if ctx.interactive && (ctx.env)("SPENDBRANCH_NO_BROWSER").is_none() {
        (ctx.open_url)(&started.verification_uri_complete);
    }
    let (mut interval, mut waited, mut trouble) = (started.interval, 0u64, 0u32);
    let mut turn = Turn {
        total: started.expires_in,
        ..Turn::default()
    };
    loop {
        // Do not wait for a poll that would come after the code is dead.
        if waited + interval > started.expires_in {
            wipe(ctx.out, &mut turn.shown)?;
            return Ok(Paired::Stopped(say(ctx, m::LOGIN_EXPIRED, 1)?));
        }
        turn.wait(ctx, interval, started.expires_in - waited)?;
        waited += interval;
        // What a poll says waits until the turning line is gone.
        let (step, said) = captured(ctx, |ctx| {
            poll(ctx, &client, &started, &mut interval, &mut trouble)
        })?;
        if let Step::Done(paired) = step {
            wipe(ctx.out, &mut turn.shown)?;
            ctx.out.write_all(said.as_bytes())?;
            return Ok(paired);
        }
        ctx.out.write_all(said.as_bytes())?;
    }
}

/// The line that turns on a terminal while the approval is awaited.
#[derive(Default)]
struct Turn {
    tick: usize,
    shown: usize,
    /// The code's whole life, in seconds: the bar drains against it.
    total: u64,
}

impl Turn {
    /// Waits `secs` before the next poll: one sleep off a terminal, a turning line with the
    /// code's time left (`left` at the start) on one.
    fn wait(&mut self, ctx: &mut Ctx, secs: u64, left: u64) -> Result<()> {
        if !ctx.style.tty {
            (ctx.sleep)(Duration::from_secs(secs));
            return Ok(());
        }
        for i in 0..secs * 10 {
            let line = screen::awaiting(ctx.style, self.tick, left - i / 10, self.total);
            redraw(ctx.out, &line, &mut self.shown)?;
            (ctx.sleep)(Duration::from_millis(100));
            self.tick += 1;
        }
        Ok(())
    }
}

fn poll(
    ctx: &mut Ctx,
    client: &Client,
    started: &PairingStarted,
    interval: &mut u64,
    trouble: &mut u32,
) -> Result<Step> {
    let token = PollToken {
        device_code: &started.device_code,
    };
    let stop = |code: i32| Ok(Step::Done(Paired::Stopped(code)));
    match client.post::<_, PollOutcome>("/api/cli/v1/tokens", &token, None) {
        Ok(outcome) => {
            *trouble = 0;
            match outcome.checked() {
                None => stop(failure(ctx, &ApiFailure::bad_response(200))?),
                Some(Polled::Pending) => Ok(Step::Again),
                Some(Polled::SlowDown) => {
                    *interval = (*interval + 5).min(MAX_INTERVAL_SECS);
                    Ok(Step::Again)
                }
                Some(Polled::Expired) => stop(say(ctx, m::LOGIN_EXPIRED, 1)?),
                Some(Polled::Denied) => stop(say(ctx, m::LOGIN_DENIED, 1)?),
                Some(Polled::Approved(approval)) => Ok(Step::Done(Paired::Approved(approval))),
            }
        }
        // The network or the server stumbled: that is not a reason to throw the pairing away.
        Err(f) if (f.status == 0 || f.status >= 500) && *trouble < POLL_RETRIES => {
            *trouble += 1;
            Ok(Step::Again)
        }
        Err(f) if f.code == "RATE_LIMITED" => {
            *interval = (*interval).max(f.retry_after_secs.unwrap_or(0).min(MAX_INTERVAL_SECS));
            Ok(Step::Again)
        }
        Err(f) => stop(failure(ctx, &f)?),
    }
}

/// The server no longer takes this new device, because it was asked or because it already did not.
fn taken_back(new: &Connection) -> bool {
    match revoke(new) {
        Ok(()) => true,
        Err(failure) => failure.code == "UNAUTHENTICATED",
    }
}
