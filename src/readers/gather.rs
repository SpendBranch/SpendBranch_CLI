//! What the readers of Cursor and Copilot share: the saved position of each file, the gap a
//! file leaves when it cannot be read, and which of the events found are taken.
use super::{Folders, cursor_json, discover::hold, git::RepoResolver, settle};
use crate::contract::{GapReason, Iso, Repository, Source, UsageObservation};
use crate::sources::{
    coverage::failure_now,
    key_hash,
    outcome::{ReadOutcome, ReaderState},
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

pub(super) struct Gather<'a> {
    state: &'a ReaderState<'a>,
    pub now: Iso,
    out: ReadOutcome,
    resolver: RepoResolver,
    folders: Folders,
    /// Events found in this very read.
    fresh: HashSet<u64>,
    cursors: HashMap<String, String>,
}

impl<'a> Gather<'a> {
    pub fn new(
        source: Source,
        home: Option<PathBuf>,
        state: &'a ReaderState<'a>,
        now: Iso,
    ) -> Self {
        Self {
            state,
            now,
            out: ReadOutcome {
                filter_version: state.filter.version(),
                ..ReadOutcome::empty(source, now)
            },
            resolver: RepoResolver::new(home).knowing(state.repositories.clone()),
            folders: Folders::default(),
            fresh: HashSet::new(),
            cursors: HashMap::new(),
        }
    }

    /// Where the last read of `key` stopped.
    pub fn known<T: serde::de::DeserializeOwned>(&self, key: &str) -> Option<T> {
        serde_json::from_str(self.state.cursors.get(key)?).ok()
    }

    pub fn advance<T: serde::Serialize>(&mut self, key: &str, cursor: &T) {
        self.cursors.insert(key.to_owned(), cursor_json(cursor));
    }

    /// The next read of `key` starts where this one did.
    pub fn stay(&mut self, key: &str) {
        if let Some(saved) = self.state.cursors.get(key) {
            self.cursors.insert(key.to_owned(), saved.clone());
        }
    }

    /// Whether `key` was already told as a gap.
    pub fn was_unreadable(&self, key: &str) -> bool {
        self.state.unsupported_files.contains(key)
    }

    /// A file that was not read, or not in full, is a gap, told once.
    pub fn unreadable(&mut self, key: &str, folder_path: Option<&str>, reason: GapReason) {
        if !self.was_unreadable(key) {
            self.gap(folder_path, reason);
        }
        self.out.unsupported_files.push(key.to_owned());
    }

    /// Folders that are there and could not be listed.
    pub fn unlisted(&mut self, folders: &[PathBuf]) {
        let mut unsupported = std::mem::take(&mut self.out.unsupported_files);
        hold(
            folders,
            self.state,
            &mut self.out,
            &mut self.cursors,
            &mut unsupported,
        );
        self.out.unsupported_files = unsupported;
    }

    pub fn gap(&mut self, folder_path: Option<&str>, reason: GapReason) {
        let folder = self.folders.of(folder_path);
        if self.state.collects(folder.as_deref(), self.now) {
            self.out
                .coverage
                .push(failure_now(self.out.source, self.now, reason));
        }
    }

    /// Whether what was done in `folder_path` at `at` is collected.
    pub fn collects(&mut self, folder_path: &str, at: Iso) -> bool {
        let folder = self.folders.of(Some(folder_path));
        self.state.collects(folder.as_deref(), at)
    }

    /// Takes in an event made in `folder_path`, unless it is known or its folder is left out.
    pub fn accept(&mut self, mut event: UsageObservation, folder_path: Option<&str>) {
        let hash = key_hash(&format!(
            "{}:{}",
            event.external_session_id.as_str(),
            event.external_event_id.as_str()
        ));
        if self.state.is_seen(hash) || !self.fresh.insert(hash) {
            return;
        }
        self.out.seen.push((hash, event.occurred_at));
        let folder = self.folders.of(folder_path);
        if !self.state.collects(folder.as_deref(), event.occurred_at) {
            return;
        }
        // Only here: git is not asked about a folder that is left out.
        event.repository = folder_path
            .and_then(|path| self.resolver.resolve(path))
            .and_then(|found| Repository::new(&found));
        self.out.observations.push(event);
        self.out.folders.push(folder);
    }

    pub fn finish(mut self) -> ReadOutcome {
        self.out.repositories = self.resolver.found;
        settle(&mut self.out, &self.state.cursors, self.cursors);
        self.out
    }
}
