//! Reads Cursor local usage from `state.vscdb` (`cursorDiskKV`: `bubbleId:*`, `composerData:*`)
//! and `cursor-agent` JSONL transcripts.
use super::{
    discover::{Walked, is_jsonl, walk},
    gather::Gather,
    incremental::{OffsetCursor, mtime_ms, read_jsonl_incremental},
    is_real_dir, is_real_file,
    lines::MAX_LINE,
    uri_to_folder,
};
use crate::contract::{GapReason, Iso, Source};
use crate::env::{Env, agent_dir, user_home};
use crate::sources::{
    coverage::too_many_unsupported,
    cursor,
    outcome::{ReadOutcome, ReaderState, SEEN_KEEP_MS},
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

pub struct Config {
    pub state_db: Option<PathBuf>,
    pub root: PathBuf,
    pub home: Option<PathBuf>,
}

impl Config {
    pub fn from_env(env: Env) -> Option<Self> {
        let root = agent_dir(env, Source::Cursor)?;
        let home = user_home(env);
        let state_db = find_state_db(env);
        Some(Self {
            state_db,
            root,
            home,
        })
    }
}

fn find_state_db(env: Env) -> Option<PathBuf> {
    if let Some(appdata) = env("APPDATA").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(appdata).join("Cursor/User/globalStorage/state.vscdb");
        if is_real_file(&p) {
            return Some(p);
        }
    }
    if let Some(home) = user_home(env) {
        for rel in [
            "Library/Application Support/Cursor/User/globalStorage/state.vscdb",
            ".config/Cursor/User/globalStorage/state.vscdb",
        ] {
            let p = home.join(rel);
            if is_real_file(&p) {
                return Some(p);
            }
        }
    }
    None
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct DbCursor {
    size: u64,
    mtime_ms: i64,
    wal_size: u64,
    wal_mtime_ms: i64,
}

fn current_db_cursor(db: &Path) -> Option<DbCursor> {
    let meta = fs::symlink_metadata(db).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let mut wal_name = db.as_os_str().to_os_string();
    wal_name.push("-wal");
    let wal_meta = fs::symlink_metadata(PathBuf::from(wal_name))
        .ok()
        .filter(|m| !m.file_type().is_symlink() && m.is_file());
    Some(DbCursor {
        size: meta.len(),
        mtime_ms: mtime_ms(&meta),
        wal_size: wal_meta.as_ref().map_or(0, |m| m.len()),
        wal_mtime_ms: wal_meta.as_ref().map_or(0, mtime_ms),
    })
}

/// The key and the fields of each conversation.
pub type Conversations = Vec<(String, Option<String>)>;

/// Everything new since `state`. `load` reads `state.vscdb`: it hands over the key and the fields
/// of each message, and answers with those of the conversations (`None`: the record is there and
/// could not be read). It is only asked when that file changed, and answers `None` when it could
/// not be read.
pub fn read(
    cfg: &Config,
    state: &ReaderState,
    now: Iso,
    load: impl FnOnce(&Path, &mut dyn FnMut(&str, &str)) -> Option<Conversations>,
) -> ReadOutcome {
    let mut found = Gather::new(Source::Cursor, cfg.home.clone(), state, now);
    let db = cfg.state_db.as_deref();
    let db_read = db.is_none_or(|db| read_db(&mut found, db, load));
    let mut listed = Walked::default();
    for folder in ["projects", "chats"].map(|name| cfg.root.join(name)) {
        if is_real_dir(&folder) {
            walk(&folder, 4, &is_jsonl, &mut listed);
        }
    }
    listed.files.sort();
    for path in listed.files {
        read_transcript(&mut found, &path, db_read);
    }
    found.unlisted(&listed.unlisted);
    found.finish()
}

/// `false` when the database is there and could not be read.
fn read_db(
    found: &mut Gather,
    db: &Path,
    load: impl FnOnce(&Path, &mut dyn FnMut(&str, &str)) -> Option<Conversations>,
) -> bool {
    let key = db.to_string_lossy().into_owned();
    // Before the rows: what is written while they are read is still new to the next read.
    let current = current_db_cursor(db);
    if current.is_some() && current == found.known(&key) {
        found.stay(&key);
        return true;
    }
    // Seen keys are retained for SEEN_KEEP_MS; skip older SQLite rows so changed DBs do not re-upload them.
    let oldest = found.now.millis() - SEEN_KEEP_MS;
    let mut events = Vec::new();
    let composers = load(db, &mut |key, fields| {
        let mut parts = key.splitn(3, ':').skip(1);
        let (Some(composer), Some(bubble)) = (parts.next(), parts.next()) else {
            return;
        };
        let event = cursor::parse_bubble(composer, bubble, fields);
        events.extend(event.filter(|event| event.occurred_at.millis() >= oldest));
    });
    let (Some(current), Some(composers)) = (current, composers) else {
        found.stay(&key);
        found.holding(&key, GapReason::AdapterError);
        return false;
    };
    found.advance(&key, &current);
    // The folder of each conversation, or `Err` when its record says one that cannot be read.
    let folders: HashMap<&str, Result<Option<String>, ()>> = composers
        .iter()
        .filter_map(|(key, fields)| {
            let said = fields.as_deref().map(cursor::parse_composer_workspace);
            let folder = match said {
                Some(Ok(raw)) => Ok(raw.as_deref().and_then(uri_to_folder)),
                Some(Err(_)) | None => Err(()),
            };
            Some((key.strip_prefix("composerData:")?, folder))
        })
        .collect();
    for event in events {
        let conversation = event.external_session_id.as_str();
        match folders.get(conversation) {
            Some(Err(())) if found.holds(&event) => {
                // The next read finds it again, even if by then only the filter changed.
                found.stay(&key);
                let record = format!("{key}:{conversation}");
                found.holding(&record, GapReason::UnsupportedFormat);
            }
            Some(Ok(Some(folder))) => found.accept(event, Some(folder)),
            _ => found.accept(event, None),
        }
    }
    true
}

/// `db_read`: when the database could not be read, what names no folder waits for it.
fn read_transcript(found: &mut Gather, path: &Path, db_read: bool) {
    let key = path.to_string_lossy().into_owned();
    let known = found.known::<OffsetCursor>(&key);
    let (mut events, mut lines, mut too_long) = (Vec::new(), 0, 0);
    let read = read_jsonl_incremental(path, known.as_ref(), MAX_LINE, |_, line| {
        lines += 1;
        match line {
            Some(line) => events.extend(cursor::parse_agent_line(line)),
            None => too_long += 1,
        }
    });
    match read {
        Ok(Some(next)) => {
            found.advance(&key, &next);
            if too_many_unsupported(too_long, lines) {
                if found.was_unreadable(&key) {
                    // What was added is not read either, and nothing else would say so.
                    found.gap(None, GapReason::UnsupportedFormat);
                }
                found.unreadable(&key, None, GapReason::UnsupportedFormat);
            }
        }
        Ok(None) => {
            found.stay(&key);
            if known.is_some() && found.was_unreadable(&key) {
                found.unreadable(&key, None, GapReason::UnsupportedFormat);
            }
        }
        Err(_) => {
            found.stay(&key);
            found.unreadable(&key, None, GapReason::AdapterError);
        }
    }
    for (event, cwd) in events {
        let folder_path = cwd.as_deref().and_then(uri_to_folder);
        if folder_path.is_none() && !db_read && found.holds(&event) {
            found.stay(&key);
            continue;
        }
        found.accept(event, folder_path.as_deref());
    }
}
