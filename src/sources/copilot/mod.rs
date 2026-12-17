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

fn extract_header(
    obj: &serde_json::Map<String, serde_json::Value>,
    session_id: &mut Option<String>,
    account_label: &mut Option<String>,
) {
    if session_id.is_none()
        && let Some(sid) = obj.get("sessionId").and_then(|v| v.as_str())
    {
        *session_id = Some(sid.to_owned());
    }
    if account_label.is_none()
        && let Some(lbl) = obj
            .get("inputState")
            .and_then(|v| v.get("selectedModel"))
            .and_then(|v| v.get("metadata"))
            .and_then(|v| v.get("auth"))
            .and_then(|v| v.get("accountLabel"))
            .and_then(|v| v.as_str())
    {
        *account_label = Some(lbl.to_owned());
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestItem {
    request_id: Option<String>,
    response_id: Option<String>,
    timestamp: Option<serde_json::Value>,
    response_timestamp: Option<serde_json::Value>,
    model_id: Option<String>,
    prompt_tokens: Option<serde_json::Value>,
    completion_tokens: Option<serde_json::Value>,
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
    prompt_tokens: Option<serde_json::Value>,
    output_tokens: Option<serde_json::Value>,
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
    tokens: Option<serde_json::Value>,
}

fn strict_opt_count(v: Option<&serde_json::Value>) -> Option<Count> {
    match v {
        None | Some(serde_json::Value::Null) => Some(Count::UNKNOWN),
        Some(serde_json::Value::Number(n)) => n.as_u64().and_then(Count::new),
        _ => None,
    }
}

fn strict_thinking_sum(rounds: &[ToolCallRound]) -> Option<Count> {
    let mut sum: u64 = 0;
    for r in rounds {
        let Some(t) = r.thinking.as_ref().and_then(|t| t.tokens.as_ref()) else {
            continue;
        };
        if let Some(n) = strict_opt_count(Some(t))?.get() {
            sum = sum.checked_add(n)?;
        }
    }
    if sum == 0 {
        Some(Count::UNKNOWN)
    } else {
        Count::new(sum)
    }
}

/// Stateful streaming parser for a VS Code `chatSessions/*.jsonl` transcript.
pub struct ChatParser {
    session_id: Option<String>,
    account_label: Option<String>,
    settled: bool,
}

impl ChatParser {
    pub fn with_header(
        settled: bool,
        session_id: Option<String>,
        account_label: Option<String>,
    ) -> Self {
        Self {
            session_id,
            account_label,
            settled,
        }
    }

    pub fn header(&self) -> (Option<String>, Option<String>) {
        (self.session_id.clone(), self.account_label.clone())
    }

    pub fn push_line(&mut self, line: &str, out: &mut Vec<UsageObservation>) {
        let Ok(parsed) = serde_json::from_str::<ChatLine>(line) else {
            return;
        };
        let Some(v) = parsed.v else { return };
        match v {
            serde_json::Value::Array(items) => self.push_items(items, out),
            serde_json::Value::Object(mut obj) => {
                extract_header(&obj, &mut self.session_id, &mut self.account_label);
                if let Some(serde_json::Value::Array(reqs)) = obj.remove("requests") {
                    self.push_items(reqs, out);
                }
                if obj.contains_key("requestId") || obj.contains_key("responseId") {
                    self.push_one(serde_json::Value::Object(obj), out);
                }
            }
            _ => {}
        }
    }

    fn push_items(&self, items: Vec<serde_json::Value>, out: &mut Vec<UsageObservation>) {
        for item_val in items {
            self.push_one(item_val, out);
        }
    }

    fn push_one(&self, val: serde_json::Value, out: &mut Vec<UsageObservation>) {
        let Ok(item) = serde_json::from_value::<RequestItem>(val) else {
            return;
        };
        if let Some(obs) = build_obs(
            self.session_id.as_deref(),
            self.account_label.as_deref(),
            item,
            self.settled,
        ) {
            out.push(obs);
        }
    }
}

/// Parses a VS Code `chatSessions/*.jsonl` file into usage observations.
pub fn parse_chat_jsonl(content: &str) -> Vec<UsageObservation> {
    let mut parser = ChatParser::with_header(true, None, None);
    let mut out = Vec::new();
    for line in content.lines() {
        parser.push_line(line, &mut out);
    }
    out
}

fn build_obs(
    session_id: Option<&str>,
    account_label: Option<&str>,
    item: RequestItem,
    settled: bool,
) -> Option<UsageObservation> {
    let sid = session_id?;
    let ext_session = ExternalId::new(sid)?;
    if !settled && item.response_id.is_none() {
        return None;
    }
    let event_id = item.response_id.as_deref().or(item.request_id.as_deref())?;
    let ext_event = ExternalId::new(event_id)?;
    let ts_ms = item
        .response_timestamp
        .as_ref()
        .or(item.timestamp.as_ref())
        .and_then(|v| v.as_i64())?;
    let occurred_at = Iso::from_millis(ts_ms)?;
    let meta = item.result.and_then(|r| r.metadata);
    let raw_model = meta
        .as_ref()
        .and_then(|m| m.resolved_model.as_deref())
        .or(item.model_id.as_deref())?;
    let model = Model::new(raw_model.strip_prefix("copilot/").unwrap_or(raw_model))?;
    let input = strict_opt_count(
        meta.as_ref()
            .and_then(|m| m.prompt_tokens.as_ref())
            .or(item.prompt_tokens.as_ref()),
    )?;
    let output = strict_opt_count(
        meta.as_ref()
            .and_then(|m| m.output_tokens.as_ref())
            .or(item.completion_tokens.as_ref()),
    )?;
    if input.get().unwrap_or(0) == 0 && output.get().unwrap_or(0) == 0 {
        return None;
    }
    let reasoning = match meta.as_ref() {
        Some(m) => strict_thinking_sum(&m.tool_call_rounds)?,
        None => Count::UNKNOWN,
    };
    let counters = UsageCounters {
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: Count::UNKNOWN,
        cache_write_tokens: Count::UNKNOWN,
        reasoning_tokens: reasoning,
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
