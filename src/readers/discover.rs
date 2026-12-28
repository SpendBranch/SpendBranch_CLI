//! Finding the session files. Symbolic links are never followed.
use crate::{
    contract::{AgentRole, GapReason},
    sources::{
        coverage::failure_now,
        outcome::{ReadOutcome, ReaderState},
    },
};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Walked {
    pub files: Vec<PathBuf>,
    /// Folders that are there and could not be listed.
    pub unlisted: Vec<PathBuf>,
}

fn sorted(mut v: Vec<PathBuf>) -> Vec<PathBuf> {
    v.sort_by_key(|p| p.to_string_lossy().into_owned());
    v
}

/// The files under `folder`, up to `depth` levels down, whose path `keep` takes.
pub(super) fn walk(folder: &Path, depth: usize, keep: &dyn Fn(&Path) -> bool, out: &mut Walked) {
    let entries = match list(folder, &mut out.unlisted) {
        Some(entries) => entries,
        None => return,
    };
    for entry in entries.flatten() {
        // Of the entry itself: a symbolic link is neither a folder nor a file.
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() && depth > 0 {
            walk(&path, depth - 1, keep, out);
        } else if kind.is_file() && keep(&path) {
            out.files.push(path);
        }
    }
}

/// The entries of `folder`. One that is there and cannot be listed goes to `unlisted`.
pub(super) fn list(folder: &Path, unlisted: &mut Vec<PathBuf>) -> Option<fs::ReadDir> {
    fs::read_dir(folder)
        .inspect_err(|e| {
            if e.kind() != io::ErrorKind::NotFound {
                unlisted.push(folder.to_owned());
            }
        })
        .ok()
}

/// A folder that could not be listed is a gap, told once, and what is remembered of the files
/// under it stays: they may still be there.
pub(super) fn hold(
    unlisted: &[PathBuf],
    state: &ReaderState,
    out: &mut ReadOutcome,
    cursors: &mut HashMap<String, String>,
    unsupported: &mut Vec<String>,
) {
    if unlisted.is_empty() {
        return;
    }
    let under = |path: &str| unlisted.iter().any(|f| Path::new(path).starts_with(f));
    for folder in unlisted {
        let key = folder.to_string_lossy().into_owned();
        if !state.unsupported_files.contains(&key) && state.collects(None, out.read_at) {
            out.coverage.push(failure_now(
                out.source,
                out.read_at,
                GapReason::AdapterError,
            ));
        }
        unsupported.push(key);
    }
    for (key, saved) in &state.cursors {
        if under(key.strip_prefix("file:").unwrap_or(key)) && !cursors.contains_key(key) {
            cursors.insert(key.clone(), saved.clone());
        }
    }
    for path in &state.unsupported_files {
        if under(path) && !unsupported.contains(path) {
            unsupported.push(path.clone());
        }
    }
}

pub(super) fn is_jsonl(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "jsonl")
}

/// `<projects>/**/*.jsonl` up to 6 levels deep. A `subagents` folder marks a subagent file.
/// Also the folders that could not be listed.
pub fn claude_transcripts(dir: &Path) -> (Vec<(PathBuf, AgentRole)>, Vec<PathBuf>) {
    let mut found = Walked::default();
    walk(dir, 6, &is_jsonl, &mut found);
    let transcripts = sorted(found.files)
        .into_iter()
        .map(|path| {
            let in_subagents = path
                .strip_prefix(dir)
                .is_ok_and(|rel| rel.components().any(|c| c.as_os_str() == "subagents"));
            let role = if in_subagents {
                AgentRole::Subagent
            } else {
                AgentRole::Main
            };
            (path, role)
        })
        .collect();
    (transcripts, found.unlisted)
}

pub struct Rollout {
    pub path: PathBuf,
    /// Compressed with zstd: read once, in full.
    pub archived: bool,
}

/// `<root>/sessions/**/rollout-*.jsonl` up to 4 levels, and `<root>/archived_sessions/rollout-*.jsonl`,
/// compressed (`.zst`) or not.
/// Nothing else under the Codex folder is ever opened. Also the folders that could not be listed.
pub fn codex_rollouts(root: &Path) -> (Vec<Rollout>, Vec<PathBuf>) {
    fn named(path: &Path, suffix: &str) -> bool {
        path.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("rollout-") && n.ends_with(suffix))
    }
    let mut plain = Walked::default();
    walk(
        &root.join("sessions"),
        4,
        &|path| named(path, ".jsonl"),
        &mut plain,
    );
    walk(
        &root.join("archived_sessions"),
        0,
        &|path| named(path, ".jsonl"),
        &mut plain,
    );
    let mut archived = Walked::default();
    walk(
        &root.join("archived_sessions"),
        0,
        &|path| named(path, ".jsonl.zst"),
        &mut archived,
    );
    let mut all: Vec<Rollout> = plain
        .files
        .into_iter()
        .map(|path| Rollout {
            path,
            archived: false,
        })
        .chain(archived.files.into_iter().map(|path| Rollout {
            path,
            archived: true,
        }))
        .collect();
    all.sort_by_key(|r| r.path.to_string_lossy().into_owned());
    // The archive was listed twice: the first walk already told of it.
    (all, plain.unlisted)
}
