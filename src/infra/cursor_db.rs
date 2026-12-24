//! Read-only SQLite reader for Cursor's `state.vscdb` (`cursorDiskKV` table).
use rusqlite::{Connection, OpenFlags};
use std::fs;
use std::path::Path;
use std::time::Duration;

const MAX_KV_BYTES: i64 = 16 * 1024 * 1024;

#[derive(Default)]
pub struct CursorDbData {
    pub bubbles: Vec<(String, String)>,
    pub composers: Vec<(String, String)>,
}

pub fn read_state_db(path: &Path) -> CursorDbData {
    try_read_state_db(path).unwrap_or_default()
}

pub fn try_read_state_db(path: &Path) -> std::result::Result<CursorDbData, rusqlite::Error> {
    let meta =
        fs::symlink_metadata(path).map_err(|_| rusqlite::Error::InvalidPath(path.to_path_buf()))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(rusqlite::Error::InvalidPath(path.to_path_buf()));
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_millis(500))?;
    conn.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA cell_size_check = ON;")?;
    Ok(CursorDbData {
        bubbles: query_prefix(&conn, "bubbleId:%")?,
        composers: query_prefix(&conn, "composerData:%")?,
    })
}

pub fn read_bubbles(path: &Path) -> Vec<(String, String)> {
    read_state_db(path).bubbles
}

fn query_prefix(
    conn: &Connection,
    pattern: &str,
) -> std::result::Result<Vec<(String, String)>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT key, value FROM cursorDiskKV WHERE key LIKE ?1 AND typeof(value) = 'text' AND length(value) <= ?2",
    )?;
    let rows = stmt.query_map(rusqlite::params![pattern, MAX_KV_BYTES], |row| {
        let k: String = row.get(0)?;
        let v: String = row.get(1)?;
        Ok((k, v))
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}
