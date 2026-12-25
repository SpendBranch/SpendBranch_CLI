//! The `status` answer, validated and cut down to what is shown.
use super::pairing::printable;
use crate::contract::Iso;
use crate::update::Version;
use serde::Deserialize;

/// Where the API is when no address is given. A development build: the local origin. A release:
/// the origin it was built with (`SPENDBRANCH_DEFAULT_SERVER` at build time, see
/// `RELEASE_SERVER`), and only an https one; without it, none. Plain http to whoever listens on
/// this machine's port 5173 must never be where a real device pairs.
pub fn default_server(debug_build: bool, release: Option<&'static str>) -> Option<&'static str> {
    if debug_build {
        return Some("http://localhost:5173");
    }
    release.filter(|s| s.starts_with("https://") && s.len() > "https://".len())
}

/// The production origin, set by the release pipeline when it builds.
pub const RELEASE_SERVER: Option<&str> = option_env!("SPENDBRANCH_DEFAULT_SERVER");

/// `GET /api/cli/v1/status`, as the server sent it. `checked` is the only way to use it.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliStatus {
    organization_name: String,
    member_name: Option<String>,
    device: RawDevice,
    sources: Vec<RawSource>,
    collection: Vec<RawCollection>,
    /// Absent from an older server: the status shows no estimate then.
    #[serde(default)]
    usage: Option<RawUsage>,
    /// About the CLI itself. Anything that is not what is expected counts as absent: news of a
    /// version must never cost the person their status.
    #[serde(default)]
    cli: serde_json::Value,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawUsage {
    month: String,
    #[serde(flatten)]
    sum: RawSum,
    /// Absent from an older server. Read on its own: a bad one leaves the month standing.
    #[serde(default)]
    today: serde_json::Value,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSum {
    sessions: i64,
    unpriced: i64,
    /// Decimal text: the API sends nano-USD as a string, since a sum can pass 2^53.
    estimated_nano_usd: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawDevice {
    label: String,
    key_fingerprint: String,
    created_at: String,
    expires_at: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSource {
    source: String,
    state: String,
    parser_version: String,
    fields: Vec<String>,
    window_start: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCollection {
    source: String,
    last_seen_at: Option<String>,
    observed_until: Option<String>,
    open_gaps: Vec<RawGap>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawGap {
    starts_at: String,
    ends_at: String,
    reason: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceState {
    Active,
    Expired,
    Revoked,
    /// A state this build does not know: never treated as active.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceView {
    pub label: String,
    /// `a1b2-c3d4-e5f6-0718`.
    pub key_fingerprint: String,
    pub created_at: Iso,
    pub expires_at: Iso,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceView {
    pub source: crate::contract::Source,
    pub state: SourceState,
    pub parser_version: crate::contract::ParserVersion,
    /// What the company authorized, in catalog order.
    pub fields: Vec<String>,
    pub window_start: Option<Iso>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GapView {
    pub starts_at: Iso,
    pub ends_at: Iso,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectionView {
    pub source: crate::contract::Source,
    pub last_seen_at: Option<Iso>,
    pub observed_until: Option<Iso>,
    pub open_gaps: Vec<GapView>,
}

/// This device's sessions this month and today, as the API estimated them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageView {
    /// `2026-11-01`.
    pub month: String,
    pub sum: UsageSum,
    /// The part of it that ended today, in the organization's time zone, when the server says.
    pub today: Option<UsageSum>,
}

/// The sum leaves out the sessions without a price (`unpriced`), so it is a floor when
/// `unpriced > 0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsageSum {
    pub sessions: u32,
    pub unpriced: u32,
    pub estimated_nano_usd: u64,
}

/// A status answer that passed validation: everything in it is safe to print.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusView {
    pub organization_name: String,
    pub member_name: Option<String>,
    pub device: DeviceView,
    pub sources: Vec<SourceView>,
    pub collection: Vec<CollectionView>,
    pub usage: Option<UsageView>,
    /// The newest CLI there is, when the server says.
    pub latest_version: Option<Version>,
}

const MAX_LISTED: usize = 8;
const MAX_FIELDS: usize = 64;
const MAX_GAPS: usize = 20;

fn is_fingerprint(text: &str) -> bool {
    text.len() == 19
        && text.split('-').count() == 4
        && text.split('-').all(|g| {
            g.len() == 4
                && g.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

fn optional_time(text: Option<&str>) -> Option<Option<Iso>> {
    match text {
        None => Some(None),
        Some(t) => Iso::parse(t).map(Some),
    }
}

fn source_of(name: &str) -> Option<crate::contract::Source> {
    match name {
        "claude_code" => Some(crate::contract::Source::ClaudeCode),
        "codex" => Some(crate::contract::Source::Codex),
        "cursor" => Some(crate::contract::Source::Cursor),
        "copilot" => Some(crate::contract::Source::Copilot),
        _ => None,
    }
}

/// `None` if the device is malformed.
fn device_view(d: RawDevice) -> Option<DeviceView> {
    if !is_fingerprint(&d.key_fingerprint) || !printable(&d.label, 200) {
        return None;
    }
    Some(DeviceView {
        label: d.label,
        key_fingerprint: d.key_fingerprint,
        created_at: Iso::parse(&d.created_at)?,
        expires_at: Iso::parse(&d.expires_at)?,
    })
}

/// Outer `None`: malformed. Inner `None`: a source this build does not know, left out.
fn source_view(s: RawSource) -> Option<Option<SourceView>> {
    let Some(source) = source_of(&s.source) else {
        return Some(None);
    };
    if s.fields.len() > MAX_FIELDS || !s.fields.iter().all(|f| printable(f, 200)) {
        return None;
    }
    Some(Some(SourceView {
        source,
        state: match s.state.as_str() {
            "active" => SourceState::Active,
            "expired" => SourceState::Expired,
            "revoked" => SourceState::Revoked,
            _ => SourceState::Other,
        },
        parser_version: crate::contract::ParserVersion::new(&s.parser_version)?,
        fields: s.fields,
        window_start: optional_time(s.window_start.as_deref())?,
    }))
}

/// Outer `None`: malformed. Inner `None`: a source this build does not know, left out.
fn collection_view(c: RawCollection) -> Option<Option<CollectionView>> {
    let Some(source) = source_of(&c.source) else {
        return Some(None);
    };
    let mut open_gaps = Vec::new();
    for g in c.open_gaps.into_iter().take(MAX_GAPS) {
        open_gaps.push(GapView {
            starts_at: Iso::parse(&g.starts_at)?,
            ends_at: Iso::parse(&g.ends_at)?,
            reason: if is_plain_reason(&g.reason) {
                g.reason
            } else {
                "unknown".into()
            },
        });
    }
    Some(Some(CollectionView {
        source,
        last_seen_at: optional_time(c.last_seen_at.as_deref())?,
        observed_until: optional_time(c.observed_until.as_deref())?,
        open_gaps,
    }))
}

/// `None` if the usage is malformed: a month that is not `YYYY-MM-01`, a negative count, a sum that
/// is not plain decimal digits within `u64`, or more sessions without a price than sessions.
fn usage_view(u: RawUsage) -> Option<UsageView> {
    let month_ok = u.month.len() == 10
        && u.month.ends_with("-01")
        && u.month.bytes().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        });
    if !month_ok {
        return None;
    }
    Some(UsageView {
        month: u.month,
        sum: usage_sum(&u.sum)?,
        today: serde_json::from_value::<RawSum>(u.today)
            .ok()
            .and_then(|today| usage_sum(&today)),
    })
}

fn usage_sum(s: &RawSum) -> Option<UsageSum> {
    let sessions = u32::try_from(s.sessions).ok()?;
    let unpriced = u32::try_from(s.unpriced).ok()?;
    if unpriced > sessions {
        return None;
    }
    Some(UsageSum {
        sessions,
        unpriced,
        estimated_nano_usd: decimal(&s.estimated_nano_usd)?,
    })
}

fn decimal(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

impl CliStatus {
    /// The member's name alone, when it is safe to print, whatever the rest of the answer holds:
    /// the confirmation at login must not lose it to an odd field elsewhere.
    pub fn member(&self) -> Option<&str> {
        self.member_name.as_deref().filter(|n| printable(n, 200))
    }

    /// `None` if any field is malformed. Sources this build does not know are left out.
    pub fn checked(self) -> Option<StatusView> {
        if self.sources.len() > MAX_LISTED || self.collection.len() > MAX_LISTED {
            return None;
        }
        let device = device_view(self.device)?;
        let mut sources = Vec::new();
        for s in self.sources {
            sources.extend(source_view(s)?);
        }
        let mut collection = Vec::new();
        for c in self.collection {
            collection.extend(collection_view(c)?);
        }
        let usage = match self.usage {
            Some(u) => Some(usage_view(u)?),
            None => None,
        };
        let member_name = match self.member_name {
            Some(name) if printable(&name, 200) => Some(name),
            Some(_) => return None,
            None => None,
        };
        Some(StatusView {
            organization_name: printable(&self.organization_name, 200)
                .then_some(self.organization_name)?,
            member_name,
            device,
            sources,
            collection,
            usage,
            latest_version: self.cli["latestVersion"].as_str().and_then(Version::parse),
        })
    }
}

/// A gap reason is a short code like `buffer_full`.
fn is_plain_reason(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}
