//! Opens an address in the user's browser. A failure is ignored: the address is printed too.
use std::process::{Command, Stdio};

/// The address between quotes, as `explorer` needs it: without them it takes a `?code=` for
/// options of its own and opens the Documents folder. Only web addresses, and none with a
/// character that could end the quotes.
pub fn quoted(url: &str) -> Option<String> {
    let web = url.starts_with("https://") || url.starts_with("http://");
    let plain = !url
        .chars()
        .any(|c| c == '"' || c.is_whitespace() || c.is_control());
    (web && plain).then(|| format!("\"{url}\""))
}

pub fn open(url: &str) {
    // No shell: the address is one argument, never a command line.
    let Some(address) = quoted(url) else {
        return;
    };
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let mut command = Command::new("explorer");
        command.raw_arg(address).creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut command = Command::new(if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        });
        command.arg(address.trim_matches('"'));
        command
    };
    let _ = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}
