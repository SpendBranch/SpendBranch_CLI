//! The repository of the folders sessions were made in, kept by a hash of the folder for when it
//! is gone.
use super::{Result, SEEN_KEEP_MS, Store, account::paused, filter};
use crate::contract::{Iso, Source};
use rusqlite::{Connection, TransactionBehavior, params};
use std::collections::HashMap;

/// Remembers what git said at `at`, and forgets the folders that have no repository any more and
/// what was not seen for as long as an event key is kept.
pub(super) fn write(conn: &Connection, found: &[(u64, Option<String>)], at: Iso) -> Result<()> {
    let mut upsert = conn.prepare_cached(
        "INSERT INTO folder_repository(folder_hash, repository, seen_ms) VALUES(?1, ?2, ?3)
         ON CONFLICT(folder_hash) DO UPDATE SET repository = excluded.repository,
                                                seen_ms = excluded.seen_ms",
    )?;
    let mut forget = conn.prepare_cached("DELETE FROM folder_repository WHERE folder_hash = ?1")?;
    for (hash, repository) in found {
        match repository {
            Some(name) => upsert.execute(params![*hash as i64, name, at.millis()])?,
            None => forget.execute([*hash as i64])?,
        };
    }
    conn.execute(
        "DELETE FROM folder_repository WHERE seen_ms < ?1",
        [at.millis() - SEEN_KEEP_MS],
    )?;
    Ok(())
}

/// Whether this computer is still connected to an account.
pub(super) fn connected(conn: &Connection) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM meta WHERE key = 'device_id'")?
        .exists([])?)
}

/// Only a hash says whose folder each one is, so they cannot be told apart: all are forgotten,
/// and learned again. The accounts of the sessions made in them go too.
pub(super) fn forget_all(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM folder_repository", [])?;
    conn.execute("DELETE FROM session_account", [])?;
    Ok(())
}

impl Store {
    pub fn repositories(&self) -> Result<HashMap<u64, String>> {
        let mut query = self
            .conn
            .prepare_cached("SELECT folder_hash, repository FROM folder_repository")?;
        let rows = query.query_map([], |r| Ok((r.get::<_, i64>(0)? as u64, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Outside a read of `source`, under this version of the folder filter. Nothing is kept when
    /// git took so long that the device was disconnected, the source paused or the filter changed.
    pub fn remember_repositories(
        &mut self,
        source: Source,
        filter_version: i64,
        found: &[(u64, Option<String>)],
        at: Iso,
    ) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if connected(&tx)?
            && !paused(&tx, source.name())?
            && filter::version(&tx)? == filter_version
        {
            write(&tx, found, at)?;
            tx.commit()?;
        }
        Ok(())
    }

    /// For a computer that stops collecting: nothing would let the old ones expire.
    pub fn forget_repositories(&self) -> Result<()> {
        forget_all(&self.conn)
    }
}
