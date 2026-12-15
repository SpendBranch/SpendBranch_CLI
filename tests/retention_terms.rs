//! The limits the privacy notice publishes for what the CLI keeps on the machine (`subject: "cli"`
//! in the server's retention terms) are the constants of this code. The terms come from the
//! server's contract example, next to this repository when it is checked out beside the server
//! (or from `SPENDBRANCH_CONTRACT_EXAMPLES`); without it the test says so and passes.
use serde_json::Value;
use spendbranch::infra::{hook_log, store::SEEN_KEEP_MS, store::SpoolLimits};
use std::{fs, path::PathBuf};

const MIB: u64 = 1024 * 1024;

fn terms() -> Option<Vec<Value>> {
    let dir = std::env::var_os("SPENDBRANCH_CONTRACT_EXAMPLES").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../SpendBranch/wiki/contratos/exemplos"),
        PathBuf::from,
    );
    let text = fs::read_to_string(dir.join("privacy-retention.json")).ok()?;
    let body: Value = serde_json::from_str(&text).unwrap();
    Some(body["terms"].as_array().unwrap().clone())
}

fn amount(terms: &[Value], id: &str, unit: &str) -> u64 {
    let term = terms
        .iter()
        .find(|t| t["id"] == id)
        .unwrap_or_else(|| panic!("no term {id}"));
    assert_eq!(term["subject"], "cli", "{id}");
    assert_eq!(term["unit"], unit, "{id}");
    term["amount"].as_u64().unwrap()
}

#[test]
fn the_published_cli_limits_are_the_constants_of_the_cli() {
    let Some(terms) = terms() else {
        eprintln!("skipped: no retention contract example beside this repository");
        return;
    };
    let spool = SpoolLimits::default();
    assert_eq!(
        amount(&terms, "cli-seen-keys", "days") * 24 * 60 * 60 * 1000,
        u64::try_from(SEEN_KEEP_MS).unwrap()
    );
    assert_eq!(amount(&terms, "cli-spool-items", "items"), spool.items);
    assert_eq!(
        amount(&terms, "cli-spool-size", "mebibytes") * MIB,
        spool.bytes
    );
    assert_eq!(
        amount(&terms, "cli-hook-log", "mebibytes") * MIB,
        hook_log::MAX_BYTES
    );
}
