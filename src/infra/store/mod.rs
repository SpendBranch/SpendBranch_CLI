//! `state.db`: the single local SQLite file that holds all device state.
//! This file opens and migrates the database and keeps small facts (`meta`, sources);
//! what readers leave behind (buffer, cursors, seen keys) is in `reads`.
mod account;
mod filter;
mod outbox;
mod reads;
mod repositories;
mod session_accounts;

use super::private_fs;
use crate::contract::{Iso, Source};
use rusqlite::{Connection, ErrorCode, OptionalExtension, TransactionBehavior, params};
use std::{
    fmt, io,
    path::Path,
    thread,
    time::{Duration, Instant},
};

pub use outbox::{Batch, Change, GRANTS, LAST_GRANTS, Queued};
pub use reads::{Commit, SEEN_KEEP_MS, SpoolLimits};

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Sqlite(rusqlite::Error),
    Json(serde_json::Error),
    /// `state.db` was written by a newer build; opening it could corrupt it.
    NewerSchema {
        found: i64,
        known: usize,
    },
    /// `user_version` is negative: the file was edited by hand.
    BadSchemaVersion(i64),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Sqlite(e) => match e.sqlite_error_code() {
                Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => f.write_str(
                    "another `spendbranch` command is using the local state. Nothing was lost: try again in a moment",
                ),
                Some(ErrorCode::DiskFull) => f.write_str(
                    "the disk is full. Nothing was lost: free some space and try again",
                ),
                Some(ErrorCode::ReadOnly | ErrorCode::CannotOpen | ErrorCode::PermissionDenied) => {
                    f.write_str("the local state cannot be opened or changed: check the permissions of the data folder")
                }
                Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => f.write_str(
                    "the local state is damaged. Run `spendbranch uninstall`, revoke the device in \"My devices\" on the web, then install again",
                ),
                _ => write!(f, "{e}"),
            },
            Error::Json(e) => write!(f, "{e}"),
            Error::NewerSchema { found, known } => write!(
                f,
                "state.db is from a newer spendbranch (schema {found}, this build knows {known}). Run `spendbranch update`"
            ),
            Error::BadSchemaVersion(found) => {
                write!(f, "state.db has an invalid schema version ({found})")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            Error::Sqlite(e) => Some(e),
            Error::Json(e) => Some(e),
            Error::NewerSchema { .. } | Error::BadSchemaVersion(_) => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Sqlite(e)
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Json(e)
    }
}

/// The `meta` key of the local Claude account as last seen.
const CLAUDE_ACCOUNT: &str = "claude_account";

/// How long to wait for another process that holds the database.
const BUSY_WAIT: Duration = Duration::from_secs(5);

/// Index = schema version - 1. Never edit an applied entry: append a new one.
const MIGRATIONS: &[&str] = &[
    "
    CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT) WITHOUT ROWID;
    CREATE TABLE sync_state(key TEXT PRIMARY KEY, value TEXT) WITHOUT ROWID;
    CREATE TABLE rejected(code TEXT PRIMARY KEY, count INTEGER NOT NULL) WITHOUT ROWID;
    CREATE TABLE source(
        name TEXT PRIMARY KEY, enabled_since TEXT, observed_until TEXT,
        last_read_at TEXT, untested_version TEXT) WITHOUT ROWID;
    CREATE TABLE cursor(source TEXT, key TEXT, data TEXT, PRIMARY KEY(source, key)) WITHOUT ROWID;
    CREATE TABLE unsupported_file(source TEXT, path TEXT, PRIMARY KEY(source, path)) WITHOUT ROWID;
    CREATE TABLE seen(
        source TEXT, key_hash INTEGER, occurred_ms INTEGER NOT NULL,
        PRIMARY KEY(source, key_hash)) WITHOUT ROWID;
    CREATE TABLE spool(id INTEGER PRIMARY KEY, payload TEXT NOT NULL);
    CREATE TABLE pending_coverage(id INTEGER PRIMARY KEY, payload TEXT NOT NULL);
",
    "
    -- The age of a buffered item (unix ms of when it entered): the 24 h cap on CLOCK_SKEW.
    -- What was already there counts as entering now.
    -- AUTOINCREMENT: an id is never used twice, so an item put back lands after everything
    -- this run found, even if the table was emptied first.
    CREATE TABLE spool_new(id INTEGER PRIMARY KEY AUTOINCREMENT, payload TEXT NOT NULL,
        queued_at INTEGER NOT NULL);
    INSERT INTO spool_new(id, payload, queued_at)
        SELECT id, payload, CAST(strftime('%s', 'now') AS INTEGER) * 1000 FROM spool;
    DROP TABLE spool;
    ALTER TABLE spool_new RENAME TO spool;
",
    "
    -- Sending reads the buffer one source at a time, oldest first: an index on the source in
    -- the payload, the same expression the queries use, so every way a row is written is
    -- covered without a column to keep in step.
    CREATE INDEX spool_source ON spool(json_extract(payload, '$.source'), id);
    CREATE INDEX pending_coverage_source
        ON pending_coverage(json_extract(payload, '$.source'), id);
    -- Every read deletes the keys of its source that are past the window, by age.
    CREATE INDEX seen_age ON seen(source, occurred_ms);
    -- The size of the buffer, kept by the database on every insert, delete and change, so the
    -- check before each read does not add up the whole buffer.
    CREATE TABLE spool_size(id INTEGER PRIMARY KEY CHECK (id = 1),
        items INTEGER NOT NULL, bytes INTEGER NOT NULL);
    INSERT INTO spool_size(id, items, bytes)
        SELECT 1, COUNT(*), COALESCE(SUM(LENGTH(payload) + 1), 0) FROM spool;
    CREATE TRIGGER spool_size_insert AFTER INSERT ON spool BEGIN
        UPDATE spool_size SET items = items + 1, bytes = bytes + LENGTH(new.payload) + 1;
    END;
    CREATE TRIGGER spool_size_delete AFTER DELETE ON spool BEGIN
        UPDATE spool_size SET items = items - 1, bytes = bytes - LENGTH(old.payload) - 1;
    END;
    CREATE TRIGGER spool_size_update AFTER UPDATE OF payload ON spool BEGIN
        UPDATE spool_size SET bytes = bytes - LENGTH(old.payload) + LENGTH(new.payload);
    END;
",
    "
    -- `disable` pauses a source: nothing of it is kept or sent, and turning it on again
    -- starts from that moment (`skip_before`, unix ms).
    ALTER TABLE source ADD COLUMN paused INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE source ADD COLUMN skip_before INTEGER;
",
    "
    -- The folder filter, with every version it had, and the folder each buffered item was made
    -- in, so a change can clean the buffer. Both stay on this machine: only `payload` is sent.
    CREATE TABLE folder_rule(id INTEGER PRIMARY KEY, since_ms INTEGER NOT NULL,
        rule TEXT NOT NULL);
    ALTER TABLE spool ADD COLUMN folder TEXT;
",
    "
    -- The repository of each folder, for a session read after its folder is gone (a git
    -- worktree). Only a hash of the folder: its name is not kept.
    CREATE TABLE folder_repository(folder_hash INTEGER PRIMARY KEY, repository TEXT NOT NULL,
        seen_ms INTEGER NOT NULL);
",
    "
    -- The folder the repository and the branch of a buffered item are of, when it is not the one
    -- the item was made in: leaving it out takes both from the item. It stays on this machine.
    ALTER TABLE spool ADD COLUMN begun_in TEXT;
",
    "
    -- The account a session was seen running under (NULL: more than one), by a hash of its id.
    CREATE TABLE session_account(session_hash INTEGER PRIMARY KEY, account TEXT,
        subscription INTEGER NOT NULL, seen_ms INTEGER NOT NULL);
",
    "
    -- The person turned this agent off with `disable`: `setup` leaves it off. `paused` alone
    -- does not say so, since another organization's login pauses every agent too.
    ALTER TABLE source ADD COLUMN turned_off INTEGER NOT NULL DEFAULT 0;
    -- What was off before this says nothing of why: it stays off.
    UPDATE source SET turned_off = paused;
",
];

const DB_FILE: &str = "state.db";

#[derive(Debug)]
pub struct Store {
    pub(super) conn: Connection,
}

impl Store {
    /// Whether `<dir>/state.db` exists yet, without creating it.
    pub fn exists(dir: &Path) -> bool {
        dir.join(DB_FILE).exists()
    }

    /// Opens (creating and migrating if needed) `<dir>/state.db`, owner-only, WAL.
    /// Safe to call from several processes at once (a hook and the scheduler, say).
    pub fn open(dir: &Path) -> Result<Self> {
        Self::open_waiting(dir, BUSY_WAIT)
    }

    /// The same, giving up after `wait` each time another process holds the database: for the
    /// hook, which an agent waits for.
    pub fn open_waiting(dir: &Path, wait: Duration) -> Result<Self> {
        private_fs::create_dir(dir)?;
        let path = dir.join(DB_FILE);
        // Create it 0600 first: SQLite gives the -wal and -shm files the same mode.
        private_fs::open(&path, false)?;
        let mut conn = Connection::open(&path)?;
        conn.busy_timeout(wait)?;
        // The file lives in the user's folder but could still be tampered with: do not let
        // a crafted schema run functions, and double-check cell sizes while reading.
        conn.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA cell_size_check = ON;")?;
        // Switching to WAL and migrating can fail with "busy" without ever consulting the busy
        // timeout when several processes start together (Windows shows it first), so both
        // are retried for a few seconds.
        retry_busy(wait, || {
            Ok(conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?)
        })?;
        // With WAL, NORMAL cannot corrupt the file; at worst the last commit is repeated,
        // and every write here is idempotent.
        conn.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA cache_size = -8192;")?;
        retry_busy(wait, || migrate(&mut conn))?;
        Ok(Self { conn })
    }

    /// A copy of the state, in memory: what is done to it never reaches the disk.
    pub fn scratch_copy(&self) -> Result<Self> {
        let mut conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA trusted_schema = OFF;")?;
        rusqlite::backup::Backup::new(&self.conn, &mut conn)?.run_to_completion(
            1024,
            Duration::from_millis(20),
            None,
        )?;
        Ok(Self { conn })
    }

    pub fn meta_get(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn meta_set(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta(key, value) VALUES(?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Stable per installation: a UUID v4 created on first use.
    pub fn installation_id(&self) -> Result<String> {
        if let Some(id) = self.meta_get("installation_id")? {
            return Ok(id);
        }
        // INSERT OR IGNORE then re-read: two processes racing both end up with the winner's id.
        self.conn.execute(
            "INSERT OR IGNORE INTO meta(key, value) VALUES('installation_id', ?1)",
            [uuid::Uuid::new_v4().to_string()],
        )?;
        self.meta_get("installation_id")?
            .ok_or(Error::Sqlite(rusqlite::Error::QueryReturnedNoRows))
    }

    /// Turns collection on for a source. Keeps the cursor if it was on before; after a pause,
    /// nothing that happened before `since` is collected.
    pub fn enable_source(&self, source: Source, since: Iso) -> Result<()> {
        self.conn.execute(
            "INSERT INTO source(name, enabled_since) VALUES(?1, ?2)
             ON CONFLICT(name) DO UPDATE SET enabled_since = excluded.enabled_since,
                 skip_before = CASE WHEN paused THEN ?3 ELSE skip_before END, paused = 0,
                 turned_off = 0",
            params![source.name(), since.to_string(), since.millis()],
        )?;
        Ok(())
    }

    /// Whether the person turned this source off, and not on again since.
    pub fn source_turned_off(&self, source: Source) -> Result<bool> {
        let off: Option<bool> = self
            .conn
            .query_row(
                "SELECT turned_off FROM source WHERE name = ?1",
                [source.name()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(off.unwrap_or(false))
    }

    pub fn source_enabled(&self, source: Source) -> Result<bool> {
        let since: Option<Option<String>> = self
            .conn
            .query_row(
                "SELECT enabled_since FROM source WHERE name = ?1",
                [source.name()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(since.flatten().is_some())
    }

    /// A device is connected once pairing stored its `device_id`.
    pub fn is_connected(&self) -> Result<bool> {
        Ok(self.meta_get("device_id")?.is_some())
    }
}

/// Runs `op` again while SQLite says the database is busy, for up to `wait`.
fn retry_busy<T>(wait: Duration, mut op: impl FnMut() -> Result<T>) -> Result<T> {
    let deadline = Instant::now() + wait;
    loop {
        match op() {
            Err(Error::Sqlite(rusqlite::Error::SqliteFailure(e, _)))
                if matches!(e.code, ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(15));
            }
            other => return other,
        }
    }
}

fn version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let known = MIGRATIONS.len();
    let check = |found: i64| -> Result<bool> {
        if found < 0 {
            return Err(Error::BadSchemaVersion(found));
        }
        if found > known as i64 {
            return Err(Error::NewerSchema { found, known });
        }
        Ok(found == known as i64)
    };
    if check(version(conn)?)? {
        return Ok(()); // the common case: nothing to do, and no write lock taken
    }
    // Take the write lock first and read the version again inside it: another process may
    // have migrated while we waited. All pending steps are one transaction.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current = version(&tx)?;
    if check(current)? {
        return Ok(());
    }
    for sql in &MIGRATIONS[current as usize..] {
        tx.execute_batch(sql)?;
    }
    tx.pragma_update(None, "user_version", known as i64)?;
    tx.commit()?;
    Ok(())
}
