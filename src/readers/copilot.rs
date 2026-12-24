//! Reads GitHub Copilot local usage from VS Code `chatSessions/*.jsonl` (+ `workspace.json`).
use super::{
    Folders, OffsetCursor, cursor_json, git::RepoResolver, is_real_dir, is_real_file, mtime_ms,
    read_jsonl_incremental, settle, uri_to_folder,
};
use crate::contract::{GapReason, Iso, Repository, Source};
use crate::env::{Env, agent_dir, user_home};
use crate::sources::{
    copilot,
    coverage::failure_now,
    key_hash,
    outcome::{ReadOutcome, ReaderState},
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

const OPEN_MESSAGE_MS: i64 = 30_000;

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
    session_id: Option<String>,
    account_label: Option<String>,
}

struct Scan<'a> {
    state: &'a ReaderState<'a>,
    now: Iso,
    out: ReadOutcome,
    resolver: RepoResolver,
    folders: Folders,
    fresh: HashSet<u64>,
    cursors: HashMap<String, String>,
}

impl<'a> Scan<'a> {
    fn new(cfg: &Config, state: &'a ReaderState<'a>, now: Iso) -> Self {
        Self {
            state,
            now,
            out: ReadOutcome {
                filter_version: state.filter.version(),
                ..ReadOutcome::empty(Source::Copilot, now)
            },
            resolver: RepoResolver::new(cfg.home.clone()).knowing(state.repositories.clone()),
            folders: Folders::default(),
            fresh: HashSet::new(),
            cursors: HashMap::new(),
        }
    }

    fn read_chat_dir(&mut self, chat_dir: &Path, folder_path: Option<&str>) {
        let Ok(files) = fs::read_dir(chat_dir) else {
            return;
        };
        let mut paths: Vec<PathBuf> = files
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|k| !k.is_symlink() && k.is_file()))
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("jsonl"))
            .collect();
        paths.sort();
        if paths.is_empty() {
            return;
        }
        for path in paths {
            let key = path.to_string_lossy().into_owned();
            let prev = self
                .state
                .cursors
                .get(&key)
                .and_then(|s| serde_json::from_str::<CopilotCursor>(s).ok());
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                continue;
            }
            let age = self.now.millis() - mtime_ms(&meta);
            let settled = age >= OPEN_MESSAGE_MS;
            let mut parser = copilot::ChatParser::with_header(
                settled,
                prev.as_ref().and_then(|c| c.session_id.clone()),
                prev.as_ref().and_then(|c| c.account_label.clone()),
            );
            let mut parsed = Vec::new();
            match read_jsonl_incremental(&path, prev.as_ref().map(|c| &c.file), |line| {
                parser.push_line(line, &mut parsed);
            }) {
                Ok(Some(next_file)) => {
                    let (session_id, account_label) = parser.header();
                    let next = CopilotCursor {
                        file: next_file,
                        session_id,
                        account_label,
                    };
                    self.cursors.insert(key, cursor_json(&next));
                }
                Ok(None) => {
                    if let Some(raw_prev) = self.state.cursors.get(&key) {
                        self.cursors.insert(key, raw_prev.clone());
                    }
                    continue;
                }
                Err(_) => {
                    let folder = self.folders.of(folder_path);
                    if !self.state.unsupported_files.contains(&key)
                        && self.state.collects(folder.as_deref(), self.now)
                    {
                        self.out.coverage.push(failure_now(
                            Source::Copilot,
                            self.now,
                            GapReason::AdapterError,
                        ));
                    }
                    self.out.unsupported_files.push(key);
                    continue;
                }
            }
            for mut obs in parsed {
                let hash = key_hash(&format!(
                    "{}:{}",
                    obs.external_session_id.as_str(),
                    obs.external_event_id.as_str()
                ));
                if self.fresh.contains(&hash) || self.state.is_seen(hash) {
                    continue;
                }
                self.fresh.insert(hash);
                self.out.seen.push((hash, obs.occurred_at));
                let folder = self.folders.of(folder_path);
                if !self.state.collects(folder.as_deref(), obs.occurred_at) {
                    continue;
                }
                if obs.repository.is_none() {
                    // Only here: git is not asked about a folder that is left out.
                    obs.repository = folder_path
                        .and_then(|p| self.resolver.resolve(p))
                        .and_then(|r| Repository::new(&r));
                }
                self.out.observations.push(obs);
                self.out.folders.push(folder);
            }
        }
    }
}

pub fn read(cfg: &Config, state: &ReaderState, now: Iso) -> ReadOutcome {
    let mut scan = Scan::new(cfg, state, now);
    for ws_root in &cfg.chat_roots {
        if !is_real_dir(ws_root) {
            continue;
        }
        let Ok(entries) = fs::read_dir(ws_root) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|k| !k.is_symlink() && k.is_dir()))
            .map(|e| e.path())
            .collect();
        dirs.sort();
        for ws_dir in dirs {
            let chat_dir = ws_dir.join("chatSessions");
            if !is_real_dir(&chat_dir) {
                continue;
            }
            let folder_path = read_workspace_folder(&ws_dir);
            scan.read_chat_dir(&chat_dir, folder_path.as_deref());
        }
    }
    for empty_dir in &cfg.empty_window_roots {
        if is_real_dir(empty_dir) {
            scan.read_chat_dir(empty_dir, None);
        }
    }
    scan.out.repositories = scan.resolver.found;
    settle(&mut scan.out, &state.cursors, scan.cursors);
    scan.out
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
