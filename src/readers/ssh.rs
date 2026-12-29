//! Which server a name of the person's SSH configuration stands for: a remote written as
//! `git@work:acme/portal.git` is on whatever host `work` is.
use super::git::{NoAnswer, answer, quiet};
use crate::sources::repository::{SshRemote, host_behind};
use std::{collections::HashMap, ffi::OsString, process::Command, time::Duration};

/// The hook waits for this too, after git.
const WAIT: Duration = Duration::from_millis(500);
/// A configuration that takes too long would cost its time on every host: after this many, no
/// more are asked about.
const SLOW: u8 = 3;

pub struct SshHosts {
    program: OsString,
    /// By host and user.
    cache: HashMap<(String, Option<String>), Host>,
    slow: u8,
}

#[derive(Clone)]
enum Host {
    /// The server it stands for.
    Is(String),
    /// Itself, as far as `ssh` knows.
    Itself,
    /// It took too long: nothing was learned.
    Unknown,
}

/// The repository of a remote.
pub struct Found {
    pub key: Option<String>,
    /// `false` when `ssh` took too long: the host in `key` may be only a name.
    pub sure: bool,
}

impl SshHosts {
    pub fn new(program: OsString) -> Self {
        Self {
            program,
            cache: HashMap::new(),
            slow: 0,
        }
    }

    /// The repository on the real server, or on the name as it is when `ssh` is not installed,
    /// takes too long or knows nothing better. Each host is asked once for each user.
    pub fn repository(&mut self, remote: &SshRemote) -> Found {
        let asked = (remote.host.clone(), remote.user.clone());
        let host = match self.cache.get(&asked) {
            Some(known) => known.clone(),
            None => {
                let found = self.ask(&remote.host, remote.user.as_deref());
                self.cache.insert(asked, found.clone());
                found
            }
        };
        let named = match &host {
            Host::Is(real) => real,
            Host::Itself | Host::Unknown => &remote.host,
        };
        Found {
            key: remote.on(named),
            sure: !matches!(host, Host::Unknown),
        }
    }

    /// The command that prints the configuration of `host`, without running it: `-G` connects to
    /// nothing, and no name is looked up.
    pub fn build_command(&self, host: &str, user: Option<&str>) -> Command {
        let mut command = Command::new(&self.program);
        command.args(["-o", "CanonicalizeHostname=no", "-G"]);
        if let Some(user) = user {
            command.args(["-l", user]);
        }
        command.arg(host);
        quiet(&mut command);
        command
    }

    fn ask(&mut self, host: &str, user: Option<&str>) -> Host {
        if self.slow >= SLOW {
            return Host::Unknown;
        }
        let said = match answer(self.build_command(host, user), WAIT) {
            Ok(said) => said,
            Err(NoAnswer::NotStarted) => return Host::Itself,
            Err(NoAnswer::TooSlow) => {
                self.slow += 1;
                return Host::Unknown;
            }
        };
        let value = |name: &str| said.lines().find_map(|l| l.strip_prefix(name));
        value("hostname ")
            .and_then(|named| host_behind(host, named.trim(), value("port ")?.trim()))
            .map_or(Host::Itself, Host::Is)
    }
}
