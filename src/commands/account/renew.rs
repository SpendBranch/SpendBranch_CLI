//! The device in use changes its own key before it expires, so nobody has to connect it again.
//! Says nothing: what does not work now is tried again by the next `sync`.
use super::{Account, CHANGING_KEY, Connection, now};
use crate::api::{ApiFailure, KeyTaken, NewKey};
use crate::auth::DeviceKey;
use crate::cli::VERSION;
use crate::contract::Iso;
use crate::infra::{
    http::{Client, Signer},
    keys::{self, Slot},
};

const KEY: &str = "/api/cli/v1/key";
/// A key changes when the device has this long left (or less) of its 90 days.
const DUE_MS: i64 = 60 * 24 * 60 * 60 * 1000;

/// Only with the `sync` lock held: two of these at once would each make a key.
pub(in crate::commands) fn renew(account: &Account, c: &Connection) -> super::Result<()> {
    let store = &account.store;
    // One that cannot be read may be the server's already: nothing is made in its place.
    let waiting = account.keys.load(Slot::Next)?;
    let due = store
        .meta_get("expires_at")?
        .and_then(|t| Iso::parse(&t))
        .is_some_and(|t| t.millis() - now().millis() <= DUE_MS);
    let new = match waiting {
        Some(key) => key,
        None if due => {
            let key = keys::generate()?;
            // Saved before the server hears of it: whatever happens next, the key is not lost.
            store.meta_set(CHANGING_KEY, "yes")?;
            account.keys.save(Slot::Next, &key)?;
            key
        }
        None => return Ok(()),
    };
    match take(c, &new) {
        // Disconnected meanwhile: no key of that device is written back.
        Ok(_) if store.meta_get("device_id")?.as_deref() != Some(c.device.as_str()) => {
            forget_next(account)?;
        }
        Ok(expires_at) => {
            account.keys.save(Slot::Active, &new)?;
            store.meta_set("expires_at", &expires_at.to_string())?;
            forget_next(account)?;
        }
        // Refused for good: this key is dropped and another one is made later. Anything else may
        // hide a "yes" that was lost on the way, so the key stays and is asked about again.
        // The code is what counts: a proxy on the way answers 404 too, and knows nothing.
        Err(f)
            if matches!(
                f.code.as_str(),
                "VALIDATION_FAILED" | "NOT_FOUND" | "CONFLICT"
            ) =>
        {
            forget_next(account)?;
        }
        Err(_) => {}
    }
    Ok(())
}

pub(super) fn forget_next(account: &Account) -> super::Result<()> {
    account.keys.delete(Slot::Next)?;
    account.store.meta_delete(CHANGING_KEY)?;
    Ok(())
}

/// Asking again with the new key itself is fine: the server answers the same.
fn take(c: &Connection, new: &DeviceKey) -> std::result::Result<Iso, ApiFailure> {
    let signer = Signer {
        device: &c.device,
        key: &c.key,
    };
    let public_key = &new.public_key();
    Client::new(c.server.clone(), VERSION)
        .post::<_, KeyTaken>(KEY, &NewKey { public_key }, Some(&signer))?
        .expires_at()
        .ok_or_else(|| ApiFailure::bad_response(200))
}
