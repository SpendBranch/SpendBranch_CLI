//! `projects`, and the question `setup` asks: which folders are collected. The choice is kept
//! on this computer and shown on its screen, and goes nowhere else.
use super::{Ctx, Result, account, say};
use crate::cli::messages as m;
use crate::env::user_home;
use crate::infra::{clock, store::Store};
use crate::readers::named_folder;
use crate::sources::folders::{Change, Mode, Rule};

pub(super) fn run(ctx: &mut Ctx, action: Option<&str>, typed: &[String]) -> Result<i32> {
    let mut store = account::open(ctx)?.store;
    let current = store.folder_filter()?.current().cloned();
    let rule = current.clone().unwrap_or_default();
    let empty = |mode| Rule {
        mode,
        folders: Vec::new(),
    };
    // `only` and `except` name the whole list; `include` and `exclude` change one on it.
    let (mut next, include, whole) = match (action, typed.is_empty()) {
        (None, true) => return view(ctx, &rule),
        (Some("all"), true) => return keep(ctx, &mut store, &Rule::default()),
        (Some("only"), false) => (empty(Mode::Only), true, true),
        (Some("except"), false) => (empty(Mode::Except), false, true),
        (Some("include"), false) => (rule.clone(), true, false),
        (Some("exclude"), false) => (rule.clone(), false, false),
        _ => return say(ctx, m::USAGE_PROJECTS, 2),
    };
    let home = user_home(ctx.env);
    let mut unchanged = Vec::new();
    for typed in typed {
        let (folder, there) = named_folder(typed, home.as_deref());
        // A folder that is gone can still be taken off the list, but not put on it.
        if next.adds(include) && !there {
            return say(ctx, &m::no_such_folder(&folder.path), 1);
        }
        let path = folder.path.clone();
        match next.set(folder, include) {
            Change::Done => {}
            Change::Already if include => unchanged.push(m::already_collected(&path)),
            Change::Already => unchanged.push(m::already_left_out(&path)),
            Change::Under => return say(ctx, &m::folder_under_listed(&path, next.mode), 1),
        }
    }
    if !whole {
        for line in &unchanged {
            say(ctx, line, 0)?;
        }
    }
    if next == rule {
        return view(ctx, &rule);
    }
    keep(ctx, &mut store, &next)
}

fn keep(ctx: &mut Ctx, store: &mut Store, rule: &Rule) -> Result<i32> {
    let dropped = store.set_folder_rule(rule, clock::now_ms())?;
    if dropped > 0 {
        say(ctx, &m::left_the_buffer(dropped), 0)?;
    }
    view(ctx, rule)
}

fn view(ctx: &mut Ctx, rule: &Rule) -> Result<i32> {
    say(ctx, &m::projects_view(rule), 0)?;
    say_orca_left_out(ctx, rule)
}

/// Orca puts worktrees in a folder of its own, which a list of work folders easily misses. Only
/// said of such a list: who leaves folders out by name knows which.
pub(super) fn say_orca_left_out(ctx: &mut Ctx, rule: &Rule) -> Result<i32> {
    let Some(home) = user_home(ctx.env).filter(|_| rule.mode == Mode::Only) else {
        return Ok(0);
    };
    let (folder, there) = named_folder("~/orca/workspaces", Some(&home));
    if there && !rule.takes(Some(&folder)) {
        say(ctx, &m::orca_left_out(&folder.path), 0)?;
    }
    Ok(0)
}

/// Asks on a terminal which folders are collected, each line led by `nest`. `None` when nobody
/// answered (the input ended).
pub(super) fn ask(ctx: &mut Ctx, nest: &str) -> Result<Option<Rule>> {
    writeln!(ctx.out, "{nest}{}", m::FOLDERS_CHOOSE)?;
    for option in m::FOLDERS_OPTIONS {
        writeln!(ctx.out, "{nest}{option}")?;
    }
    let mode = loop {
        match prompt(ctx, nest, m::FOLDERS_ASK)?.as_deref() {
            None => return Ok(None),
            Some("") => return Ok(Some(Rule::default())),
            Some("1") => break Mode::Only,
            Some("2") => break Mode::Except,
            Some(_) => {}
        }
    };
    writeln!(ctx.out, "{nest}{}", m::FOLDERS_TYPE)?;
    let mut rule = Rule {
        mode,
        folders: Vec::new(),
    };
    let home = user_home(ctx.env);
    loop {
        match prompt(ctx, nest, m::FOLDER_PROMPT)?.as_deref() {
            Some("") if mode == Mode::Only && rule.folders.is_empty() => {
                writeln!(ctx.out, "{nest}{}", m::FOLDERS_NEED_ONE)?;
            }
            // The input ending after "only" keeps what was listed: never more than was said.
            None | Some("") => break,
            Some(typed) => {
                let (folder, there) = named_folder(typed, home.as_deref());
                if there {
                    rule.set(folder, mode == Mode::Only);
                } else {
                    writeln!(ctx.out, "{nest}{}", m::no_such_folder(&folder.path))?;
                }
            }
        }
    }
    if rule.mode == Mode::Except && rule.folders.is_empty() {
        rule.mode = Mode::All;
    }
    Ok(Some(rule))
}

/// One typed line, trimmed; `None` at the end of the input.
fn prompt(ctx: &mut Ctx, nest: &str, text: &str) -> Result<Option<String>> {
    write!(ctx.out, "{nest}{text}")?;
    ctx.out.flush()?;
    let mut line = String::new();
    if ctx.input.read_line(&mut line)? == 0 {
        writeln!(ctx.out)?;
        return Ok(None);
    }
    Ok(Some(line.trim().to_owned()))
}
