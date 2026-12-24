//! Reads Cursor local usage from `state.vscdb` (`cursorDiskKV`: `bubbleId:*`, `composerData:*`)
//! and `cursor-agent` JSONL transcripts.
use super::{
    Folders, OffsetCursor, cursor_json, git::RepoResolver, is_real_dir, is_real_file, mtime_ms,
    read_jsonl_incremental, settle, uri_to_folder,
};
use crate::contract::{GapReason, Iso, Repository, Source};
use crate::env::{Env, agent_dir, user_home};
use crate::sources::{
    coverage::failure_now,
    cursor, key_hash,
    outcome::{ReadOutcome, ReaderState, SEEN_KEEP_MS},
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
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

/// True when `state.vscdb` (and its WAL, if present) matches the saved cursor and can be skipped.
pub fn db_cursor_unchanged(cfg: &Config, state: &ReaderState) -> bool {
    let Some(db) = &cfg.state_db else {
        return true;
    };
    let Some(cur) = current_db_cursor(db) else {
        return false;
    };
    let key = db.to_string_lossy().into_owned();
    state
        .cursors
        .get(&key)
        .and_then(|s| serde_json::from_str::<DbCursor>(s).ok())
        .is_some_and(|prev| prev == cur)
}

pub fn read(
    cfg: &Config,
    state: &ReaderState,
    now: Iso,
    bubbles: &[(String, String)],
) -> ReadOutcome {
    read_all(cfg, state, now, bubbles, &[])
}

pub fn read_all(
    cfg: &Config,
    state: &ReaderState,
    now: Iso,
    bubbles: &[(String, String)],
    composers: &[(String, String)],
) -> ReadOutcome {
    read_all_checked(cfg, state, now, bubbles, composers, false)
}

pub fn read_all_checked(
    cfg: &Config,
    state: &ReaderState,
    now: Iso,
    bubbles: &[(String, String)],
    composers: &[(String, String)],
    db_error: bool,
) -> ReadOutcome {
    let mut out = ReadOutcome {
        filter_version: state.filter.version(),
        ..ReadOutcome::empty(Source::Cursor, now)
    };
    let mut resolver = RepoResolver::new(cfg.home.clone()).knowing(state.repositories.clone());
    let mut folders = Folders::default();
    let mut fresh = HashSet::new();
    let mut cursors = HashMap::new();
    let seen_cutoff_ms = now.millis() - SEEN_KEEP_MS;

    let composer_dirs: HashMap<&str, String> = composers
        .iter()
        .filter_map(|(key, val)| {
            let cid = key.strip_prefix("composerData:")?;
            let raw = cursor::parse_composer_workspace(val)?;
            let dir = uri_to_folder(&raw)?;
            Some((cid, dir))
        })
        .collect();

    for (key, val) in bubbles {
        let parts: Vec<&str> = key.splitn(3, ':').collect();
        if parts.len() < 3 {
            continue;
        }
        let composer_id = parts[1];
        let Some(mut obs) = cursor::parse_bubble(composer_id, parts[2], val) else {
            continue;
        };
        // Seen keys are retained for SEEN_KEEP_MS; skip older SQLite rows so changed DBs do not re-upload them.
        if obs.occurred_at.millis() < seen_cutoff_ms {
            continue;
        }
        let hash = key_hash(&format!(
            "{}:{}",
            obs.external_session_id.as_str(),
            obs.external_event_id.as_str()
        ));
        if fresh.contains(&hash) || state.is_seen(hash) {
            continue;
        }
        fresh.insert(hash);
        out.seen.push((hash, obs.occurred_at));
        let folder_path = composer_dirs.get(composer_id).map(String::as_str);
        let folder = folders.of(folder_path);
        if !state.collects(folder.as_deref(), obs.occurred_at) {
            continue;
        }
        if obs.repository.is_none()
            && let Some(path) = folder_path
            && let Some(repo) = resolver.resolve(path).and_then(|r| Repository::new(&r))
        {
            obs.repository = Some(repo);
        }
        out.observations.push(obs);
        out.folders.push(folder);
    }

    if let Some(db) = &cfg.state_db {
        let db_key = db.to_string_lossy().into_owned();
        if db_error {
            if !state.unsupported_files.contains(&db_key) && state.collects(None, now) {
                out.coverage
                    .push(failure_now(Source::Cursor, now, GapReason::AdapterError));
            }
            out.unsupported_files.push(db_key);
        } else if let Some(cur) = current_db_cursor(db) {
            cursors.insert(db_key, cursor_json(&cur));
        }
    }

    let mut agent_files = Vec::new();
    collect_agent_jsonl(&cfg.root.join("projects"), 0, &mut agent_files);
    collect_agent_jsonl(&cfg.root.join("chats"), 0, &mut agent_files);
    agent_files.sort();
    for path in agent_files {
        let key = path.to_string_lossy().into_owned();
        let prev = state
            .cursors
            .get(&key)
            .and_then(|s| serde_json::from_str::<OffsetCursor>(s).ok());
        let mut parsed = Vec::new();
        match read_jsonl_incremental(&path, prev.as_ref(), |_, line| {
            if let Some(item) = cursor::parse_agent_line(line) {
                parsed.push(item);
            }
        }) {
            Ok(Some(next_cursor)) => {
                cursors.insert(key, cursor_json(&next_cursor));
            }
            Ok(None) => {
                if let Some(raw_prev) = state.cursors.get(&key) {
                    cursors.insert(key, raw_prev.clone());
                }
                continue;
            }
            Err(_) => {
                if !state.unsupported_files.contains(&key) && state.collects(None, now) {
                    out.coverage
                        .push(failure_now(Source::Cursor, now, GapReason::AdapterError));
                }
                out.unsupported_files.push(key);
                continue;
            }
        }
        for (mut obs, cwd) in parsed {
            let hash = key_hash(&format!(
                "{}:{}",
                obs.external_session_id.as_str(),
                obs.external_event_id.as_str()
            ));
            if fresh.contains(&hash) || state.is_seen(hash) {
                continue;
            }
            fresh.insert(hash);
            out.seen.push((hash, obs.occurred_at));
            let folder_path = cwd.as_deref().and_then(uri_to_folder);
            let folder = folders.of(folder_path.as_deref());
            if !state.collects(folder.as_deref(), obs.occurred_at) {
                continue;
            }
            if obs.repository.is_none()
                && let Some(p) = folder_path.as_deref()
                && let Some(repo) = resolver.resolve(p).and_then(|r| Repository::new(&r))
            {
                obs.repository = Some(repo);
            }
            out.observations.push(obs);
            out.folders.push(folder);
        }
    }

    out.repositories = resolver.found;
    settle(&mut out, &state.cursors, cursors);
    out
}

fn collect_agent_jsonl(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 4 || !is_real_dir(dir) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        if kind.is_dir() {
            collect_agent_jsonl(&path, depth + 1, out);
        } else if kind.is_file() && path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            out.push(path);
        }
    }
}
