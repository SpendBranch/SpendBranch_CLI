//! The help and the usage error.
use super::*;

/// `spendbranch --help`: the commands in groups.
pub fn help(st: Style) -> String {
    let mut out = vec![
        format!(
            "{} {VERSION} {}",
            st.accent("spendbranch"),
            st.dim(m::TAGLINE)
        ),
        String::new(),
    ];
    for (group, note, commands) in m::HELP_GROUPS {
        let head = if note.is_empty() {
            st.bold(group)
        } else {
            format!("{} {}", st.bold(group), st.dim(note))
        };
        out.push(if st.tty {
            format!("{head} {}", st.line(&"─".repeat(WIDTH - width(&head) - 1)))
        } else {
            head
        });
        for (command, what) in commands {
            out.push(format!(
                "  {}{}",
                pad(&st.accent(command), 25),
                st.dim(what)
            ));
        }
        out.push(String::new());
    }
    out.extend(m::PRIVACY.iter().map(|l| st.dim(l)));
    out.push(if st.tty {
        st.line(&"─".repeat(WIDTH))
    } else {
        String::new()
    });
    out.push(format!(
        "Run {} for details.",
        st.cmd("spendbranch <command> --help")
    ));
    out.join("\n")
}

/// `spendbranch <name> --help`.
pub fn command_help(st: Style, h: &m::CommandHelp) -> String {
    let name = format!("spendbranch {}", h.name);
    let usage = if h.usage.is_empty() {
        st.accent(&name)
    } else {
        format!("{} {}", st.accent(&name), h.usage)
    };
    let mut lines = vec![String::new(), format!(" {usage}"), String::new()];
    lines.extend(h.about.iter().map(|l| format!(" {l}")));
    lines.push(String::new());
    if !h.options.is_empty() {
        lines.push(section("Options"));
        lines.push(String::new());
        for (flag, what) in h.options {
            lines.push(format!(" {}{}", pad(&st.accent(flag), 18), st.dim(what)));
        }
        lines.push(String::new());
    }
    boxed(st, &name, &lines)
}
