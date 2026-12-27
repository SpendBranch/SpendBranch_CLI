//! The steps of a command, its questions and the pairing.
use super::*;

/// A step starting, before what it prints as it goes.
pub fn step_start(st: Style, label: &str) -> String {
    format!("{} {}", st.mark(Tone::Accent, "●", "*"), st.bold(label))
}

/// How a step ended: its mark, its name and one line of detail.
pub fn step(st: Style, mark: &str, label: &str, detail: &str) -> String {
    let lead = format!("{mark} {}", st.bold(label));
    format!("{} {detail}", pad(&lead, width(mark) + 1 + 11))
        .trim_end()
        .to_owned()
}

/// A step still running: a turning mark in amber, its name and what it waits for. Braille dots
/// where the terminal shows color and symbols, `| / - \` everywhere else.
pub fn spinner(st: Style, tick: usize, label: &str, detail: &str) -> String {
    step(st, &turning(st, tick), label, &st.dim(detail))
}

/// A step still running with a bar before what it waits for: `bar` as drawn by [`bar`].
pub fn spinner_bar(st: Style, tick: usize, label: &str, bar: &str, detail: &str) -> String {
    step(
        st,
        &turning(st, tick),
        label,
        &format!("{bar} {}", st.dim(detail)),
    )
}

/// The spinner's mark on `tick`.
fn turning(st: Style, tick: usize) -> String {
    const DOTS: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    const BARS: [&str; 4] = ["|", "/", "-", "\\"];
    let frame = if st.color() {
        DOTS[tick % DOTS.len()]
    } else {
        BARS[tick % BARS.len()]
    };
    match st.colors {
        Colors::True | Colors::Ansi256 => {
            format!("\x1b[1;{}m{frame}\x1b[0m", st.colors.rgb(glow(tick), "33"))
        }
        Colors::Basic | Colors::None => st.mark(Tone::Accent, frame, frame),
    }
}

/// A light gold the spinner's amber brightens to.
const GOLD: [u8; 3] = [255, 222, 120];
/// Ticks for the spinner's glow to brighten and fade back: two seconds at the usual tick.
const GLOW_TICKS: usize = 20;

/// The spinner's color on `tick`: amber that brightens to gold and fades back, over and over.
fn glow(tick: usize) -> [u8; 3] {
    let half = GLOW_TICKS / 2;
    let p = tick % GLOW_TICKS;
    let up = if p <= half { p } else { GLOW_TICKS - p };
    blend(AMBER, GOLD, up, half)
}

/// A title above a command's steps: the program, its version and what it does.
pub fn title(st: Style, what: &str) -> String {
    format!(
        "{} {}",
        st.accent(&format!("SpendBranch CLI {VERSION}")),
        st.dim(&format!("· {what}"))
    )
}

/// What goes before each line a step printed: the step line goes on down past it.
pub fn nest(st: Style) -> String {
    if st.tty {
        format!("{}   ", st.line("│"))
    } else {
        "    ".into()
    }
}

/// The line between two steps; nothing off a terminal.
pub fn joint(st: Style) -> Option<String> {
    st.tty.then(|| st.line("│"))
}

/// A yes/no question as `messages` writes it (what it is about, then the question line ending
/// in `[y/N] `). On a terminal the question line gets an amber `?`, bold text and a dim choice;
/// elsewhere the text as it is.
pub fn question(st: Style, text: &str) -> String {
    if !st.tty {
        return text.to_owned();
    }
    let (about, ask) = text.rsplit_once('\n').unwrap_or(("", text));
    let ask = ask.trim_end();
    let (words, choice) = ask.rsplit_once(' ').unwrap_or((ask, ""));
    let line = format!("{} {} {} ", st.accent("?"), st.bold(words), st.dim(choice));
    if about.is_empty() {
        line
    } else {
        format!("{about}\n{line}")
    }
}

/// Said under a question whose answer was neither yes nor no.
pub fn answer_hint(st: Style, enter_is_no: bool) -> String {
    let hint = if enter_is_no {
        "Answer y or n (Enter is no)."
    } else {
        "Answer y or n."
    };
    format!("  {}", st.dim(hint))
}

/// Where to approve this device, and the code to check there. Off a terminal the same three
/// lines as always (scripts read the address and `Code: XXXX-XXXX` from them).
pub fn pairing(st: Style, url: &str, code: &str, minutes: u64) -> String {
    if !st.tty {
        return format!(
            "Open this address in your browser to approve this device:\n  {url}\nCode: {code}\nIt expires in {minutes} minutes."
        );
    }
    let edge = "─".repeat(width(code) + 2);
    [
        st.bold("Open this address in your browser to approve this device:"),
        format!("  {}", st.accent(url)),
        String::new(),
        format!("  {}", st.line(&format!("╭{edge}╮"))),
        format!(
            "  {} {} {}  {}",
            side(st),
            st.accent(code),
            side(st),
            st.dim(&format!("type it on the page · expires in {minutes} min"))
        ),
        format!("  {}", st.line(&format!("╰{edge}╯"))),
        String::new(),
    ]
    .join("\n")
}

/// The line that turns while the browser approval is awaited: a bar that drains with the
/// code's time left (`left_secs` of `total_secs`), and the minutes and seconds.
pub fn awaiting(st: Style, tick: usize, left_secs: u64, total_secs: u64) -> String {
    spinner_bar(
        st,
        tick,
        "Waiting",
        &bar(st, left_secs, total_secs, 10),
        &format!(
            "for the approval · {}:{:02} left",
            left_secs / 60,
            left_secs % 60
        ),
    )
}

/// A usage error: what was wrong, a guess when there is one, and where the help is.
pub fn usage_error(st: Style, what: &str, guess: Option<&str>) -> String {
    let mut out = vec![format!("{} {what}", st.mark(Tone::Bad, "error:", "error:"))];
    if let Some(g) = guess {
        let joint = if st.tty {
            st.line("╰─") + " d"
        } else {
            "D".into()
        };
        out.push(format!(
            "  {joint}id you mean {}?",
            st.cmd(&format!("spendbranch {g}"))
        ));
    }
    out.push(String::new());
    out.push(format!(
        "Run {} to see all commands.",
        st.cmd("spendbranch --help")
    ));
    out.join("\n")
}
