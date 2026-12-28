//! Finding the session files. Symbolic links are never followed.
use crate::contract::AgentRole;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn sorted(mut v: Vec<PathBuf>) -> Vec<PathBuf> {
    v.sort_by_key(|p| p.to_string_lossy().into_owned());
    v
}

/// The files under `folder`, up to `depth` levels down, whose path `keep` takes.
pub(super) fn walk(
    folder: &Path,
    depth: usize,
    keep: &dyn Fn(&Path) -> bool,
    out: &mut Vec<PathBuf>,
) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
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
            out.push(path);
        }
    }
}

pub(super) fn is_jsonl(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "jsonl")
}

/// `<projects>/**/*.jsonl` up to 6 levels deep. A `subagents` folder marks a subagent file.
pub fn claude_transcripts(dir: &Path) -> Vec<(PathBuf, AgentRole)> {
    let mut found = Vec::new();
    walk(dir, 6, &is_jsonl, &mut found);
    sorted(found)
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
        .collect()
}

pub struct Rollout {
    pub path: PathBuf,
    /// Compressed with zstd: read once, in full.
    pub archived: bool,
}

/// `<root>/sessions/**/rollout-*.jsonl` up to 4 levels, and `<root>/archived_sessions/rollout-*.jsonl`,
/// compressed (`.zst`) or not.
/// Nothing else under the Codex folder is ever opened.
pub fn codex_rollouts(root: &Path) -> Vec<Rollout> {
    fn named(path: &Path, suffix: &str) -> bool {
        path.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("rollout-") && n.ends_with(suffix))
    }
    let mut plain = Vec::new();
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
    let mut archived = Vec::new();
    walk(
        &root.join("archived_sessions"),
        0,
        &|path| named(path, ".jsonl.zst"),
        &mut archived,
    );
    let mut all: Vec<Rollout> = plain
        .into_iter()
        .map(|path| Rollout {
            path,
            archived: false,
        })
        .chain(archived.into_iter().map(|path| Rollout {
            path,
            archived: true,
        }))
        .collect();
    all.sort_by_key(|r| r.path.to_string_lossy().into_owned());
    all
}
