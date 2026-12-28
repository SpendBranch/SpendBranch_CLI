//! `logout`: revoke the device on the server and delete what is local.
use super::super::{Ctx, Result, otel, repair, say};
use super::{Account, CHANGING_KEY, IN_KEYCHAIN, KEY_IN, Loaded, load, open_anywhere, revoke};
use crate::cli::messages as m;
use crate::infra::{
    keys::{self, Backend, KeyFiles, Slot},
    scheduler,
};

/// What the server said about the revocation.
pub enum Revoked {
    Yes,
    /// Revoked, expired or without access already.
    Already,
    /// Not reached, or it refused: the device must be revoked on the web.
    No,
    /// Not asked: the stored key must not be used (the text says why). Revoke it on the web.
    NotTried(String),
}

/// What `disconnect` did.
pub enum Disconnected {
    /// No device was connected; `kept` as below.
    NotConnected { kept: Vec<String> },
    /// The local key and the device's ids are gone; `kept` says why a stored key could not be
    /// deleted, when that happened.
    Done { revoked: Revoked, kept: Vec<String> },
}

/// The request to the server, ready to run.
pub type Request<'a> = &'a (dyn Fn() -> Revoked + Sync);
/// Runs the request: at once (`logout`), or behind a spinner (`uninstall`).
pub type Wait<'a> = &'a mut dyn FnMut(&mut Ctx, Request) -> Result<Revoked>;

/// Revokes the device on the server (through `wait`) and deletes the local key and ids.
/// Says nothing.
pub fn disconnect(ctx: &mut Ctx, wait: Wait) -> Result<Disconnected> {
    let account = open_anywhere(ctx)?;
    if !account.store.is_connected()? {
        return Ok(Disconnected::NotConnected {
            kept: delete_keys(&account)?,
        });
    }
    // While a key is changing, "not this key" may be about the key and not the device.
    let changing = account.store.meta_get(CHANGING_KEY)?.is_some();
    let revoked = match load(&account)? {
        Loaded::Ready(c) => wait(ctx, &|| match revoke(&c) {
            Ok(()) => Revoked::Yes,
            Err(f) if f.code == "UNAUTHENTICATED" && !changing => Revoked::Already,
            Err(_) => Revoked::No,
        })?,
        _ => match account.keys.load(Slot::Active) {
            Err(e @ keys::Error::KeyOutsideProfile(_)) => Revoked::NotTried(e.to_string()),
            _ => Revoked::No,
        },
    };
    // Whatever the server said, this device stops being able to sign. The organization's id
    // and the server stay, so a later login to another organization is noticed.
    let kept = delete_keys(&account)?;
    for key in ["device_id", "org_name", "expires_at", CHANGING_KEY] {
        account.store.meta_delete(key)?;
    }
    otel::forget(&account)?;
    account.store.forget_grants()?;
    account.store.forget_repositories()?;
    Ok(Disconnected::Done { revoked, kept })
}

/// Every key of this device, wherever it is. Returns why one could not be deleted.
fn delete_keys(account: &Account) -> Result<Vec<String>> {
    let mut kept = Vec::new();
    for slot in Slot::ALL {
        if let Err(e) = account.keys.delete(slot) {
            kept.push(e.to_string());
        }
    }
    if let Err(e) = KeyFiles::new(&account.dir).delete_all() {
        kept.push(e.to_string());
    }
    kept.dedup();
    let in_keychain = account.store.meta_get(KEY_IN)?.as_deref() == Some(IN_KEYCHAIN);
    if in_keychain && account.keys.backend() == Backend::File {
        kept.push(m::KEY_LEFT_IN_KEYCHAIN.into());
    }
    if kept.is_empty() {
        account.store.meta_delete(KEY_IN)?;
    }
    Ok(kept)
}

fn say_kept(ctx: &mut Ctx, kept: &[String]) -> Result<i32> {
    for why in kept {
        writeln!(ctx.out, "Could not delete the stored key: {why}")?;
    }
    Ok(i32::from(!kept.is_empty()))
}

pub fn logout(ctx: &mut Ctx) -> Result<i32> {
    let (revoked, kept) = match disconnect(ctx, &mut |_, request| Ok(request()))? {
        Disconnected::Done { revoked, kept } => (revoked, kept),
        Disconnected::NotConnected { kept } => {
            say(ctx, m::ALREADY_DISCONNECTED, 0)?;
            let code = say_kept(ctx, &kept)?;
            return remove_schedule(ctx, code);
        }
    };
    let said = match revoked {
        Revoked::Yes => m::LOGOUT_REVOKED,
        Revoked::Already => m::LOGOUT_ALREADY_REVOKED,
        Revoked::No => m::LOGOUT_NOT_REVOKED,
        Revoked::NotTried(why) => {
            say(ctx, &why, 0)?;
            m::LOGOUT_NOT_REVOKED
        }
    };
    say(ctx, said, 0)?;
    let code = say_kept(ctx, &kept)?;
    if kept.is_empty() {
        say(ctx, m::LOGOUT_LOCAL_DELETED, 0)?;
    }
    remove_schedule(ctx, code)
}

fn remove_schedule(ctx: &mut Ctx, code: i32) -> Result<i32> {
    repair::schedule_removed(ctx)?;
    match scheduler::remove(ctx.system, ctx.env, ctx.system.platform()) {
        Ok(true) => say(ctx, m::SCHEDULER_REMOVED, code),
        Ok(false) => Ok(code),
        Err(why) => say(ctx, &m::scheduler_not_removed(&why), 1),
    }
}
