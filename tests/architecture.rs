//! Dependency rule: the pure modules never touch the outside world.
//! `infra` is the only place for files, SQLite, locks, processes and the environment.
use std::{fs, path::Path};

/// Pure code: parsing, rules and texts. Add `src/contract` and `src/sync` as they appear.
const PURE: &[&str] = &[
    "src/sources",
    "src/cli/args.rs",
    "src/cli/mascot.rs",
    "src/cli/messages.rs",
    "src/cli/render.rs",
    "src/cli/screen.rs",
    "src/contract",
    "src/auth.rs",
    "src/api",
    "src/hooks",
    "src/relay.rs",
    "src/scheduler.rs",
    "src/sync",
    "src/uninstall.rs",
    "src/update.rs",
];
const FORBIDDEN: &[&str] = &[
    "crate::infra",
    "crate::readers",
    "rusqlite",
    "std::fs",
    "std::env",
    "std::process",
    "std::net",
    "std::io::stdin",
];

fn rust_files(path: &Path, out: &mut Vec<std::path::PathBuf>) {
    if path.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            rust_files(&entry.unwrap().path(), out);
        }
    } else if path.extension().is_some_and(|e| e == "rs") {
        out.push(path.to_path_buf());
    }
}

#[test]
fn pure_modules_do_not_depend_on_infra_or_the_outside_world() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for p in PURE {
        let p = root.join(p);
        // A path that moved must fail here, not silently stop being checked.
        assert!(
            p.exists(),
            "{} is on the pure list but missing",
            p.display()
        );
        rust_files(&p, &mut files);
    }
    assert!(files.len() >= 3, "the pure modules went missing: {files:?}");
    for file in files {
        let text = fs::read_to_string(&file).unwrap();
        for bad in FORBIDDEN {
            assert!(
                !text.contains(bad),
                "{} must stay pure but mentions `{bad}`",
                file.display()
            );
        }
    }
}

#[test]
fn infra_does_not_depend_on_the_command_layers() {
    let mut files = Vec::new();
    rust_files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src/infra"),
        &mut files,
    );
    assert!(!files.is_empty());
    for file in files {
        let text = fs::read_to_string(&file).unwrap();
        for bad in ["crate::cli", "crate::commands", "crate::readers"] {
            assert!(
                !text.contains(bad),
                "{} must not depend on `{bad}`",
                file.display()
            );
        }
    }
}

#[test]
fn readers_know_nothing_about_the_database_or_the_command_line() {
    // Readers only read files and return data; the store saves it. Keeping them apart is
    // what lets the commit be one transaction and lets readers be tested without SQLite.
    let mut files = Vec::new();
    rust_files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src/readers"),
        &mut files,
    );
    assert!(files.len() >= 6, "the readers went missing: {files:?}");
    for file in files {
        let text = fs::read_to_string(&file).unwrap();
        for bad in ["crate::infra", "rusqlite", "crate::cli", "crate::commands"] {
            assert!(
                !text.contains(bad),
                "{} must not depend on `{bad}`",
                file.display()
            );
        }
    }
}

#[test]
fn production_code_has_no_unsafe_and_no_panicking_shortcuts() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&root, &mut files);
    for file in files {
        let text = fs::read_to_string(&file).unwrap();
        for bad in [
            ".unwrap()",
            ".expect(",
            "panic!(",
            "unreachable!(",
            "todo!(",
            "unimplemented!(",
            "unsafe ",
        ] {
            assert!(!text.contains(bad), "{} uses `{bad}`", file.display());
        }
    }
}

#[test]
fn commands_reach_files_sockets_processes_and_sqlite_only_through_infra() {
    // A command asks `infra` to do it; the folder layout, file names and sockets live there.
    let mut files = Vec::new();
    rust_files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands"),
        &mut files,
    );
    assert!(files.len() >= 8, "the commands went missing: {files:?}");
    for file in files {
        // `private_fs::` is ours (infra); only the standard library's `fs` is forbidden.
        let text = fs::read_to_string(&file).unwrap().replace("private_fs", "");
        for bad in [
            "std::fs",
            "std::{fs",
            "fs::",
            "std::net",
            "std::process",
            "rusqlite",
        ] {
            assert!(
                !text.contains(bad),
                "{} must go through `infra` but mentions `{bad}`",
                file.display()
            );
        }
    }
}

#[test]
fn every_test_file_is_built() {
    // `autotests = false`: a file in tests/ runs only if tests/integration.rs lists it as a
    // module or Cargo.toml gives it a `[[test]]`. A forgotten file would pass by never running.
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let listed = fs::read_to_string(root.join("tests/integration.rs")).unwrap()
        + &fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let mut missing = Vec::new();
    for entry in fs::read_dir(root.join("tests")).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if name.ends_with(".rs")
            && name != "integration.rs"
            && !listed.contains(&format!("#[path = \"{name}\"]"))
            && !listed.contains(&format!("path = \"tests/{name}\""))
        {
            missing.push(name);
        }
    }
    assert!(missing.is_empty(), "test files that never run: {missing:?}");
}
