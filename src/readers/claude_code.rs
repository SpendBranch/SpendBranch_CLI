//! Reads Claude Code transcripts (`<projects>/**/*.jsonl`) incrementally.
use super::{
    Folders, account, cursor_json, discover,
    git::RepoResolver,
    hold::OpenMessage,
    identity,
    lines::{Lines, MAX_LINE, Next},
    mtime_ms, settle, tail_hash,
};
use crate::contract::{
    AccountRef, AgentRole, BillingMode, CoverageReport, CoverageState, GapReason, Iso,
    PayerEvidence, Repository, Source, UsageObservation,
};
use crate::env::{Env, agent_dir, user_home};
use crate::sources::{
    Format,
    claude_code::{Parser, ReadOptions, line_time},
    coverage::{failure_now, too_many_unsupported},
    key_hash,
    outcome::{ReadOutcome, ReaderState, SeenAccount},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, BufReader, Seek, SeekFrom},
    path::{Path, PathBuf},
};

/// A file modified more recently than this may still be growing its last message.
const OPEN_MESSAGE_MS: i64 = 30_000;

pub struct Config {
    pub projects_dir: PathBuf,
    pub account_file: PathBuf,
    pub home: Option<PathBuf>,
    pub max_line: usize,
}

impl Config {
    /// `$CLAUDE_CONFIG_DIR` or `~/.claude`. `None` when no home folder can be found.
    pub fn from_env(env: Env) -> Option<Self> {
        let home = user_home(env);
        let dir = agent_dir(env, Source::ClaudeCode)?;
        // With the folder chosen, the account file is inside it; by default it sits in `~`.
        let account_file = if env("CLAUDE_CONFIG_DIR").is_some_and(|d| !d.is_empty()) {
            dir.join(".claude.json")
        } else {
            home.clone()?.join(".claude.json")
        };
        Some(Self {
            projects_dir: dir.join("projects"),
            account_file,
            home,
            max_line: MAX_LINE,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct FileCursor {
    dev: u64,
    ino: u64,
    size: u64,
    mtime_ms: i64,
    offset: u64,
    /// Fingerprint of the bytes just before `offset`.
    tail: u64,
    /// Who pays, when a line before `offset` said so.
    #[serde(default)]
    payer: Option<String>,
}

struct FileRead {
    cursor: FileCursor,
    /// Lines handed to the parser, and how many of them were not blank.
    fed: usize,
    non_empty: usize,
    result: Option<crate::sources::claude_code::ReadResult>,
}

/// The key of the message the line belongs to: `"requestId":"<id>"` anywhere in it, else the
/// message's own id.
fn message_key(line: &str) -> Option<&str> {
    let after = |mark: &str| {
        let rest = &line[line.find(mark)? + mark.len()..];
        let id = &rest[..rest.find('"')?];
        (!id.is_empty()).then_some(id)
    };
    after("\"requestId\":\"").or_else(|| {
        line.contains("\"type\":\"assistant\"")
            .then(|| after("\"id\":\"msg_"))
            .flatten()
    })
}

/// What the file looks like now.
struct Stat {
    dev: u64,
    ino: u64,
    size: u64,
    mtime_ms: i64,
}

impl Stat {
    fn cursor(&self, offset: u64, tail: u64, payer: Option<String>) -> FileCursor {
        FileCursor {
            dev: self.dev,
            ino: self.ino,
            size: self.size,
            mtime_ms: self.mtime_ms,
            offset,
            tail,
            payer,
        }
    }

    /// Nothing new to read: the cursor only learns the file's present size and time.
    fn quiet(&self, offset: u64, tail: u64, payer: Option<String>) -> FileRead {
        FileRead {
            cursor: self.cursor(offset, tail, payer),
            fed: 0,
            non_empty: 0,
            result: None,
        }
    }
}

/// Where to start reading: at the saved offset if this is the same file and still holds the
/// bytes read last time, else at the beginning (it shrank or was rewritten in place).
fn start_of(file: &mut File, known: Option<&FileCursor>, same_file: bool, size: u64) -> u64 {
    let start = known.filter(|_| same_file).map_or(0, |k| k.offset);
    let lost = size < start
        || (start > 0 && known.is_none_or(|k| tail_hash(file, start).ok() != Some(k.tail)));
    if lost { 0 } else { start }
}

/// How a read goes on once there is something new.
struct Pass<'a> {
    role: AgentRole,
    seen: &'a dyn Fn(u64) -> bool,
    /// The last message may still be growing: it is held back.
    recent: bool,
    max_line: usize,
    /// Who pays, as said before `start`.
    payer: Option<String>,
}

fn read_file(
    path: &std::path::Path,
    known: Option<&FileCursor>,
    role: AgentRole,
    seen: &dyn Fn(u64) -> bool,
    now: Iso,
    max_line: usize,
) -> io::Result<Option<FileRead>> {
    let Ok(meta) = fs::metadata(path) else {
        return Ok(None);
    }; // vanished: drop its cursor
    let (dev, ino) = identity(&meta);
    let stat = Stat {
        dev,
        ino,
        size: meta.len(),
        mtime_ms: mtime_ms(&meta),
    };
    let same_file = known.is_some_and(|k| k.dev == dev && k.ino == ino);
    if let Some(k) = known.filter(|_| same_file)
        && k.size == stat.size
        && k.mtime_ms == stat.mtime_ms
        && k.offset == stat.size
    {
        return Ok(Some(stat.quiet(k.offset, k.tail, k.payer.clone())));
    }
    let mut file = File::open(path)?;
    let start = start_of(&mut file, known, same_file, stat.size);
    let payer = known.filter(|_| start > 0).and_then(|k| k.payer.clone());
    if stat.size == start {
        let tail = if start == 0 {
            0
        } else {
            known.map_or(0, |k| k.tail)
        };
        return Ok(Some(stat.quiet(start, tail, payer)));
    }
    // A modification time well ahead of the clock (the clock was set back, a file was copied)
    // says nothing about the age. Then only a file that changed since the last read is still
    // growing: one that did not change has settled, and its last message is sent.
    let changed =
        known.is_none_or(|k| !same_file || k.size != stat.size || k.mtime_ms != stat.mtime_ms);
    let recent = match now.millis() - stat.mtime_ms {
        age if age < -OPEN_MESSAGE_MS => changed,
        age => age < OPEN_MESSAGE_MS,
    };
    let pass = Pass {
        role,
        seen,
        recent,
        max_line,
        payer,
    };
    stream_new(file, start, &stat, &pass).map(Some)
}

/// Feeds the new lines to the parser, holding back a message that may still be growing.
fn stream_new(mut file: File, start: u64, stat: &Stat, pass: &Pass) -> io::Result<FileRead> {
    file.seek(SeekFrom::Start(start))?;
    let options = ReadOptions {
        subagent_file: pass.role == AgentRole::Subagent,
        seen: Some(pass.seen),
    };
    let mut parser = Parser::new(&options).paid_by(pass.payer.clone());
    let (mut fed, mut non_empty) = (0usize, 0usize);
    let mut feed = |bytes: &[u8], too_long: bool| {
        fed += 1;
        if too_long {
            non_empty += 1;
            parser.push_unsupported_line();
            return;
        }
        let line = String::from_utf8_lossy(bytes);
        non_empty += usize::from(!line.is_empty());
        parser.push_line(&line);
    };
    let mut reader = Lines::new(
        BufReader::with_capacity(64 * 1024, file),
        start,
        pass.max_line,
    );
    let mut open_message = OpenMessage::default();
    let mut buf = Vec::new();
    loop {
        let line_start = reader.complete_end;
        let Next::Line { too_long } = reader.next(&mut buf)? else {
            break;
        };
        let text = String::from_utf8_lossy(&buf);
        let key = if too_long { None } else { message_key(&text) };
        open_message.push(&buf, too_long, line_start, key, &mut feed);
    }
    let end = open_message
        .finish(pass.recent, &mut feed)
        .unwrap_or(reader.complete_end);
    let mut file = reader.into_inner().into_inner();
    let tail = if end == 0 {
        0
    } else {
        tail_hash(&mut file, end)?
    };
    let result = parser.finish();
    Ok(FileRead {
        cursor: stat.cursor(end, tail, result.payer.clone()),
        fed,
        non_empty,
        result: Some(result),
    })
}

/// The first time a transcript names, from its top.
fn first_time(path: &Path, max_line: usize) -> Option<Iso> {
    let mut lines = Lines::new(BufReader::new(File::open(path).ok()?), 0, max_line);
    let mut buf = Vec::new();
    // A line too long to load may be the first of them: nothing after it stands for it.
    while let Next::Line { too_long: false } = lines.next(&mut buf).ok()? {
        if let Some(at) = line_time(&String::from_utf8_lossy(&buf)) {
            return Some(at);
        }
    }
    None
}

/// When a session began: the first time named in its own transcript, `<session id>.jsonl` (the
/// earliest, when more than one folder holds it). What is being read now does not say: a
/// resumed session is read from where it stopped, and a subagent's file carries its parent's
/// session id. `None` when that transcript is not there or says no time.
fn began(listed: &[(PathBuf, AgentRole)], session: &str, max_line: usize) -> Option<Iso> {
    let own = listed
        .iter()
        .filter(|(path, _)| path.file_stem().is_some_and(|stem| stem == session));
    let times: Option<Vec<Iso>> = own.map(|(path, _)| first_time(path, max_line)).collect();
    times?.into_iter().min()
}

/// One pass over the transcripts: the cursors being rebuilt, and what was found.
struct Scan<'a> {
    config: &'a Config,
    state: &'a ReaderState<'a>,
    now: Iso,
    /// The transcripts there are.
    listed: &'a [(PathBuf, AgentRole)],
    /// [`began`], asked once per session.
    beginnings: HashMap<String, Option<Iso>>,
    out: ReadOutcome,
    /// Events found in this very read: a forked session copies history into other files.
    fresh: HashSet<u64>,
    /// The account logged in now, and what is remembered of it.
    local: Option<(account::LocalAccount, SeenAccount)>,
    repos: RepoResolver,
    folders: Folders,
    cursors: HashMap<String, String>,
    unsupported: Vec<String>,
    reread: HashSet<String>,
    untested: Option<String>,
}

impl<'a> Scan<'a> {
    fn new(
        config: &'a Config,
        state: &'a ReaderState<'a>,
        now: Iso,
        listed: &'a [(PathBuf, AgentRole)],
    ) -> Self {
        // Logged out, or a file that cannot be read: what is remembered stays as it is.
        let local = account::read_local_account(&config.account_file).map(|local| {
            let seen = SeenAccount::noticed(state.account.as_ref(), &local.account, now);
            (local, seen)
        });
        let changed = local
            .as_ref()
            .map(|(_, seen)| seen)
            .filter(|seen| state.account.as_ref() != Some(*seen));
        Self {
            config,
            state,
            now,
            listed,
            beginnings: HashMap::new(),
            out: ReadOutcome {
                filter_version: state.filter.version(),
                account: changed.cloned(),
                ..ReadOutcome::empty(Source::ClaudeCode, now)
            },
            fresh: HashSet::new(),
            local,
            repos: RepoResolver::new(config.home.clone()).knowing(state.repositories.clone()),
            folders: Folders::default(),
            cursors: HashMap::new(),
            unsupported: Vec::new(),
            reread: HashSet::new(),
            untested: None,
        }
    }

    fn transcript(&mut self, path: &std::path::Path, role: AgentRole) {
        let key = path.to_string_lossy().into_owned();
        let known: Option<FileCursor> = self
            .state
            .cursors
            .get(&key)
            .and_then(|j| serde_json::from_str(j).ok());
        let (fresh, state) = (&self.fresh, self.state);
        let is_seen = |hash: u64| fresh.contains(&hash) || state.is_seen(hash);
        let file = match read_file(
            path,
            known.as_ref(),
            role,
            &is_seen,
            self.now,
            self.config.max_line,
        ) {
            Ok(Some(f)) => f,
            Ok(None) => return,
            Err(_) => {
                // Whose it is cannot be told: it follows the mode of the filter.
                if !self.state.unsupported_files.contains(&key)
                    && self.state.collects(None, self.now)
                {
                    self.out.coverage.push(failure_now(
                        Source::ClaudeCode,
                        self.now,
                        GapReason::AdapterError,
                    ));
                }
                self.unsupported.push(key);
                return;
            }
        };
        self.cursors.insert(key.clone(), cursor_json(&file.cursor));
        let Some(result) = file.result.filter(|_| file.fed > 0) else {
            return;
        };
        self.reread.insert(key.clone());
        self.untested = result.untested_version.clone().or(self.untested.take());
        let unreadable = result.format == Format::UnsupportedFormat
            || too_many_unsupported(result.unsupported_lines.len(), file.non_empty);
        // What is left out is remembered as read all the same: a forked session copies it.
        // Left out before anything is made of it: the coverage is worked out from what stays.
        let mut found = Vec::new();
        for (observation, cwd) in result.observations.into_iter().zip(result.folders) {
            let hash = key_hash(observation.external_event_id.as_str());
            self.fresh.insert(hash);
            self.out.seen.push((hash, observation.occurred_at));
            let folder = self.folders.of(cwd.as_deref());
            if self
                .state
                .collects(folder.as_deref(), observation.occurred_at)
            {
                found.push((observation, folder));
            }
        }
        if unreadable {
            self.unsupported.push(key);
            if self.takes_any(&result.seen_folders) {
                self.gap(&found.iter().map(|(o, _)| o.occurred_at).collect::<Vec<_>>());
            }
        }
        for (mut observation, folder) in found {
            observation.repository = folder
                .as_ref()
                .and_then(|f| self.repos.resolve(&f.path))
                .and_then(|r| Repository::new(&r));
            if let Some((local, seen)) = &self.local
                && seen.covers(|| {
                    let (listed, max_line) = (self.listed, self.config.max_line);
                    let session = observation.external_session_id.as_str();
                    *self
                        .beginnings
                        .entry(session.to_owned())
                        .or_insert_with(|| began(listed, session, max_line))
                })
            {
                with_account(&mut observation, local);
            }
            self.out.observations.push(observation);
            self.out.folders.push(folder);
        }
    }

    /// Whether a file that names these folders may be spoken of.
    fn takes_any(&mut self, cwds: &[std::sync::Arc<str>]) -> bool {
        if cwds.is_empty() {
            return self.state.collects(None, self.now);
        }
        cwds.iter().any(|cwd| {
            let folder = self.folders.of(Some(cwd));
            self.state.collects(folder.as_deref(), self.now)
        })
    }

    /// A file that could not be understood: the period it covers is unavailable, not zero.
    fn gap(&mut self, observed: &[Iso]) {
        let mut times = observed.to_vec();
        times.sort();
        let second_ago = Iso::from_millis((self.now.millis() - 1000).max(0)).unwrap_or(self.now);
        let from = times.first().copied().unwrap_or(second_ago);
        let to = times
            .last()
            .copied()
            .filter(|t| Some(t) > times.first())
            .unwrap_or(self.now);
        let gap = CoverageState::Unavailable {
            reason: GapReason::UnsupportedFormat,
        };
        self.out.coverage.push(
            CoverageReport::new(Source::ClaudeCode, from, to, gap).unwrap_or_else(|| {
                failure_now(Source::ClaudeCode, self.now, GapReason::UnsupportedFormat)
            }),
        );
    }

    /// A gap already reported for a file that is still there and was not read again stays.
    fn finish(mut self) -> ReadOutcome {
        let present: HashSet<String> = self
            .listed
            .iter()
            .map(|(p, _)| p.to_string_lossy().into_owned())
            .collect();
        for path in &self.state.unsupported_files {
            if present.contains(path)
                && !self.reread.contains(path)
                && !self.unsupported.contains(path)
            {
                self.unsupported.push(path.clone());
            }
        }
        settle(&mut self.out, &self.state.cursors, self.cursors);
        self.out.unsupported_files = self.unsupported;
        self.out.untested_version = self.untested;
        self.out.repositories = self.repos.found;
        self.out
    }
}

/// Everything new in the transcripts since `state`, ready for `Store::commit_read`.
pub fn read(config: &Config, state: &ReaderState, now: Iso) -> ReadOutcome {
    let listed = discover::claude_transcripts(&config.projects_dir);
    let mut scan = Scan::new(config, state, now, &listed);
    for (path, role) in &listed {
        scan.transcript(path, *role);
    }
    scan.finish()
}

/// One transcript kept outside the agent's folder (a copy, a backup), for `sync --path`: read
/// from its start, under the same folder filter and pause as the folder. A file under a
/// `subagents` folder is a subagent's. `None` when it could not be read.
pub fn read_one(
    config: &Config,
    state: &ReaderState,
    path: &Path,
    now: Iso,
) -> Option<ReadOutcome> {
    let role = if path.components().any(|c| c.as_os_str() == "subagents") {
        AgentRole::Subagent
    } else {
        AgentRole::Main
    };
    let listed = [(path.to_path_buf(), role)];
    let mut scan = Scan::new(config, state, now, &listed);
    scan.transcript(path, role);
    let unreadable = scan.unsupported.iter().any(|k| Path::new(k) == path);
    super::imported(scan.finish(), state, unreadable)
}

/// A payer found in the transcript wins; otherwise the device's own account is used.
fn with_account(o: &mut UsageObservation, local: &account::LocalAccount) {
    if o.payer_account_ref.is_none() {
        o.payer_account_ref = AccountRef::new(&local.account);
        o.payer_evidence = Some(PayerEvidence::LocalAccount);
    }
    let is_local =
        o.payer_account_ref.as_ref().map(AccountRef::as_str) == Some(local.account.as_str());
    if local.subscription && is_local {
        o.billing_mode = Some(BillingMode::Subscription);
    }
}
