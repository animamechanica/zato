//! Direct Chat Completions. Routing sees parameter names and scalar constraints,
//! never the tool schemas, arguments, user identifiers or conversation bodies.
use crate::http::{Fault, INVALID, present};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};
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
pub struct Chat<'a> {
    pub model: String,
    #[serde(borrow)]
    messages: Vec<Message<'a>>,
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

// Keep only a single JSON string token verbatim. The surrounding message,
// tool calls, media arrays and provider controls still take the typed path.
#[derive(Serialize, Default)]
#[serde(untagged)]
enum Content<'a> {
    #[default]
    Null,
    Text(&'a RawValue),
    Parts(Vec<Value>),
}

impl<'de: 'a, 'a> Deserialize<'de> for Content<'a> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let token = <&RawValue>::deserialize(d)?;
        match token.get().as_bytes().first() {
            Some(b'"') => Ok(Self::Text(token)),
            Some(b'n') if token.get() == "null" => Ok(Self::Null),
            Some(b'[') => serde_json::from_str(token.get())
                .map(Self::Parts)
                .map_err(D::Error::custom),
            _ => Err(D::Error::custom("expected text or parts")),
        }
    }
}

fn text_chars(token: &RawValue) -> Result<usize, Fault> {
    let json = token.get();
    let text = &json[1..json.len() - 1];
    let mut chars = text.chars().count();
    if !text.as_bytes().contains(&b'\\') {
        return Ok(chars);
    }
    // RawValue checks escape syntax but not UTF-16 surrogate pairs.
    // Count each two-byte escape once. Delegate Unicode to the strict decoder.
    let mut bytes = text.bytes();
    while bytes.any(|b| b == b'\\') {
        if bytes.next() == Some(b'u') {
            return serde_json::from_str::<String>(json)
                .map(|s| s.chars().count())
                .map_err(|_| INVALID);
        }
        chars -= 1;
    }
    Ok(chars)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Message<'a> {
    role: String,
    #[serde(default, borrow)]
    content: Content<'a>,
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

impl Message<'_> {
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
            Content::Null if self.tool_calls.is_some() || self.refusal.is_some() => Ok(0),
            Content::Text(s) => text_chars(s),
            Content::Parts(parts) if !parts.is_empty() => {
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
    match name {
        "max_tokens" | "max_completion_tokens" => crate::http::token_value(value),
        "temperature" | "top_p" | "frequency_penalty" | "presence_penalty" => value.is_number(),
        "seed" => value.is_i64() || value.is_u64(),
        "stop" => {
            value.is_string()
                || value
                    .as_array()
                    .is_some_and(|a| a.iter().all(Value::is_string))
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

impl Chat<'_> {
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
        if let Some(limit) = crate::http::apply_output_policy(q, cap)? {
            self.options.insert("max_tokens".into(), json!(limit));
        }
        q.parameters.extend(q.values.keys().cloned());
        Ok((system, other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_relay_matches_decoded_unicode_and_escapes() {
        for s in [
            "",
            "ёж😄",
            "\"a\nb\tc\"",
            "\\\"",
            "\\\\\n",
            "\\u1234",
            "\0\u{1f}",
            "x\\/",
        ] {
            let raw = serde_json::to_string(s).unwrap();
            let Content::Text(t) = serde_json::from_str::<Content>(&raw).unwrap() else {
                panic!("expected text")
            };
            assert_eq!(text_chars(t).unwrap(), s.chars().count());
            assert_eq!(serde_json::to_string(&t).unwrap(), raw);
        }
        let raw = r#""\u00e9\/\ud834\udd1e""#;
        let Content::Text(t) = serde_json::from_str::<Content>(raw).unwrap() else {
            panic!("expected text")
        };
        assert_eq!(text_chars(t).unwrap(), 3);
        assert!(serde_json::from_str::<Content>(r#""a\z""#).is_err());
        let Content::Text(t) = serde_json::from_str::<Content>(r#""\ud800""#).unwrap() else {
            panic!("expected text")
        };
        assert!(text_chars(t).is_err());
    }
}
