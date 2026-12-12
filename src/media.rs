//! Typed public media contracts. Workflows, paths and device scheduling
//! belong to the approved application, never to an inference client.
use crate::http::{Fault, INVALID, UPSTREAM, present, read_json};
use axum::extract::Request;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zato::selection::{self, Controls};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Music {
    pub model: String,
    prompt: String,
    duration: serde_json::Number,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    lyrics: Option<String>,
    #[serde(default, skip_serializing)]
    provider: Controls,
}

impl Music {
    pub async fn parse(req: Request, q: &mut selection::Request) -> Result<Self, Fault> {
        let (mut value, n) = read_json::<Self>(req, 8 * 1024 * 1024).await?;
        if value.model.is_empty()
            || value.model.len() > 256
            || value.prompt.trim().is_empty()
            || !value
                .duration
                .as_f64()
                .is_some_and(|s| s > 0.0 && s <= 3600.0)
        {
            return Err(INVALID);
        }
        q.model.clone_from(&value.model);
        q.controls = std::mem::take(&mut value.provider);
        q.input_bytes = n as i64;
        q.parameters.insert("prompt".into());
        if value.lyrics.is_some() {
            q.parameters.insert("lyrics".into());
        }
        q.parameters.insert("duration".into());
        q.values.insert("duration".into(), json!(value.duration));
        q.features.insert("durable_jobs".into());
        Ok(value)
    }
}

pub fn artifact_type(
    operation: &str,
    headers: &reqwest::header::HeaderMap,
) -> Option<&'static str> {
    match operation {
        "music.generate" => [
            "audio/wav",
            "audio/x-wav",
            "audio/mpeg",
            "audio/ogg",
            "audio/flac",
            "audio/aac",
        ]
        .into_iter()
        .find(|ty| crate::http::content_type(headers, ty)),
        _ => None,
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Image {
    pub model: String,
    prompt: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    n: Option<u8>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    size: Option<String>,
    #[serde(default = "b64_json")]
    response_format: String,
    #[serde(default, skip_serializing)]
    provider: Controls,
}

fn b64_json() -> String {
    "b64_json".into()
}

const SIZES: &[&str] = &["256x256", "512x512", "1024x1024", "1024x1536", "1536x1024"];

impl Image {
    pub async fn parse(req: Request, q: &mut selection::Request) -> Result<Self, Fault> {
        let (mut value, n) = read_json::<Self>(req, 8 * 1024 * 1024).await?;
        if value.model.is_empty()
            || value.model.len() > 256
            || value.prompt.trim().is_empty()
            || value.response_format != "b64_json"
            || !(1..=4).contains(&value.n.unwrap_or(1))
            || value
                .size
                .as_ref()
                .is_some_and(|size| !SIZES.contains(&size.as_str()))
        {
            return Err(INVALID);
        }
        q.model.clone_from(&value.model);
        q.controls = std::mem::take(&mut value.provider);
        q.input_bytes = n as i64;
        q.parameters.insert("prompt".into());
        if let Some(size) = &value.size {
            q.values.insert("size".into(), json!(size));
        }
        if let Some(count) = value.n {
            q.values.insert("n".into(), json!(count));
        }
        q.values
            .insert("response_format".into(), json!(value.response_format));
        q.parameters.extend(q.values.keys().cloned());
        Ok(value)
    }

    pub fn response(&self, bytes: &[u8]) -> Result<Value, Fault> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Answer {
            created: u64,
            data: Vec<Row>,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Row {
            b64_json: String,
        }
        let parsed: Answer = serde_json::from_slice(bytes).map_err(|_| UPSTREAM)?;
        if parsed.data.len() != usize::from(self.n.unwrap_or(1)) {
            return Err(UPSTREAM);
        }
        let mut rows = Vec::new();
        for row in parsed.data {
            let png = STANDARD.decode(&row.b64_json).map_err(|_| UPSTREAM)?;
            if !png_envelope(&png, self.size.as_deref()) {
                return Err(UPSTREAM);
            }
            rows.push(json!({"b64_json":row.b64_json}));
        }
        Ok(json!({"data":rows,"created":parsed.created}))
    }
}

// Inspect framing, dimensions and termination only. Pixel decoding is an
// application responsibility; the gateway never inflates untrusted images.
fn png_envelope(png: &[u8], expected: Option<&str>) -> bool {
    if png.len() < 33 || &png[..16] != b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR" {
        return false;
    }
    let u32_at = |b: &[u8]| u32::from_be_bytes(b[..4].try_into().unwrap());
    let size = format!("{}x{}", u32_at(&png[16..]), u32_at(&png[20..]));
    if !SIZES.contains(&size.as_str()) || expected.is_some_and(|v| v != size) {
        return false;
    }
    let mut remaining = &png[33..];
    let mut data = false;
    while remaining.len() >= 12 {
        let length = u32_at(remaining) as usize;
        if length > remaining.len() - 12 {
            return false;
        }
        match &remaining[4..8] {
            b"IDAT" => data |= length > 0,
            b"IHDR" => return false,
            b"IEND" => return data && remaining == b"\0\0\0\0IEND\xaeB\x60\x82",
            _ => {}
        }
        remaining = &remaining[12 + length..];
    }
    false
}
