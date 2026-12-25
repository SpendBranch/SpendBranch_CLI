//! The `ingest/v1` contract (schema/ingest-v1.json) as Rust types. Pure: no I/O.
//! Every text type validates in its constructor, so an invalid value cannot exist.
//! Only deltas travel: the server never sums totals.
use serde::{Deserialize, Serialize};

pub const CONTRACT_VERSION: &str = "ingest/v1";
pub const MAX_BATCH_OBSERVATIONS: usize = 500;
pub const MAX_BATCH_COVERAGE: usize = 50;
pub const MAX_TOKENS_PER_COUNTER: u64 = 1_000_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    ClaudeCode,
    Codex,
    Cursor,
    Copilot,
}

impl Source {
    /// Every agent, in the order the screens list them.
    pub const ALL: [Self; 4] = [Self::ClaudeCode, Self::Codex, Self::Cursor, Self::Copilot];

    /// The contract's name for the source, also the key used in `state.db`.
    pub fn name(self) -> &'static str {
        match self {
            Source::ClaudeCode => "claude_code",
            Source::Codex => "codex",
            Source::Cursor => "cursor",
            Source::Copilot => "copilot",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    Main,
    Subagent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PayerEvidence {
    Transcript,
    LocalAccount,
    Otlp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BillingMode {
    Subscription,
    Api,
}

/// How fast the answer was served. Absent from an observation means `Standard`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speed {
    #[default]
    Standard,
    Fast,
    Ultrafast,
}

/// Where the inference ran. Absent from an observation means `Global`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InferenceRegion {
    Global,
    Us,
}

mod batch;
mod counters;
mod coverage;
mod observation;
pub(crate) mod text;
mod time;

pub use batch::*;
pub use counters::*;
pub use coverage::*;
pub use observation::*;
pub use text::*;
pub use time::*;
