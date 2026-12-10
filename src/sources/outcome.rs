//! What a reader hands to the store: data to buffer plus the state to remember, applied
//! together in one transaction so a crash can neither lose nor duplicate anything. Pure.
use crate::contract::{CoverageReport, Iso, Source, UsageObservation};
use crate::sources::folders::{Filter, Folder};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The saved state a reader starts from (read from `state.db`, never written by the reader).
pub struct ReaderState<'a> {
    /// Cursor key to its JSON. Claude: one per file. Codex: `file:<path>` and `thread:<id>`.
    pub cursors: HashMap<String, String>,
    /// Files whose format we could not read, so a repeated gap is not reported.
    pub unsupported_files: HashSet<String>,
    pub untested_version: Option<String>,
    /// Nothing that happened before this is collected (the source was paused until then).
    pub skip_before: Option<Iso>,
    /// The folders the person lets this machine collect.
    pub filter: Filter,
    seen: Box<dyn Fn(u64) -> bool + 'a>,
}

impl<'a> ReaderState<'a> {
    pub fn new(
        cursors: HashMap<String, String>,
        unsupported_files: HashSet<String>,
        untested_version: Option<String>,
        seen: impl Fn(u64) -> bool + 'a,
    ) -> Self {
        Self {
            cursors,
            unsupported_files,
            untested_version,
            skip_before: None,
            filter: Filter::default(),
            seen: Box::new(seen),
        }
    }

    /// Whether what was done in `folder` at `at` is collected.
    pub fn collects(&self, folder: Option<&Folder>, at: Iso) -> bool {
        self.skip_before.is_none_or(|floor| at >= floor) && self.filter.takes(folder, at.millis())
    }

    /// Whether the event with this `key_hash` was already read.
    pub fn is_seen(&self, hash: u64) -> bool {
        (self.seen)(hash)
    }
}

/// An empty state: nothing read yet.
impl Default for ReaderState<'static> {
    fn default() -> Self {
        Self::new(HashMap::new(), HashSet::new(), None, |_| false)
    }
}

#[derive(Debug)]
pub struct ReadOutcome {
    pub source: Source,
    pub read_at: Iso,
    pub observations: Vec<UsageObservation>,
    /// The folder each observation was made in, in the same order (missing: not known). It
    /// stays on this machine: it is never part of an observation.
    pub folders: Vec<Option<Arc<Folder>>>,
    /// The version of the folder filter the read was made under.
    pub filter_version: i64,
    pub coverage: Vec<CoverageReport>,
    /// Event keys read now, with their time (kept for 45 days).
    pub seen: Vec<(u64, Iso)>,
    pub cursor_set: Vec<(String, String)>,
    pub cursor_remove: Vec<String>,
    /// The complete set after this read.
    pub unsupported_files: Vec<String>,
    pub untested_version: Option<String>,
}

impl ReadOutcome {
    pub fn empty(source: Source, read_at: Iso) -> Self {
        Self {
            source,
            read_at,
            observations: vec![],
            folders: vec![],
            filter_version: 0,
            coverage: vec![],
            seen: vec![],
            cursor_set: vec![],
            cursor_remove: vec![],
            unsupported_files: vec![],
            untested_version: None,
        }
    }
}

/// What the device knows locally about one source.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceFacts {
    /// `None` when collection is off.
    pub enabled_since: Option<String>,
    pub last_read_at: Option<String>,
    pub untested_version: Option<String>,
    /// Session files with a cursor.
    pub tracked_files: u64,
    /// Files whose format could not be read.
    pub unreadable_files: u64,
}
