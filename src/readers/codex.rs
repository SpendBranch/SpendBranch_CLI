//! Reads Codex rollouts (`sessions/**/rollout-*.jsonl` and `archived_sessions/rollout-*.jsonl[.zst]`).
//!
//! The cursor is per thread (so `codex archive`, which moves and compresses a file, does
//! not resend anything) and per `.jsonl` file (an offset plus what the thread's first lines
//! told us, so only the appended part is read). A `.zst` is read once, in full.
use super::ssh::SshHosts;
use super::{
    Folders, cursor_json,
    discover::{self, Rollout},
    identity,
    lines::{Lines, MAX_LINE, Next},
    mtime_ms, settle, tail_hash,
};
use crate::contract::{GapReason, Iso, Repository, Source};
use crate::env::{Env, agent_dir};
use crate::sources::{
    Format,
    codex::{Parser, ReadOptions, ReadResult, Resume},
    coverage::{failure_now, too_many_unsupported},
    key_hash,
    outcome::{ReadOutcome, ReaderState},
};
use ruzstd::decoding::{
    BlockDecodingStrategy, FrameDecoder,
    errors::{FrameDecoderError, ReadFrameHeaderError},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    ffi::OsString,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

/// A `.zst` that decompresses to more than this is refused (it could be a zip bomb). It is read as
/// a stream, so this bounds the time, not the memory: a long session passes 100 MiB.
pub const MAX_ARCHIVE_OUTPUT: u64 = 1024 * 1024 * 1024;

pub struct Config {
    pub root: PathBuf,
    pub max_line: usize,
    pub max_archive_output: u64,
    /// The `ssh` that says which server a name in a session's remote is.
    pub ssh: OsString,
}

impl Config {
    /// `$CODEX_HOME` or `~/.codex`. `None` when no home folder can be found.
    pub fn from_env(env: Env) -> Option<Self> {
        Some(Self {
            root: agent_dir(env, Source::Codex)?,
            max_line: MAX_LINE,
            max_archive_output: MAX_ARCHIVE_OUTPUT,
            ssh: "ssh".into(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct FileCursor {
    size: u64,
    mtime_ms: i64,
    dev: u64,
    ino: u64,
    /// Where the next read starts (`.jsonl` only), what lies before it, and the thread's context.
    offset: u64,
    tail: u64,
    thread_id: Option<String>,
    resume: Option<Resume>,
    /// The limit a `.zst` was read under: one refused under another is tried again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limit: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ThreadCursor {
    last_ordinal: i64,
    path: String,
    size: u64,
    mtime_ms: i64,
}

struct FileRead {
    result: ReadResult,
    resume: Option<Resume>,
    non_empty: usize,
    offset: u64,
    tail: u64,
}

struct Stat {
    size: u64,
    mtime_ms: i64,
    dev: u64,
    ino: u64,
}

/// Streams `input` into a parser, then settles which thread it was to learn the ordinal to skip.
fn stream<R: Read>(
    input: R,
    start: u64,
    max_line: usize,
    mut parser: Parser<'_>,
    path: &str,
    threads: &HashMap<String, ThreadCursor>,
    size: u64,
) -> io::Result<(FileRead, R)> {
    let mut reader = Lines::new(BufReader::with_capacity(64 * 1024, input), start, max_line);
    let (mut buf, mut non_empty) = (Vec::new(), 0usize);
    while let Next::Line { too_long } = reader.next(&mut buf)? {
        non_empty += 1;
        if too_long {
            parser.push_unsupported_line();
        } else {
            let line = String::from_utf8_lossy(&buf);
            non_empty -= usize::from(line.is_empty());
            parser.push_line(&line);
        }
    }
    let offset = reader.complete_end;
    let after = parser
        .thread_id()
        .and_then(|t| threads.get(t))
        .map_or(-1, |t| {
            let shrunk = t.path == path && size < t.size;
            if shrunk { -1 } else { t.last_ordinal }
        });
    parser.set_after_ordinal(after);
    let (result, resume) = parser.finish();
    let inner = reader.into_inner().into_inner();
    Ok((
        FileRead {
            result,
            resume,
            non_empty,
            offset,
            tail: 0,
        },
        inner,
    ))
}

fn read_file(
    config: &Config,
    path: &Path,
    archived: bool,
    stat: &Stat,
    known: Option<&FileCursor>,
    threads: &HashMap<String, ThreadCursor>,
) -> io::Result<FileRead> {
    let key = path.to_string_lossy();
    let file = File::open(path)?;
    if archived {
        read_archive(config, file, stat, &key, threads)
    } else {
        read_plain(config, file, stat, known, &key, threads)
    }
}

/// A `.zst` is read once, in full, and refused if it expands past the limit.
fn read_archive(
    config: &Config,
    file: File,
    stat: &Stat,
    key: &str,
    threads: &HashMap<String, ThreadCursor>,
) -> io::Result<FileRead> {
    let options = ReadOptions::default();
    let decoder = Zstd::new(BufReader::new(file));
    let limited = decoder.take(config.max_archive_output + 1);
    let (read, limited) = stream(
        limited,
        0,
        config.max_line,
        Parser::new(&options),
        key,
        threads,
        stat.size,
    )?;
    if limited.limit() == 0 {
        return Err(io::Error::other("archive expands beyond the limit"));
    }
    Ok(read)
}

/// A zstd stream decoded frame after frame, as the reference decoder does it: skippable frames
/// are passed over, and a frame that carries a checksum must match it.
struct Zstd<R: BufRead> {
    source: R,
    frame: FrameDecoder,
    /// A frame is being decoded.
    open: bool,
}

impl<R: BufRead> Zstd<R> {
    fn new(source: R) -> Self {
        Self {
            source,
            frame: FrameDecoder::new(),
            open: false,
        }
    }

    /// Reads the next frame's header; `false` at the end of the stream.
    fn next_frame(&mut self) -> io::Result<bool> {
        loop {
            if self.source.fill_buf()?.is_empty() {
                return Ok(false);
            }
            match self.frame.reset(&mut self.source) {
                Ok(()) => return Ok(true),
                Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame {
                    length,
                    ..
                })) => {
                    let wanted = u64::from(length);
                    let skipped = io::copy(&mut (&mut self.source).take(wanted), &mut io::sink())?;
                    if skipped < wanted {
                        return Err(io::Error::other("archive ends inside a skippable frame"));
                    }
                }
                Err(e) => return Err(io::Error::other(e)),
            }
        }
    }
}

impl<R: BufRead> Read for Zstd<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if !self.open {
                if !self.next_frame()? {
                    return Ok(0);
                }
                self.open = true;
            }
            while self.frame.can_collect() == 0 && !self.frame.is_finished() {
                self.frame
                    .decode_blocks(&mut self.source, BlockDecodingStrategy::UptoBlocks(1))
                    .map_err(io::Error::other)?;
            }
            let n = self.frame.read(buf)?;
            if n > 0 {
                return Ok(n);
            }
            // The frame is decoded and handed out in full.
            if let Some(expected) = self.frame.get_checksum_from_data()
                && self.frame.get_calculated_checksum() != Some(expected)
            {
                return Err(io::Error::other("archive checksum does not match"));
            }
            self.open = false;
        }
    }
}

/// A `.jsonl` continues from the saved offset only if this is the same file, still holding the
/// bytes read last time, and the thread's context was kept; otherwise it starts over.
fn read_plain(
    config: &Config,
    mut file: File,
    stat: &Stat,
    known: Option<&FileCursor>,
    key: &str,
    threads: &HashMap<String, ThreadCursor>,
) -> io::Result<FileRead> {
    let options = ReadOptions::default();
    let same = known.filter(|k| k.dev == stat.dev && k.ino == stat.ino && k.size <= stat.size);
    let resume = same
        .filter(|k| k.offset > 0 && k.offset <= stat.size)
        .filter(|k| tail_hash(&mut file, k.offset).ok() == Some(k.tail))
        .and_then(|k| k.resume.clone().map(|r| (k.offset, r)));
    let (start, parser) = match resume {
        Some((offset, state)) => (offset, Parser::resume(&options, state)),
        None => (0, Parser::new(&options)),
    };
    file.seek(SeekFrom::Start(start))?;
    let (mut read, mut file) = stream(
        file,
        start,
        config.max_line,
        parser,
        key,
        threads,
        stat.size,
    )?;
    read.tail = if read.offset == 0 {
        0
    } else {
        tail_hash(&mut file, read.offset)?
    };
    Ok(read)
}

/// The cursor of a file that has not been read yet.
fn blank(stat: &Stat) -> FileCursor {
    FileCursor {
        size: stat.size,
        mtime_ms: stat.mtime_ms,
        dev: stat.dev,
        ino: stat.ino,
        offset: 0,
        tail: 0,
        thread_id: None,
        resume: None,
        limit: None,
    }
}

/// One pass over the rollouts: the cursors being rebuilt, and what was found.
struct Scan<'a> {
    config: &'a Config,
    state: &'a ReaderState<'a>,
    now: Iso,
    out: ReadOutcome,
    threads: HashMap<String, ThreadCursor>,
    folders: Folders,
    ssh: SshHosts,
    cursors: HashMap<String, String>,
    unsupported: Vec<String>,
    untested: Option<String>,
    /// Something new was read in this pass.
    read_any: bool,
}

impl<'a> Scan<'a> {
    fn new(config: &'a Config, state: &'a ReaderState<'a>, now: Iso) -> Self {
        let threads = state
            .cursors
            .iter()
            .filter_map(|(k, v)| {
                Some((
                    k.strip_prefix("thread:")?.to_owned(),
                    serde_json::from_str(v).ok()?,
                ))
            })
            .collect();
        Self {
            config,
            state,
            now,
            out: ReadOutcome {
                filter_version: state.filter.version(),
                ..ReadOutcome::empty(Source::Codex, now)
            },
            threads,
            folders: Folders::default(),
            ssh: SshHosts::new(config.ssh.clone()),
            cursors: HashMap::new(),
            unsupported: Vec::new(),
            untested: state.untested_version.clone(),
            read_any: false,
        }
    }

    fn rollout(&mut self, rollout: &Rollout) {
        let path = rollout.path.to_string_lossy().into_owned();
        let key = format!("file:{path}");
        let Ok(meta) = fs::metadata(&rollout.path) else {
            return;
        };
        let (dev, ino) = identity(&meta);
        let stat = Stat {
            size: meta.len(),
            mtime_ms: mtime_ms(&meta),
            dev,
            ino,
        };
        let known: Option<FileCursor> = self
            .state
            .cursors
            .get(&key)
            .and_then(|j| serde_json::from_str(j).ok());
        let limit = rollout.archived.then_some(self.config.max_archive_output);
        let refused = self.state.unsupported_files.contains(&path);
        if let Some(k) = known.as_ref().filter(|k| {
            k.size == stat.size && k.mtime_ms == stat.mtime_ms && !(refused && k.limit != limit)
        }) {
            self.cursors.insert(key, cursor_json(k));
            if refused {
                self.unsupported.push(path); // already reported: no repeated gap
            }
            return;
        }
        match read_file(
            self.config,
            &rollout.path,
            rollout.archived,
            &stat,
            known.as_ref(),
            &self.threads,
        ) {
            Ok(file) => self.accept(file, key, path, &stat, known.as_ref(), limit),
            Err(_) => self.failed(limit, key, path, &stat),
        }
    }

    fn failed(&mut self, limit: Option<u64>, key: String, path: String, stat: &Stat) {
        // Whose it is cannot be told: it follows the mode of the filter.
        if !self.state.unsupported_files.contains(&path) && self.state.collects(None, self.now) {
            self.out.coverage.push(failure_now(
                Source::Codex,
                self.now,
                GapReason::AdapterError,
            ));
        }
        // A plain rollout is tried again next time, from where it was (the failure may be passing). An archive
        // that cannot be decompressed stays as it is: trying again would repeat expensive work
        // for the same result, until the limit changes.
        if limit.is_some() {
            self.cursors.insert(
                key,
                cursor_json(&FileCursor {
                    limit,
                    ..blank(stat)
                }),
            );
        } else if let Some(saved) = self.state.cursors.get(&key) {
            self.cursors.insert(key, saved.clone());
        }
        self.unsupported.push(path);
    }

    fn accept(
        &mut self,
        file: FileRead,
        key: String,
        path: String,
        stat: &Stat,
        known: Option<&FileCursor>,
        limit: Option<u64>,
    ) {
        let FileRead {
            result,
            resume,
            non_empty,
            offset,
            tail,
        } = file;
        let mut cursor = FileCursor {
            thread_id: result.thread_id.clone(),
            offset,
            tail,
            resume,
            limit,
            ..blank(stat)
        };
        let hard = result.format == Format::UnsupportedFormat;
        if hard || too_many_unsupported(result.unsupported_lines.len(), non_empty) {
            let folder = self.folders.of(result.folder.as_deref());
            if self.state.collects(folder.as_deref(), self.now) {
                self.out.coverage.push(failure_now(
                    Source::Codex,
                    self.now,
                    GapReason::UnsupportedFormat,
                ));
            }
            self.unsupported.push(path.clone());
        }
        if hard {
            // Not understood: do not advance. A later change re-reads from the old offset.
            (cursor.offset, cursor.tail, cursor.resume) = match known {
                Some(k) => (k.offset, k.tail, k.resume.clone()),
                None => (0, 0, None),
            };
            self.cursors.insert(key, cursor_json(&cursor));
            return;
        }
        self.cursors.insert(key, cursor_json(&cursor));
        // What was read now says which version is in use; with nothing new, the last answer stays.
        if !std::mem::replace(&mut self.read_any, true) {
            self.untested = None;
        }
        self.untested = result.untested_version.clone().or(self.untested.take());
        // The repository and the branch are of the folder the session began in: when that one
        // is left out, now or while they wait to be sent, they stay here even if a later turn
        // was made elsewhere.
        let begun_in = self.folders.of(result.begun_in.as_deref());
        for (mut observation, cwd) in result.observations.into_iter().zip(result.folders) {
            let folder = self.folders.of(cwd.as_deref());
            if self
                .state
                .collects(folder.as_deref(), observation.occurred_at)
            {
                // Only says when the agent was last used: what the cursor sends again, the server
                // recognises.
                let key = key_hash(observation.external_event_id.as_str());
                self.out.seen.push((key, observation.occurred_at));
                if let Some(host) = &result.ssh_host {
                    observation.repository = observation.repository.and_then(|key| {
                        Repository::new(&self.ssh.repository(key.as_str().to_owned(), host))
                    });
                }
                if let Some(begun_in) = &begun_in {
                    if !self.state.collects(Some(begun_in), observation.occurred_at) {
                        (observation.repository, observation.branch) = (None, None);
                    } else if folder.as_ref() != Some(begun_in) {
                        let at = self.out.observations.len();
                        self.out.named_by.insert(at, begun_in.clone());
                    }
                }
                self.out.observations.push(observation);
                self.out.folders.push(folder);
            }
        }
        if let Some(thread) = result.thread_id {
            self.advance_thread(thread, result.last_ordinal, path, stat);
        }
    }

    /// The thread's cursor moves to the highest ordinal seen, unless its file shrank (then the
    /// old ordinal means nothing).
    fn advance_thread(&mut self, thread: String, last_ordinal: i64, path: String, stat: &Stat) {
        let shrunk = self
            .threads
            .get(&thread)
            .is_some_and(|t| t.path == path && stat.size < t.size);
        let before = self
            .threads
            .get(&thread)
            .filter(|_| !shrunk)
            .map_or(-1, |t| t.last_ordinal);
        self.threads.insert(
            thread,
            ThreadCursor {
                last_ordinal: before.max(last_ordinal),
                path,
                size: stat.size,
                mtime_ms: stat.mtime_ms,
            },
        );
    }

    fn finish(mut self) -> ReadOutcome {
        for (thread, cursor) in self.threads {
            self.cursors
                .insert(format!("thread:{thread}"), cursor_json(&cursor));
        }
        settle(&mut self.out, &self.state.cursors, self.cursors);
        self.out.unsupported_files = self.unsupported;
        self.out.untested_version = self.untested;
        self.out
    }
}

/// One rollout kept outside the Codex folder (a copy, a backup), for `sync --path`: plain or
/// compressed (`.zst`), under the same folder filter and pause as the folder. `None` when it
/// could not be read.
pub fn read_one(
    config: &Config,
    state: &ReaderState,
    path: &Path,
    now: Iso,
) -> Option<ReadOutcome> {
    let mut scan = Scan::new(config, state, now);
    scan.rollout(&Rollout {
        path: path.to_path_buf(),
        archived: path.extension().is_some_and(|e| e == "zst"),
    });
    let key = format!("file:{}", path.to_string_lossy());
    let unreadable = scan
        .unsupported
        .iter()
        .any(|k| *k == key || Path::new(k) == path);
    super::imported(scan.finish(), state, unreadable)
}

/// Everything new in the rollouts since `state`, ready for `Store::commit_read`.
pub fn read(config: &Config, state: &ReaderState, now: Iso) -> ReadOutcome {
    let mut scan = Scan::new(config, state, now);
    let (rollouts, unlisted) = discover::codex_rollouts(&config.root);
    for rollout in rollouts {
        scan.rollout(&rollout);
    }
    discover::hold(
        &unlisted,
        state,
        &mut scan.out,
        &mut scan.cursors,
        &mut scan.unsupported,
    );
    scan.finish()
}
