//! Read-only SQLite reader for Cursor's `state.vscdb` (`cursorDiskKV` table).
use rusqlite::{Connection, OpenFlags};
use std::fs;
use std::path::Path;
use std::time::Duration;

const MAX_KV_BYTES: i64 = 16 * 1024 * 1024;

/// Gives `bubble` the key and the fields of each message with counters, one at a time (most have
/// none, and there may be hundreds of thousands), and returns those of the conversations.
pub fn read_state_db(
    path: &Path,
    bubble: &mut dyn FnMut(&str, &str),
) -> Result<Vec<(String, String)>, rusqlite::Error> {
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
    query_prefix(
        &conn,
        "bubbleId",
        &["bubbleId", "createdAt", "modelInfo.modelName", "tokenCount"],
        "json_type(v, '$.tokenCount') = 'object'",
        bubble,
    )?;
    let mut composers = Vec::new();
    query_prefix(
        &conn,
        "composerData",
        &["workspace", "workspaceFolder", "folder", "cwd"],
        "json_type(v) = 'object'",
        &mut |key, fields| composers.push((key.to_owned(), fields.to_owned())),
    )?;
    Ok(composers)
}

/// The rows whose key starts with `prefix:` and that pass `kept`, each cut down by SQLite to `fields`: the text of a conversation is
/// never loaded. A field inside another (`a.b`) comes back inside it, one level deep. The keys
/// are asked as a range (`;` comes right after `:`), which uses the index: a `LIKE` goes through the
/// whole table, and most of it is the text of the conversations.
fn query_prefix(
    conn: &Connection,
    prefix: &str,
    fields: &[&str],
    kept: &str,
    row: &mut dyn FnMut(&str, &str),
) -> Result<(), rusqlite::Error> {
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
         ) WHERE CASE WHEN json_valid(v) THEN {kept} ELSE 0 END",
        parts.join(", ")
    ))?;
    let mut rows = stmt.query(rusqlite::params![prefix, MAX_KV_BYTES])?;
    while let Some(found) = rows.next()? {
        row(found.get_ref(0)?.as_str()?, found.get_ref(1)?.as_str()?);
    }
    Ok(())
}
