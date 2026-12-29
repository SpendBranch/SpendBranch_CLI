//! `setup`: connect, find the agents, turn collection on, install the hooks and the schedule,
//! send what is already here.
//! Running it again changes nothing that is already right. Each step shows how it ended, with
//! what it said nested under it.
use super::{
    Ctx, Mark, Result,
    account::{self, Enabled, Loaded},
    captured as quiet, has_git, hooks, projects, repair, say, show_step, sync,
};
use crate::api::ServerUrl;
use crate::cli::{messages as m, render, screen};
use crate::contract::Source;
use crate::env::agent_dir;
use crate::infra::clock;
use crate::sources::folders::Rule;
use std::io::{self, Write};

pub(super) fn run(
    ctx: &mut Ctx,
    server: Option<String>,
    only: Option<Source>,
    relogin: bool,
) -> Result<i32> {
    let account = account::open(ctx)?;
    if account::server_address(ctx, &account.store, server.clone())?.is_none() {
        return say(ctx, m::NO_SERVER, 2);
    }
    drop(account);
    // The login talks to the person (a code, a question), so its lines show as they come.
    say(ctx, &screen::step_start(ctx.style, "Connect"), 0)?;
    let code = live(ctx, |ctx| connect(ctx, server, relogin))?;
    if code != 0 {
        // The last line: no joint below it, nothing follows.
        let st = ctx.style;
        writeln!(ctx.out, "{}", screen::step(st, &st.bad(), "Connect", ""))?;
        return Ok(code);
    }
    let organization = account::open(ctx)?.store.meta_get("org_name")?;
    step(
        ctx,
        Mark::Ok,
        "Connect",
        &organization.unwrap_or_default(),
        "",
    )?;

    let asked: Vec<Source> = Source::ALL
        .into_iter()
        .filter(|s| only.is_none_or(|o| o == *s))
        .collect();
    let found: Vec<Source> = asked
        .iter()
        .copied()
        .filter(|s| match s {
            Source::ClaudeCode | Source::Codex => {
                agent_dir(ctx.env, *s).is_some_and(|d| d.is_dir())
            }
            Source::Cursor => crate::readers::cursor::Config::from_env(ctx.env)
                .is_some_and(|c| c.root.is_dir() || c.state_db.is_some()),
            Source::Copilot => {
                crate::readers::copilot::Config::from_env(ctx.env).is_some_and(|c| {
                    c.root.is_dir()
                        || c.chat_roots.iter().any(|r| r.is_dir())
                        || c.empty_window_roots.iter().any(|r| r.is_dir())
                })
            }
        })
        .collect();
    let missing: Vec<Source> = asked
        .iter()
        .copied()
        .filter(|s| {
            !found.contains(s)
                && (only.is_some() || matches!(s, Source::ClaudeCode | Source::Codex))
        })
        .collect();
    let seen: Vec<String> = [(&found, "found"), (&missing, "not found")]
        .into_iter()
        .filter(|(sources, _)| !sources.is_empty())
        .map(|(sources, there)| {
            let names: Vec<_> = sources.iter().map(|s| render::agent_name(*s)).collect();
            format!("{} {there}", names.join(", "))
        })
        .collect();
    if found.is_empty() {
        step(
            ctx,
            Mark::Bad,
            "Agents",
            &seen.join(" · "),
            m::SETUP_NO_AGENT,
        )?;
        return Ok(1);
    }
    step(ctx, Mark::Ok, "Agents", &seen.join(" · "), "")?;
    // Before anything is turned on, so nothing is read ahead of the choice.
    folders(ctx)?;

    let store = account::open(ctx)?.store;
    let mut left_off = Vec::new();
    // Naming the agent is asking for it.
    for &source in found.iter().filter(|_| only.is_none()) {
        if store.source_turned_off(source)? {
            left_off.push(source);
        }
    }
    drop(store);
    let ((on, failed), said) = quiet(ctx, |ctx| {
        let (mut on, mut failed) = (Vec::new(), false);
        for &source in &found {
            if left_off.contains(&source) {
                let line = m::stays_off(render::agent_name(source), source.arg());
                say(ctx, &line, 0)?;
                continue;
            }
            match account::enable_with(ctx, source, false)? {
                Enabled::On => on.push(source),
                // The company's choice, not a problem, as long as another agent is collected.
                Enabled::NotAuthorized => {}
                Enabled::Failed => failed = true,
            }
        }
        Ok((on, failed))
    })?;
    // Every agent here is off because the person wants it so: that is not a problem.
    let all_left_off = left_off.len() == found.len();
    let mark = match on.len() {
        0 if all_left_off => Mark::Ok,
        0 => Mark::Bad,
        _ if failed => Mark::Warn,
        _ => Mark::Ok,
    };
    let said = if has_git(ctx) {
        said
    } else {
        format!("{said}{}\n", m::NO_GIT)
    };
    // With no agent on there is nothing to hook, schedule or send.
    show_step(
        ctx,
        mark,
        "Reading",
        &names(&on, &found),
        &said,
        !on.is_empty(),
    )?;
    if all_left_off {
        return Ok(0);
    }
    if on.is_empty() {
        return finish(ctx, false);
    }

    let hook_targets: Vec<Source> = on
        .iter()
        .copied()
        .filter(|s| hooks::supports_hooks(*s))
        .collect();
    let (hooked, said) = quiet(ctx, |ctx| {
        let mut hooked = Vec::new();
        for &source in &hook_targets {
            if hooks::install(ctx, source)? == 0 {
                hooked.push(source);
            }
        }
        Ok(hooked)
    })?;
    if hook_targets.is_empty() {
        step(ctx, Mark::Ok, "Hooks", "schedule only", "")?;
    } else {
        step(
            ctx,
            Mark::of(hooked.len(), hook_targets.len()),
            "Hooks",
            &names(&hooked, &hook_targets),
            &said,
        )?;
    }

    let scheduled = repair::install_schedule(ctx);
    match &scheduled {
        Ok(method) => step(
            ctx,
            Mark::Ok,
            "Schedule",
            &m::schedule_every(method.describe()),
            if behind_proxy(ctx) {
                m::PROXY_NOT_CARRIED
            } else {
                ""
            },
        )?,
        Err(why) => step(
            ctx,
            Mark::Warn,
            "Schedule",
            "not installed",
            &m::scheduler_failed(why),
        )?,
    };
    let (mark, detail, said) = sync::first(ctx, scheduled.is_ok());
    show_step(ctx, mark, "Sync", &detail, &said, false)?;
    finish(
        ctx,
        !failed && hooked.len() == hook_targets.len() && scheduled.is_ok(),
    )
}

/// This terminal reaches the server through a proxy. Its address is neither shown nor saved: it
/// may carry a password.
fn behind_proxy(ctx: &Ctx) -> bool {
    [
        "ALL_PROXY",
        "all_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
    ]
    .iter()
    .any(|var| (ctx.env)(var).is_some_and(|v| !v.is_empty()))
}

/// The last line: ready, or what to look at.
fn finish(ctx: &mut Ctx, all: bool) -> Result<i32> {
    writeln!(ctx.out)?;
    let st = ctx.style;
    let (mark, text) = if all {
        (st.ok(), m::SETUP_READY)
    } else {
        (st.warn(), m::SETUP_PROBLEMS)
    };
    say(ctx, &screen::card(st, &mark, text), i32::from(!all))
}

/// Which folders are collected: asked once, on a terminal. Nobody to ask means all of them.
fn folders(ctx: &mut Ctx) -> Result<()> {
    let mut account = account::open(ctx)?;
    let saved = account.store.folder_filter()?.current().cloned();
    let (rule, said) = match saved {
        Some(rule) => (rule, ""),
        None => {
            let answer = if ctx.interactive {
                say(ctx, &screen::step_start(ctx.style, "Folders"), 0)?;
                let nest = screen::nest(ctx.style);
                projects::ask(ctx, &nest)?
            } else {
                None
            };
            match answer {
                Some(rule) => {
                    account.store.set_folder_rule(&rule, clock::now_ms())?;
                    (rule, m::FOLDERS_CHANGE)
                }
                None => (Rule::default(), m::FOLDERS_NOT_ASKED),
            }
        }
    };
    step(ctx, Mark::Ok, "Folders", &m::folders_summary(&rule), said)
}

/// "Claude Code · Codex off": the agents a step got to, and the ones it did not.
fn names(done: &[Source], all: &[Source]) -> String {
    let parts: Vec<String> = all
        .iter()
        .map(|s| {
            let name = render::agent_name(*s);
            if done.contains(s) {
                name.to_owned()
            } else {
                format!("{name} off")
            }
        })
        .collect();
    parts.join(" · ")
}

/// A step's line, what it said nested under it, and the joint to the next step.
fn step(ctx: &mut Ctx, mark: Mark, label: &str, detail: &str, said: &str) -> Result<()> {
    show_step(ctx, mark, label, detail, said, true)
}

/// Runs `f` with its output nested as it is written.
fn live<T>(ctx: &mut Ctx, f: impl FnOnce(&mut Ctx) -> Result<T>) -> Result<T> {
    let prefix = screen::nest(ctx.style);
    let mut nested = Nested {
        out: &mut *ctx.out,
        prefix: &prefix,
        fresh: true,
    };
    // Field by field: `nested` holds `ctx.out`, the rest is borrowed beside it.
    f(&mut Ctx {
        env: ctx.env,
        out: &mut nested,
        input: &mut *ctx.input,
        sleep: ctx.sleep,
        open_url: ctx.open_url,
        interactive: ctx.interactive,
        system: ctx.system,
        style: ctx.style,
        name_wait: ctx.name_wait,
    })
}

/// Puts `prefix` before every line written through it; a prompt without its line end still
/// shows (flush passes through).
struct Nested<'a> {
    out: &'a mut dyn Write,
    prefix: &'a str,
    fresh: bool,
}

impl Write for Nested<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        for line in buf.split_inclusive(|b| *b == b'\n') {
            // A line drawn over itself (a spinner) goes back to the start: the prefix again.
            let line = match line.strip_prefix(b"\r") {
                Some(rest) => {
                    self.out.write_all(b"\r")?;
                    self.fresh = true;
                    rest
                }
                None => line,
            };
            if self.fresh {
                self.out.write_all(self.prefix.as_bytes())?;
            }
            self.out.write_all(line)?;
            // A line wiped back to its start (ends in `\r`) is written again from the prefix.
            self.fresh = line.ends_with(b"\n") || line.ends_with(b"\r");
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// The device ends up paired: already, or after a login.
fn connect(ctx: &mut Ctx, server: Option<String>, relogin: bool) -> Result<i32> {
    let explicit = server.or_else(|| (ctx.env)("SPENDBRANCH_SERVER").filter(|s| !s.is_empty()));
    let account = account::open(ctx)?;
    if !relogin {
        match account::load(&account)? {
            Loaded::Ready(c) => {
                if let Some(wanted) = &explicit {
                    match ServerUrl::parse(wanted) {
                        Ok(s) if s.base() == c.server.base() => {}
                        Ok(_) => {
                            let text = m::setup_server_differs(&c.server.base(), wanted);
                            return say(ctx, &text, 1);
                        }
                        Err(e) => return say(ctx, &format!("{}: {e}", m::INVALID_SERVER), 2),
                    }
                }
                match account::status_of(&c) {
                    Ok(view) => {
                        return say(ctx, &m::setup_already(&view.organization_name), 0);
                    }
                    Err(f) if f.code == "UNAUTHENTICATED" => {
                        say(ctx, m::SETUP_RECONNECT, 0)?;
                    }
                    Err(f) => {
                        return say(ctx, &m::failure_text(&f, account::now().millis()), 1);
                    }
                }
            }
            // The key is still there: a new approval would leave it behind.
            Loaded::Broken(text) if text == m::KEYCHAIN_CLOSED => return say(ctx, &text, 1),
            Loaded::Broken(text) => {
                say(ctx, &text, 0)?;
            }
            Loaded::NotConnected => {}
        }
    }
    drop(account);
    account::login_with(ctx, explicit, false)
}
