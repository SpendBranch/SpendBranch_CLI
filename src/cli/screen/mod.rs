//! The screens: boxes with joined borders, rules, marks and colors. Pure: no I/O.
//! At most 80 columns. Color is decoration, never information: off a terminal every screen
//! is plain text with `[ok] [!] [x]` marks, no borders and no owl.
mod help;
mod home;
mod steps;

use super::{VERSION, mascot, messages as m};

pub use help::*;
pub use home::*;
pub use steps::*;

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

pub(super) fn pad(s: &str, w: usize) -> String {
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

#[cfg(test)]
mod tests;
