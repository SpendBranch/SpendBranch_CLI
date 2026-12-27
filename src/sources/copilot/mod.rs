//! `copilot/v2`: VS Code Copilot Chat (`chatSessions/*.jsonl`) metadata to usage observations.
//! Pure and deterministic.
use std::borrow::Cow;

use crate::contract::{
    AccountRef, AgentRole, Count, CounterOrigin, ExternalId, Iso, Model, ParserVersion,
    PayerEvidence, Source, UsageCounters, UsageObservation,
};
use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, value::RawValue};

pub const PARSER: &str = "copilot/v2";

pub const FIELDS: [&str; 14] = [
    "sessionId",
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
];

/// One line of the log a chat is kept as: the chat as it is (`k` missing), or a change to what
/// `k` names.
#[derive(Deserialize)]
struct ChatLine<'a> {
    #[serde(default)]
    kind: u8,
    k: Option<Vec<Value>>,
    /// Not taken in yet: it can be megabytes of text.
    #[serde(borrow)]
    v: Option<&'a RawValue>,
    /// Where the new elements go: the ones from there on are gone.
    i: Option<usize>,
}

const SET: u8 = 1;

/// The parts of a request that are read; everything else in it is never kept.
const REQUEST_KEYS: [&str; 8] = [
    "requestId",
    "responseId",
    "timestamp",
    "responseTimestamp",
    "modelId",
    "promptTokens",
    "completionTokens",
    "result",
];

/// Every name on the way to a field that is read.
const KEPT_KEYS: [&str; 20] = [
    "sessionId",
    "requests",
    "requestId",
    "responseId",
    "timestamp",
    "responseTimestamp",
    "modelId",
    "promptTokens",
    "completionTokens",
    "result",
    "metadata",
    "resolvedModel",
    "outputTokens",
    "toolCallRounds",
    "thinking",
    "tokens",
    "inputState",
    "selectedModel",
    "auth",
    "accountLabel",
];

/// A value without what is not read: the texts of a chat are passed over, never kept.
struct Kept(Value);

impl<'de> Deserialize<'de> for Kept {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        from.deserialize_any(KeptVisitor)
    }
}

struct KeptVisitor;

impl<'de> Visitor<'de> for KeptVisitor {
    type Value = Kept;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_unit<E>(self) -> Result<Kept, E> {
        Ok(Kept(Value::Null))
    }

    fn visit_bool<E>(self, value: bool) -> Result<Kept, E> {
        Ok(Kept(value.into()))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Kept, E> {
        Ok(Kept(value.into()))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Kept, E> {
        Ok(Kept(value.into()))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Kept, E> {
        Ok(Kept(value.into()))
    }

    fn visit_str<E>(self, value: &str) -> Result<Kept, E> {
        Ok(Kept(value.into()))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Kept, A::Error> {
        let mut kept = Vec::new();
        while let Some(Kept(value)) = list.next_element()? {
            kept.push(value);
        }
        Ok(Kept(Value::Array(kept)))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Kept, A::Error> {
        let mut kept = serde_json::Map::new();
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            if KEPT_KEYS.contains(&&*key) {
                kept.insert(key.into_owned(), map.next_value::<Kept>()?.0);
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(Kept(Value::Object(kept)))
    }
}

/// A count as the file tells it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Tokens {
    #[default]
    Missing,
    Is(u64),
    /// Not a count, or one no response can have.
    Wrong,
}

impl Tokens {
    fn of(value: &Value) -> Self {
        match value {
            Value::Null => Self::Missing,
            Value::Number(n) => n
                .as_u64()
                .filter(|n| Count::new(*n).is_some())
                .map_or(Self::Wrong, Self::Is),
            _ => Self::Wrong,
        }
    }

    fn count(self) -> Option<Count> {
        match self {
            Self::Missing => Some(Count::UNKNOWN),
            Self::Is(n) => Count::new(n),
            Self::Wrong => None,
        }
    }

    fn or(self, other: Self) -> Self {
        if self == Self::Missing { other } else { self }
    }
}

/// What is known of one request so far.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Request {
    id: Option<String>,
    response: Option<String>,
    asked_at: Option<i64>,
    answered_at: Option<i64>,
    model: Option<String>,
    resolved_model: Option<String>,
    /// As the result says, and as the request itself says: the result comes first.
    input: [Tokens; 2],
    output: [Tokens; 2],
    thinking: Tokens,
    /// Already an observation: only its place in the list still matters.
    sent: bool,
}

impl Request {
    fn of(value: &Value) -> Self {
        let mut request = Self::default();
        request.learn(value);
        request
    }

    /// Takes in the fields of `value` that are there.
    fn learn(&mut self, value: &Value) {
        if self.sent {
            return;
        }
        let text = |v: &Value| v.as_str().map(str::to_owned);
        let set = |slot: &mut Option<String>, v: &Value| {
            if let Some(text) = text(v) {
                *slot = Some(text);
            }
        };
        set(&mut self.id, &value["requestId"]);
        set(&mut self.response, &value["responseId"]);
        set(&mut self.model, &value["modelId"]);
        self.asked_at = value["timestamp"].as_i64().or(self.asked_at);
        self.answered_at = value["responseTimestamp"].as_i64().or(self.answered_at);
        let meta = &value["result"]["metadata"];
        set(&mut self.resolved_model, &meta["resolvedModel"]);
        for (slots, inner, outer) in [
            (&mut self.input, "promptTokens", "promptTokens"),
            (&mut self.output, "outputTokens", "completionTokens"),
        ] {
            slots[0] = Tokens::of(&meta[inner]).or(slots[0]);
            slots[1] = Tokens::of(&value[outer]).or(slots[1]);
        }
        if let Some(rounds) = meta["toolCallRounds"].as_array() {
            self.thinking = thinking(rounds);
        }
    }
}

fn thinking(rounds: &[Value]) -> Tokens {
    let mut sum = 0u64;
    for round in rounds {
        match Tokens::of(&round["thinking"]["tokens"]) {
            Tokens::Missing => {}
            Tokens::Is(n) => sum = sum.saturating_add(n),
            Tokens::Wrong => return Tokens::Wrong,
        }
    }
    match sum {
        0 => Tokens::Missing,
        n => Tokens::of(&n.into()),
    }
}

/// `value` as it lies under `path`: `["a", "b"]` and `1` make `{"a": {"b": 1}}`. `None` for a
/// path into a list.
fn nested(path: &[Value], value: Value) -> Option<Value> {
    path.iter().rev().try_fold(value, |inside, key| {
        let mut outer = serde_json::Map::new();
        outer.insert(key.as_str()?.to_owned(), inside);
        Some(Value::Object(outer))
    })
}

/// A VS Code chat (`chatSessions/*.jsonl`) as far as it was read: metadata only, so it can be
/// kept until the next read, which goes on from there.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Chat {
    session_id: Option<String>,
    account_label: Option<String>,
    requests: Vec<Request>,
    /// A change was not read: which request the later ones are of cannot be told any more.
    #[serde(default)]
    lost: bool,
}

impl Chat {
    /// A line could not be read. What was known stays, and the lines after it are not used.
    pub fn lose_track(&mut self) {
        self.lost = true;
    }

    pub fn is_lost(&self) -> bool {
        self.lost
    }

    pub fn push_line(&mut self, line: &str) {
        if self.lost {
            return;
        }
        let Ok(ChatLine { kind, k, v, i }) = serde_json::from_str::<ChatLine>(line) else {
            return;
        };
        let path = k.unwrap_or_default();
        let read = |key: &Value| key.as_str().is_none_or(|key| KEPT_KEYS.contains(&key));
        if !path.iter().all(read) {
            return;
        }
        let v = match v {
            Some(v) => match serde_json::from_str::<Kept>(v.get()) {
                Ok(Kept(v)) => v,
                Err(_) => return,
            },
            // A list that was only cut: the change says where, and adds nothing.
            None if i.is_some() => Value::Null,
            None => return,
        };
        match (path.first().and_then(Value::as_str), path.get(1)) {
            (None, _) if path.is_empty() => match v {
                Value::Array(_) => self.add(&v, None),
                _ => {
                    self.header(&v);
                    self.add(&v["requests"], None);
                    if REQUEST_KEYS[..2].iter().any(|key| v.get(key).is_some()) {
                        self.requests.push(Request::of(&v));
                    }
                }
            },
            (Some("requests"), None) => self.add(&v, if kind == SET { Some(0) } else { i }),
            (Some("requests"), Some(at)) => {
                let request = at
                    .as_u64()
                    .and_then(|at| self.requests.get_mut(usize::try_from(at).ok()?));
                let known = path
                    .get(2)
                    .is_none_or(|key| key.as_str().is_some_and(|key| REQUEST_KEYS.contains(&key)));
                if let Some(request) = request.filter(|_| known)
                    && let Some(change) = nested(&path[2..], v)
                {
                    request.learn(&change);
                }
            }
            (Some("sessionId" | "inputState"), _) => {
                if let Some(change) = nested(&path, v) {
                    self.header(&change);
                }
            }
            _ => {}
        }
    }

    fn header(&mut self, chat: &Value) {
        let text = |v: &Value| v.as_str().map(str::to_owned);
        if self.session_id.is_none() {
            self.session_id = text(&chat["sessionId"]);
        }
        if self.account_label.is_none() {
            let auth = &chat["inputState"]["selectedModel"]["metadata"]["auth"];
            self.account_label = text(&auth["accountLabel"]);
        }
    }

    /// New requests, after dropping the ones from `from` on.
    fn add(&mut self, new: &Value, from: Option<usize>) {
        if let Some(from) = from {
            self.requests.truncate(from);
        }
        if let Some(new) = new.as_array() {
            self.requests.extend(new.iter().map(Request::of));
        }
    }

    /// The requests that became observations since the last time this was asked. Only for a file
    /// that is not being written any more: an answer still coming has smaller counters.
    pub fn take_new(&mut self) -> Vec<UsageObservation> {
        let mut out = Vec::new();
        let (session, account) = (self.session_id.as_deref(), self.account_label.as_deref());
        for request in self.requests.iter_mut().filter(|r| !r.sent) {
            if let Some(observation) = build_obs(session, account, request) {
                out.push(observation);
                *request = Request {
                    sent: true,
                    ..Request::default()
                };
            }
        }
        out
    }
}

/// Parses a VS Code `chatSessions/*.jsonl` file into usage observations.
pub fn parse_chat_jsonl(content: &str) -> Vec<UsageObservation> {
    let mut chat = Chat::default();
    for line in content.lines() {
        chat.push_line(line);
    }
    chat.take_new()
}

fn build_obs(
    session_id: Option<&str>,
    account_label: Option<&str>,
    request: &Request,
) -> Option<UsageObservation> {
    let event_id = request.response.as_deref().or(request.id.as_deref())?;
    let raw_model = request.resolved_model.as_deref();
    let raw_model = raw_model.or(request.model.as_deref())?;
    let input = request.input[0].or(request.input[1]).count()?;
    let output = request.output[0].or(request.output[1]).count()?;
    if input.get().unwrap_or(0) == 0 && output.get().unwrap_or(0) == 0 {
        return None;
    }
    let payer_account_ref = account_label.and_then(AccountRef::new);
    let payer_evidence = payer_account_ref
        .as_ref()
        .map(|_| PayerEvidence::LocalAccount);
    Some(UsageObservation {
        source: Source::Copilot,
        external_session_id: ExternalId::new(session_id?)?,
        external_event_id: ExternalId::new(event_id)?,
        occurred_at: Iso::from_millis(request.answered_at.or(request.asked_at)?)?,
        model: Model::new(raw_model.strip_prefix("copilot/").unwrap_or(raw_model))?,
        agent_role: AgentRole::Main,
        counters: UsageCounters {
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: Count::UNKNOWN,
            cache_write_tokens: Count::UNKNOWN,
            reasoning_tokens: request.thinking.count()?,
            cache_write_1h_tokens: None,
            web_search_requests: None,
        },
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
    fn every_name_of_an_authorized_field_is_kept_when_a_line_is_read() {
        let of_the_chat = FIELDS.iter().filter(|field| !field.starts_with("local:"));
        for name in of_the_chat.flat_map(|field| field.split('.')) {
            let name = name.trim_end_matches("[]");
            assert!(KEPT_KEYS.contains(&name), "{name}");
        }
    }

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
