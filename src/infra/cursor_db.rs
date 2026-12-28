//! Read-only SQLite reader for Cursor's `state.vscdb` (`cursorDiskKV` table).
use crate::sources::cursor::Rows;
use rusqlite::{Connection, OpenFlags};
use std::fs;
use std::path::Path;
use std::time::Duration;

const MAX_KV_BYTES: i64 = 16 * 1024 * 1024;

pub fn read_state_db(path: &Path) -> Result<Rows, rusqlite::Error> {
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
    Ok(Rows {
        bubbles: query_prefix(
            &conn,
            "bubbleId",
            &["bubbleId", "createdAt", "modelInfo.modelName", "tokenCount"],
        )?,
        composers: query_prefix(
            &conn,
            "composerData",
            &["workspace", "workspaceFolder", "folder", "cwd"],
        )?,
    })
}

/// The rows whose key starts with `prefix:`, each cut down by SQLite to `fields`: the text of a conversation is
/// never loaded. A field inside another (`a.b`) comes back inside it, one level deep. The keys
/// are asked as a range (`;` comes right after `:`), which uses the index: a `LIKE` goes through the
/// whole table, and most of it is the text of the conversations.
fn query_prefix(
    conn: &Connection,
    prefix: &str,
    fields: &[&str],
) -> Result<Vec<(String, String)>, rusqlite::Error> {
    let parts: Vec<String> = fields
        .iter()
        .map(|field| {
            let value = format!("json_extract(v, '$.{field}')");
            match field.split_once('.') {
                Some((outer, inner)) => format!("'{outer}', json_object('{inner}', {value})"),
                None => format!("'{field}', {value}"),
            }
        })
        .collect();
    let mut stmt = conn.prepare(&format!(
        "SELECT key, json_object({}) FROM (
             SELECT key, CAST(value AS TEXT) AS v FROM cursorDiskKV
             WHERE key >= ?1 || ':' AND key < ?1 || ';'
                 AND typeof(value) IN ('text', 'blob') AND length(value) <= ?2
         ) WHERE CASE WHEN json_valid(v) THEN json_type(v) = 'object' ELSE 0 END",
        parts.join(", ")
    ))?;
    let rows = stmt.query_map(rusqlite::params![prefix, MAX_KV_BYTES], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?;
    rows.collect()
}
