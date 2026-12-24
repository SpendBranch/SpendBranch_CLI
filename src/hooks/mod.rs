//! The agents' hooks. `files` edits their hook files; `run` holds the rules of the hook
//! itself. Pure: text in, text out; `commands` does the reading, writing and starting.
mod files;
mod run;

pub use files::{Plan, Problem, State, command, fits_codex, install, is_ours, state, uninstall};
pub use run::{
    INTERVAL_MS, MAX_INPUT, SESSION_END_INTERVAL_MS, due, folder, last_firing, log_line,
    parse_input, plain,
};
