//! What the company authorizes, as the server last said it: asked, saved, and read back by
//! `sync`, `sync --dry-run` and the relay.
use super::super::account::{Connection, status_of};
use super::super::{Ctx, Result, spinning};
use super::ms;
use super::send::{same_device, waiting_until};
use crate::api::{SourceState, StatusView};
use crate::contract::{Iso, Source};
use crate::infra::store::{GRANTS, LAST_GRANTS, Store};
use crate::sync as rules;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The parser version and the fields an authorization names.
type Reader = (String, Vec<String>);

pub(super) struct Answer {
    /// When the server gave it (unix ms).
    pub(super) at: i64,
    /// The sources whose authorization is active, and the start of each one's window.
    pub(super) active: BTreeMap<&'static str, Option<Iso>>,
    /// What each listed authorization names. `None` in an answer saved by a build that did
    /// not keep it.
    readers: Option<BTreeMap<&'static str, Reader>>,
}

impl Answer {
    fn of(view: &StatusView) -> Self {
        let (mut active, mut readers) = (BTreeMap::new(), BTreeMap::new());
        for source in Source::ALL {
            let listed = || view.sources.iter().filter(|s| s.source == source);
            let on = listed().find(|s| s.state == SourceState::Active);
            if let Some(s) = on {
                active.insert(source.name(), s.window_start);
            }
            if let Some(s) = on.or_else(|| listed().next()) {
                let reader = (s.parser_version.as_str().to_owned(), s.fields.clone());
                readers.insert(source.name(), reader);
            }
        }
        Self {
            at: ms(),
            active,
            readers: Some(readers),
        }
    }

    /// Every source, with no window: what `sync --dry-run` shows when none is saved.
    pub(super) fn everything() -> Self {
        Self {
            at: ms(),
            active: Source::ALL.into_iter().map(|s| (s.name(), None)).collect(),
            readers: None,
        }
    }

    /// The company authorized something else than what this build reads from `source`: until
    /// it renews, nothing of it is read or sent.
    pub(super) fn outdated(&self, source: Source) -> bool {
        self.readers
            .as_ref()
            .and_then(|r| r.get(source.name()))
            .is_some_and(|(parser, fields)| !source.is_authorized_by(parser, fields))
    }

    fn text(&self) -> String {
        let sources: BTreeMap<_, _> = self
            .active
            .iter()
            .map(|(name, window)| (*name, window.map(|w| w.to_string())))
            .collect();
        let readers: Option<BTreeMap<_, _>> = self.readers.as_ref().map(|all| {
            all.iter()
                .map(|(name, (parser, fields))| {
                    (*name, json!({"parserVersion": parser, "fields": fields}))
                })
                .collect()
        });
        json!({"at": self.at, "sources": sources, "readers": readers}).to_string()
    }

    fn parse(text: &str) -> Option<Self> {
        let saved: Value = serde_json::from_str(text).ok()?;
        let named = |name: &str| Source::ALL.into_iter().find(|s| s.name() == name);
        let mut active = BTreeMap::new();
        for (name, window) in saved["sources"].as_object()? {
            let window = match window.as_str() {
                Some(t) => Some(Iso::parse(t)?),
                None => None,
            };
            active.insert(named(name)?.name(), window);
        }
        let readers = match saved["readers"].as_object() {
            Some(all) => {
                let mut readers = BTreeMap::new();
                for (name, reader) in all {
                    let parser = reader["parserVersion"].as_str()?.to_owned();
                    let fields = serde_json::from_value(reader["fields"].clone()).ok()?;
                    readers.insert(named(name)?.name(), (parser, fields));
                }
                Some(readers)
            }
            None => None,
        };
        Some(Self {
            at: saved["at"].as_i64().unwrap_or(i64::MIN),
            active,
            readers,
        })
    }
}

pub(super) fn saved(store: &Store, key: &str) -> Result<Option<Answer>> {
    Ok(store.sync_get(key)?.and_then(|t| Answer::parse(&t)))
}

/// For a command that was just told what the company authorizes: the relay and
/// `sync --dry-run` go by the last answer seen.
pub(in crate::commands) fn remember_authorization(store: &Store, view: &StatusView) -> Result<()> {
    store.sync_set(LAST_GRANTS, &Answer::of(view).text())?;
    Ok(())
}

/// `remember_authorization`, and the next `sync` may go by it too.
pub(in crate::commands) fn refresh_authorization(store: &Store, view: &StatusView) -> Result<()> {
    keep(store, &Answer::of(view))
}

fn keep(store: &Store, answer: &Answer) -> Result<()> {
    let text = answer.text();
    store.sync_set(LAST_GRANTS, &text)?;
    store.sync_set(GRANTS, &text)?;
    Ok(())
}

/// Keeps what the server just said, and gives it back. A logout made meanwhile keeps nothing.
pub(super) fn heard(store: &Store, c: &Connection, view: &StatusView) -> Result<Answer> {
    let answer = Answer::of(view);
    if same_device(store, c)? {
        keep(store, &answer)?;
    }
    Ok(answer)
}

/// Whether the last answer saved here is for something else than this build reads.
pub(in crate::commands) fn outdated_here(store: &Store, source: Source) -> Result<bool> {
    Ok(saved(store, LAST_GRANTS)?.is_some_and(|a| a.outdated(source)))
}

/// Whether the last answer saved here has no active authorization for the source.
pub(in crate::commands) fn inactive_here(store: &Store, source: Source) -> Result<bool> {
    Ok(saved(store, LAST_GRANTS)?.is_some_and(|a| !a.active.contains_key(source.name())))
}

/// What is known of the authorization before anything is read.
pub(super) struct Known {
    pub(super) answer: Option<Answer>,
    /// `Some` when `upload` may send by it: whether it was asked in this run. `None`: it is
    /// older than that (or there is none), and `upload` asks.
    pub(super) asked: Option<bool>,
}

/// The recent answer, else the server, asked once. A recent answer that stops an agent that is
/// on is asked about again: the company may have renewed since. Nothing here waits or ends the
/// run (`upload` does that): when the server cannot be asked, the recent answer, or else the
/// last one saved, decides what is read.
pub(super) fn known(ctx: &mut Ctx, store: &Store, c: &Connection) -> Result<Known> {
    let recent =
        saved(store, GRANTS)?.filter(|a| a.readers.is_some() && rules::grants_fresh(a.at, ms()));
    let mut on = Vec::new();
    for source in Source::ALL {
        if store.source_facts(source)?.enabled_since.is_some() {
            on.push(source);
        }
    }
    let ask = match &recent {
        Some(answer) => on.iter().any(|source| answer.outdated(*source)),
        None => !on.is_empty(),
    };
    if ask && waiting_until(store)?.is_none() {
        let what = "asking what the company authorizes";
        if let Ok(view) = spinning(ctx, "Read", what, &|| status_of(c))? {
            // The server answered: whatever failed before is over.
            store.sync_delete(&["failures"])?;
            return Ok(Known {
                answer: Some(heard(store, c, &view)?),
                asked: Some(true),
            });
        }
    }
    Ok(match recent {
        Some(answer) => Known {
            answer: Some(answer),
            asked: Some(false),
        },
        None => Known {
            answer: saved(store, LAST_GRANTS)?,
            asked: None,
        },
    })
}
