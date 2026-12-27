//! `login`, `logout`, `status`, `enable` and `disable`: the device's account and its sources.
use super::{Ctx, Refused, Result, say};
use crate::api::{ApiFailure, CliStatus, ServerUrl, StatusView};
use crate::auth::{DeviceId, DeviceKey};
use crate::cli::{VERSION, messages as m};
use crate::contract::Iso;
use crate::infra::{
    clock,
    http::{Client, Signer},
    keys::{self, KeyStore, Slot},
    paths,
    store::Store,
};
use std::{path::PathBuf, time::Duration};

const LOGOUT: &str = "/api/cli/v1/logout";
const STATUS: &str = "/api/cli/v1/status";
/// Noted while `Slot::Next` may hold a key: with it absent, nobody has to look there.
pub(super) const CHANGING_KEY: &str = "changing_key";
/// Where the key was saved: a keychain that is not available later still holds it.
const KEY_IN: &str = "key_in";
const IN_KEYCHAIN: &str = "keychain";
/// How long to wait for the server to say whether it has the new key.
const PROBE_WAIT: Duration = Duration::from_secs(5);

pub(super) fn now() -> Iso {
    Iso::from_millis(clock::now_ms()).unwrap_or(Iso::EPOCH)
}

/// The data folder, the database and the key store, opened.
pub(super) struct Account {
    pub(super) dir: PathBuf,
    pub(super) store: Store,
    pub(super) keys: Box<dyn KeyStore>,
}

pub(super) fn open(ctx: &Ctx) -> Result<Account> {
    data_dir(ctx)?;
    open_anywhere(ctx)
}

/// The data folder, for whoever is about to use it. On Windows one that someone chose has to be
/// inside the user's profile: elsewhere another user may read or change it.
pub(super) fn data_dir(ctx: &Ctx) -> Result<PathBuf> {
    // First: a relative folder is refused for being one.
    let dir = paths::data_dir(ctx.env)?;
    let profile = crate::env::user_home(ctx.env);
    if paths::chosen_dir(ctx.env).is_some() && keys::outside_profile(&dir, profile.as_deref()) {
        return Err(Refused(m::data_outside_profile(&dir.display().to_string())).into());
    }
    Ok(dir)
}

/// `logout` and `uninstall` clean up wherever the folder is.
fn open_anywhere(ctx: &Ctx) -> Result<Account> {
    let dir = paths::data_dir(ctx.env)?;
    let store = Store::open(&dir)?;
    // `SPENDBRANCH_KEY_STORE=file` keeps the key in a file even where a keychain exists:
    // for a headless box, and for tests that must never touch the real keychain.
    // On Windows a key file is only written or read inside the user's profile, whichever way it is chosen.
    let profile = crate::env::user_home(ctx.env);
    let keys: Box<dyn KeyStore> = if (ctx.env)("SPENDBRANCH_KEY_STORE").as_deref() == Some("file") {
        Box::new(keys::KeyFiles::in_profile(&dir, profile.as_deref()))
    } else {
        keys::open(&dir, &store.installation_id()?, profile.as_deref())
    };
    Ok(Account { dir, store, keys })
}

/// A paired device: where it lives, who it is and the key that signs for it.
pub(super) struct Connection {
    pub(super) server: ServerUrl,
    pub(super) device: DeviceId,
    pub(super) key: DeviceKey,
}

pub(super) enum Loaded {
    Ready(Box<Connection>),
    NotConnected,
    /// Paired, but what was saved cannot be used: the text says what to do.
    Broken(String),
}

pub(super) fn load(account: &Account) -> Result<Loaded> {
    load_from(&account.store, &*account.keys)
}

pub(super) fn load_from(store: &Store, keys: &dyn KeyStore) -> Result<Loaded> {
    let Some(device) = store.meta_get("device_id")? else {
        return Ok(Loaded::NotConnected);
    };
    let broken =
        || Loaded::Broken("The saved connection is not valid. Run `spendbranch setup`.".into());
    let (Some(server), Some(device)) = (
        store
            .meta_get("server")?
            .and_then(|s| ServerUrl::parse(&s).ok()),
        DeviceId::new(&device),
    ) else {
        return Ok(broken());
    };
    // A change of key that did not finish: once the server has the new key, only that one signs.
    // So the new one goes first, and only a clear "not this key" goes back to the old one.
    if store.meta_get(CHANGING_KEY)?.is_some() {
        match keys.load(Slot::Next) {
            Ok(None) => {}
            Err(keys::Error::Corrupt) => return Ok(Loaded::Broken(m::KEY_MISSING.into())),
            Err(e) => return Ok(Loaded::Broken(e.to_string())),
            Ok(Some(key)) => {
                let next = Connection {
                    server: server.clone(),
                    device: device.clone(),
                    key,
                };
                let client = Client::with_timeout(server.clone(), VERSION, PROBE_WAIT);
                let refused = raw_status(&next, client).is_err_and(|f| f.code == "UNAUTHENTICATED");
                if !refused {
                    return Ok(Loaded::Ready(Box::new(next)));
                }
            }
        }
    }
    let elsewhere = || {
        let saved_in = store.meta_get(KEY_IN)?;
        Result::Ok(
            saved_in.as_deref() == Some(IN_KEYCHAIN) && keys.backend() == keys::Backend::File,
        )
    };
    Ok(match keys.load(Slot::Active) {
        Ok(Some(key)) => Loaded::Ready(Box::new(Connection {
            server,
            device,
            key,
        })),
        Ok(None) if elsewhere()? => Loaded::Broken(m::KEYCHAIN_CLOSED.into()),
        Ok(None) | Err(keys::Error::Corrupt) => Loaded::Broken(m::KEY_MISSING.into()),
        Err(e) => Loaded::Broken(e.to_string()),
    })
}

pub(super) fn failure(ctx: &mut Ctx, f: &ApiFailure) -> Result<i32> {
    say(ctx, &m::failure_text(f, clock::now_ms()), 1)
}

pub(super) fn status_of(c: &Connection) -> std::result::Result<StatusView, ApiFailure> {
    raw_status(c, Client::new(c.server.clone(), VERSION))?
        .checked()
        .ok_or_else(|| ApiFailure::bad_response(200))
}

/// The status as the server sent it, before validation.
pub(super) fn raw_status(
    c: &Connection,
    client: Client,
) -> std::result::Result<CliStatus, ApiFailure> {
    let signer = Signer {
        device: &c.device,
        key: &c.key,
    };
    client.get::<CliStatus>(STATUS, Some(&signer))
}

pub(super) fn fetch_status(c: &Connection) -> std::result::Result<StatusView, String> {
    status_of(c).map_err(|f| {
        if f.code == "BAD_RESPONSE" {
            m::BAD_STATUS.to_owned()
        } else {
            m::failure_text(&f, clock::now_ms())
        }
    })
}

pub(super) fn revoke(c: &Connection) -> std::result::Result<(), ApiFailure> {
    let signer = Signer {
        device: &c.device,
        key: &c.key,
    };
    Client::new(c.server.clone(), VERSION).post_empty(LOGOUT, Some(&signer))
}

mod login;
mod logout;
mod renew;
mod sources;
mod status;

pub use login::login;
pub(in crate::commands) use login::{login_with, server_address};
pub use logout::logout;
pub(super) use logout::{Disconnected, Revoked, disconnect};
pub(super) use renew::renew;
pub(in crate::commands) use sources::{Enabled, enable_with};
pub use sources::{disable, enable};
pub use status::status;
