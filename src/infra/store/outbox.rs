//! The send side of `state.db`: what is waiting, and what one answer from the server changes.
use super::{Result, Store};
use crate::contract::Iso;
use crate::infra::clock::now_ms;
use rusqlite::{Transaction, TransactionBehavior, params};
use std::collections::BTreeSet;

/// How long `status` shows what was refused: nothing can be done about it, so after this long
/// with nothing new it goes. In `sync_state`, the unix ms of the last refusal.
pub const REFUSED_KEEP_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const REFUSED_AT: &str = "rejectedAt";

/// Counts what was refused, and when.
fn note_refused(tx: &Transaction, refused: &[(String, u64)], now_ms: i64) -> Result<()> {
    if refused.is_empty() {
        return Ok(());
    }
    let mut count = tx.prepare_cached(
        "INSERT INTO rejected(code, count) VALUES(?1, ?2)
         ON CONFLICT(code) DO UPDATE SET count = count + excluded.count",
    )?;
    for (code, n) in refused {
        count.execute(params![code, *n as i64])?;
    }
    tx.execute(
        "INSERT INTO sync_state(key, value) VALUES(?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![REFUSED_AT, now_ms.to_string()],
    )?;
    Ok(())
}

/// Takes the refusals off once the last one is old. One counted before its time was kept, or by a
/// clock that ran ahead, is taken as of now.
fn forget_old_refusals(tx: &Transaction, now_ms: i64) -> Result<()> {
    tx.execute(
        "INSERT INTO sync_state(key, value) SELECT ?1, ?2 WHERE EXISTS(SELECT 1 FROM rejected)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value
             WHERE CAST(value AS INTEGER) > CAST(excluded.value AS INTEGER)",
        params![REFUSED_AT, now_ms.to_string()],
    )?;
    let old = tx.execute(
        "DELETE FROM sync_state WHERE key = ?1 AND CAST(value AS INTEGER) < ?2",
        params![REFUSED_AT, now_ms - REFUSED_KEEP_MS],
    )?;
    if old > 0 {
        tx.execute("DELETE FROM rejected", [])?;
    }
    Ok(())
}

/// One buffered observation, as stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Queued {
    pub id: i64,
    pub payload: String,
    /// Unix ms of when it entered the buffer.
    pub queued_at: i64,
}

/// What is read for one batch: observations and coverage reports, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Batch {
    pub items: Vec<Queued>,
    /// `(id, payload)`.
    pub coverage: Vec<(i64, String)>,
}

/// Everything one answer changes, applied in one transaction: either all of it or none.
#[derive(Clone, Debug, Default)]
pub struct Change {
    pub remove_items: Vec<i64>,
    /// Back to the end of the queue with the same age.
    pub requeue: Vec<Queued>,
    pub remove_coverage: Vec<i64>,
    /// Counts to add by code.
    pub rejected: Vec<(String, u64)>,
    /// Drop every buffered observation of these (source, external session id).
    pub discard_sessions: BTreeSet<(String, String)>,
}

/// The `sync_state` key of the last answer to "what did the company authorize", reused for a
/// few minutes by `sync`.
pub const GRANTS: &str = "grantsView";
/// The same answer, kept after it is too old to be reused: what `sync --dry-run` goes by,
/// since it asks nothing.
pub const LAST_GRANTS: &str = "lastAuthorization";

impl Store {
    /// Forgets the saved authorization answer: the next `sync` asks the server.
    pub fn forget_grants(&self) -> Result<()> {
        self.sync_delete(&[GRANTS])
    }

    /// The oldest observations of the given sources with `id <= up_to`, at most `limit`.
    /// `up_to` keeps an item put back this run from being taken again in the same run. One made
    /// after `latest` stays where it is: this clock is behind, and it goes once the clock is right.
    pub fn queued(
        &self,
        sources: &[&str],
        up_to: i64,
        latest: Iso,
        limit: usize,
    ) -> Result<Vec<Queued>> {
        let mut out = Vec::new();
        let mut q = self.conn.prepare_cached(
            "SELECT id, payload, queued_at FROM spool
             WHERE id <= ?1 AND json_extract(payload, '$.source') = ?2
               AND COALESCE(json_extract(payload, '$.occurredAt'), '') <= ?4
             ORDER BY id LIMIT ?3",
        )?;
        // One query per source, merged by id: the list of sources is short.
        for source in sources {
            let rows = q.query_map(
                params![up_to, source, limit as i64, latest.to_string()],
                |r| {
                    Ok(Queued {
                        id: r.get(0)?,
                        payload: r.get(1)?,
                        queued_at: r.get(2)?,
                    })
                },
            )?;
            for row in rows {
                out.push(row?);
            }
        }
        out.sort_by_key(|i| i.id);
        out.truncate(limit);
        Ok(out)
    }

    /// The oldest coverage reports of the given sources, at most `limit`.
    pub fn queued_coverage(&self, sources: &[&str], limit: usize) -> Result<Vec<(i64, String)>> {
        let mut out = Vec::new();
        let mut q = self.conn.prepare_cached(
            "SELECT id, payload FROM pending_coverage
             WHERE json_extract(payload, '$.source') = ?1 ORDER BY id LIMIT ?2",
        )?;
        for source in sources {
            let rows = q.query_map(params![source, limit as i64], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
            for row in rows {
                out.push(row?);
            }
        }
        out.sort_by_key(|c| c.0);
        out.truncate(limit);
        Ok(out)
    }

    /// How many observations of a source are buffered.
    pub fn queued_count(&self, source: &str) -> Result<u64> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM spool WHERE json_extract(payload, '$.source') = ?1",
            [source],
            |r| r.get(0),
        )?;
        Ok(u64::try_from(n).unwrap_or(0))
    }

    /// How many buffered observations were made after `latest`.
    pub fn ahead_count(&self, latest: Iso) -> Result<u64> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM spool WHERE json_extract(payload, '$.occurredAt') > ?1",
            [latest.to_string()],
            |r| r.get(0),
        )?;
        Ok(u64::try_from(n).unwrap_or(0))
    }

    /// Drops, and counts, what is still after `latest` though it entered the buffer more than
    /// `keep_ms` before `now_ms`: the date in it is wrong, not the clock. What entered under a
    /// clock that ran ahead entered now, or it would never be old enough.
    pub fn drop_ahead(&mut self, latest: Iso, now_ms: i64, keep_ms: i64) -> Result<u64> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE spool SET queued_at = ?1 WHERE queued_at > ?1",
            [now_ms],
        )?;
        let dropped = tx.execute(
            "DELETE FROM spool
             WHERE queued_at < ?2 AND json_extract(payload, '$.occurredAt') > ?1",
            params![latest.to_string(), now_ms - keep_ms],
        )? as u64;
        forget_old_refusals(&tx, now_ms)?;
        if dropped > 0 {
            note_refused(&tx, &[("INVALID_LOCAL".into(), dropped)], now_ms)?;
        }
        tx.commit()?;
        Ok(dropped)
    }

    /// Whether all of these observations and coverage reports are still buffered.
    pub fn holds(&self, items: &[i64], coverage: &[i64]) -> Result<bool> {
        for (table, ids) in [("spool", items), ("pending_coverage", coverage)] {
            let mut query = self
                .conn
                .prepare_cached(&format!("SELECT 1 FROM {table} WHERE id = ?1"))?;
            for id in ids {
                if !query.exists([id])? {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// The highest id ever given in the buffer: the end of the queue as this run found it.
    /// Anything put back later gets a higher one.
    pub fn queue_end(&self) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'spool'), 0)",
            [],
            |r| r.get(0),
        )?)
    }

    pub fn apply(&mut self, change: &Change) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut delete = tx.prepare_cached("DELETE FROM spool WHERE id = ?1")?;
            for id in &change.remove_items {
                delete.execute([id])?;
            }
            // Put back after the end, in the order they had, keeping how old they are and
            // their folders. One gone already (`disable` or a folder left out while it was on
            // its way) copies nothing and stays gone.
            let mut copy = tx.prepare_cached(
                "INSERT INTO spool(payload, queued_at, folder, begun_in)
                 SELECT payload, queued_at, folder, begun_in FROM spool WHERE id = ?1",
            )?;
            for item in &change.requeue {
                copy.execute([item.id])?;
                delete.execute([item.id])?;
            }
            let mut delete = tx.prepare_cached("DELETE FROM pending_coverage WHERE id = ?1")?;
            for id in &change.remove_coverage {
                delete.execute([id])?;
            }
        }
        note_refused(&tx, &change.rejected, now_ms())?;
        for (source, session) in &change.discard_sessions {
            tx.execute(
                "DELETE FROM spool WHERE json_extract(payload, '$.source') = ?1
                   AND json_extract(payload, '$.externalSessionId') = ?2",
                params![source, session],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn sync_set(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO sync_state(key, value) VALUES(?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn sync_delete(&self, keys: &[&str]) -> Result<()> {
        for key in keys {
            self.conn
                .execute("DELETE FROM sync_state WHERE key = ?1", [key])?;
        }
        Ok(())
    }
}
