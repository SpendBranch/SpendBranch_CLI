//! `copilot/v1`: VS Code Copilot Chat (`chatSessions/*.jsonl`) and Copilot CLI (`session-store.db`)
//! metadata to usage observations. Pure and deterministic.
use crate::contract::{
    AccountRef, AgentRole, Count, CounterOrigin, ExternalId, Iso, Model, ParserVersion,
    PayerEvidence, Source, UsageCounters, UsageObservation,
};
use serde::Deserialize;

pub const PARSER: &str = "copilot/v1";

pub const FIELDS: [&str; 21] = [
    "sessionId",
    "creationDate",
    "requests[].requestId",
    "requests[].responseId",
    "requests[].timestamp",
    "requests[].responseTimestamp",
    "requests[].modelId",
    "requests[].result.metadata.resolvedModel",
    "requests[].result.metadata.promptTokens",
    "requests[].result.metadata.outputTokens",
    "requests[].promptTokens",
    "requests[].completionTokens",
    "requests[].result.metadata.toolCallRounds[].thinking.tokens",
    "inputState.selectedModel.metadata.auth.accountLabel",
    "local:workspace.json folder (only on the device, becomes the repository key)",
    "sessions.id",
    "sessions.repository (becomes host/owner/name, without credentials)",
    "sessions.branch",
    "sessions.created_at",
    "sessions.updated_at",
    "local:sessions.cwd (only on the device, decides which folders are collected)",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatLine {
    v: Option<serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatSessionRoot {
    session_id: Option<String>,
    input_state: Option<InputState>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InputState {
    selected_model: Option<SelectedModel>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SelectedModel {
    metadata: Option<SelectedModelMeta>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SelectedModelMeta {
    auth: Option<SelectedAuth>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SelectedAuth {
    account_label: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestItem {
    request_id: Option<String>,
    response_id: Option<String>,
    timestamp: Option<i64>,
    response_timestamp: Option<i64>,
    model_id: Option<String>,
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    result: Option<RequestResult>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestResult {
    metadata: Option<ResultMetadata>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResultMetadata {
    resolved_model: Option<String>,
    prompt_tokens: Option<u64>,
    output_tokens: Option<u64>,
    #[serde(default)]
    tool_call_rounds: Vec<ToolCallRound>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToolCallRound {
    thinking: Option<ThinkingTokens>,
}

#[derive(Deserialize)]
struct ThinkingTokens {
    tokens: Option<u64>,
}

fn opt_count(v: Option<u64>) -> Count {
    v.and_then(Count::new).unwrap_or(Count::UNKNOWN)
}

/// Parses a VS Code `chatSessions/*.jsonl` file into usage observations.
pub fn parse_chat_jsonl(content: &str) -> Vec<UsageObservation> {
    let mut session_id: Option<String> = None;
    let mut account_label: Option<String> = None;
    let mut out = Vec::new();

    for line in content.lines() {
        let Ok(parsed) = serde_json::from_str::<ChatLine>(line) else {
            continue;
        };
        let Some(v) = parsed.v else { continue };
        if let Ok(root) = serde_json::from_value::<ChatSessionRoot>(v.clone()) {
            if session_id.is_none() {
                session_id = root.session_id;
            }
            if account_label.is_none() {
                account_label = root
                    .input_state
                    .and_then(|s| s.selected_model)
                    .and_then(|m| m.metadata)
                    .and_then(|m| m.auth)
                    .and_then(|a| a.account_label);
            }
        }
        if let Ok(items) = serde_json::from_value::<Vec<RequestItem>>(v.clone()) {
            for item in items {
                if let Some(obs) = build_obs(session_id.as_deref(), account_label.as_deref(), item)
                {
                    out.push(obs);
                }
            }
        } else if let Ok(item) = serde_json::from_value::<RequestItem>(v)
            && let Some(obs) = build_obs(session_id.as_deref(), account_label.as_deref(), item)
        {
            out.push(obs);
        }
    }
    out
}

fn build_obs(
    session_id: Option<&str>,
    account_label: Option<&str>,
    item: RequestItem,
) -> Option<UsageObservation> {
    let sid = session_id?;
    let ext_session = ExternalId::new(sid)?;
    let event_id = item.response_id.as_deref().or(item.request_id.as_deref())?;
    let ext_event = ExternalId::new(event_id)?;
    let ts_ms = item.response_timestamp.or(item.timestamp)?;
    let occurred_at = Iso::from_millis(ts_ms)?;
    let meta = item.result.and_then(|r| r.metadata);
    let model_str = meta
        .as_ref()
        .and_then(|m| m.resolved_model.as_deref())
        .or(item.model_id.as_deref())?;
    let model = Model::new(model_str)?;
    let input = meta
        .as_ref()
        .and_then(|m| m.prompt_tokens)
        .or(item.prompt_tokens);
    let output = meta
        .as_ref()
        .and_then(|m| m.output_tokens)
        .or(item.completion_tokens);
    if input.unwrap_or(0) == 0 && output.unwrap_or(0) == 0 {
        return None;
    }
    let thinking: u64 = meta
        .as_ref()
        .map(|m| {
            m.tool_call_rounds
                .iter()
                .filter_map(|r| r.thinking.as_ref().and_then(|t| t.tokens))
                .sum()
        })
        .unwrap_or(0);
    let counters = UsageCounters {
        input_tokens: opt_count(input),
        output_tokens: opt_count(output),
        cache_read_tokens: Count::UNKNOWN,
        cache_write_tokens: Count::UNKNOWN,
        reasoning_tokens: opt_count((thinking > 0).then_some(thinking)),
        cache_write_1h_tokens: None,
        web_search_requests: None,
    };
    let payer_account_ref = account_label.and_then(AccountRef::new);
    let payer_evidence = payer_account_ref
        .as_ref()
        .map(|_| PayerEvidence::LocalAccount);
    Some(UsageObservation {
        source: Source::Copilot,
        external_session_id: ext_session,
        external_event_id: ext_event,
        occurred_at,
        model,
        agent_role: AgentRole::Main,
        counters,
        origin: CounterOrigin::ReportedDelta,
        parser_version: ParserVersion::new(PARSER)?,
        source_version: None,
        payer_account_ref,
        payer_evidence,
        billing_mode: None,
        speed: None,
        inference_region: None,
        repository: None,
        branch: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vscode_chat_jsonl_request() {
        let jsonl = concat!(
            r#"{"kind":0,"v":{"sessionId":"sess-1","inputState":{"selectedModel":{"metadata":{"auth":{"accountLabel":"octocat"}}}}}}"#,
            "\n",
            r#"{"kind":2,"v":[{"requestId":"req-1","responseId":"resp-1","timestamp":1765879200000,"modelId":"gpt-4o","promptTokens":100,"completionTokens":50}]}"#
        );
        let obs = parse_chat_jsonl(jsonl);
        assert_eq!(obs.len(), 1);
        assert_eq!(obs[0].source, Source::Copilot);
        assert_eq!(obs[0].external_session_id.as_str(), "sess-1");
        assert_eq!(obs[0].external_event_id.as_str(), "resp-1");
        assert_eq!(obs[0].model.as_str(), "gpt-4o");
        assert_eq!(obs[0].counters.input_tokens.get(), Some(100));
        assert_eq!(obs[0].counters.output_tokens.get(), Some(50));
        assert_eq!(
            obs[0].payer_account_ref.as_ref().map(|a| a.as_str()),
            Some("octocat")
        );
    }
}
