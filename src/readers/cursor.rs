//! Reads Cursor local usage from `state.vscdb` (`cursorDiskKV`: `bubbleId:*`).
use crate::contract::{Iso, Source};
use crate::env::{Env, agent_dir, user_home};
use crate::sources::{
    cursor,
    outcome::{ReadOutcome, ReaderState},
};
use std::path::PathBuf;

pub struct Config {
    pub state_db: Option<PathBuf>,
    pub root: PathBuf,
}

impl Config {
    pub fn from_env(env: Env) -> Option<Self> {
        let root = agent_dir(env, Source::Cursor)?;
        let state_db = find_state_db(env);
        Some(Self { state_db, root })
    }
}

fn find_state_db(env: Env) -> Option<PathBuf> {
    if let Some(appdata) = env("APPDATA").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(appdata).join("Cursor/User/globalStorage/state.vscdb");
        if p.exists() {
            return Some(p);
        }
    }
    if let Some(home) = user_home(env) {
        for rel in [
            "Library/Application Support/Cursor/User/globalStorage/state.vscdb",
            ".config/Cursor/User/globalStorage/state.vscdb",
        ] {
            let p = home.join(rel);
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

pub fn read(
    _cfg: &Config,
    state: &ReaderState,
    now: Iso,
    bubbles: &[(String, String)],
) -> ReadOutcome {
    let mut out = ReadOutcome::empty(Source::Cursor, now);
    let skip_before = state.skip_before.map(|iso| iso.millis()).unwrap_or(0);
    for (key, val) in bubbles {
        let parts: Vec<&str> = key.splitn(3, ':').collect();
        if parts.len() < 3 {
            continue;
        }
        if let Some(obs) = cursor::parse_bubble(parts[1], parts[2], val)
            && obs.occurred_at.millis() >= skip_before
        {
            out.observations.push(obs);
        }
    }
    out
}
