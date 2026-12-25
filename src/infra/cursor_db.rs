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
        bubbles: query_prefix(
            &conn,
            "bubbleId:%",
            &["bubbleId", "createdAt", "modelInfo.modelName", "tokenCount"],
        )?,
        composers: query_prefix(
            &conn,
            "composerData:%",
            &["workspace", "workspaceFolder", "folder", "cwd"],
        )?,
    })
}

pub fn read_bubbles(path: &Path) -> Vec<(String, String)> {
    read_state_db(path).bubbles
}

/// The rows under `pattern`, each cut down by SQLite to `fields`: the text of a conversation is
/// never loaded. A field inside another (`a.b`) comes back inside it, one level deep.
fn query_prefix(
    conn: &Connection,
    pattern: &str,
    fields: &[&str],
) -> std::result::Result<Vec<(String, String)>, rusqlite::Error> {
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
             WHERE key LIKE ?1 AND typeof(value) IN ('text', 'blob') AND length(value) <= ?2
         ) WHERE CASE WHEN json_valid(v) THEN json_type(v) = 'object' ELSE 0 END",
        parts.join(", ")
    ))?;
    let rows = stmt.query_map(rusqlite::params![pattern, MAX_KV_BYTES], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?;
    rows.collect()
}
