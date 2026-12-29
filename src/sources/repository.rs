//! `repository_key_of`: a git remote URL to `host/owner/name`, without credentials or port, and
//! which hosts of one may be a name of the person's own SSH configuration.

use serde::{Deserialize, Serialize};

/// Accepts SCP (`git@host:owner/name.git`), `ssh://`, `https://`, `http://` and `git://`.
/// `None` for local paths, `file://`, other schemes and anything that is not `host/owner/name`.
///
/// ponytail: hand-rolled URL split, not the full WHATWG algorithm. International host names,
/// percent-escapes and dot segments end in `None` instead of being normalized. Add a URL
/// crate if real remotes need them.
pub fn repository_key_of(url: &str) -> Option<String> {
    let url = url.trim();
    let (host, path) = if url.contains("://") {
        standard(url)?
    } else {
        let (host, path) = scp(url)?;
        (host.to_owned(), path.to_owned())
    };
    key_of(&host, &path)
}

fn key_of(host: &str, path: &str) -> Option<String> {
    let path = path.trim_start_matches('/').trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let host = plain_host(host);
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let key = format!("{}/{}", host, parts.join("/")).to_lowercase();
    (parts.len() >= 2 && key.len() <= 200 && key_shape_ok(&key)).then_some(key)
}

/// Where a remote reached over SSH is, the only kind the SSH configuration names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshRemote {
    /// A plain host name: it goes on a command line.
    pub host: String,
    /// Who signs in there, when it is a plain name: the configuration may depend on it.
    #[serde(default)]
    pub user: Option<String>,
    /// `owner/name`.
    path: String,
}

impl SshRemote {
    /// `None` when there is nothing to ask: not SSH, a provider, or not a plain host name.
    pub fn of(url: &str) -> Option<Self> {
        let url = url.trim();
        let (host, path) = match url.split_once("://") {
            Some((scheme, _)) if scheme.eq_ignore_ascii_case("ssh") => standard(url)?,
            Some(_) => return None,
            None => scp(url).map(|(h, p)| (h.to_owned(), p.to_owned()))?,
        };
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
        let argument = |s: &str| {
            !s.is_empty() && s.len() <= 253 && !s.starts_with('-') && s.chars().all(plain)
        };
        let ok = argument(&host) && !is_provider(&host);
        // Checked on a host that passes: the one here may be a name that would not.
        let key = key_of("host", &path).filter(|_| ok)?;
        let path = key.strip_prefix("host/")?.to_owned();
        let user = user_of(url).filter(|u| argument(u)).map(str::to_owned);
        Some(Self { host, user, path })
    }

    /// The repository on this host.
    pub fn on(&self, host: &str) -> Option<String> {
        key_of(host, &self.path)
    }
}

const PROVIDERS: [&str; 4] = [
    "github.com",
    "gitlab.com",
    "bitbucket.org",
    "ssh.dev.azure.com",
];

fn is_provider(host: &str) -> bool {
    PROVIDERS.contains(&plain_host(host).to_ascii_lowercase().as_str())
}

/// The host a repository is known by: what the SSH configuration says (`named`) in place of a
/// name only this computer has, like `work` or `github.com-work`. A host that looks real is
/// kept, or the same repository would have two names, unless it leads to a known provider. So
/// is one that leads to an address, or to a port of its own: another name of the same host may
/// be another server.
pub fn host_behind(host: &str, named: &str, port: &str) -> Option<String> {
    let last = host.rsplit('.').next().unwrap_or(host);
    let own_name = last == host || last.contains(['-', '_']);
    let address = !named.contains(|c: char| c.is_ascii_alphabetic()) || named.contains(':');
    let real = named.contains('.') && !address;
    (is_provider(named) || (own_name && real && matches!(port, "22" | "443")))
        .then(|| plain_host(named).to_ascii_lowercase())
}

/// The host a provider documents for SSH over port 443 serves the same repositories.
fn plain_host(host: &str) -> &str {
    match host.to_ascii_lowercase().as_str() {
        "ssh.github.com" => "github.com",
        "altssh.gitlab.com" => "gitlab.com",
        "altssh.bitbucket.org" => "bitbucket.org",
        _ => host,
    }
}

/// The user of a remote over SSH, with no password: `git` in both `git@host:a/b` and
/// `ssh://git@host/a/b`.
fn user_of(url: &str) -> Option<&str> {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split('/').next().unwrap_or(rest);
    let (user, _) = authority.split_once('@')?;
    Some(user.split(':').next().unwrap_or(user))
}

/// `^[^@\s]+@([^:\s]+):(.+)$`
fn scp(url: &str) -> Option<(&str, &str)> {
    let (user, rest) = url.split_once('@')?;
    let (host, path) = rest.split_once(':')?;
    let blank = |c: char| c.is_whitespace();
    let ok = !user.is_empty()
        && !user.contains(blank)
        && !host.is_empty()
        && !host.contains(blank)
        && !path.is_empty()
        && !path.contains(['\n', '\r', '\u{2028}', '\u{2029}']);
    ok.then_some((host, path))
}

fn standard(url: &str) -> Option<(String, String)> {
    let (scheme, rest) = url.split_once("://")?;
    let web = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
    if !web && !scheme.eq_ignore_ascii_case("ssh") && !scheme.eq_ignore_ascii_case("git") {
        return None;
    }
    // http(s) treats a backslash like a slash.
    let rest = if web {
        rest.replace('\\', "/")
    } else {
        rest.to_owned()
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, after) = rest.split_at(authority_end);
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = match host_port.split_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) && port.len() <= 5 => host,
        Some(_) => return None,
        None => host_port,
    };
    let path_end = after.find(['?', '#']).unwrap_or(after.len());
    Some((host.to_owned(), after[..path_end].to_owned()))
}

/// `^[a-z0-9.-]+(/[a-z0-9._~-]+){2,}$`
fn key_shape_ok(key: &str) -> bool {
    let mut parts = key.split('/');
    let host = parts.next().unwrap_or("");
    let segment = |s: &str, extra: &[char]| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || extra.contains(&c))
    };
    segment(host, &['.', '-'])
        && parts.clone().count() >= 2
        && parts.all(|s| segment(s, &['.', '_', '~', '-']))
}
