//! Reads GitHub Copilot local usage from VS Code `chatSessions/*.jsonl` (+ `workspace.json`).
use super::{Folders, git::RepoResolver};
use crate::contract::{Iso, Repository, Source};
use crate::env::{Env, agent_dir, user_home};
use crate::sources::{
    copilot,
    folders::Folder,
    outcome::{ReadOutcome, ReaderState},
};
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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
    let mut folders = Folders::default();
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
            let folder = folders.of(read_workspace_folder(&ws_dir).as_deref());
            read_chat_dir(
                &chat_dir,
                state,
                folder.as_ref(),
                skip_before,
                &mut resolver,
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
    path_of(&ws.folder?)
}

/// The path of a `file:///` address: `/home/ana/app`, or `c:/Users/ana/app` for a Windows drive.
/// `None` for a folder on another machine and for an address that is not well formed.
fn path_of(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://").filter(|r| r.starts_with('/'))?;
    let path = unescape(rest)?;
    let drive = matches!(path.as_bytes(), [b'/', d, b':', ..] if d.is_ascii_alphabetic());
    Some(if drive { path[1..].to_owned() } else { path })
}

/// Undoes the `%XX` of an address.
fn unescape(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        rest = after;
        if first != b'%' {
            bytes.push(first);
            continue;
        }
        let digit = |i: usize| char::from(*after.get(i)?).to_digit(16);
        bytes.push(u8::try_from(digit(0)? * 16 + digit(1)?).ok()?);
        rest = &after[2..];
    }
    String::from_utf8(bytes).ok()
}

fn read_chat_dir(
    chat_dir: &Path,
    state: &ReaderState,
    folder: Option<&Arc<Folder>>,
    skip_before: i64,
    git: &mut RepoResolver,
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
                || !state
                    .filter
                    .takes(folder.map(Arc::as_ref), obs.occurred_at.millis())
            {
                continue;
            }
            if obs.repository.is_none() {
                // Only here: git is not asked about a folder that is left out.
                obs.repository = folder
                    .and_then(|f| git.resolve(&f.path))
                    .and_then(|r| Repository::new(&r));
            }
            out.observations.push(obs);
            out.folders.push(folder.cloned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::path_of;

    #[test]
    fn an_address_becomes_the_path_of_its_system() {
        for (uri, path) in [
            ("file:///home/ana/app", Some("/home/ana/app")),
            (
                "file:///c%3A/Users/ana/my%20app",
                Some("c:/Users/ana/my app"),
            ),
            ("file:///C:/a%C3%A7%C3%A3o", Some("C:/ação")),
            ("file://server/share", None),
            ("vscode-remote://wsl/home/ana", None),
            ("file:///a%2", None),
            ("file:///a%+1", None),
            ("file:///a%FF", None),
        ] {
            assert_eq!(path_of(uri).as_deref(), path, "{uri}");
        }
    }
}
