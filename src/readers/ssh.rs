//! Which server a name of the person's SSH configuration stands for: a remote written as
//! `git@work:acme/portal.git` is on whatever host `work` is.
use super::git::{answer, quiet};
use crate::sources::repository::{host_behind, on_host};
use std::{collections::HashMap, ffi::OsString, process::Command, time::Duration};

/// The hook waits for this too, after git.
const WAIT: Duration = Duration::from_millis(500);

pub struct SshHosts {
    program: OsString,
    cache: HashMap<String, Option<String>>,
}

impl SshHosts {
    pub fn new(program: OsString) -> Self {
        Self {
            program,
            cache: HashMap::new(),
        }
    }

    /// `key` with the real server in place of `host`. As it is when `ssh` is not installed, takes
    /// too long or knows nothing better. Each host is asked once.
    pub fn repository(&mut self, key: String, host: &str) -> String {
        if !self.cache.contains_key(host) {
            let found = self.ask(host);
            self.cache.insert(host.to_owned(), found);
        }
        let real = self.cache.get(host).and_then(Option::as_deref);
        real.and_then(|real| on_host(&key, real)).unwrap_or(key)
    }

    /// The command that prints the configuration of `host`, without running it: `-G` connects to
    /// nothing, and no name is looked up.
    pub fn build_command(&self, host: &str) -> Command {
        let mut command = Command::new(&self.program);
        command.args(["-o", "CanonicalizeHostname=no", "-G", host]);
        quiet(&mut command);
        command
    }

    fn ask(&self, host: &str) -> Option<String> {
        let said = answer(self.build_command(host), WAIT)?;
        let named = said.lines().find_map(|l| l.strip_prefix("hostname "))?;
        host_behind(host, named.trim())
    }
}
