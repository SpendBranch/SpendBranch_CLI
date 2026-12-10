//! Which folders a person lets this machine collect. Pure: folders are compared as text, and
//! whoever reads the disk says where each one really is (links resolved). Nothing here ever
//! leaves the machine.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// No folder is left out.
    #[default]
    All,
    /// Only what is in the listed folders.
    Only,
    /// Everything but what is in the listed folders.
    Except,
}

/// A folder as it was named, and where it really is when the disk could say.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub real: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub mode: Mode,
    pub folders: Vec<Folder>,
}

impl Rule {
    /// Whether anything is left out.
    pub fn filters(&self) -> bool {
        self.mode != Mode::All
    }

    /// Whether usage made in `used` is collected. A folder covers what is under it. Usage of
    /// no known folder is left out by `Only` and collected by the others.
    pub fn takes(&self, used: Option<&Folder>) -> bool {
        let used = used.filter(|f| is_absolute(&f.path));
        match (self.mode, used) {
            (Mode::All, _) | (Mode::Except, None) => true,
            (Mode::Only, None) => false,
            // Where it really is decides: a link inside a listed folder does not bring the
            // folder it points to.
            (Mode::Only, Some(f)) => self.lists(f.real.as_deref().unwrap_or(&f.path)),
            // Either name is enough to leave it out.
            (Mode::Except, Some(f)) => {
                !self.lists(&f.path) && !f.real.as_deref().is_some_and(|r| self.lists(r))
            }
        }
    }

    fn lists(&self, path: &str) -> bool {
        let path = key(path);
        self.folders.iter().any(|folder| {
            std::iter::once(&folder.path)
                .chain(&folder.real)
                .any(|listed| within(&path, &key(listed)))
        })
    }
}

/// The rule in force, with the ones before it.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    /// (from when, in unix ms, the rule), oldest first.
    revisions: Vec<(i64, Rule)>,
    version: i64,
}

impl Filter {
    pub fn new(revisions: Vec<(i64, Rule)>, version: i64) -> Self {
        Self { revisions, version }
    }

    /// `None` when the person never chose.
    pub fn current(&self) -> Option<&Rule> {
        self.revisions.last().map(|(_, rule)| rule)
    }

    /// Changes with every change of the rule.
    pub fn version(&self) -> i64 {
        self.version
    }

    /// Collected now and when it happened: taking a folder back never brings what was done
    /// while it was left out.
    pub fn takes(&self, used: Option<&Folder>, at_ms: i64) -> bool {
        let then = self.revisions.iter().rev().find(|(from, _)| *from <= at_ms);
        self.current().is_none_or(|rule| rule.takes(used))
            && then.is_none_or(|(_, rule)| rule.takes(used))
    }
}

fn is_absolute(path: &str) -> bool {
    path.starts_with(['/', '\\'])
        || matches!(path.as_bytes(), [d, b':', b'/' | b'\\', ..] if d.is_ascii_alphabetic())
}

/// A path in the one shape it is compared in: forward slashes, no `.` or `..`, no trailing
/// slash, and lower case where the system ignores case (Windows, macOS, a Windows drive seen
/// from WSL).
fn key(path: &str) -> String {
    let windows = path.starts_with("\\\\") || path.as_bytes().get(1) == Some(&b':');
    let mut text = if windows {
        path.replace('\\', "/")
    } else {
        path.to_owned()
    };
    for (long, short) in [("//?/UNC/", "//"), ("//?/", ""), ("//./", "")] {
        if let Some(rest) = text.strip_prefix(long) {
            text = format!("{short}{rest}");
            break;
        }
    }
    let share = text.starts_with("//");
    let mut parts: Vec<&str> = Vec::new();
    for part in text.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    // The two names Windows gives the same WSL share.
    if share
        && parts
            .first()
            .is_some_and(|p| p.eq_ignore_ascii_case("wsl$"))
    {
        parts[0] = "wsl.localhost";
    }
    let joined = parts.join("/");
    let out = match (share, text.starts_with('/')) {
        (true, _) => format!("//{joined}"),
        (false, true) if joined.is_empty() => joined,
        (false, true) => format!("/{joined}"),
        (false, false) => joined,
    };
    let wsl_drive = matches!(out.as_bytes(), [b'/', b'm', b'n', b't', b'/', d, rest @ ..]
        if d.is_ascii_alphabetic() && matches!(rest.first(), None | Some(b'/')));
    if windows || wsl_drive || cfg!(target_os = "macos") {
        out.to_lowercase()
    } else {
        out
    }
}

/// `path` is `folder` or is under it. Both are keys.
fn within(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}
