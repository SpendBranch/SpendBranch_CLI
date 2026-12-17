//! Read-only SQLite reader for Cursor's `state.vscdb` (`cursorDiskKV` table).
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

pub fn read_bubbles(path: &Path) -> Vec<(String, String)> {
    let Ok(conn) = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return Vec::new();
    };
    let Ok(mut stmt) =
        conn.prepare("SELECT key, value FROM cursorDiskKV WHERE key LIKE 'bubbleId:%'")
    else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([], |row| {
        let k: String = row.get(0)?;
        let v: String = row.get(1)?;
        Ok((k, v))
    }) else {
        return Vec::new();
    };
    rows.flatten().collect()
}
