//! The account each Claude Code session was seen running under. Session files rarely say it, and
//! a computer may use more than one account at the same time.
use super::{CLAUDE_ACCOUNT, Result, SEEN_KEEP_MS, Store, account::paused, filter};
use crate::contract::{Iso, Source};
use crate::sources::key_hash;
use crate::sources::outcome::{LocalAccount, SeenAccount};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::collections::HashMap;

/// The account last seen logged in, by a read or by the hook.
pub(super) fn last_seen(conn: &Connection) -> Result<Option<SeenAccount>> {
    let saved: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [CLAUDE_ACCOUNT],
            |r| r.get(0),
        )
        .optional()?;
    Ok(saved.and_then(|j| serde_json::from_str(&j).ok()))
}

/// `account` was found logged in at `at`. Judged against what is saved now: the hook and a read
/// may each have seen another one meanwhile.
pub(super) fn notice(conn: &Connection, account: &str, at: Iso) -> Result<()> {
    let before = last_seen(conn)?;
    let noticed = SeenAccount::noticed(before.as_ref(), account, at);
    if before.as_ref() != Some(&noticed) {
        conn.execute(
            "INSERT INTO meta(key, value) VALUES(?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![CLAUDE_ACCOUNT, serde_json::to_string(&noticed)?],
        )?;
    }
    Ok(())
}

impl Store {
    /// By the hash of the session: its account, or `None` when it ran under more than one.
    pub(super) fn session_accounts(&self) -> Result<HashMap<u64, Option<LocalAccount>>> {
        let mut query = self
            .conn
            .prepare_cached("SELECT session_hash, account, subscription FROM session_account")?;
        let rows = query.query_map([], |r| {
            let account = r.get::<_, Option<String>>(1)?;
            let subscription = r.get(2)?;
            Ok((
                r.get::<_, i64>(0)? as u64,
                account.map(|account| LocalAccount {
                    account,
                    subscription,
                }),
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Remembers that `session` runs under `account`, under this version of the folder filter.
    /// Nothing is kept when the device is disconnected, the agent paused or the filter changed.
    pub fn remember_session_account(
        &mut self,
        filter_version: i64,
        session: &str,
        account: &LocalAccount,
        at: Iso,
    ) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let connected = tx
            .prepare("SELECT 1 FROM meta WHERE key = 'device_id'")?
            .exists([])?;
        if !connected
            || paused(&tx, Source::ClaudeCode.name())?
            || filter::version(&tx)? != filter_version
        {
            return Ok(());
        }
        notice(&tx, &account.account, at)?;
        tx.execute(
            "INSERT INTO session_account(session_hash, account, subscription, seen_ms)
             VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(session_hash) DO UPDATE SET
                 account = CASE WHEN account = excluded.account THEN account END,
                 subscription = excluded.subscription, seen_ms = excluded.seen_ms",
            params![
                key_hash(session) as i64,
                account.account,
                account.subscription,
                at.millis()
            ],
        )?;
        tx.execute(
            "DELETE FROM session_account WHERE seen_ms < ?1",
            [at.millis() - SEEN_KEEP_MS],
        )?;
        tx.commit()?;
        Ok(())
    }
}
