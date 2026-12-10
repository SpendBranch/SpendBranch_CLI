//! `relay`: listens on this machine for the agent's OTLP logs, filters them and sends them on,
//! signed with the device key. Keeps nothing: no file, no log, no buffer.
use super::{
    Ctx, Result,
    account::{self, Loaded},
    otel::{PORT_KEY, TOKEN_KEY},
    say,
    sync::outdated_here,
};
use crate::cli::{VERSION, messages as m, render};
use crate::contract::Source;
use crate::infra::{
    http::{Client, Signer},
    relay_server::{self, Event},
    store::Store,
};
use crate::relay;
use crate::sources::folders::Rule;
use serde_json::Value;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

const OTLP_LOGS: &str = "/api/ingest/otlp/v1/logs";
/// How long a batch may take to go on: less than the 10 s an OTLP exporter waits by default, so
/// the agent hears the answer before it gives up and sends the batch again.
const FORWARD_WAIT: Duration = Duration::from_secs(8);

pub(super) fn run(ctx: &mut Ctx, port: Option<u16>) -> Result<i32> {
    let account = account::open(ctx)?;
    let connection = match account::load(&account)? {
        Loaded::NotConnected => return say(ctx, m::NOT_CONNECTED, 1),
        Loaded::Broken(text) => return say(ctx, &text, 1),
        Loaded::Ready(c) => c,
    };
    let store = &account.store;
    let (Some(token), Some(agent_port)) = (
        store.meta_get(TOKEN_KEY)?,
        store
            .meta_get(PORT_KEY)?
            .and_then(|p| p.parse::<u16>().ok()),
    ) else {
        return say(ctx, m::RELAY_NEEDS_OTEL, 1);
    };
    let port = port.unwrap_or(agent_port);
    let listener = match relay_server::bind(port) {
        Ok(l) => l,
        Err(e) => {
            let busy = m::relay_port_busy(port, port == agent_port, &e.kind().to_string());
            return say(ctx, &busy, 1);
        }
    };
    let port = listener.local_addr().map_or(port, |a| a.port());
    say(
        ctx,
        &m::relay_listening(port, agent_port, &connection.server.base()),
        0,
    )?;
    ctx.out.flush()?;

    let (server, device, key) = (&connection.server, &connection.device, &connection.key);
    let (events, seen) = mpsc::channel();
    let (dir, held) = (&account.dir, events.clone());
    // One client for every batch, so the connection to the server is reused; each batch is
    // still signed afresh, over the gzipped bytes that go on the wire.
    let client = Client::with_timeout(server.clone(), VERSION, FORWARD_WAIT);
    let forward = move |payload: &Value| -> std::result::Result<u64, String> {
        // Asked for every batch: it may change while the relay runs.
        if let Some(why) = kept_here(dir) {
            let _ = held.send(Event::Held(why));
            // Answered as taken, so the agent does not send it again.
            return Ok(relay::records_in(payload));
        }
        let signer = Signer { device, key };
        client
            .post_gzip::<_, Value>(OTLP_LOGS, payload, Some(&signer))
            .map(|answer| relay::refused_by_server(&answer))
            .map_err(|f| m::failure_text(&f, account::now().millis()))
    };
    let stop = AtomicBool::new(false);
    let (listener_ref, stop_ref, token) = (&listener, &stop, &token);
    let served = std::thread::scope(|scope| {
        // `forward` goes in with its end of the channel: both close when the server ends, and
        // that is how `show_events` knows it is over.
        let worker = scope
            .spawn(move || relay_server::serve(listener_ref, stop_ref, token, &forward, &events));
        let shown = show_events(ctx, &seen, &stop, port);
        if shown.is_err() {
            stop.store(true, Ordering::Relaxed); // the screen is gone: do not serve on
            relay_server::wake(port);
        }
        let served = worker
            .join()
            .unwrap_or_else(|_| Err(std::io::Error::other("relay thread failed")));
        shown.map(|()| served)
    })?;
    match served {
        Ok(()) => Ok(0),
        Err(e) => say(ctx, &m::relay_stopped(&e.to_string()), 1),
    }
}

/// Why nothing may leave now. A state that cannot be read is a reason too.
fn kept_here(dir: &std::path::Path) -> Option<String> {
    why_kept(dir).unwrap_or_else(|_| Some(m::RELAY_STATE_UNREADABLE.into()))
}

fn why_kept(dir: &std::path::Path) -> Result<Option<String>> {
    let store = Store::open(dir)?;
    if store.is_paused(Source::ClaudeCode)? {
        return Ok(Some(m::RELAY_PAUSED.into()));
    }
    // The server would refuse it; the transcripts are read once the company renews.
    if outdated_here(&store, Source::ClaudeCode)? {
        let agent = render::agent_name(Source::ClaudeCode);
        return Ok(Some(m::different_fields(agent)));
    }
    // OpenTelemetry carries no folder: with a filter, nothing of it can be told apart.
    let filtered = store.folder_filter()?.current().is_some_and(Rule::filters);
    Ok(filtered.then(|| m::RELAY_FILTERED.into()))
}

/// Tells the screen about lost batches and left-out values until the server ends; asks it to end
/// when the system says so. Counts only, kept in memory: nothing the relay reads goes to disk.
fn show_events(
    ctx: &mut Ctx,
    seen: &mpsc::Receiver<Event>,
    stop: &AtomicBool,
    port: u16,
) -> Result<()> {
    let (mut dropped, mut kept) = (0u64, 0u64);
    let (mut odd_batches, mut malformed) = (0u64, 0u64);
    loop {
        match seen.recv_timeout(Duration::from_millis(100)) {
            Ok(Event::Forwarded { malformed: 0 }) => {}
            Ok(Event::Forwarded { malformed: n }) => {
                odd_batches += 1;
                malformed = malformed.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
                if m::report_drop(odd_batches) {
                    writeln!(ctx.out, "{}", m::relay_malformed(malformed))?;
                    ctx.out.flush()?;
                }
            }
            Ok(Event::Dropped(why)) => {
                dropped += 1;
                if m::report_drop(dropped) {
                    writeln!(ctx.out, "{}", m::relay_dropped(dropped, &why))?;
                    ctx.out.flush()?;
                }
            }
            Ok(Event::Held(why)) => {
                kept += 1;
                if m::report_drop(kept) {
                    writeln!(ctx.out, "{}", m::relay_discarded(kept, &why))?;
                    ctx.out.flush()?;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if ctx.system.stopped() {
                    stop.store(true, Ordering::Relaxed);
                    relay_server::wake(port);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}
