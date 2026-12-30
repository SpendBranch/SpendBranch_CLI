//! Reads GitHub Copilot local usage from VS Code `chatSessions/*.jsonl` (+ `workspace.json`).
use super::{
    discover::{Walked, is_jsonl, list, walk},
    gather::Gather,
    git::is_network_path,
    incremental::{OPEN_MESSAGE_MS, OffsetCursor, read_jsonl_incremental},
    is_real_dir, uri_to_folder,
};
use crate::contract::{GapReason, Iso, Source};
use crate::env::{Env, user_home};
use crate::sources::{
    copilot,
    outcome::{ReadOutcome, ReaderState},
};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, ErrorKind, Read};
use std::path::{Component, Path, PathBuf};

/// Longest line of a chat we keep. The first one is the whole chat as it was, with its texts,
/// and what the later ones change is counted from it.
const MAX_CHAT_LINE: usize = 16 * 1024 * 1024;

impl Config {
    /// The first folder with chats on this computer.
    pub fn found(&self) -> Option<&PathBuf> {
        let mut folders = self.chat_roots.iter().chain(&self.empty_window_roots);
        folders.find(|folder| folder.is_dir())
    }
}

/// The most we read of a settings file of VS Code: a list of folders is a few kilobytes.
const MAX_SETTINGS: u64 = 1024 * 1024;

pub struct Config {
    pub chat_roots: Vec<PathBuf>,
    pub empty_window_roots: Vec<PathBuf>,
    pub home: Option<PathBuf>,
}

impl Config {
    pub fn from_env(env: Env) -> Option<Self> {
        let home = user_home(env);
        let mut chat_roots = Vec::new();
        let mut empty_window_roots = Vec::new();
        if let Some(appdata) = env("APPDATA").filter(|v| !v.is_empty()) {
            let user = PathBuf::from(appdata).join("Code/User");
            chat_roots.push(user.join("workspaceStorage"));
            empty_window_roots.push(user.join("globalStorage/emptyWindowChatSessions"));
        }
        if let Some(h) = &home {
            let mut folders = ["Library/Application Support/Code/User", ".config/Code/User"];
            if cfg!(target_os = "linux") {
                folders.reverse(); // the one of this system first
            }
            for rel in folders {
                let user = h.join(rel);
                chat_roots.push(user.join("workspaceStorage"));
                empty_window_roots.push(user.join("globalStorage/emptyWindowChatSessions"));
            }
        }
        // The folder of the command-line tool is not one of them: it keeps no log we read.
        (!chat_roots.is_empty()).then_some(Self {
            chat_roots,
            empty_window_roots,
            home,
        })
    }
}

#[derive(Deserialize)]
struct WorkspaceJson {
    folder: Option<String>,
    /// The `.code-workspace` file, when several folders are open together.
    workspace: Option<String>,
}

/// A `.code-workspace` file. A relative path is from the folder the file is in.
#[derive(Deserialize)]
struct CodeWorkspace {
    folders: Vec<OpenFolder>,
}

#[derive(Deserialize)]
struct OpenFolder {
    path: Option<String>,
    uri: Option<String>,
}

/// Where the chats of a window were made.
enum Place {
    Folder(Option<String>),
    /// Which one a chat is about is not said: it is left out when any of them is, and is of no
    /// known folder otherwise.
    Several(Vec<String>),
    /// What says it is there and could not be read.
    Unread,
}

impl Place {
    fn at(&self, found: &mut Gather, at: Iso) -> Option<&str> {
        match self {
            Self::Folder(folder) => folder.as_deref(),
            Self::Several(folders) => folders
                .iter()
                .find(|folder| !found.collects(folder, at))
                .map(String::as_str),
            Self::Unread => None,
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct CopilotCursor {
    file: OffsetCursor,
    chat: copilot::Chat,
}

fn read_chat_dir(found: &mut Gather, chat_dir: &Path, place: &Place) {
    let mut listed = Walked::default();
    walk(chat_dir, 0, &is_jsonl, &mut listed);
    listed.files.sort();
    for path in listed.files {
        read_chat(found, &path, place);
    }
    found.unlisted(&listed.unlisted);
}

fn read_chat(found: &mut Gather, path: &Path, place: &Place) {
    let key = path.to_string_lossy().into_owned();
    let now = place.at(found, found.now);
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
            return found.unreadable(&key, now, GapReason::AdapterError);
        }
    };
    let Some(file) = file else { return };
    if chat.is_lost() {
        if grew && found.was_unreadable(&key) {
            // What was added is not read either, and nothing else would say so.
            found.gap(now, GapReason::UnsupportedFormat);
        }
        found.unreadable(&key, now, GapReason::UnsupportedFormat);
    }
    // A file written while this run goes on is a little ahead of its clock, and still open. A time
    // far ahead says nothing of the age: such a file counts as settled.
    let age = found.now.millis() - file.mtime_ms;
    let settled = !(-OPEN_MESSAGE_MS..OPEN_MESSAGE_MS).contains(&age);
    let events = if settled { chat.take_new() } else { Vec::new() };
    found.advance(&key, &CopilotCursor { file, chat });
    for event in events {
        if matches!(place, Place::Unread) && found.holds(&event) {
            found.stay(&key);
            found.holding(&key, GapReason::UnsupportedFormat);
            continue;
        }
        let folder = place.at(found, event.occurred_at);
        found.accept(event, folder);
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
                read_chat_dir(&mut found, &chat_dir, &read_workspace_place(&ws_dir));
            }
        }
    }
    for empty_dir in cfg.empty_window_roots.iter().filter(|dir| is_real_dir(dir)) {
        read_chat_dir(&mut found, empty_dir, &Place::Folder(None));
    }
    found.finish()
}

fn read_workspace_place(ws_dir: &Path) -> Place {
    let nowhere = Place::Folder(None);
    let ws: WorkspaceJson = match json_of(&ws_dir.join("workspace.json"), str::to_owned) {
        Ok(Some(ws)) => ws,
        Ok(None) => return nowhere,
        Err(Unread) => return Place::Unread,
    };
    if let Some(folder) = ws.folder {
        return Place::Folder(uri_to_folder(&folder));
    }
    let file = ws.workspace.as_deref().and_then(uri_to_folder);
    let Some(file) = file.map(PathBuf::from) else {
        return nowhere;
    };
    let Some(beside) = file.parent() else {
        return nowhere;
    };
    // A file on another machine is not opened: it would contact that machine.
    let list = if is_network_path(&file.to_string_lossy()) {
        None
    } else {
        // A person edits this one: it takes comments and a comma after the last item.
        match json_of::<CodeWorkspace>(&file, plain_json) {
            Ok(list) => list,
            Err(Unread) => return Place::Unread,
        }
    };
    let Some(list) = list else {
        // Gone, or not opened: the folder the file is in is all that is known.
        return beside
            .to_str()
            .map_or(nowhere, |beside| Place::Several(vec![beside.to_owned()]));
    };
    let folders = list.folders.into_iter().filter_map(|open| match open {
        OpenFolder {
            path: Some(path), ..
        } => plain(&beside.join(path)),
        OpenFolder { uri, .. } => uri_to_folder(&uri?),
    });
    Place::Several(folders.collect())
}

/// The path without its `.` and `..`, which a folder that is gone would keep.
fn plain(path: &Path) -> Option<String> {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                plain.pop();
            }
            Component::CurDir => {}
            part => plain.push(part),
        }
    }
    plain.to_str().map(str::to_owned)
}

/// A file that is there and could not be read: too long, not allowed or not understood.
struct Unread;

/// `None` when there is no such file. `plain` makes JSON of its text.
fn json_of<T: serde::de::DeserializeOwned>(
    path: &Path,
    plain: fn(&str) -> String,
) -> Result<Option<T>, Unread> {
    let text = match text_of(path) {
        Ok(text) => text,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(_) => return Err(Unread),
    };
    serde_json::from_str(&plain(&text))
        .map(Some)
        .map_err(|_| Unread)
}

/// An error also for one longer than `MAX_SETTINGS`, which is not loaded, and for a link.
fn text_of(path: &Path) -> io::Result<String> {
    let odd = || io::Error::from(ErrorKind::InvalidData);
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(odd());
    }
    let mut text = String::new();
    let file = fs::File::open(path)?;
    file.take(MAX_SETTINGS + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_SETTINGS {
        return Err(odd());
    }
    Ok(text)
}

/// The text without its comments and the commas before a closing bracket.
fn plain_json(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut rest = text.strip_prefix('\u{feff}').unwrap_or(text);
    while let Some(next) = rest.chars().next() {
        let taken = if next == '"' {
            string_len(rest)
        } else if rest.starts_with("//") {
            rest = rest.find('\n').map_or("", |end| &rest[end..]);
            continue;
        } else if rest.starts_with("/*") {
            rest = rest.find("*/").map_or("", |end| &rest[end + 2..]);
            continue;
        } else {
            next.len_utf8()
        };
        if matches!(next, ']' | '}') {
            let kept = plain.trim_end();
            if let Some(before) = kept.strip_suffix(',') {
                plain.truncate(before.len());
            }
        }
        plain.push_str(&rest[..taken]);
        rest = &rest[taken..];
    }
    plain
}

/// The length of the string `text` starts with, its quotes included.
fn string_len(text: &str) -> usize {
    let mut escaped = false;
    for (at, c) in text.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return at + 1,
            _ => {}
        }
    }
    text.len()
}
