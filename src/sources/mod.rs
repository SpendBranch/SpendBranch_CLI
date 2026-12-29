//! The tools whose sessions we can read: pure parsers, no I/O. Readers (discovery,
//! cursors, streaming) live elsewhere and feed these functions complete lines.
//!
//! Every line is parsed, with structs that name only the allowlisted fields, so the
//! conversation text is skipped without being stored. Lines are not pre-filtered by a
//! substring: lines without usage still feed format detection, the version warning and
//! the paying account.
//!
//! What is not clear is refused, so a line becomes a gap and never a wrong number:
//! - timestamps must be RFC 3339 with an offset or `Z`, and a real calendar date;
//! - a key repeated inside one line makes that line unsupported;
//! - repository URLs with international host names or percent-escapes give no repository.
pub mod claude_code;
pub mod codex;
pub mod copilot;
pub mod coverage;
pub mod cursor;
pub mod folders;
pub(crate) mod json;
pub mod otlp;
pub mod outcome;
pub mod repository;
pub mod version;

use crate::contract::ParserVersion;
pub use crate::contract::Source;

impl Source {
    /// The version of this build's reader of the tool, and the fields it reads.
    pub fn reader(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Source::ClaudeCode => (claude_code::PARSER, &claude_code::FIELDS),
            Source::Codex => (codex::PARSER, &codex::FIELDS),
            Source::Cursor => (cursor::PARSER, &cursor::FIELDS),
            Source::Copilot => (copilot::PARSER, &copilot::FIELDS),
        }
    }

    /// Whether an authorization is for what this build reads: the same version, and the same
    /// field names in the same order. The server takes nothing else.
    pub fn is_authorized_by(self, parser_version: &str, fields: &[String]) -> bool {
        let (parser, read) = self.reader();
        parser_version == parser && fields.iter().map(String::as_str).eq(read.iter().copied())
    }

    /// The version of today for what an older one read and left in the buffer, when all that
    /// changed is that fewer fields are authorized. What it wrote is what is written now, the
    /// server takes only the version of today, and the file is not read twice.
    pub fn renamed(self, read_by: &ParserVersion) -> Option<ParserVersion> {
        match (self, read_by.as_str()) {
            (Source::ClaudeCode, "claude-code/v3")
            | (Source::Codex, "codex/v3")
            | (Source::Cursor, "cursor/v1")
            | (Source::Copilot, "copilot/v1") => ParserVersion::new(self.reader().0),
            _ => None,
        }
    }

    /// The spelling the agents' hook lines and our own messages use, such as `claude-code`.
    pub fn arg(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::Cursor => "cursor",
            Self::Copilot => "copilot",
        }
    }

    /// The agent a person typed: [`arg`](Self::arg), or `claude_code`.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "claude-code" | "claude_code" => Some(Self::ClaudeCode),
            "codex" => Some(Self::Codex),
            "cursor" => Some(Self::Cursor),
            "copilot" => Some(Self::Copilot),
            _ => None,
        }
    }
}

/// Whether the parser understood the format of what it read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Ok,
    UnsupportedFormat,
}

/// Stable 64-bit FNV-1a of an event key. It is stored in `state.db`, so it must never change.
pub fn key_hash(key: &str) -> u64 {
    fnv(key.as_bytes())
}

/// FNV-1a over bytes. Stable on purpose: it is also stored in the cursors.
pub(crate) fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}
