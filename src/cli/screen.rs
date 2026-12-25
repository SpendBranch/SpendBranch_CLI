//! The screens: boxes with joined borders, rules, marks and colors. Pure: no I/O.
//! At most 80 columns. Color is decoration, never information: off a terminal every screen
//! is plain text with `[ok] [!] [x]` marks, no borders and no owl.
use super::{VERSION, mascot, messages as m};

pub const WIDTH: usize = 80;
/// A line that becomes a rule joined to the box's sides.
pub const DIVIDER: &str = "---";

/// How many colors the terminal shows. Decided once, in `cli::colors`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colors {
    /// No escape codes: not a terminal, `NO_COLOR`, `TERM=dumb`, or nothing says it has color.
    None,
    /// The 16 standard colors (any `TERM`).
    Basic,
    /// The 256-color palette (`TERM=*-256color`).
    Ansi256,
    /// 24-bit color (`COLORTERM=truecolor`, Windows Terminal).
    True,
}

impl Colors {
    /// The code for a foreground color: exact in truecolor, the nearest of the 6x6x6 cube in
    /// 256 colors, and `basic` (one of the 16) everywhere else.
    pub fn rgb(self, [r, g, b]: [u8; 3], basic: &str) -> String {
        match self {
            Self::True => format!("38;2;{r};{g};{b}"),
            Self::Ansi256 => format!("38;5;{}", cube(r, g, b)),
            Self::Basic | Self::None => basic.to_owned(),
        }
    }
}

/// The nearest color of the 256-color cube (16 to 231).
pub fn cube(r: u8, g: u8, b: u8) -> u8 {
    const STEPS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let near = |v: u8| {
        (0..6u8)
            .min_by_key(|&i| STEPS[usize::from(i)].abs_diff(v))
            .unwrap_or(0)
    };
    16 + 36 * near(r) + 6 * near(g) + near(b)
}

/// The owl's amber: commands, titles and the running mark.
const AMBER: [u8; 3] = [240, 176, 32];
/// The owl's brown: borders and rules.
const BROWN: [u8; 3] = [156, 112, 68];

/// The colors a screen uses, by what they mean. Each one has its 16-color stand-in.
#[derive(Clone, Copy)]
pub enum Tone {
    Accent,
    Line,
    Dim,
    Bold,
    Ok,
    Warn,
    Bad,
}

#[derive(Clone, Copy)]
pub struct Style {
    /// Escape codes, and how many colors they may use.
    pub colors: Colors,
    /// A terminal: borders, rules and the owl.
    pub tty: bool,
}

impl Style {
    /// Any color at all: also the glyphs (`✓ ! ✗`, the braille spinner) instead of `[ok]`.
    pub fn color(self) -> bool {
        self.colors != Colors::None
    }
    fn code(self, tone: Tone) -> String {
        match tone {
            Tone::Accent => format!("1;{}", self.colors.rgb(AMBER, "33")),
            Tone::Line => self.colors.rgb(BROWN, "33"),
            Tone::Dim => "2".into(),
            Tone::Bold => "1".into(),
            Tone::Ok => "32".into(),
            Tone::Warn => "33".into(),
            Tone::Bad => "31".into(),
        }
    }
    pub fn paint(self, tone: Tone, s: &str) -> String {
        if self.color() {
            format!("\x1b[{}m{s}\x1b[0m", self.code(tone))
        } else {
            s.to_owned()
        }
    }
    /// The owl's amber: commands and titles.
    pub fn accent(self, s: &str) -> String {
        self.paint(Tone::Accent, s)
    }
    /// The owl's brown: borders and rules.
    pub fn line(self, s: &str) -> String {
        self.paint(Tone::Line, s)
    }
    pub fn dim(self, s: &str) -> String {
        self.paint(Tone::Dim, s)
    }
    pub fn bold(self, s: &str) -> String {
        self.paint(Tone::Bold, s)
    }
    /// A command to type: amber in color, in backticks without.
    pub fn cmd(self, s: &str) -> String {
        if self.color() {
            self.accent(s)
        } else {
            format!("`{s}`")
        }
    }
    /// `glyph` in `tone` with color, `plain` without.
    pub fn mark(self, tone: Tone, glyph: &str, plain: &str) -> String {
        if self.color() {
            self.paint(tone, glyph)
        } else {
            plain.to_owned()
        }
    }
    pub fn ok(self) -> String {
        self.mark(Tone::Ok, "✓", "[ok]")
    }
    pub fn warn(self) -> String {
        self.mark(Tone::Warn, "!", "[!]")
    }
    pub fn bad(self) -> String {
        self.mark(Tone::Bad, "✗", "[x]")
    }
}

/// Columns a character takes: two for the East Asian and emoji blocks, none for what joins the
/// one before it. By block, so a rare character may be off by one; a border is all that moves.
fn columns(c: char) -> usize {
    match u32::from(c) {
        0x0300..=0x036F | 0x200B..=0x200F | 0xFE00..=0xFE0F | 0x20D0..=0x20FF => 0,
        0x1100..=0x115F
        | 0x2E80..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE6F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1FAFF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

/// How many characters from the start of `text` take at most `w` columns.
fn fitting(text: &[char], w: usize) -> usize {
    let mut used = 0;
    text.iter()
        .take_while(|c| {
            used += columns(**c);
            used <= w
        })
        .count()
}

/// Columns a string takes: escape codes take none.
pub fn width(s: &str) -> usize {
    let mut n = 0;
    let mut escape = false;
    for c in s.chars() {
        if escape {
            escape = c != 'm';
        } else if c == '\x1b' {
            escape = true;
        } else {
            n += columns(c);
        }
    }
    n
}

fn pad(s: &str, w: usize) -> String {
    format!("{s}{}", " ".repeat(w.saturating_sub(width(s))))
}

/// Plain text cut to `w` columns.
pub fn fit(s: &str, w: usize) -> String {
    let text: Vec<char> = s.chars().collect();
    if fitting(&text, w) == text.len() {
        return s.to_owned();
    }
    let kept = fitting(&text, w.saturating_sub(1));
    text[..kept].iter().chain(&['…']).collect()
}

/// Plain text cut to its last `w` columns: of a path, the end names it.
pub fn fit_end(s: &str, w: usize) -> String {
    let mut text: Vec<char> = s.chars().rev().collect();
    if fitting(&text, w) == text.len() {
        return s.to_owned();
    }
    text.truncate(fitting(&text, w.saturating_sub(1)));
    text.push('…');
    text.iter().rev().collect()
}

/// Plain text broken into lines of at most `w` columns, at spaces; a longer word is cut.
pub fn wrap(text: &str, w: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split(' ') {
        let mut word: Vec<char> = word.chars().collect();
        loop {
            let fits = fitting(&word, w);
            if fits == word.len() {
                break;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            lines.push(word.drain(..fits.max(1)).collect());
        }
        let word: String = word.into_iter().collect();
        if line.is_empty() {
            line = word;
        } else if width(&line) + 1 + width(&word) <= w {
            line.push(' ');
            line.push_str(&word);
        } else {
            lines.push(std::mem::replace(&mut line, word));
        }
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

/// A divider with a label on it: `├─ Agents ───┤` on a terminal, a blank line off one.
pub fn section(label: &str) -> String {
    format!("{DIVIDER} {label}")
}

/// `---` or `--- label`: a line that becomes a rule.
fn divider(line: &str) -> Option<&str> {
    match line.strip_prefix(DIVIDER) {
        Some("") => Some(""),
        Some(rest) => rest.strip_prefix(' '),
        None => None,
    }
}

/// `├────┤` across `inner` columns, with the label after a short lead when there is one.
fn rule(st: Style, label: &str, inner: usize) -> String {
    if label.is_empty() {
        return st.line(&format!("├{}┤", "─".repeat(inner)));
    }
    let rest = inner.saturating_sub(3 + width(label));
    format!(
        "{}{}{}",
        st.line("├─ "),
        st.accent(label),
        st.line(&format!(" {}┤", "─".repeat(rest)))
    )
}

/// The owl's colors from brown to amber, for a bar's filled cells.
fn blend(from: [u8; 3], to: [u8; 3], step: usize, steps: usize) -> [u8; 3] {
    let steps = steps.max(1);
    let mix = |a: u8, b: u8| {
        let (a, b) = (i64::from(a), i64::from(b));
        let v = a + (b - a) * step as i64 / steps as i64;
        u8::try_from(v.clamp(0, 255)).unwrap_or(u8::MAX)
    };
    [
        mix(from[0], to[0]),
        mix(from[1], to[1]),
        mix(from[2], to[2]),
    ]
}

/// A bar `w` columns wide, filled by `done` of `total`: `█` cells shading from brown to amber
/// over a dim `░` track with color, `#` over `-` without.
pub fn bar(st: Style, done: u64, total: u64, w: usize) -> String {
    let filled = if total == 0 {
        0
    } else {
        let share = u128::from(done.min(total)) * w as u128 + u128::from(total) / 2;
        usize::try_from(share / u128::from(total))
            .unwrap_or(w)
            .min(w)
    };
    if !st.color() {
        return format!("{}{}", "#".repeat(filled), "-".repeat(w - filled));
    }
    let cells: String = (0..filled)
        .map(|i| {
            let code = st
                .colors
                .rgb(blend(BROWN, AMBER, i, w.saturating_sub(1)), "33");
            format!("\x1b[{code}m█\x1b[0m")
        })
        .collect();
    format!("{cells}{}", st.dim(&"░".repeat(w - filled)))
}

/// A rounded card around `text`, led by `mark`, as wide as it needs (at most the screen).
/// Off a terminal: the text alone, as it always was.
pub fn card(st: Style, mark: &str, text: &str) -> String {
    if !st.tty {
        return text.to_owned();
    }
    let lead = width(mark) + 1;
    let lines = wrap(text, WIDTH - 4 - lead);
    let inner = lead + lines.iter().map(|l| width(l)).max().unwrap_or(0);
    let mut out = vec![st.line(&format!("╭{}╮", "─".repeat(inner + 2)))];
    for (i, l) in lines.iter().enumerate() {
        let head = if i == 0 {
            format!("{mark} ")
        } else {
            " ".repeat(lead)
        };
        out.push(format!(
            "{} {} {}",
            side(st),
            pad(&format!("{head}{l}"), inner),
            side(st)
        ));
    }
    out.push(st.line(&format!("╰{}╯", "─".repeat(inner + 2))));
    out.join("\n")
}

/// `╭─ title ───╮`, with a `┬` after `split` inner columns when the box has two panes.
fn top(st: Style, title: &str, split: Option<usize>) -> String {
    let inner = WIDTH - 2;
    let head = 3 + width(title);
    let rest = match split {
        Some(left) => format!(
            "{}┬{}",
            "─".repeat(left - head),
            "─".repeat(inner - left - 1)
        ),
        None => "─".repeat(inner - head),
    };
    format!(
        "{} {} {}",
        st.line("╭─"),
        st.accent(title),
        st.line(&format!("{rest}╮"))
    )
}

fn side(st: Style) -> String {
    st.line("│")
}

/// A full-width box. Off a terminal: the lines alone, a divider as a blank line.
pub fn boxed(st: Style, title: &str, lines: &[String]) -> String {
    if !st.tty {
        let plain: Vec<&str> = lines
            .iter()
            .map(|l| {
                if divider(l).is_some() {
                    ""
                } else {
                    l.strip_prefix(' ').unwrap_or(l)
                }
            })
            .collect();
        return plain.join("\n").trim_matches('\n').to_owned();
    }
    let inner = WIDTH - 2;
    let mut out = vec![top(st, title, None)];
    for l in lines {
        out.push(match divider(l) {
            Some(label) => rule(st, label, inner),
            None => format!("{}{}{}", side(st), pad(l, inner), side(st)),
        });
    }
    out.push(st.line(&format!("╰{}╯", "─".repeat(inner))));
    out.join("\n")
}

/// The owl on the left, `right` beside it; a divider splits only the right pane.
fn panel(st: Style, title: &str, right: &[String]) -> String {
    const LEFT: usize = 40;
    let rw = WIDTH - 3 - LEFT;
    let owl: Vec<String> = mascot::owl_lines(st.colors)
        .into_iter()
        .map(|l| format!("  {l}"))
        .collect();
    let mut out = vec![top(st, title, Some(LEFT))];
    for i in 0..owl.len().max(right.len()) {
        let left = pad(owl.get(i).map_or("", String::as_str), LEFT);
        let r = right.get(i).map(String::as_str);
        out.push(match r.and_then(divider) {
            Some(label) => format!("{}{left}{}", side(st), rule(st, label, rw)),
            None => {
                let r = r
                    .filter(|r| !r.is_empty())
                    .map_or(String::new(), |r| format!("  {r}"));
                format!("{}{left}{}{}{}", side(st), side(st), pad(&r, rw), side(st))
            }
        });
    }
    out.push(st.line(&format!("╰{}┴{}╯", "─".repeat(LEFT), "─".repeat(rw))));
    out.join("\n")
}

// --- the start screen -----------------------------------------------------------------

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

// --- help -----------------------------------------------------------------------------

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

// --- steps (setup) --------------------------------------------------------------------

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

// --- questions ------------------------------------------------------------------------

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

// --- login ----------------------------------------------------------------------------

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

#[cfg(test)]
mod tests {
    use super::*;

    const STYLES: [Style; 5] = [
        Style {
            colors: Colors::True,
            tty: true,
        },
        Style {
            colors: Colors::Ansi256,
            tty: true,
        },
        Style {
            colors: Colors::Basic,
            tty: true,
        },
        Style {
            colors: Colors::None,
            tty: true,
        },
        Style {
            colors: Colors::None,
            tty: false,
        },
    ];

    fn agent(name: &'static str, reading: bool, hooked: bool) -> HomeAgent {
        HomeAgent {
            name,
            reading,
            hooked: Some(hooked),
        }
    }

    fn every_screen(st: Style) -> Vec<String> {
        let connected = Home::Connected {
            organization: "A very long organization name that does not fit".into(),
            agents: vec![
                agent("Claude Code", true, true),
                agent("Codex", true, false),
                agent("GitHub Copilot", false, false),
            ],
            waiting: 12,
            last_sent: Some("3 h ago".into()),
        };
        let just_sent = Home::Connected {
            organization: "Acme".into(),
            agents: vec![agent("Claude Code", true, true)],
            waiting: 100_000,
            last_sent: Some("less than an hour ago".into()),
        };
        let mut out = vec![
            help(st),
            usage_error(st, "unknown command 'x'", Some("sync")),
        ];
        out.extend(m::COMMAND_HELP.iter().map(|h| command_help(st, h)));
        if st.tty {
            for h in [Home::NotConnected, Home::Unreadable, connected, just_sent] {
                out.push(home(st, &h));
            }
        }
        out
    }

    /// The pieces narrower than the screen: the code's pill, a card, the turning lines.
    fn small_pieces(st: Style) -> Vec<String> {
        vec![
            pairing(st, "https://x/devices/pair?code=BCDF-GHJK", "BCDF-GHJK", 10),
            awaiting(st, 3, 412, 600),
            card(st, &st.warn(), &"word ".repeat(40)),
            spinner_bar(
                st,
                7,
                "Upload",
                &bar(st, 3, 9, 12),
                "batch 2 · 500 accepted",
            ),
        ]
    }

    #[test]
    fn no_small_piece_is_wider_than_80_columns() {
        // Off a terminal a card is the message as it always was, one line for grep.
        for st in STYLES.into_iter().filter(|st| st.tty) {
            for piece in small_pieces(st) {
                for line in piece.lines() {
                    assert!(width(line) <= WIDTH, "{} columns: {line}", width(line));
                }
            }
        }
    }

    #[test]
    fn no_screen_is_wider_than_80_columns_and_boxes_close() {
        for st in STYLES {
            for screen in every_screen(st) {
                for line in screen.lines() {
                    assert!(width(line) <= WIDTH, "{} columns: {line}", width(line));
                    let plain: String = line.chars().filter(|c| *c != '\x1b').collect();
                    if line.contains('│') || line.contains('╮') {
                        assert_eq!(width(line), WIDTH, "a box line ends short: {plain}");
                    }
                }
            }
        }
    }

    #[test]
    fn off_a_terminal_there_are_no_escapes_borders_or_owl() {
        let st = Style {
            colors: Colors::None,
            tty: false,
        };
        for screen in every_screen(st).into_iter().chain(small_pieces(st)) {
            assert!(!screen.contains('\x1b') && !screen.contains('│') && !screen.contains('─'));
        }
    }

    fn plain(s: &str) -> String {
        let mut out = String::new();
        let mut escape = false;
        for c in s.chars() {
            if escape {
                escape = c != 'm';
            } else if c == '\x1b' {
                escape = true;
            } else {
                out.push(c);
            }
        }
        out
    }

    #[test]
    fn wide_characters_take_two_columns_and_marks_that_join_take_none() {
        for (text, columns) in [("Acme", 4), ("株式会社", 8), ("👩‍💻", 4), ("e\u{301}", 1)]
        {
            assert_eq!(width(text), columns, "{text}");
        }
        assert_eq!(fit("株式会社", 8), "株式会社");
        assert_eq!(fit("株式会社", 7), "株式会…");
        assert_eq!(fit("株式会社", 6), "株式…");
        assert_eq!(fit_end("/株式/会社", 7), "…/会社");
        assert_eq!(fit_end("/a/b", 4), "/a/b");
        assert_eq!(wrap("株式会社", 5), ["株式", "会社"]);
    }

    #[test]
    fn a_labelled_divider_carries_its_label_on_the_rule() {
        let lines = vec![" a".to_owned(), section("Agents"), " b".to_owned()];
        for st in STYLES {
            let drawn = boxed(st, "T", &lines);
            if st.tty {
                let rule = drawn.lines().nth(2).map(plain).unwrap_or_default();
                assert!(rule.starts_with("├─ Agents ─"), "{rule}");
                assert!(rule.ends_with('┤') && width(&rule) == WIDTH, "{rule}");
            } else {
                // Off a terminal a divider is still a blank line, label or not.
                assert_eq!(drawn, "a\n\nb");
            }
        }
    }

    #[test]
    fn a_bar_always_takes_its_width_and_fills_by_share() {
        for st in STYLES {
            for (done, total) in [(0, 0), (0, 10), (3, 10), (10, 10), (25, 10)] {
                assert_eq!(width(&bar(st, done, total, 12)), 12, "{done}/{total}");
            }
            let (full, empty) = if st.color() {
                ('█', '░')
            } else {
                ('#', '-')
            };
            let half = plain(&bar(st, 5, 10, 10));
            assert_eq!(
                half,
                format!(
                    "{}{}",
                    full.to_string().repeat(5),
                    empty.to_string().repeat(5)
                )
            );
            assert_eq!(plain(&bar(st, 0, 0, 4)), empty.to_string().repeat(4));
        }
    }

    #[test]
    fn the_spinner_glows_in_full_color_and_stays_put_without() {
        let true_color = Style {
            colors: Colors::True,
            tty: true,
        };
        let frames: std::collections::HashSet<String> = (0..10)
            .map(|t| spinner(true_color, t * 10, "Upload", "x"))
            .collect();
        assert!(frames.len() > 1, "the same color on every tick");
        let basic = Style {
            colors: Colors::Basic,
            tty: true,
        };
        assert_eq!(spinner(basic, 0, "U", "x"), spinner(basic, 10, "U", "x"));
    }

    #[test]
    fn the_pairing_code_sits_in_a_rounded_pill_on_a_terminal_only() {
        for st in STYLES {
            let p = pairing(st, "https://x/devices/pair?code=BCDF-GHJK", "BCDF-GHJK", 10);
            if st.tty {
                assert!(p.contains('╭') && p.contains('╯'), "{p}");
                assert!(plain(&p).contains("│ BCDF-GHJK │"), "{p}");
            } else {
                assert!(p.contains("\nCode: BCDF-GHJK\n"), "scripts read this line");
                assert!(!p.contains('╭'));
            }
        }
    }

    #[test]
    fn the_waiting_line_drains_a_bar_as_the_code_runs_out() {
        let st = Style {
            colors: Colors::None,
            tty: true,
        };
        let full = plain(&awaiting(st, 0, 600, 600));
        let half = plain(&awaiting(st, 0, 300, 600));
        assert!(
            full.contains("##########") && !full.contains("#-"),
            "{full}"
        );
        assert!(half.contains("#####-----"), "{half}");
        assert!(half.contains("5:00 left"), "{half}");
    }

    #[test]
    fn a_card_is_rounded_on_a_terminal_and_the_bare_text_off_one() {
        let text = "Ready: Claude Code and Codex send usage. Run `spendbranch status` to check.";
        for st in STYLES {
            let c = card(st, &st.ok(), text);
            if st.tty {
                let lines: Vec<String> = c.lines().map(plain).collect();
                assert!(lines[0].starts_with('╭') && lines[0].ends_with('╮'), "{c}");
                assert!(
                    lines
                        .last()
                        .is_some_and(|l| l.starts_with('╰') && l.ends_with('╯'))
                );
                let w = width(&lines[0]);
                assert!(lines.iter().all(|l| width(l) == w && w <= WIDTH), "{c}");
            } else {
                // Scripts get the same last line as before: no mark, no border.
                assert_eq!(c, text);
            }
        }
    }

    #[test]
    fn wrapping_keeps_words_whole_and_cuts_only_what_cannot_fit() {
        assert_eq!(wrap("a bb ccc dddd", 6), ["a bb", "ccc", "dddd"]);
        assert_eq!(wrap("abcdefgh x", 3), ["abc", "def", "gh", "x"]);
        assert_eq!(wrap("", 5), [""]);
    }

    #[test]
    fn every_typed_command_has_its_own_help() {
        for c in super::super::args::COMMANDS {
            assert!(m::command_help(c).is_some(), "{c}");
        }
    }

    #[test]
    fn the_next_step_follows_the_agents() {
        let st = Style {
            colors: Colors::None,
            tty: true,
        };
        let next = |agents| {
            let h = Home::Connected {
                organization: "Acme".into(),
                agents,
                waiting: 0,
                last_sent: None,
            };
            home(st, &h)
        };
        assert!(
            next(vec![
                agent("Claude Code", true, false),
                agent("Codex", false, true)
            ])
            .contains("spendbranch status"),
            "it says which hook is missing; setup would turn Codex on"
        );
        assert!(next(vec![agent("Codex", false, false)]).contains("spendbranch setup"));
        assert!(next(vec![agent("Codex", true, true)]).contains("spendbranch status"));
    }
}
