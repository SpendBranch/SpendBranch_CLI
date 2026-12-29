//! One usage observation, as it travels.
use super::*;
use serde::{Deserialize, Serialize, de::IgnoredAny};

/// Identity of an event: (`source`, `external_session_id`, `external_event_id`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "RawObservation")]
pub struct UsageObservation {
    pub source: Source,
    pub external_session_id: ExternalId,
    pub external_event_id: ExternalId,
    pub occurred_at: Iso,
    pub model: Model,
    pub counters: UsageCounters,
    pub parser_version: ParserVersion,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payer_account_ref: Option<AccountRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payer_evidence: Option<PayerEvidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub billing_mode: Option<BillingMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<Speed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inference_region: Option<InferenceRegion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<Repository>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<Branch>,
}

/// An observation as written, with the fields an older version wrote and nobody reads.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawObservation {
    source: Source,
    external_session_id: ExternalId,
    external_event_id: ExternalId,
    occurred_at: Iso,
    model: Model,
    counters: UsageCounters,
    parser_version: ParserVersion,
    payer_account_ref: Option<AccountRef>,
    payer_evidence: Option<PayerEvidence>,
    billing_mode: Option<BillingMode>,
    speed: Option<Speed>,
    inference_region: Option<InferenceRegion>,
    repository: Option<Repository>,
    branch: Option<Branch>,
    // Still in the buffer of who updates: read so that the row is sent, never written again.
    #[serde(rename = "agentRole")]
    _agent_role: Option<IgnoredAny>,
    #[serde(rename = "counterOrigin")]
    _counter_origin: Option<IgnoredAny>,
    #[serde(rename = "baseEventId")]
    _base_event_id: Option<IgnoredAny>,
    #[serde(rename = "sourceVersion")]
    _source_version: Option<IgnoredAny>,
}

impl From<RawObservation> for UsageObservation {
    fn from(r: RawObservation) -> Self {
        Self {
            source: r.source,
            external_session_id: r.external_session_id,
            external_event_id: r.external_event_id,
            occurred_at: r.occurred_at,
            model: r.model,
            counters: r.counters,
            parser_version: r.parser_version,
            payer_account_ref: r.payer_account_ref,
            payer_evidence: r.payer_evidence,
            billing_mode: r.billing_mode,
            speed: r.speed,
            inference_region: r.inference_region,
            repository: r.repository,
            branch: r.branch,
        }
    }
}
