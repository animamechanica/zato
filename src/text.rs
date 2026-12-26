//! Bounded OpenAI text profiles. No server-owned state or cross-API translation.
use crate::{
    dispatch::Payload,
    http::{Fault, INVALID, Message, present, read_json},
};
use axum::extract::Request;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zato::{
    registry::{EMBED, Model, Offer},
    selection::{self, Controls},
};

const MAX_JSON: usize = 1024 * 1024;
const MAX_BATCH: usize = 32;

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Input<T> {
    Text(String),
    Items(Vec<T>),
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Embeddings {
    pub model: String,
    input: Input<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    encoding_format: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    dimensions: Option<u32>,
    #[serde(default, skip_serializing)]
    provider: Controls,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Responses {
    pub model: String,
    input: Input<Message>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    instructions: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    max_output_tokens: Option<Value>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub stream: Option<bool>,
    #[serde(default)]
    store: bool,
    #[serde(default, skip_serializing)]
    provider: Controls,
    // These are rejected even when explicitly null or empty.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing,
        alias = "conversation",
        alias = "background"
    )]
    previous_response_id: Option<serde::de::IgnoredAny>,
}

impl Responses {
    pub fn context_counts(&self) -> (usize, usize) {
        let (system, messages) = match &self.input {
            Input::Items(ms) => crate::http::context_counts(ms),
            Input::Text(t) => (0, t.chars().count()),
        };
        (
            system + self.instructions.as_ref().map_or(0, |t| t.chars().count()),
            messages,
        )
    }
}

pub async fn parse(
    req: Request,
    q: &mut selection::Request,
    cap: Option<u32>,
) -> Result<Payload<'static>, Fault> {
    q.parameters.insert("input".into());
    let payload = if q.operation == EMBED {
        let (mut e, n) = read_json::<Embeddings>(req, MAX_JSON).await?;
        let valid = match &e.input {
            Input::Text(text) => !text.is_empty(),
            Input::Items(batch) => {
                (1..=MAX_BATCH).contains(&batch.len()) && batch.iter().all(|s| !s.is_empty())
            }
        };
        let format = e.encoding_format.as_deref().unwrap_or("float");
        if !valid || !matches!(format, "float" | "base64") || e.dimensions == Some(0) {
            return Err(INVALID);
        }
        q.input_bytes = n as i64;
        q.model.clone_from(&e.model);
        q.controls = std::mem::take(&mut e.provider);
        q.features.insert(format.into());
        if e.encoding_format.is_some() {
            q.values.insert("encoding_format".into(), json!(format));
        }
        if let Some(width) = e.dimensions {
            q.values.insert("dimensions".into(), json!(width));
        }
        Payload::Embeddings(e)
    } else {
        let (mut r, n) = read_json::<Responses>(req, MAX_JSON).await?;
        if r.store || r.previous_response_id.is_some() {
            return Err(Fault(400, "stateless_only"));
        }
        let valid = match &r.input {
            Input::Text(text) => !text.is_empty(),
            Input::Items(messages) => {
                !messages.is_empty() && messages.iter().all(Message::valid_role)
            }
        };
        if !valid
            || r.max_output_tokens
                .as_ref()
                .is_some_and(|value| !crate::http::token_value(value))
        {
            return Err(INVALID);
        }
        q.input_bytes = n as i64;
        q.model.clone_from(&r.model);
        q.controls = std::mem::take(&mut r.provider);
        // Missing store is never forwarded as an upstream default.
        q.values.insert("store".into(), json!(false));
        if r.instructions.is_some() {
            q.parameters.insert("instructions".into());
        }
        if let Some(max) = &r.max_output_tokens {
            q.values.insert("max_output_tokens".into(), max.clone());
        }
        if let Some(limit) = crate::http::apply_output_policy(q, cap)? {
            r.max_output_tokens = Some(limit.into());
        }
        if let Some(stream) = r.stream {
            q.values.insert("stream".into(), json!(stream));
            if stream {
                q.features.insert("sse".into());
            }
        }
        Payload::Responses(r)
    };
    if q.model.is_empty() || q.model.len() > 256 {
        return Err(INVALID);
    }
    q.parameters.extend(q.values.keys().cloned());
    Ok(payload)
}

impl Embeddings {
    pub fn bind(&mut self, offer: &zato::registry::Offer) -> Result<(), Fault> {
        self.model.clone_from(&offer.upstream_model);
        // Some fixed-width APIs reject even their own native width as an input.
        // Selection checked the constraint. Independently enforce it here and
        // still validate every returned vector against the exact width.
        if offer.features.iter().any(|f| f == "fixed_dimensions") {
            if self
                .dimensions
                .is_some_and(|n| Some(n as usize) != offer.dimensions())
            {
                return Err(INVALID);
            }
            self.dimensions = None;
        }
        Ok(())
    }

    pub fn valid_output(&self, body: &Value, width: usize) -> bool {
        let count = match &self.input {
            Input::Text(_) => 1,
            Input::Items(batch) => batch.len(),
        };
        let Some(data) = body["data"].as_array() else {
            return false;
        };
        body["object"] == "list"
            && body["model"] == self.model
            && body["error"].is_null()
            && data.len() == count
            && data.iter().enumerate().all(|(index, entry)| {
                let v = &entry["embedding"];
                entry["object"] == "embedding"
                    && entry["index"].as_u64() == Some(index as u64)
                    && if self.encoding_format.as_deref() == Some("base64") {
                        v.as_str().is_some_and(|s| {
                            s.len() == (width * 4).div_ceil(3) * 4
                                && STANDARD.decode(s).is_ok_and(|bytes| {
                                    bytes.len() == width * 4
                                        && bytes.chunks_exact(4).all(|c| {
                                            f32::from_le_bytes(c.try_into().unwrap()).is_finite()
                                        })
                                })
                        })
                    } else {
                        float_vector(v, width)
                    }
            })
    }
}

pub(crate) fn float_vector(v: &Value, width: usize) -> bool {
    v.as_array().is_some_and(|values| {
        values.len() == width
            && values
                .iter()
                .all(|n| n.as_f64().is_some_and(|x| (x as f32).is_finite()))
    })
}

/// A speaker selector may resolve to the canonical registry model name.
/// The returned revision must still match exactly. Keep quality evidence,
/// without copying the worker's request ID or its duplicate private vector.
pub fn speaker(body: &mut Value, model: &Model, offer: &Offer, fp: &str) -> Result<Value, Fault> {
    use crate::http::UPSTREAM;
    let width = offer.dimensions().ok_or(UPSTREAM)?;
    let item = &body["data"][0];
    if body["object"] != "list"
        || !body["error"].is_null()
        || !offer.matches_speaker_model(&body["model"])
        || body["model_revision"] != model.revision
        || body["data"].as_array().is_none_or(|rows| rows.len() != 1)
        || item["object"] != "embedding"
        || item["index"].as_u64() != Some(0)
        || !float_vector(&item["embedding"], width)
        || !item["embedding"].as_array().is_some_and(|v| {
            v.iter()
                .any(|n| n.as_f64().is_some_and(|x| x as f32 != 0.0))
        })
    {
        return Err(UPSTREAM);
    }
    let mut result = json!({
        "object":"list", "model":body["model"], "model_revision":model.revision,
        "output_fingerprint":fp, "data":[{"object":"embedding", "index":0,
            "embedding":body["data"][0]["embedding"].take()}]
    });
    if let Some(duration) = body["usage"]["audio_seconds"]
        .as_f64()
        .filter(|n| *n >= 0.0)
    {
        result["usage"] = json!({"audio_seconds":duration});
    }
    let quality = body.get("quality").unwrap_or(&body["analysis"]["quality"]);
    for name in [
        "frame_step_ms",
        "frame_count",
        "speech_frame_count",
        "single_frame_count",
        "overlap_frame_count",
        "speech_ratio",
        "overlap_ratio",
        "clean_duration_ms",
        "single_speaker",
        "snr_db",
        "noise_ratio",
    ] {
        if quality[name].is_number() || quality[name].is_boolean() {
            result["quality"][name] = quality[name].clone();
        }
    }
    Ok(result)
}

/// A limit is a legitimate terminal response, even without any text yet.
/// Report it separately from both success and a truncated connection.
#[derive(Clone, Copy, PartialEq)]
pub enum Terminal {
    Completed,
    Incomplete,
}

impl Terminal {
    pub fn outcome(self) -> &'static str {
        match self {
            Self::Completed => "ok",
            Self::Incomplete => "incomplete",
        }
    }

    pub fn event(self) -> &'static str {
        match self {
            Self::Completed => "response.completed",
            Self::Incomplete => "response.incomplete",
        }
    }
}

pub fn terminal(body: &Value, model: &str) -> Option<Terminal> {
    if body["object"] != "response"
        || body["model"] != model
        || body["id"].as_str().is_none_or(str::is_empty)
        || !body["error"].is_null()
        || !body["previous_response_id"].is_null()
        || !body["conversation"].is_null()
        || !matches!(body["store"], Value::Null | Value::Bool(false))
        || !matches!(body["background"], Value::Null | Value::Bool(false))
    {
        return None;
    }
    let output = body["output"].as_array()?;
    match body["status"].as_str()? {
        "incomplete"
            if matches!(
                body["incomplete_details"]["reason"].as_str(),
                Some("max_output_tokens" | "content_filter")
            ) =>
        {
            Some(Terminal::Incomplete)
        }
        "completed"
            if output.iter().any(|item| {
                item["type"] == "message"
                    && item["role"] == "assistant"
                    && item["content"].as_array().is_some_and(|parts| {
                        parts.iter().any(|part| {
                            (part["type"] == "output_text" && part["text"].is_string())
                                || (part["type"] == "refusal" && part["refusal"].is_string())
                        })
                    })
            }) =>
        {
            Some(Terminal::Completed)
        }
        _ => None,
    }
}
