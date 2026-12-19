//! Private audio profiles. No model execution or persistent audio state.
use crate::{
    dispatch::Payload,
    http::{Fault, INVALID, UPSTREAM, read_json},
};
use axum::extract::Request;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zato::{
    registry::{Model, Offer},
    selection,
};

pub const DIARIZE: &str = "audio.diarize";
pub const VAD: &str = "audio.vad";
pub const ANALYSIS: &str = "zato.speaker-analysis.v1";
pub const TIMINGS: &str = "zato.audio-timings.v1";

pub fn format(q: &selection::Request, value: &str) -> bool {
    match q.operation.as_str() {
        DIARIZE => matches!(value, "json" | "ambient_json"),
        "audio.transcribe" => {
            matches!(value, "json" | "verbose_json" | "diarized_json")
                || (value == "ambient_json" && q.profile == TIMINGS)
        }
        _ => false,
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Analysis {
    pub model: String,
    schema_version: u8,
    operation: String,
    request_id: String,
    sample_rate: u32,
    channels: u8,
    encoding: String,
    audio_base64: String,
}

pub async fn parse(req: Request, q: &mut selection::Request) -> Result<Payload, Fault> {
    let (a, n) = read_json::<Analysis>(req, 12 << 20).await?;
    if a.model.is_empty()
        || a.model.len() > 256
        || a.schema_version != 2
        || a.operation != "analyze"
        || a.request_id.is_empty()
        || a.request_id.len() > 128
        || a.channels != 1
        || !(8000..=192000).contains(&a.sample_rate)
        || a.encoding != "pcm_f32le_base64"
        || a.audio_base64.is_empty()
    {
        return Err(INVALID);
    }
    q.model.clone_from(&a.model);
    q.input_bytes = n as i64;
    q.parameters.insert("audio_base64".into());
    Ok(Payload::Analysis(a))
}

impl Analysis {
    pub fn check(&self, body: &Value, model: &Model, offer: &Offer) -> Result<(), Fault> {
        let result = &body["analysis"];
        let width = offer.dimensions().ok_or(UPSTREAM)?;
        if body["object"] != "list"
            || body.get("error").is_some()
            || body["model"] != model.id
            || body["model_revision"] != model.revision
            || result["schema_version"] != 2
            || result["request_id"] != self.request_id
            || !result["quality"].is_object()
            || !result["duration_ms"]
                .as_u64()
                .is_some_and(|d| (1..=10000).contains(&d))
        {
            return Err(UPSTREAM);
        }
        let rows = body["data"].as_array().ok_or(UPSTREAM)?;
        let vector = result.get("embedding").ok_or(UPSTREAM)?;
        if vector.is_null() && rows.is_empty() {
            return Ok(());
        }
        if rows.len() != 1
            || rows[0]["object"] != "embedding"
            || rows[0]["index"] != 0
            || vector["model_id"] != model.id
            || vector["model_version"] != model.revision
            || vector["dimension"] != width
            || !crate::text::float_vector(&vector["values"], width)
            || rows[0]["embedding"] != vector["values"]
            || !vector["values"]
                .as_array()
                .is_some_and(|v| v.iter().any(|x| x.as_f64().is_some_and(|n| n as f32 != 0.)))
        {
            return Err(UPSTREAM);
        }
        Ok(())
    }
}

pub fn valid_segments(body: &Value, q: &selection::Request) -> bool {
    if body.get("error").is_some() {
        return false;
    }
    if q.operation == DIARIZE
        && q.values.get("response_format").and_then(Value::as_str) == Some("ambient_json")
    {
        let Some(rows) = body["turns"].as_array() else {
            return false;
        };
        return body["model_version"].is_string()
            && rows.iter().all(|row| {
                let bounds = (row["start_ms"].as_u64(), row["end_ms"].as_u64());
                row["recording_speaker_id"].is_string()
                    && matches!(bounds,(Some(a),Some(b)) if b>=a)
            });
    }
    let Some(rows) = body["segments"].as_array() else {
        return false;
    };
    rows.iter().all(|row| {
        let bounds = (row["start"].as_f64(), row["end"].as_f64());
        (q.operation == VAD || row["speaker"].is_string())
            && matches!(bounds,(Some(a),Some(b)) if a>=0. && b>=a)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn separate_private_contracts() {
        let mut q = selection::Request {
            operation: "audio.transcribe".into(),
            ..Default::default()
        };
        assert!(!format(&q, "ambient_json"));
        q.profile = TIMINGS.into();
        assert!(format(&q, "ambient_json"));
        q.operation = VAD.into();
        assert!(!valid_segments(&json!({"text":"oops"}), &q));
        assert!(valid_segments(
            &json!({"segments":[{"start":0,"end":0.2}]}),
            &q
        ));
        q.operation = DIARIZE.into();
        assert!(!valid_segments(
            &json!({"segments":[{"start":0,"end":0.2}]}),
            &q
        ));
        assert!(!valid_segments(
            &json!({"segments":[{"speaker":"s0","start":1,"end":0.2}]}),
            &q
        ));
    }
}
