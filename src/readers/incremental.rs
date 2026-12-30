//! Reading only what a file gained: which file it is, whether it still holds what was read
//! before, and the complete lines added since.
use crate::sources::fnv;

/// The version doing the reading: what one did not understand, another one tries again.
pub(crate) const READER: &str = env!("CARGO_PKG_VERSION");

/// (device, file id): the id tells a replaced file from the same file grown. The device is only
/// kept, never compared: on some systems its number changes at each boot, and every file would be
/// read again from the start. Windows has no stable
/// file id in std, so its creation time stands in: a replaced file gets a new one.
pub(crate) fn identity(meta: &std::fs::Metadata) -> (u64, u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        (0, meta.creation_time())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = meta;
        (0, 0)
    }
}

pub(crate) fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64)
}

/// How long after its last change a file is taken as still being written.
pub(crate) const OPEN_MESSAGE_MS: i64 = 30_000;

/// Fingerprint of the first 64 bytes and of the (up to) 64 bytes before `offset`. If the file
/// was replaced or rewritten in place, one of them changed and the saved offset no longer
/// means anything.
fn tail_hash(file: &mut std::fs::File, offset: u64) -> std::io::Result<u64> {
    use std::io::{Read, Seek, SeekFrom};
    let n = offset.min(64) as usize;
    let mut bytes = [0u8; 128];
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut bytes[..n])?;
    file.seek(SeekFrom::Start(offset - n as u64))?;
    file.read_exact(&mut bytes[n..2 * n])?;
    Ok(fnv(&bytes[..2 * n]))
}

/// The fingerprint to keep for a read that ended at `offset`.
pub(crate) fn tail_at(file: &mut std::fs::File, offset: u64) -> std::io::Result<u64> {
    if offset == 0 {
        return Ok(0);
    }
    tail_hash(file, offset)
}

/// Whether a file of `size` bytes still holds what was read up to `offset`, whose fingerprint
/// was `tail`.
pub(crate) fn still_holds(file: &mut std::fs::File, size: u64, offset: u64, tail: u64) -> bool {
    offset <= size && tail_at(file, offset).ok() == Some(tail)
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct OffsetCursor {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime_ms: i64,
    pub offset: u64,
    pub tail: u64,
}

/// Reads complete lines added after the previous [`OffsetCursor`]. `on_line` is told where the read
/// started, and the line: `None` for one longer than `max_line`, which is never loaded. Returns `Ok(None)` if unchanged or vanished; refuses symlinks via `Err`.
pub(crate) fn read_jsonl_incremental<F>(
    path: &std::path::Path,
    known: Option<&OffsetCursor>,
    max_line: usize,
    mut on_line: F,
) -> std::io::Result<Option<OffsetCursor>>
where
    F: FnMut(u64, Option<&str>),
{
    use super::lines::{Lines, Next};
    use std::io::{BufReader, Seek, SeekFrom};

    let Ok(sym) = std::fs::symlink_metadata(path) else {
        return Ok(None);
    };
    if sym.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "symlinks are never read",
        ));
    }
    if !sym.is_file() {
        return Ok(None);
    }
    let (dev, ino) = identity(&sym);
    let size = sym.len();
    let modified = mtime_ms(&sym);
    let same_file = known.is_some_and(|k| k.ino == ino);
    if let Some(k) = known.filter(|_| same_file)
        && k.size == size
        && k.mtime_ms == modified
        && k.offset == size
    {
        return Ok(None);
    }
    let mut file = std::fs::File::open(path)?;
    let start = known
        .filter(|_| same_file)
        .filter(|k| still_holds(&mut file, size, k.offset, k.tail))
        .map_or(0, |k| k.offset);
    if size == start {
        let tail = known.filter(|_| start > 0).map_or(0, |k| k.tail);
        return Ok(Some(OffsetCursor {
            dev,
            ino,
            size,
            mtime_ms: modified,
            offset: start,
            tail,
        }));
    }
    file.seek(SeekFrom::Start(start))?;
    let mut reader = Lines::new(BufReader::with_capacity(64 * 1024, file), start, max_line);
    let mut buf = Vec::new();
    while let Next::Line { too_long } = reader.next(&mut buf)? {
        let line = String::from_utf8_lossy(&buf);
        on_line(start, (!too_long).then_some(&line));
    }
    let end = reader.complete_end;
    let mut file = reader.into_inner().into_inner();
    let tail = tail_at(&mut file, end)?;
    Ok(Some(OffsetCursor {
        dev,
        ino,
        size,
        mtime_ms: modified,
        offset: end,
        tail,
    }))
}
