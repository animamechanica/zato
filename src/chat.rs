//! Direct Chat Completions. Routing sees parameter names and scalar constraints,
//! never the tool schemas, arguments, user identifiers or conversation bodies.
use crate::http::{Fault, INVALID, capped, present};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use zato::selection::{Controls, Request};
pub mod media;

pub const MAX_BYTES: usize = 8 * 1024 * 1024;

// Parameters permitted on an extended route. Individual backends may implement
// a subset. Existing offers and imported peer contracts stay opt-in.
const PARAMETERS: &[&str] = &[
    "messages",
    "max_tokens",
    "max_completion_tokens",
    "temperature",
    "top_p",
    "frequency_penalty",
    "presence_penalty",
    "seed",
    "stop",
    "user",
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "reasoning_effort",
    "response_format",
    "modalities",
];

/// The model on the wire can differ from both the public alias and a peer's route.
pub fn validate_chat_completion(body: &Value, expected: &str) -> Result<(), &'static str> {
    if body["model"] != expected {
        return Err("model_mismatch");
    }
    if body["object"] != "chat.completion"
        || !body["choices"][0]["message"].is_object()
        || !body["error"].is_null()
    {
        return Err("invalid_response");
    }
    Ok(())
}

pub fn parameters(stream: bool) -> Vec<&'static str> {
    let mut names = PARAMETERS.to_vec();
    if stream {
        names.extend(["stream", "stream_options"]);
    }
    names
}

#[derive(Deserialize, Serialize)]
pub struct Chat {
    pub model: String,
    messages: Vec<Message>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub stream: Option<bool>,
    #[serde(default, skip_serializing)]
    provider: Controls,
    #[serde(flatten)]
    options: BTreeMap<String, Value>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Message {
    role: String,
    #[serde(default)]
    content: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<Call>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refusal: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Call {
    id: String,
    r#type: String,
    function: Function,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Function {
    name: String,
    arguments: String,
}

impl Message {
    fn check(&self, q: &mut Request) -> Result<usize, Fault> {
        let assistant = self.role == "assistant";
        let tool = self.role == "tool";
        if !(assistant || tool || matches!(self.role.as_str(), "system" | "developer" | "user"))
            || self.tool_call_id.is_some() != tool
            || self.tool_call_id.as_ref().is_some_and(String::is_empty)
            || !assistant
                && (self.tool_calls.is_some()
                    || self.reasoning_content.is_some()
                    || self.reasoning.is_some()
                    || self.refusal.is_some())
        {
            return Err(INVALID);
        }
        if tool || self.tool_calls.is_some() {
            q.parameters.insert("tools".into());
        }
        if let Some(calls) = &self.tool_calls
            && (calls.is_empty()
                || calls.iter().any(|c| {
                    c.r#type != "function" || c.id.is_empty() || c.function.name.is_empty()
                }))
        {
            return Err(INVALID);
        }
        match &self.content {
            Value::Null if self.tool_calls.is_some() || self.refusal.is_some() => Ok(0),
            Value::String(s) => Ok(s.chars().count()),
            Value::Array(parts) if !parts.is_empty() => {
                let mut n = 0;
                for part in parts {
                    n += media::part(part, self.role == "user", q)?;
                }
                Ok(n)
            }
            _ => Err(INVALID),
        }
    }
}

fn function(v: &Value) -> bool {
    v["type"] == "function"
        && v["function"]["name"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
}

fn valid(name: &str, value: &Value, stream: bool) -> bool {
    let range = |min, max| value.as_f64().is_some_and(|n| (min..=max).contains(&n));
    match name {
        "max_tokens" | "max_completion_tokens" => value
            .as_u64()
            .is_some_and(|n| (1..=u32::MAX as u64).contains(&n)),
        "temperature" => range(0., 2.),
        "top_p" => range(0., 1.),
        "frequency_penalty" | "presence_penalty" => range(-2., 2.),
        "seed" => value.is_i64(),
        "stop" => {
            value.is_string()
                || value
                    .as_array()
                    .is_some_and(|a| (1..=4).contains(&a.len()) && a.iter().all(Value::is_string))
        }
        "user" | "reasoning_effort" => value.as_str().is_some_and(|s| !s.is_empty()),
        "parallel_tool_calls" => value.is_boolean(),
        "tools" => value.as_array().is_some_and(|a| {
            a.iter().all(|v| {
                let f = &v["function"];
                function(v)
                    && f.get("parameters").is_none_or(Value::is_object)
                    && f.get("strict").is_none_or(Value::is_boolean)
                    && f.get("description").is_none_or(Value::is_string)
            })
        }),
        "tool_choice" => {
            matches!(value.as_str(), Some("auto" | "none" | "required")) || function(value)
        }
        "response_format" => match value["type"].as_str() {
            Some("text" | "json_object") => true,
            Some("json_schema") => {
                value["json_schema"]["name"].is_string()
                    && value["json_schema"]["schema"].is_object()
            }
            _ => false,
        },
        "stream_options" => {
            stream
                && value
                    .as_object()
                    .is_some_and(|o| o.len() == 1 && value["include_usage"].is_boolean())
        }
        _ => false,
    }
}

impl Chat {
    pub fn validate(&mut self, q: &mut Request, cap: Option<u32>) -> Result<(usize, usize), Fault> {
        if self.model.is_empty() || self.model.len() > 256 || self.messages.is_empty() {
            return Err(INVALID);
        }
        q.model.clone_from(&self.model);
        q.controls = std::mem::take(&mut self.provider);
        q.parameters.insert("messages".into());
        let (mut system, mut other) = (0, 0);
        for m in &self.messages {
            let n = m.check(q)?;
            if matches!(m.role.as_str(), "system" | "developer") {
                system += n;
            } else {
                other += n;
            }
        }
        if let Some(stream) = self.stream {
            q.values.insert("stream".into(), json!(stream));
            if stream {
                q.features.insert("sse".into());
            }
        }
        media::output(self.options.get("modalities"), self.options.get("audio"), q)?;
        for (name, value) in &self.options {
            if matches!(name.as_str(), "modalities" | "audio") {
                q.parameters.insert(name.clone());
                continue;
            }
            if !valid(name, value, self.stream == Some(true)) {
                return Err(INVALID);
            }
            q.parameters.insert(name.clone());
            if !matches!(name.as_str(), "user" | "stop") && !value.is_object() && !value.is_array()
            {
                q.values.insert(name.clone(), value.clone());
            }
        }
        apply_limit(q, cap)?;
        if !self.options.contains_key("max_completion_tokens")
            && let Some(n) = q.values.get("max_tokens")
        {
            self.options.insert("max_tokens".into(), n.clone());
        }
        q.parameters.extend(q.values.keys().cloned());
        Ok((system, other))
    }
}

// Both spellings consume one budget. Require the modern spelling to be
// advertised too, but enforce the original domain in both previews and calls.
pub fn apply_limit(q: &mut Request, cap: Option<u32>) -> Result<(), Fault> {
    let old = q.values.get("max_tokens");
    let new = q.values.get("max_completion_tokens");
    if old.is_some() && new.is_some() {
        return Err(INVALID);
    }
    let mut limit = old
        .or(new)
        .map(|v| {
            v.as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n > 0)
                .ok_or(INVALID)
        })
        .transpose()?;
    capped(&mut limit, cap)?;
    if let Some(n) = limit {
        q.values.insert("max_tokens".into(), json!(n));
        q.parameters.insert("max_tokens".into());
    }
    Ok(())
}
