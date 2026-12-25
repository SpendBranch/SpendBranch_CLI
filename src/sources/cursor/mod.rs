//! `cursor/v1`: Cursor Composer (`state.vscdb`) and `cursor-agent` metadata to usage observations.
//! Pure and deterministic: only allowlisted metadata fields are deserialized.
use crate::contract::{
    AgentRole, Count, CounterOrigin, ExternalId, Iso, Model, ParserVersion, Source, UsageCounters,
    UsageObservation,
};
use serde::Deserialize;

pub const PARSER: &str = "cursor/v1";

pub const FIELDS: [&str; 20] = [
    "composerData.composerId",
    "composerData.createdAt",
    "composerData.lastUpdatedAt",
    "bubbleId.bubbleId",
    "bubbleId.createdAt",
    "bubbleId.modelInfo.modelName",
    "bubbleId.tokenCount.inputTokens",
    "bubbleId.tokenCount.outputTokens",
    "bubbleId.tokenCount.cacheReadTokens",
    "bubbleId.tokenCount.cacheWriteTokens",
    "local:composerData.workspace (only on the device, decides which folders are collected)",
    "cursor_agent.session_id",
    "cursor_agent.event_id",
    "cursor_agent.timestamp",
    "cursor_agent.model",
    "cursor_agent.usage.input_tokens",
    "cursor_agent.usage.output_tokens",
    "cursor_agent.usage.cache_read_tokens",
    "cursor_agent.usage.cache_creation_tokens",
    "local:cursor_agent.cwd (only on the device, decides which folders are collected)",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BubbleRecord {
    pub bubble_id: Option<String>,
    pub created_at: Option<serde_json::Value>,
    pub model_info: Option<BubbleModelInfo>,
    pub token_count: Option<BubbleTokenCount>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BubbleModelInfo {
    pub model_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BubbleTokenCount {
    pub input_tokens: Option<serde_json::Value>,
    pub output_tokens: Option<serde_json::Value>,
    pub cache_read_tokens: Option<serde_json::Value>,
    pub cache_write_tokens: Option<serde_json::Value>,
}

fn strict_opt_count(v: Option<&serde_json::Value>) -> Option<Count> {
    match v {
        None | Some(serde_json::Value::Null) => Some(Count::UNKNOWN),
        Some(serde_json::Value::Number(n)) => n.as_u64().and_then(Count::new),
        _ => None,
    }
}

pub fn parse_bubble(
    composer_id: &str,
    fallback_event_id: &str,
    json: &str,
) -> Option<UsageObservation> {
    let rec: BubbleRecord = serde_json::from_str(json).ok()?;
    let tokens = rec.token_count?;
    let input = strict_opt_count(tokens.input_tokens.as_ref())?;
    let output = strict_opt_count(tokens.output_tokens.as_ref())?;
    let cache_read = strict_opt_count(tokens.cache_read_tokens.as_ref())?;
    let cache_write = strict_opt_count(tokens.cache_write_tokens.as_ref())?;
    if input.get().unwrap_or(0) == 0 && output.get().unwrap_or(0) == 0 {
        return None;
    }
    let model_name = rec.model_info.and_then(|m| m.model_name)?;
    let model = Model::new(&model_name)?;
    let ext_session = ExternalId::new(composer_id)?;
    let event_id = rec.bubble_id.as_deref().unwrap_or(fallback_event_id);
    let ext_event = ExternalId::new(event_id)?;
    let occurred_at = parse_timestamp(rec.created_at.as_ref()?)?;
    let counters = UsageCounters {
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
        reasoning_tokens: Count::UNKNOWN,
        cache_write_1h_tokens: None,
        web_search_requests: None,
    };
    Some(UsageObservation {
        source: Source::Cursor,
        external_session_id: ext_session,
        external_event_id: ext_event,
        occurred_at,
        model,
        agent_role: AgentRole::Main,
        counters,
        origin: CounterOrigin::ReportedDelta,
        parser_version: ParserVersion::new(PARSER)?,
        source_version: None,
        payer_account_ref: None,
        payer_evidence: None,
        billing_mode: None,
        speed: None,
        inference_region: None,
        repository: None,
        branch: None,
    })
}

fn parse_timestamp(v: &serde_json::Value) -> Option<Iso> {
    match v {
        serde_json::Value::String(s) => Iso::parse(s),
        serde_json::Value::Number(n) => n.as_i64().and_then(Iso::from_millis),
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ComposerRecord {
    workspace: Option<String>,
    workspace_folder: Option<String>,
    folder: Option<String>,
    cwd: Option<String>,
}

/// Extracts a local folder path from allowlisted `composerData` fields, if present.
pub fn parse_composer_workspace(json: &str) -> Option<String> {
    let rec: ComposerRecord = serde_json::from_str(json).ok()?;
    rec.workspace
        .or(rec.workspace_folder)
        .or(rec.folder)
        .or(rec.cwd)
        .filter(|s| !s.trim().is_empty())
}

#[derive(Deserialize)]
struct AgentLine {
    session_id: Option<String>,
    event_id: Option<String>,
    timestamp: Option<serde_json::Value>,
    model: Option<String>,
    cwd: Option<String>,
    usage: Option<AgentUsage>,
}

#[derive(Deserialize)]
struct AgentUsage {
    input_tokens: Option<serde_json::Value>,
    output_tokens: Option<serde_json::Value>,
    cache_read_tokens: Option<serde_json::Value>,
    cache_creation_tokens: Option<serde_json::Value>,
}

/// Parses `cursor-agent` JSONL output lines into usage observations.
pub fn parse_agent_jsonl(content: &str) -> Vec<UsageObservation> {
    parse_agent_jsonl_with_cwds(content)
        .into_iter()
        .map(|(obs, _)| obs)
        .collect()
}

/// Parses a single `cursor-agent` JSONL line into `(observation, local_cwd)` if valid.
pub fn parse_agent_line(line: &str) -> Option<(UsageObservation, Option<String>)> {
    let rec = serde_json::from_str::<AgentLine>(line).ok()?;
    let usage = rec.usage?;
    let input = strict_opt_count(usage.input_tokens.as_ref())?;
    let output = strict_opt_count(usage.output_tokens.as_ref())?;
    let cache_read = strict_opt_count(usage.cache_read_tokens.as_ref())?;
    let cache_write = strict_opt_count(usage.cache_creation_tokens.as_ref())?;
    if input.get().unwrap_or(0) == 0 && output.get().unwrap_or(0) == 0 {
        return None;
    }
    let ext_session = ExternalId::new(rec.session_id.as_deref()?)?;
    let ext_event = ExternalId::new(rec.event_id.as_deref()?)?;
    let occurred_at = parse_timestamp(rec.timestamp.as_ref()?)?;
    let model = Model::new(rec.model.as_deref()?)?;
    let parser_version = ParserVersion::new(PARSER)?;
    let cwd = rec.cwd.filter(|s| !s.trim().is_empty());
    Some((
        UsageObservation {
            source: Source::Cursor,
            external_session_id: ext_session,
            external_event_id: ext_event,
            occurred_at,
            model,
            agent_role: AgentRole::Main,
            counters: UsageCounters {
                input_tokens: input,
                output_tokens: output,
                cache_read_tokens: cache_read,
                cache_write_tokens: cache_write,
                reasoning_tokens: Count::UNKNOWN,
                cache_write_1h_tokens: None,
                web_search_requests: None,
            },
            origin: CounterOrigin::ReportedDelta,
            parser_version,
            source_version: None,
            payer_account_ref: None,
            payer_evidence: None,
            billing_mode: None,
            speed: None,
            inference_region: None,
            repository: None,
            branch: None,
        },
        cwd,
    ))
}

/// Parses `cursor-agent` JSONL output lines into `(observation, local_cwd)` pairs.
pub fn parse_agent_jsonl_with_cwds(content: &str) -> Vec<(UsageObservation, Option<String>)> {
    content.lines().filter_map(parse_agent_line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bubble_with_tokens_and_model() {
        let json = r#"{
            "bubbleId": "b-1",
            "createdAt": "2026-12-16T10:00:00Z",
            "modelInfo": { "modelName": "claude-sonnet-4" },
            "tokenCount": { "inputTokens": 120, "outputTokens": 45, "cacheReadTokens": 10 }
        }"#;
        let obs = parse_bubble("comp-1", "b-1", json);
        assert!(obs.is_some());
        if let Some(obs) = obs {
            assert_eq!(obs.source, Source::Cursor);
            assert_eq!(obs.external_session_id.as_str(), "comp-1");
            assert_eq!(obs.external_event_id.as_str(), "b-1");
            assert_eq!(obs.model.as_str(), "claude-sonnet-4");
            assert_eq!(obs.counters.input_tokens.get(), Some(120));
            assert_eq!(obs.counters.output_tokens.get(), Some(45));
        }
    }

    #[test]
    fn parses_cursor_agent_jsonl() {
        let jsonl = r#"{"session_id":"ag-1","event_id":"ev-1","timestamp":"2026-12-16T11:00:00Z","model":"gpt-4o","usage":{"input_tokens":80,"output_tokens":20,"cache_read_tokens":5}}"#;
        let obs = parse_agent_jsonl(jsonl);
        assert_eq!(obs.len(), 1);
        assert_eq!(obs[0].source, Source::Cursor);
        assert_eq!(obs[0].external_session_id.as_str(), "ag-1");
        assert_eq!(obs[0].counters.input_tokens.get(), Some(80));
        assert_eq!(obs[0].counters.output_tokens.get(), Some(20));
    }
}
