//! Reads GitHub Copilot local usage from VS Code `chatSessions/*.jsonl` (+ `workspace.json`).
use super::{
    OffsetCursor,
    discover::{Walked, is_jsonl, list, walk},
    gather::Gather,
    is_real_dir, is_real_file, read_jsonl_incremental, uri_to_folder,
};
use crate::contract::{GapReason, Iso, Source};
use crate::env::{Env, agent_dir, user_home};
use crate::sources::{
    copilot,
    outcome::{ReadOutcome, ReaderState},
};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const OPEN_MESSAGE_MS: i64 = 30_000;

/// Longest line of a chat we keep. The first one is the whole chat as it was, with its texts,
/// and what the later ones change is counted from it.
const MAX_CHAT_LINE: usize = 16 * 1024 * 1024;

pub struct Config {
    pub root: PathBuf,
    pub chat_roots: Vec<PathBuf>,
    pub empty_window_roots: Vec<PathBuf>,
    pub home: Option<PathBuf>,
}

impl Config {
    pub fn from_env(env: Env) -> Option<Self> {
        let root = agent_dir(env, Source::Copilot)?;
        let home = user_home(env);
        let mut chat_roots = Vec::new();
        let mut empty_window_roots = Vec::new();
        if let Some(appdata) = env("APPDATA").filter(|v| !v.is_empty()) {
            let user = PathBuf::from(appdata).join("Code/User");
            chat_roots.push(user.join("workspaceStorage"));
            empty_window_roots.push(user.join("globalStorage/emptyWindowChatSessions"));
        }
        if let Some(h) = &home {
            for rel in ["Library/Application Support/Code/User", ".config/Code/User"] {
                let user = h.join(rel);
                chat_roots.push(user.join("workspaceStorage"));
                empty_window_roots.push(user.join("globalStorage/emptyWindowChatSessions"));
            }
        }
        Some(Self {
            root,
            chat_roots,
            empty_window_roots,
            home,
        })
    }
}

#[derive(Deserialize)]
struct WorkspaceJson {
    folder: Option<String>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct CopilotCursor {
    file: OffsetCursor,
    chat: copilot::Chat,
}

fn read_chat_dir(found: &mut Gather, chat_dir: &Path, folder_path: Option<&str>) {
    let mut listed = Walked::default();
    walk(chat_dir, 0, &is_jsonl, &mut listed);
    listed.files.sort();
    for path in listed.files {
        read_chat(found, &path, folder_path);
    }
    found.unlisted(&listed.unlisted);
}

fn read_chat(found: &mut Gather, path: &Path, folder_path: Option<&str>) {
    let key = path.to_string_lossy().into_owned();
    let (known, mut chat) = match found.known::<CopilotCursor>(&key) {
        Some(CopilotCursor { file, chat }) => (Some(file), chat),
        None => (None, copilot::Chat::default()),
    };
    let (mut started_over, mut grew) = (false, false);
    let read = read_jsonl_incremental(path, known.as_ref(), MAX_CHAT_LINE, |start, line| {
        grew = true;
        if start == 0 && !started_over {
            // From the top (a new or rewritten file): what was known is not of it.
            (chat, started_over) = (copilot::Chat::default(), true);
        }
        match line {
            Some(line) => chat.push_line(line),
            None => chat.lose_track(),
        }
    });
    let file = match read {
        Ok(new) => new.or(known),
        Err(_) => {
            found.stay(&key);
            return found.unreadable(&key, folder_path, GapReason::AdapterError);
        }
    };
    let Some(file) = file else { return };
    if chat.is_lost() {
        if grew && found.was_unreadable(&key) {
            // What was added is not read either, and nothing else would say so.
            found.gap(folder_path, GapReason::UnsupportedFormat);
        }
        found.unreadable(&key, folder_path, GapReason::UnsupportedFormat);
    }
    // A time ahead of the clock says nothing of the age: such a file counts as settled.
    let settled = !(0..OPEN_MESSAGE_MS).contains(&(found.now.millis() - file.mtime_ms));
    let events = if settled { chat.take_new() } else { Vec::new() };
    found.advance(&key, &CopilotCursor { file, chat });
    for event in events {
        found.accept(event, folder_path);
    }
}

pub fn read(cfg: &Config, state: &ReaderState, now: Iso) -> ReadOutcome {
    let mut found = Gather::new(Source::Copilot, cfg.home.clone(), state, now);
    for ws_root in cfg.chat_roots.iter().filter(|root| is_real_dir(root)) {
        let mut unlisted = Vec::new();
        let Some(entries) = list(ws_root, &mut unlisted) else {
            found.unlisted(&unlisted);
            continue;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|k| k.is_dir()))
            .map(|e| e.path())
            .collect();
        dirs.sort();
        for ws_dir in dirs {
            let chat_dir = ws_dir.join("chatSessions");
            if is_real_dir(&chat_dir) {
                let folder_path = read_workspace_folder(&ws_dir);
                read_chat_dir(&mut found, &chat_dir, folder_path.as_deref());
            }
        }
    }
    for empty_dir in cfg.empty_window_roots.iter().filter(|dir| is_real_dir(dir)) {
        read_chat_dir(&mut found, empty_dir, None);
    }
    found.finish()
}

fn read_workspace_folder(ws_dir: &Path) -> Option<String> {
    let path = ws_dir.join("workspace.json");
    if !is_real_file(&path) {
        return None;
    }
    let content = fs::read_to_string(path).ok()?;
    let ws: WorkspaceJson = serde_json::from_str(&content).ok()?;
    uri_to_folder(&ws.folder?)
}
