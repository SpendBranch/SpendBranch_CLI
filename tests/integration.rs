//! All integration tests in one binary: one link instead of one per file, which is most of the
//! build time. Each file stays a module. A new test file must be listed here (or get its own
//! `[[test]]` in Cargo.toml); `tests/architecture.rs` checks that none is left out.
#[path = "common/fake_server.rs"]
mod fake_server;
#[path = "common/rig.rs"]
mod rig;
#[path = "common/sessions.rs"]
mod sessions;
#[path = "common/uploads.rs"]
mod uploads;

#[path = "account.rs"]
mod account;
#[path = "api.rs"]
mod api;
#[path = "architecture.rs"]
mod architecture;
#[path = "auth.rs"]
mod auth;
#[path = "cli.rs"]
mod cli;
#[path = "contract.rs"]
mod contract;
#[path = "dry_run.rs"]
mod dry_run;
#[path = "filter.rs"]
mod filter;
#[path = "filter_authorization.rs"]
mod filter_authorization;
#[path = "filter_choice.rs"]
mod filter_choice;
#[path = "fixtures.rs"]
mod fixtures;
#[path = "folder_repositories.rs"]
mod folder_repositories;
#[path = "four_agents.rs"]
mod four_agents;
#[path = "hooks.rs"]
mod hooks;
#[path = "hooks_cli.rs"]
mod hooks_cli;
#[path = "infra.rs"]
mod infra;
#[path = "keys.rs"]
mod keys;
#[path = "otel.rs"]
mod otel;
#[path = "otlp_filter.rs"]
mod otlp_filter;
#[path = "otlp_route.rs"]
mod otlp_route;
#[path = "parsers.rs"]
mod parsers;
#[path = "readers_claude.rs"]
mod readers_claude;
#[path = "readers_codex.rs"]
mod readers_codex;
#[path = "readers_copilot.rs"]
mod readers_copilot;
#[path = "readers_cursor.rs"]
mod readers_cursor;
#[path = "readers_git.rs"]
mod readers_git;
#[path = "readers_hold.rs"]
mod readers_hold;
#[path = "relay.rs"]
mod relay;
#[path = "relay_rules.rs"]
mod relay_rules;
#[path = "renew.rs"]
mod renew;
#[path = "repair.rs"]
mod repair;
#[path = "scheduler.rs"]
mod scheduler;
#[path = "setup.rs"]
mod setup;
#[path = "sync.rs"]
mod sync;
#[path = "sync_authorization.rs"]
mod sync_authorization;
#[path = "sync_path.rs"]
mod sync_path;
#[path = "sync_rules.rs"]
mod sync_rules;
#[path = "sync_trouble.rs"]
mod sync_trouble;
#[path = "tls.rs"]
mod tls;
#[path = "transport.rs"]
mod transport;
#[path = "uninstall.rs"]
mod uninstall;
#[path = "update.rs"]
mod update;
