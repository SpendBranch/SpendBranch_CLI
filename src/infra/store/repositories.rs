//! The repository of the folders sessions were made in, kept by a hash of the folder for when it
//! is gone.
use super::{Result, SEEN_KEEP_MS, Store};
use crate::contract::Iso;
use rusqlite::{Connection, params};
use std::collections::HashMap;

/// Remembers what git said at `at`, and forgets what was not seen for as long as an event key
/// is kept.
pub(super) fn write(conn: &Connection, found: &[(u64, String)], at: Iso) -> Result<()> {
    let mut upsert = conn.prepare_cached(
        "INSERT INTO folder_repository(folder_hash, repository, seen_ms) VALUES(?1, ?2, ?3)
         ON CONFLICT(folder_hash) DO UPDATE SET repository = excluded.repository,
                                                seen_ms = excluded.seen_ms",
    )?;
    for (hash, repository) in found {
        upsert.execute(params![*hash as i64, repository, at.millis()])?;
    }
    conn.execute(
        "DELETE FROM folder_repository WHERE seen_ms < ?1",
        [at.millis() - SEEN_KEEP_MS],
    )?;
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

    pub fn remember_repositories(&self, found: &[(u64, String)], at: Iso) -> Result<()> {
        write(&self.conn, found, at)
    }
}
