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
    for (text, columns) in [("Acme", 4), ("株式会社", 8), ("👩‍💻", 4), ("e\u{301}", 1)] {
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
