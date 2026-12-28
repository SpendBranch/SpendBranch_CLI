//! What readers leave behind: the buffer, pending coverage, seen keys and cursors, all
//! committed together.
use super::{Result, Store, account::paused, filter, repositories, session_accounts};
use crate::contract::{CoverageReport, Iso, Source};
use crate::sources::folders::Folder;
use crate::sources::outcome::{ReadOutcome, ReaderState};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

/// How long an event key is remembered.
pub use crate::sources::outcome::SEEN_KEEP_MS;

/// Buffer ceiling. Past it nothing is discarded: the reader records a `buffer_full` gap. One read
/// bigger than all of it (a long history, the first time) goes in whole while nothing of its
/// agent waits: it would never fit otherwise.
#[derive(Clone, Copy, Debug)]
pub struct SpoolLimits {
    pub items: u64,
    pub bytes: u64,
}

impl Default for SpoolLimits {
    fn default() -> Self {
        Self {
            items: 100_000,
            bytes: 50 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Commit {
    Stored,
    /// The buffer has no room: nothing was written, so the same data is read again later.
    Full,
    /// The source was turned off, or the folder filter changed, while it was being read:
    /// nothing was written.
    Dropped,
}

impl Store {
    /// What a reader starts from. The seen keys are not loaded: they can be hundreds of
    /// thousands, and most reads touch only a few, so the reader asks one at a time.
    pub fn reader_state(&self, source: Source) -> Result<ReaderState<'_>> {
        let name = source.name();
        let mut cursors = std::collections::HashMap::new();
        let mut q = self
            .conn
            .prepare_cached("SELECT key, data FROM cursor WHERE source = ?1")?;
        for row in q.query_map([name], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (key, data) = row?;
            cursors.insert(key, data);
        }
        let mut unsupported = std::collections::HashSet::new();
        let mut q = self
            .conn
            .prepare_cached("SELECT path FROM unsupported_file WHERE source = ?1")?;
        for row in q.query_map([name], |r| r.get::<_, String>(0))? {
            unsupported.insert(row?);
        }
        let untested = self
            .conn
            .query_row(
                "SELECT untested_version FROM source WHERE name = ?1",
                [name],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let skip_before: Option<i64> = self
            .conn
            .query_row(
                "SELECT skip_before FROM source WHERE name = ?1",
                [name],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let conn = &self.conn;
        let is_seen = move |hash: u64| {
            // A failed lookup counts as "not seen": sending an event twice counts it once, and the
            // opposite mistake would lose it.
            conn.prepare_cached("SELECT 1 FROM seen WHERE source = ?1 AND key_hash = ?2")
                .and_then(|mut q| q.exists(params![name, hash as i64]))
                .unwrap_or(false)
        };
        let mut state = ReaderState::new(cursors, unsupported, untested, is_seen);
        state.skip_before = skip_before.and_then(Iso::from_millis);
        state.filter = self.folder_filter()?;
        state.repositories = self.repositories()?;
        if source == Source::ClaudeCode {
            state.account = session_accounts::last_seen(&self.conn)?;
            state.session_accounts = self.session_accounts()?;
        }
        Ok(state)
    }

    /// How many event keys are remembered for a source.
    pub fn seen_count(&self, source: Source) -> Result<u64> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM seen WHERE source = ?1",
            [source.name()],
            |r| r.get(0),
        )?;
        Ok(n as u64)
    }

    /// Buffer, pending coverage, seen keys and cursors in ONE transaction. Either all of it
    /// is saved or none: a crash before the commit repeats the read, a crash after it finds the cursor already moved.
    ///
    /// A changed local account is saved first and on its own: a read that keeps nothing still saw
    /// it, and forgetting that would let a switch there and back pass unnoticed. A crash after it
    /// is harmless, as the same events are read again and judged against it.
    pub fn commit_read(&mut self, outcome: &ReadOutcome, limits: SpoolLimits) -> Result<Commit> {
        if let Some(account) = &outcome.account {
            let tx = self
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            session_accounts::notice(&tx, &account.account, outcome.read_at)?;
            tx.commit()?;
        }
        // An event more than a day ahead of this clock cannot be right: it never enters the buffer.
        let latest = outcome.read_at.millis() + crate::sync::CLOCK_SKEW_CAP_MS;
        let mut size = Size::default();
        for observation in entering(outcome, latest).map(|(_, o)| o) {
            serde_json::to_writer(&mut size, observation)?;
            size.items += 1;
        }
        // Immediate: take the write lock now, waiting for it. A transaction that starts as a
        // read and later wants to write fails at once if another process wrote in between.
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if paused(&tx, outcome.source.name())? || filter::version(&tx)? != outcome.filter_version {
            return Ok(Commit::Dropped);
        }
        if !fits(&tx, outcome.source.name(), &size, limits)? {
            return Ok(Commit::Full); // the transaction is dropped: nothing is written
        }
        let name = outcome.source.name();
        write_buffer(&tx, outcome, latest, size.items)?;
        write_seen(&tx, name, outcome)?;
        write_cursors(&tx, name, outcome)?;
        write_unsupported(&tx, name, outcome)?;
        // A `logout` during the read forgot the repositories: they are not to come back.
        if repositories::connected(&tx)? {
            repositories::write(&tx, &outcome.repositories, outcome.read_at)?;
        }
        tx.execute(
            "INSERT INTO source(name, last_read_at, untested_version) VALUES(?1, ?2, ?3)
             ON CONFLICT(name) DO UPDATE SET last_read_at = excluded.last_read_at,
                                             untested_version = excluded.untested_version",
            params![name, outcome.read_at.to_string(), outcome.untested_version],
        )?;
        tx.commit()?;
        Ok(Commit::Stored)
    }

    /// Records gaps without touching cursors, e.g. `buffer_full` after a refused commit.
    pub fn add_pending_coverage(&mut self, reports: &[CoverageReport]) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut insert =
                tx.prepare_cached("INSERT INTO pending_coverage(payload) VALUES(?1)")?;
            for report in reports {
                insert.execute([serde_json::to_string(report)?])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Records the gap of a read the full buffer refused. While nothing of the source was read
    /// in between, the gap already waiting grows instead of getting a neighbour.
    pub fn add_full_gap(&mut self, gap: &CoverageReport, last_read: Option<Iso>) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let waiting: Vec<(i64, String)> = {
            let mut query = tx.prepare_cached(
                "SELECT id, payload FROM pending_coverage
                 WHERE json_extract(payload, '$.source') = ?1
                   AND json_extract(payload, '$.reason') = 'buffer_full'",
            )?;
            let rows = query.query_map([gap.source().name()], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut from = gap.from();
        for (id, payload) in waiting {
            let Ok(before) = serde_json::from_str::<CoverageReport>(&payload) else {
                continue;
            };
            if last_read.is_none_or(|read| before.to() >= read) {
                from = from.min(before.from());
                tx.execute("DELETE FROM pending_coverage WHERE id = ?1", [id])?;
            }
        }
        let whole = CoverageReport::new(gap.source(), from, gap.to(), gap.state());
        tx.execute(
            "INSERT INTO pending_coverage(payload) VALUES(?1)",
            [serde_json::to_string(whole.as_ref().unwrap_or(gap))?],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Items waiting in the buffer and the coverage reports waiting to be sent.
    pub fn pending_counts(&self) -> Result<(u64, u64)> {
        let one = |sql: &str| -> Result<u64> {
            Ok(self.conn.query_row(sql, [], |r| r.get::<_, i64>(0))? as u64)
        };
        Ok((
            one("SELECT items FROM spool_size")?,
            one("SELECT COUNT(*) FROM pending_coverage")?,
        ))
    }
}

/// The observations that go into the buffer, each with its place in the read: one made after
/// `latest` stays out.
fn entering(
    outcome: &ReadOutcome,
    latest: i64,
) -> impl Iterator<Item = (usize, &crate::contract::UsageObservation)> {
    let all = outcome.observations.iter().enumerate();
    all.filter(move |(_, o)| o.occurred_at.millis() <= latest)
}

/// How much the observations take as text, counted without keeping the text.
#[derive(Default)]
struct Size {
    items: u64,
    bytes: u64,
}

impl std::io::Write for Size {
    fn write(&mut self, text: &[u8]) -> std::io::Result<usize> {
        self.bytes += text.len() as u64;
        Ok(text.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Whether the new payloads fit in the buffer, by count and by size (see [`SpoolLimits`]).
fn fits(tx: &Transaction, source: &str, size: &Size, limits: SpoolLimits) -> Result<bool> {
    if size.items == 0 {
        return Ok(true);
    }
    let (items, bytes): (i64, i64) =
        tx.query_row("SELECT items, bytes FROM spool_size", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    let (count, added) = (size.items, size.bytes + size.items);
    if items as u64 + count <= limits.items && bytes as u64 + added <= limits.bytes {
        return Ok(true);
    }
    let never_fits = count > limits.items || added > limits.bytes;
    Ok(never_fits && !waits(tx, source)?)
}

/// Whether anything of this agent is in the buffer.
fn waits(tx: &Transaction, source: &str) -> Result<bool> {
    let mut query =
        tx.prepare_cached("SELECT 1 FROM spool WHERE json_extract(payload, '$.source') = ?1")?;
    Ok(query.exists([source])?)
}

/// The observations and the coverage reports, and the count of events turned away for being in
/// the future.
fn write_buffer(tx: &Transaction, outcome: &ReadOutcome, latest: i64, entered: u64) -> Result<()> {
    let mut insert = tx.prepare_cached(
        "INSERT INTO spool(payload, queued_at, folder, begun_in) VALUES(?1, ?2, ?3, ?4)",
    )?;
    let text = |folder: Option<&Folder>| folder.map(serde_json::to_string).transpose();
    for (i, observation) in entering(outcome, latest) {
        // Written out row by row: the texts of every row at once are a lot to hold.
        insert.execute(params![
            serde_json::to_string(observation)?,
            outcome.read_at.millis(),
            text(outcome.folders.get(i).and_then(Option::as_deref))?,
            text(outcome.named_by.get(&i).map(|f| &**f))?
        ])?;
    }
    let future = outcome.observations.len() as i64 - entered as i64;
    if future > 0 {
        tx.execute(
            "INSERT INTO rejected(code, count) VALUES('INVALID_LOCAL', ?1)
             ON CONFLICT(code) DO UPDATE SET count = count + excluded.count",
            [future],
        )?;
    }
    let mut insert = tx.prepare_cached("INSERT INTO pending_coverage(payload) VALUES(?1)")?;
    for report in &outcome.coverage {
        insert.execute([serde_json::to_string(report)?])?;
    }
    Ok(())
}

/// Keys older than the window are not worth keeping: they are skipped instead of inserted and
/// deleted.
fn write_seen(tx: &Transaction, name: &str, outcome: &ReadOutcome) -> Result<()> {
    let cutoff = (outcome.read_at.millis() - SEEN_KEEP_MS).max(0);
    let mut insert = tx.prepare_cached(
        "INSERT OR IGNORE INTO seen(source, key_hash, occurred_ms) VALUES(?1, ?2, ?3)",
    )?;
    for (hash, at) in outcome.seen.iter().filter(|(_, at)| at.millis() >= cutoff) {
        insert.execute(params![name, *hash as i64, at.millis()])?;
    }
    tx.execute(
        "DELETE FROM seen WHERE source = ?1 AND occurred_ms < ?2",
        params![name, cutoff],
    )?;
    Ok(())
}

fn write_cursors(tx: &Transaction, name: &str, outcome: &ReadOutcome) -> Result<()> {
    let mut delete = tx.prepare_cached("DELETE FROM cursor WHERE source = ?1 AND key = ?2")?;
    for key in &outcome.cursor_remove {
        delete.execute(params![name, key])?;
    }
    let mut upsert = tx.prepare_cached(
        "INSERT INTO cursor(source, key, data) VALUES(?1, ?2, ?3)
         ON CONFLICT(source, key) DO UPDATE SET data = excluded.data",
    )?;
    for (key, data) in &outcome.cursor_set {
        upsert.execute(params![name, key, data])?;
    }
    Ok(())
}

fn write_unsupported(tx: &Transaction, name: &str, outcome: &ReadOutcome) -> Result<()> {
    tx.execute("DELETE FROM unsupported_file WHERE source = ?1", [name])?;
    let mut insert =
        tx.prepare_cached("INSERT OR IGNORE INTO unsupported_file(source, path) VALUES(?1, ?2)")?;
    for path in &outcome.unsupported_files {
        insert.execute(params![name, path])?;
    }
    Ok(())
}
