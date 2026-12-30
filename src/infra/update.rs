//! `update`'s hands: the downloads, the SHA-256, the unpacking and the swap. The rules are in
//! `crate::update`.
use super::http;
use super::system::{Platform, System};
use crate::env::Env;
use crate::scheduler::WINDOWS_HELPER;
use crate::update::{Archive, RELEASES, find};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

/// The archives are a few megabytes: anything past this is not one.
const MAX_ARCHIVE: u64 = 64 * 1024 * 1024;

/// The build this program is: `linux-x64`, `windows-arm64`...
pub fn target(platform: Platform) -> String {
    let system = match platform {
        Platform::Linux => "linux",
        Platform::MacOs => "macos",
        Platform::Windows => "windows",
    };
    let cpu = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{system}-{cpu}")
}

/// The newest release's archive for `target`. `mirror` is another place to download from
/// (`SPENDBRANCH_DOWNLOAD_URL`, as in the installers): an https address or a local folder.
pub fn newest(mirror: Option<&str>, target: &str) -> Result<Archive, String> {
    let latest = format!("{RELEASES}/latest/download");
    let sums = fetch(mirror.unwrap_or(&latest), "SHA256SUMS")?;
    find(&String::from_utf8_lossy(&sums), target)
        .ok_or_else(|| format!("the newest release has no build for {target}"))
}

/// The archive, from the very release `newest` read: `latest` may have moved since.
pub fn download(mirror: Option<&str>, archive: &Archive) -> Result<Vec<u8>, String> {
    let release = format!("{RELEASES}/download/v{}", archive.version);
    fetch(mirror.unwrap_or(&release), &archive.name)
}

fn fetch(base: &str, name: &str) -> Result<Vec<u8>, String> {
    let base = base.trim_end_matches(['/', '\\']);
    if base.starts_with("https://") {
        http::download(&format!("{base}/{name}"), MAX_ARCHIVE)
    } else if base.contains("://") {
        Err(format!("only https:// downloads are allowed: {base}"))
    } else {
        fs::read(Path::new(base).join(name)).map_err(|e| format!("{name}: {e}"))
    }
}

pub fn matches(archive: &Archive, bytes: &[u8]) -> bool {
    let got: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    got == archive.sha256
}

/// Unpacks `bytes` next to `exe`, proves the new program runs here and is the version it says,
/// and only then swaps it in. A failure leaves the program as it was.
pub fn install(
    system: &dyn System,
    env: Env,
    archive: &Archive,
    bytes: &[u8],
    exe: &Path,
) -> Result<(), String> {
    let dir = exe.parent().ok_or("the program has no folder")?;
    // In the program's own folder: the swap is then a rename, and nobody else can write there.
    clear_leftovers(dir);
    let work = Work(dir.join(format!("{WORK}{}", std::process::id())));
    let failed = |e: io::Error| format!("cannot write {}: {e}", dir.display());
    fs::create_dir(&work.0).map_err(failed)?;
    let file = work.0.join(&archive.name);
    fs::write(&file, bytes).map_err(failed)?;
    let (Some(from), Some(into)) = (file.to_str(), work.0.to_str()) else {
        return Err("the program's folder is not plain text".into());
    };
    let unpacked = system
        .run(&tar(env), &["-xf", from, "-C", into], None)
        .map_err(|e| format!("could not unpack {}: {e}", archive.name))?;
    if unpacked.code != 0 {
        return Err(format!(
            "could not unpack {}: {}",
            archive.name,
            unpacked.stderr.trim()
        ));
    }
    let new = match archive.folder() {
        Some(folder) => work.0.join(folder).join("spendbranch"),
        None => work.0.join("spendbranch.exe"),
    };
    // On the disk before the swap: a computer that stops right after must not find it empty. And
    // before it runs: Windows may still hold a program that has just ended.
    synced(&new).map_err(failed)?;
    let runs = new
        .to_str()
        .and_then(|new| system.run(new, &["--version"], None).ok())
        .is_some_and(|ran| ran.code == 0 && ran.stdout.trim() == archive.version.to_string());
    if !runs {
        return Err("the downloaded program does not run on this computer".into());
    }
    // The schedule's program first: it only starts the other one, so either version of it works.
    let (new_helper, helper) = (
        new.with_file_name(WINDOWS_HELPER),
        exe.with_file_name(WINDOWS_HELPER),
    );
    if new_helper.is_file() {
        synced(&new_helper).map_err(failed)?;
        swap(&new_helper, &helper)
            .map_err(|e| format!("cannot write {}: {e}", helper.display()))?;
    }
    swap(&new, exe).map_err(|e| format!("cannot write {}: {e}", exe.display()))
}

/// The start of the unpacking folder's name; the number of the process ends it.
const WORK: &str = ".spendbranch-update-";
/// An unpacking folder this old belongs to no update that still runs.
const LEFTOVER_AGE: Duration = Duration::from_secs(60 * 60);

/// Deletes the unpacking folders of updates that were cut short.
fn clear_leftovers(dir: &Path) {
    let ours = |entry: &fs::DirEntry| {
        let name = entry.file_name();
        let number = name.to_str().and_then(|name| name.strip_prefix(WORK));
        let old = |meta: fs::Metadata| {
            let age = meta.modified().ok().and_then(|then| then.elapsed().ok());
            meta.is_dir() && age.is_some_and(|age| age > LEFTOVER_AGE)
        };
        number.is_some_and(|n| n.parse::<u32>().is_ok()) && entry.metadata().is_ok_and(old)
    };
    for entry in fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(ours)
    {
        let _ = fs::remove_dir_all(entry.path());
    }
}

/// Waits until what the file holds is on the disk.
pub(super) fn synced(file: &Path) -> io::Result<()> {
    // Windows only syncs a file open for writing.
    let open = fs::OpenOptions::new()
        .read(true)
        .write(cfg!(windows))
        .open(file);
    open?.sync_all()
}

/// The unpacking folder, gone when the update ends, however it ends.
struct Work(PathBuf);

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The system's `tar`. On Windows by its full path (it reads zip files, and the one Git puts on
/// the PATH does not).
pub fn tar(env: Env) -> String {
    if cfg!(windows) {
        let root = env("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        format!(r"{root}\System32\tar.exe")
    } else {
        "tar".into()
    }
}

/// Puts `new` where `exe` is. The hooks and the schedule keep working: the path is the same.
#[cfg(not(windows))]
pub fn swap(new: &Path, exe: &Path) -> io::Result<()> {
    fs::rename(new, exe)?;
    // The new name too. It is in place either way: a folder that cannot be synced is no failure.
    if let Some(dir) = exe.parent() {
        let _ = fs::File::open(dir).and_then(|dir| dir.sync_all());
    }
    Ok(())
}

/// Puts `new` where `exe` is, or will be. A running .exe cannot be overwritten, but it can be renamed: it is
/// moved aside, and deleted by whoever comes after it stopped running (the next update, the
/// installer or `uninstall`). While it still runs (`relay` stays open), there is nowhere to move
/// this one to.
#[cfg(windows)]
pub fn swap(new: &Path, exe: &Path) -> io::Result<()> {
    let mut old = exe.as_os_str().to_owned();
    old.push(".old");
    let old = PathBuf::from(old);
    let there = exe.exists();
    match fs::remove_file(&old) {
        Err(e) if there && e.kind() != io::ErrorKind::NotFound => {
            return Err(io::Error::new(
                e.kind(),
                "the version before the last update is still running: close `spendbranch relay` and try again",
            ));
        }
        _ => {}
    }
    if there {
        fs::rename(exe, &old)?;
    }
    if let Err(e) = fs::rename(new, exe) {
        if there {
            fs::rename(&old, exe)?;
        }
        return Err(e);
    }
    let _ = fs::remove_file(&old);
    Ok(())
}
