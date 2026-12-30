//! Readers: find the session files, read what is new since the last time, and hand the
//! store a `ReadOutcome`. They only read; nothing is saved until the store commits.
//! This is the impure shell around the pure parsers in `sources`.
pub mod account;
pub mod claude_code;
pub mod codex;
pub mod copilot;
pub mod cursor;
pub mod discover;
mod gather;
pub mod git;
pub mod hold;
mod incremental;
pub mod lines;
pub mod ssh;
mod zstd;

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

/// A cursor as the JSON kept in `state.db`. These are plain data, so serializing cannot fail;
/// an empty string would only make the next read start the file over.
pub(crate) fn cursor_json<T: serde::Serialize>(cursor: &T) -> String {
    serde_json::to_string(cursor).unwrap_or_default()
}

/// True when `path` exists as a regular file (never following symlinks).
pub(crate) fn is_real_file(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file())
}

/// True when `dir` exists as a directory (never following symlinks).
pub(crate) fn is_real_dir(dir: &std::path::Path) -> bool {
    std::fs::symlink_metadata(dir).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
}

/// Converts a `file://` URI or local path string to a local folder path.
pub(crate) fn uri_to_folder(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.bytes().any(|b| b < 0x20) {
        return None;
    }
    // Checked: a letter of several bytes may lie across the seventh.
    if let Some((scheme, without_scheme)) = raw.split_at_checked(7)
        && scheme.eq_ignore_ascii_case("file://")
    {
        let body = without_scheme
            .split(['?', '#'])
            .next()
            .unwrap_or(without_scheme);
        let decoded = percent_decode(body)?;
        if decoded.bytes().any(|b| b < 0x20) {
            return None;
        }
        if let Some(after_host) = decoded.strip_prefix("localhost/").or_else(|| {
            decoded
                .get(..10)
                .filter(|p| p.eq_ignore_ascii_case("localhost/"))
                .map(|_| &decoded[10..])
        }) {
            return Some(if after_host.as_bytes().get(1) == Some(&b':') {
                after_host.to_owned()
            } else {
                format!("/{after_host}")
            });
        }
        if let Some(rest) = decoded.strip_prefix('/') {
            return Some(if rest.as_bytes().get(1) == Some(&b':') {
                rest.to_owned()
            } else if rest.starts_with("//") {
                format!("/{rest}")
            } else {
                decoded
            });
        }
        if decoded.is_empty() {
            return None;
        }
        return Some(format!("//{decoded}"));
    }
    if raw.contains("://") {
        return None;
    }
    Some(raw.to_owned())
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            let b = (hi << 4) | lo;
            if b == 0 {
                return None;
            }
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// A read of one file a person pointed at (`sync --path`) as the store should keep it: only the
/// observations and the event keys. No cursor is set or removed, so the regular reading of the
/// agent's folder goes on where it was; no coverage, since one file says nothing of the hours
/// around it; and what is remembered of the folder (unreadable files, the version, the account)
/// stays as it was. `None` when the file could not be read at all.
pub(crate) fn imported(
    mut out: crate::sources::outcome::ReadOutcome,
    state: &crate::sources::outcome::ReaderState,
    unreadable: bool,
) -> Option<crate::sources::outcome::ReadOutcome> {
    if unreadable && out.observations.is_empty() {
        return None;
    }
    out.coverage.clear();
    out.cursor_set.clear();
    out.cursor_remove.clear();
    out.unsupported_files = state.unsupported_files.iter().cloned().collect();
    out.unsupported_files.sort();
    out.untested_version = state.untested_version.clone();
    out.account = None;
    Some(out)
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
