//! Reads GitHub Copilot local usage from VS Code `chatSessions/*.jsonl` (+ `workspace.json`).
use super::{folder_on_disk, git::RepoResolver};
use crate::contract::{Iso, Repository, Source};
use crate::env::{Env, agent_dir, user_home};
use crate::sources::{
    copilot,
    outcome::{ReadOutcome, ReaderState},
};
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};

pub struct Config {
    pub root: PathBuf,
    pub chat_roots: Vec<PathBuf>,
    pub home: Option<PathBuf>,
}

impl Config {
    pub fn from_env(env: Env) -> Option<Self> {
        let root = agent_dir(env, Source::Copilot)?;
        let home = user_home(env);
        let mut chat_roots = Vec::new();
        if let Some(appdata) = env("APPDATA").filter(|v| !v.is_empty()) {
            chat_roots.push(PathBuf::from(appdata).join("Code/User/workspaceStorage"));
        }
        if let Some(h) = &home {
            for rel in [
                "Library/Application Support/Code/User/workspaceStorage",
                ".config/Code/User/workspaceStorage",
            ] {
                chat_roots.push(h.join(rel));
            }
        }
        Some(Self {
            root,
            chat_roots,
            home,
        })
    }
}

#[derive(Deserialize)]
struct WorkspaceJson {
    folder: Option<String>,
}

pub fn read(cfg: &Config, state: &ReaderState, now: Iso) -> ReadOutcome {
    let mut out = ReadOutcome::empty(Source::Copilot, now);
    let mut resolver = RepoResolver::new(cfg.home.clone()).knowing(state.repositories.clone());
    let skip_before = state.skip_before.map(|iso| iso.millis()).unwrap_or(0);
    for ws_root in &cfg.chat_roots {
        if !ws_root.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(ws_root) else {
            continue;
        };
        for entry in entries.flatten() {
            let ws_dir = entry.path();
            if !ws_dir.is_dir() {
                continue;
            }
            let chat_dir = ws_dir.join("chatSessions");
            if !chat_dir.is_dir() {
                continue;
            }
            let folder_path = read_workspace_folder(&ws_dir);
            let folder = folder_path.as_deref().map(folder_on_disk);
            let repo = folder_path
                .as_deref()
                .and_then(|p| resolver.resolve(p))
                .and_then(|r| Repository::new(&r));
            read_chat_dir(
                &chat_dir,
                state,
                folder.as_ref(),
                skip_before,
                repo.as_ref(),
                &mut out,
            );
        }
    }
    out.repositories = resolver.found;
    out
}

fn read_workspace_folder(ws_dir: &Path) -> Option<String> {
    let content = fs::read_to_string(ws_dir.join("workspace.json")).ok()?;
    let ws: WorkspaceJson = serde_json::from_str(&content).ok()?;
    let uri = ws.folder?;
    let stripped = uri.strip_prefix("file:///")?;
    Some(stripped.replace("%3A", ":").replace("%20", " "))
}

fn read_chat_dir(
    chat_dir: &Path,
    state: &ReaderState,
    folder: Option<&crate::sources::folders::Folder>,
    skip_before: i64,
    repo: Option<&Repository>,
    out: &mut ReadOutcome,
) {
    let Ok(files) = fs::read_dir(chat_dir) else {
        return;
    };
    for file in files.flatten() {
        let path = file.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        for mut obs in copilot::parse_chat_jsonl(&content) {
            if obs.occurred_at.millis() < skip_before
                || !state.filter.takes(folder, obs.occurred_at.millis())
            {
                continue;
            }
            if obs.repository.is_none() {
                obs.repository = repo.cloned();
            }
            out.observations.push(obs);
        }
    }
}
