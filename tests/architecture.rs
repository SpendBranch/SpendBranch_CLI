//! Dependency rule: the pure modules never touch the outside world.
//! `infra` is the only place for files, SQLite, locks, processes and the environment.
use std::{fs, path::Path};

/// Pure code: parsing, rules and texts.
const PURE: &[&str] = &[
    "src/sources",
    "src/env.rs",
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

/// The file, and every path its grouped imports name written out whole: `use std::{env, fs}`
/// also reads as `std::env` and `std::fs`, so a group cannot hide what is forbidden.
fn code(file: &Path) -> String {
    let mut text = fs::read_to_string(file).unwrap();
    let paths: Vec<String> = text
        .split("use ")
        .skip(1)
        .filter_map(|rest| rest.split_once(';'))
        .flat_map(|(tree, _)| expand(&tree.split_whitespace().collect::<String>()))
        .collect();
    text.push_str(&paths.join("\n"));
    text
}

/// `a::{b,c::{d,e}}` as `a::b`, `a::c::d` and `a::c::e`.
fn expand(tree: &str) -> Vec<String> {
    let Some((prefix, group)) = tree.split_once('{') else {
        return vec![tree.to_owned()];
    };
    let group = group.strip_suffix('}').unwrap_or(group);
    let (mut depth, mut start, mut out) = (0, 0, Vec::new());
    for (i, c) in group.char_indices().chain([(group.len(), ',')]) {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            ',' if depth == 0 => {
                out.extend(
                    expand(&group[start..i])
                        .iter()
                        .map(|p| format!("{prefix}{p}")),
                );
                start = i + 1;
            }
            _ => {}
        }
    }
    out
}

#[test]
fn a_grouped_import_is_read_as_the_paths_it_names() {
    assert_eq!(
        expand("std::{io,fs::{self,File},env}"),
        ["std::io", "std::fs::self", "std::fs::File", "std::env"]
    );
}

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
        let text = code(&file);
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
        let text = code(&file);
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
        let text = code(&file);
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
        let text = code(&file);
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
        let text = code(&file).replace("private_fs", "");
        for bad in ["std::fs", "fs::", "std::net", "std::process", "rusqlite"] {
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

/// What the tests ran on is what builds the release: one exact Rust, the same in both workflows.
#[test]
fn the_release_is_built_by_the_exact_rust_the_tests_ran_on() {
    let workflow = |name: &str| {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows");
        fs::read_to_string(path.join(name)).unwrap()
    };
    let pinned = |text: &str| {
        let line = text
            .lines()
            .find_map(|l| l.strip_prefix("  RUST_VERSION: "));
        line.expect("a RUST_VERSION").trim_matches('"').to_owned()
    };
    let (ci, release) = (workflow("ci.yml"), workflow("release.yml"));
    let version = pinned(&release);
    assert_eq!(version, pinned(&ci));
    assert_eq!(version.split('.').count(), 3, "an exact version: {version}");
    for text in [ci, release] {
        assert!(!text.contains("install stable") && !text.contains("default stable"));
    }
}
