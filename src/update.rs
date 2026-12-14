//! What `update` looks for: which archive of a release is for this computer, and whether its
//! version is newer. Pure: `infra::update` downloads, checks and swaps.
use std::fmt;

/// Where the releases are. `latest` is the newest one that is not a pre-release.
pub const RELEASES: &str = "https://github.com/SpendBranch/SpendBranch_CLI/releases";

/// `1.2.3` or `1.2.3-rc.1`, ordered like releases: a pre-release comes before its release.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    core: [u64; 3],
    /// After `pre` is ruled out (`false < true`), the order of the pre-releases themselves.
    released: bool,
    pre: Vec<Part>,
}

/// One dot-separated part of a pre-release: numbers come before words.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Number(u64),
    Word(String),
}

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let (core, pre) = match text.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (text, None),
        };
        let mut numbers = core.split('.').map(number);
        let core = [numbers.next()??, numbers.next()??, numbers.next()??];
        if numbers.next().is_some() || text.len() > 64 {
            return None;
        }
        let pre = match pre {
            None => Vec::new(),
            Some(pre) => pre.split('.').map(part).collect::<Option<_>>()?,
        };
        Some(Self {
            core,
            released: pre.is_empty(),
            pre,
        })
    }
}

fn number(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn part(text: &str) -> Option<Part> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    Some(number(text).map_or_else(|| Part::Word(text.to_owned()), Part::Number))
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c] = self.core;
        write!(f, "{a}.{b}.{c}")?;
        for (i, part) in self.pre.iter().enumerate() {
            f.write_str(if i == 0 { "-" } else { "." })?;
            match part {
                Part::Number(n) => write!(f, "{n}")?,
                Part::Word(w) => f.write_str(w)?,
            }
        }
        Ok(())
    }
}

/// An archive of a release, as `SHA256SUMS` names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Archive {
    pub version: Version,
    pub name: String,
    /// Lowercase hex.
    pub sha256: String,
}

impl Archive {
    /// The folder inside a Linux or macOS archive; a Windows one is flat.
    pub fn folder(&self) -> Option<&str> {
        self.name.strip_suffix(".tar.gz")
    }
}

/// The line of `SHA256SUMS` for `target` (`linux-x64`). It names the version too, so one small
/// file says what the newest release is and what its archive must hash to.
pub fn find(sums: &str, target: &str) -> Option<Archive> {
    let ext = if target.starts_with("windows-") {
        "zip"
    } else {
        "tar.gz"
    };
    let end = format!("-{target}.{ext}");
    sums.lines().find_map(|line| {
        let (sha, name) = line.split_once(char::is_whitespace)?;
        let name = name.trim_start();
        let name = name.strip_prefix('*').unwrap_or(name);
        let version = name.strip_prefix("spendbranch-")?.strip_suffix(&end)?;
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        Some(Archive {
            version: Version::parse(version)?,
            name: name.to_owned(),
            sha256: sha.to_ascii_lowercase(),
        })
    })
}
