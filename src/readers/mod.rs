//! Readers: find the session files, read what is new since the last time, and hand the
//! store a `ReadOutcome`. They only read; nothing is saved until the store commits.
//! This is the impure shell around the pure parsers in `sources`.
pub mod account;
pub mod claude_code;
pub mod codex;
pub mod copilot;
pub mod cursor;
pub mod discover;
pub mod git;
pub mod hold;
pub mod lines;

use crate::sources::folders::Folder;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A folder as the disk knows it: where it really is, when it is still there. A path that
/// would make this machine contact another one is left as it is.
pub fn folder_on_disk(path: &str) -> Folder {
    let real = (!git::is_network_path(path))
        .then(|| std::fs::canonicalize(path).ok())
        .flatten()
        .map(|p| p.to_string_lossy().into_owned());
    Folder {
        path: path.to_owned(),
        real,
    }
}

/// A folder a person named, and whether it is there: `~` is their home, a relative path starts
/// where they are, and the quotes a dragged folder comes with are dropped.
pub fn named_folder(typed: &str, home: Option<&Path>) -> (Folder, bool) {
    let typed = typed.trim().trim_matches(['"', '\'']);
    let expanded = match (typed.strip_prefix('~'), home) {
        (Some(""), Some(home)) => home.to_path_buf(),
        (Some(rest), Some(home)) if rest.starts_with(['/', '\\']) => home.join(&rest[1..]),
        _ => PathBuf::from(typed),
    };
    let full = std::path::absolute(&expanded).unwrap_or(expanded);
    let text = full.to_string_lossy().into_owned();
    // Looking at a path on another machine would contact it, so it is taken as typed.
    let there = git::is_network_path(&text) || full.is_dir();
    (folder_on_disk(&text), there)
}

/// The folders met during one read, each looked up once.
#[derive(Default)]
pub(crate) struct Folders(std::collections::HashMap<String, Arc<Folder>>);

impl Folders {
    pub(crate) fn of(&mut self, cwd: Option<&str>) -> Option<Arc<Folder>> {
        let cwd = cwd?;
        let found = self
            .0
            .entry(cwd.to_owned())
            .or_insert_with(|| Arc::new(folder_on_disk(cwd)));
        Some(found.clone())
    }
}

/// FNV-1a over bytes. Stable on purpose: it is stored in the cursors.
pub(crate) fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// (device, file id): tells a replaced file from the same file grown. Windows has no stable
/// file id in std, so its creation time stands in: a replaced file gets a new one.
pub(crate) fn identity(meta: &std::fs::Metadata) -> (u64, u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        (0, meta.creation_time())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = meta;
        (0, 0)
    }
}

pub(crate) fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64)
}

/// Fingerprint of the first 64 bytes and of the (up to) 64 bytes before `offset`. If the file
/// was replaced or rewritten in place, one of them changed and the saved offset no longer
/// means anything.
pub(crate) fn tail_hash(file: &mut std::fs::File, offset: u64) -> std::io::Result<u64> {
    use std::io::{Read, Seek, SeekFrom};
    let n = offset.min(64) as usize;
    let mut bytes = [0u8; 128];
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut bytes[..n])?;
    file.seek(SeekFrom::Start(offset - n as u64))?;
    file.read_exact(&mut bytes[n..2 * n])?;
    Ok(fnv(&bytes[..2 * n]))
}

/// A cursor as the JSON kept in `state.db`. These are plain data, so serializing cannot fail;
/// an empty string would only make the next read start the file over.
pub(crate) fn cursor_json<T: serde::Serialize>(cursor: &T) -> String {
    serde_json::to_string(cursor).unwrap_or_default()
}

/// Closes a read: adds the `observed` range, and turns the cursors found now into what the
/// store must change (set what differs, remove what is gone).
pub(crate) fn settle(
    out: &mut crate::sources::outcome::ReadOutcome,
    saved: &std::collections::HashMap<String, String>,
    found: std::collections::HashMap<String, String>,
) {
    let times: Vec<crate::contract::Iso> = out.observations.iter().map(|o| o.occurred_at).collect();
    let coverage = std::mem::take(&mut out.coverage);
    out.coverage =
        crate::sources::coverage::with_observed(out.source, coverage, &times, out.read_at);
    out.cursor_remove = saved
        .keys()
        .filter(|k| !found.contains_key(*k))
        .cloned()
        .collect();
    out.cursor_remove.sort();
    out.cursor_set = found
        .into_iter()
        .filter(|(k, v)| saved.get(k) != Some(v))
        .collect();
    out.cursor_set.sort();
}
