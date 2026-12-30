//! The files `uninstall` changes or deletes: the shell startup files the install script added a
//! PATH line to, and the data folder. The rules are in `crate::uninstall`.
use super::{agent_files, update::synced};
use crate::env::Env;
use crate::uninstall::{folder_is_ours, without_path_lines};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// The startup files install.sh may have written to (macOS and Linux).
pub fn shell_files(env: Env) -> Vec<PathBuf> {
    let get = |k: &str| env(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let Some(home) = get("HOME") else {
        return Vec::new();
    };
    let zdot = get("ZDOTDIR").unwrap_or_else(|| home.clone());
    vec![
        home.join(".profile"),
        home.join(".bashrc"),
        home.join(".bash_profile"),
        zdot.join(".zshrc"),
        [".config", "fish", "conf.d", "spendbranch.fish"]
            .iter()
            .fold(home, |path, part| path.join(part)),
    ]
}

/// Takes our PATH lines out of `file`. A file that held nothing else (the fish file is ours
/// alone) is deleted. `Ok(false)`: no such file, or nothing of ours in it. An error when the copy
/// of an earlier try is still beside it: it may be the only whole one.
pub fn strip_path_lines(file: &Path) -> io::Result<bool> {
    strip_with(file, &|path, text| fs::write(path, text))
}

/// `strip_path_lines`, with the writing given.
pub fn strip_with(file: &Path, write: &dyn Fn(&Path, &[u8]) -> io::Result<()>) -> io::Result<bool> {
    let copy = agent_files::backup_path(file);
    if fs::symlink_metadata(&copy).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "an earlier uninstall stopped halfway and left the file as it was in {}; keep the right one, delete that copy and try again",
                copy.display()
            ),
        ));
    }
    let text = match fs::read(file) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let Some(kept) = without_path_lines(&text) else {
        return Ok(false);
    };
    if kept.trim_ascii().is_empty() && file.extension().is_some_and(|e| e == "fish") {
        fs::remove_file(file)?;
    } else {
        // Written in place: the file keeps its owner, mode and any link pointing at it. A copy
        // waits beside it meanwhile, for a disk that fills or a computer that stops halfway.
        if let Err(why) = fs::copy(file, &copy).and_then(|_| synced(&copy)) {
            let _ = fs::remove_file(&copy); // half a copy helps nobody
            return Err(why);
        }
        if let Err(why) = write(file, &kept) {
            // One that could not even be opened is still whole.
            let whole = fs::read(file).is_ok_and(|now| now == text);
            if !whole && write(file, &text).is_err() {
                return Err(io::Error::new(
                    why.kind(),
                    format!("{why}; the file as it was is in {}", copy.display()),
                ));
            }
            let _ = fs::remove_file(&copy);
            return Err(why);
        }
        // Only once the new text is on the disk is the copy of no use.
        if synced(file).is_ok() {
            fs::remove_file(&copy)?;
        }
    }
    Ok(true)
}

/// What became of the data folder.
#[derive(Debug, PartialEq, Eq)]
pub enum DataDir {
    Removed,
    /// It was not there.
    Absent,
    /// Not a folder named `spendbranch` (`SPENDBRANCH_HOME` set elsewhere): left alone.
    NotOurs,
}

pub fn exists(dir: &Path) -> bool {
    dir.exists()
}

/// Deletes the data folder with everything in it (`remove_dir_all` deletes a link, never what
/// it points to).
pub fn remove_data_dir(dir: &Path) -> io::Result<DataDir> {
    if !folder_is_ours(dir.file_name().and_then(|n| n.to_str())) {
        return Ok(DataDir::NotOurs);
    }
    match fs::symlink_metadata(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(DataDir::Absent),
        Err(e) => Err(e),
        // A link to a folder is a file on Unix and a directory on Windows.
        Ok(meta) if meta.file_type().is_symlink() => fs::remove_file(dir)
            .or_else(|_| fs::remove_dir(dir))
            .map(|()| DataDir::Removed),
        Ok(_) => fs::remove_dir_all(dir).map(|()| DataDir::Removed),
    }
}
