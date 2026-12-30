//! The folder filter in `state.db`: every version of the rule, and the cleaning of the buffer
//! when it changes.
use super::{Result, Store, repositories};
use crate::contract::Iso;
use crate::sources::folders::{Filter, Folder, Rule, UNDATED};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

/// Changes with every change of the rule; 0 while the person never chose.
pub(super) fn version(conn: &Connection) -> Result<i64> {
    Ok(
        conn.query_row("SELECT COALESCE(MAX(id), 0) FROM folder_rule", [], |r| {
            r.get(0)
        })?,
    )
}

impl Store {
    pub fn folder_filter(&self) -> Result<Filter> {
        let mut query = self
            .conn
            .prepare_cached("SELECT id, since_ms, rule FROM folder_rule ORDER BY id")?;
        let rows = query.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let (mut revisions, mut version) = (Vec::new(), 0);
        for row in rows {
            let (id, since, text) = row?;
            // A rule that cannot be read stops everything: guessing could send what the
            // person left out.
            revisions.push((since, serde_json::from_str::<Rule>(&text)?));
            version = id;
        }
        Ok(Filter::new(revisions, version))
    }

    /// The rule in force, when it is from a time that has not come or from before an older one,
    /// was saved under a wrong clock, or the older one was. It counts from now, and all of those in
    /// doubt count together up to now: nothing done under any of them gets out later. A clock
    /// behind the last `sync` is itself the wrong one, and changes nothing.
    pub fn settle_folder_rules(&self, now_ms: i64) -> Result<()> {
        let last = self.sync_get("lastSyncAt")?;
        if last.is_some_and(|at| Iso::parse(&at).is_some_and(|at| at.millis() > now_ms)) {
            return Ok(());
        }
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let wrong: Option<(i64, i64)> = tx
            .query_row(
                "SELECT id, since_ms FROM folder_rule AS last
                 WHERE id = (SELECT MAX(id) FROM folder_rule)
                   AND (since_ms > ?1 OR EXISTS (
                       SELECT 1 FROM folder_rule AS older
                       WHERE older.since_ms > last.since_ms AND older.since_ms < ?2))",
                [now_ms, UNDATED],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((id, since)) = wrong {
            tx.execute(
                "UPDATE folder_rule SET since_ms = ?1 WHERE since_ms > ?2 OR id = ?3",
                [UNDATED, since.min(now_ms), id],
            )?;
            tx.execute(
                "INSERT INTO folder_rule(since_ms, rule)
                 SELECT ?1, rule FROM folder_rule WHERE id = ?2",
                [now_ms, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Puts `rule` in force from `since_ms` and, in the same transaction, takes out of the
    /// buffer what it leaves out. Returns how many observations were dropped.
    pub fn set_folder_rule(&mut self, rule: &Rule, since_ms: i64) -> Result<u64> {
        let text = serde_json::to_string(rule)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO folder_rule(since_ms, rule) VALUES(?1, ?2)",
            params![since_ms, text],
        )?;
        let (mut dropped, mut unnamed) = (Vec::new(), Vec::new());
        {
            let mut query = tx.prepare("SELECT id, folder, begun_in FROM spool ORDER BY id")?;
            let rows = query.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?;
            let takes = |text: Option<String>| {
                let folder: Option<Folder> = text.and_then(|f| serde_json::from_str(&f).ok());
                rule.takes(folder.as_ref())
            };
            for row in rows {
                let (id, folder, begun_in) = row?;
                if !takes(folder) {
                    dropped.push(id);
                } else if begun_in.is_some() && !takes(begun_in) {
                    unnamed.push(id);
                }
            }
        }
        // The usage stays, without the repository and the branch of the folder left out. It gets
        // a new id: a batch already made from the old text is not sent again.
        for id in &unnamed {
            tx.execute(
                "INSERT INTO spool(payload, queued_at, folder)
                 SELECT json_remove(payload, '$.repository', '$.branch'), queued_at, folder
                 FROM spool WHERE id = ?1",
                [id],
            )?;
            tx.execute("DELETE FROM spool WHERE id = ?1", [id])?;
        }
        for id in &dropped {
            tx.execute("DELETE FROM spool WHERE id = ?1", [id])?;
        }
        repositories::forget_all(&tx)?;
        // A waiting report may carry the hours of what is now left out. A full buffer is
        // about no folder, so that gap stays.
        if rule.filters() {
            tx.execute(
                "DELETE FROM pending_coverage
                 WHERE json_extract(payload, '$.reason') IS NOT 'buffer_full'",
                [],
            )?;
        }
        tx.commit()?;
        Ok(dropped.len() as u64)
    }
}
