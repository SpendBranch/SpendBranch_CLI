//! The start screen.
use super::*;

/// One agent on the start screen.
pub struct HomeAgent {
    pub name: &'static str,
    pub reading: bool,
    /// `None` for an agent without hooks: the schedule collects it.
    pub hooked: Option<bool>,
}

/// What the start screen knows, from the local state only.
pub enum Home {
    NotConnected,
    Connected {
        organization: String,
        agents: Vec<HomeAgent>,
        waiting: u64,
        /// "3 h ago".
        last_sent: Option<String>,
    },
    /// The data folder is there but could not be read.
    Unreadable,
}

/// The pane width minus its 2-column margin.
const RIGHT_TEXT: usize = WIDTH - 3 - 40 - 2;

fn home_right(st: Style, home: &Home) -> Vec<String> {
    let mut r = vec![String::new()];
    match home {
        Home::NotConnected => {
            r.push(format!("{} {}", st.bad(), m::HOME_NOT_CONNECTED));
            r.push(String::new());
            r.push(st.bold(m::HOME_START));
            r.push(st.accent("spendbranch setup"));
            r.push(st.dim(m::HOME_SETUP_WHAT));
            let [title, rest @ ..] = m::HOME_PRIVACY;
            r.push(section(title));
            r.extend(rest.iter().map(|l| st.dim(l)));
        }
        Home::Unreadable => {
            r.push(format!("{} {}", st.warn(), m::HOME_UNREADABLE));
            r.push(String::new());
            r.push(st.accent("spendbranch status"));
        }
        Home::Connected {
            organization,
            agents,
            waiting,
            last_sent,
        } => {
            let mark = width(&st.ok()) + 1;
            r.push(format!(
                "{} {}",
                st.ok(),
                fit(organization, RIGHT_TEXT - mark)
            ));
            r.push(st.dim(m::HOME_CONNECTED));
            r.push(section("Agents"));
            for a in agents {
                let (dot, state) = match (a.reading, a.hooked) {
                    (true, None) => (st.mark(Tone::Ok, "●", "[ok]"), "scheduled"),
                    (true, Some(true)) => (st.mark(Tone::Ok, "●", "[ok]"), "reading · hook"),
                    (true, Some(false)) => (st.mark(Tone::Warn, "●", "[!]"), "reading · no hook"),
                    (false, _) => (st.mark(Tone::Dim, "○", "[-]"), "off"),
                };
                r.push(format!("{dot} {}{}", pad(a.name, 13), st.dim(state)));
            }
            r.push(section("Upload"));
            let waiting = format!("{waiting} waiting");
            match last_sent.as_deref().map(|s| format!("sent {s}")) {
                Some(sent) if width(&waiting) + width(&sent) + 3 <= RIGHT_TEXT => {
                    r.push(format!("{waiting}{}", st.dim(&format!(" · {sent}"))));
                }
                Some(sent) => r.extend([waiting, st.dim(&sent)]),
                None => r.push(waiting),
            }
            r.push(section("Next"));
            // With something wrong `status` says the command that fixes it. `setup` would also
            // turn a paused agent back on.
            let next = if agents.iter().all(|a| !a.reading) {
                "spendbranch setup"
            } else {
                "spendbranch status"
            };
            r.push(st.accent(next));
        }
    }
    r
}

/// `spendbranch` alone, on a terminal.
pub fn home(st: Style, home: &Home) -> String {
    format!(
        "{}\n  {}{}{}",
        panel(
            st,
            &format!("SpendBranch CLI v{VERSION}"),
            &home_right(st, home)
        ),
        st.dim("Run "),
        st.cmd("spendbranch --help"),
        st.dim(" for all commands")
    )
}
