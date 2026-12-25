//! Keep a transcription session pinned even when a client updates its settings.
use super::{End, Instant, Message, Trace};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;

pub(super) struct Session {
    pub public: String,
    pub resolved: String,
    pub upstream: String,
    pub labels: std::collections::BTreeMap<String, String>,
    pub strict: bool,
    pub rate: u64,
    pub audio_us: u64,
    pub max_seconds: Option<u32>,
    pub first: Option<Instant>,
    pub commit: Option<Instant>,
    pub errors: u64,
}

fn rewrite(value: &mut Value, from: &[&str], to: &str) -> Result<(), End> {
    match value {
        Value::Object(object) => {
            for (name, value) in object {
                if name == "model" {
                    if !value.as_str().is_some_and(|id| from.contains(&id)) {
                        return Err(End::Stop(1008, "model_not_allowed"));
                    }
                    *value = Value::String(to.to_owned());
                } else {
                    rewrite(value, from, to)?
                }
            }
        }
        Value::Array(values) => {
            for value in values {
                rewrite(value, from, to)?
            }
        }
        _ => {}
    }
    Ok(())
}

impl Session {
    pub fn inspect(
        &mut self,
        msg: &mut Message,
        from_client: bool,
        trace: &mut Trace,
    ) -> Result<(), End> {
        let invalid = || End::Stop(1008, "invalid_event");
        let Message::Text(raw) = msg else {
            return if self.strict && from_client {
                Err(invalid())
            } else {
                Ok(())
            };
        };
        let Ok(mut event) = serde_json::from_str::<Value>(raw) else {
            return if self.strict && from_client {
                Err(invalid())
            } else {
                Ok(())
            };
        };
        let kind = event["type"].as_str().unwrap_or("");
        let update = matches!(kind, "session.update" | "transcription_session.update");
        if from_client {
            if self.strict
                && !update
                && !matches!(
                    kind,
                    "input_audio_buffer.append"
                        | "input_audio_buffer.commit"
                        | "input_audio_buffer.clear"
                )
            {
                return Err(invalid());
            }
            if update {
                let session = &event["session"];
                if !session.is_object() || session.get("type").is_some_and(|t| t != "transcription")
                {
                    return Err(invalid());
                }
                if let Some(fmt) = session
                    .pointer("/audio/input/format")
                    .filter(|v| !v.is_null())
                {
                    self.rate = fmt["rate"]
                        .as_u64()
                        .filter(|r| matches!(r, 16000 | 24000) && fmt["type"] == "audio/pcm")
                        .ok_or_else(invalid)?;
                }
                rewrite(&mut event, &[&self.public, &self.resolved], &self.upstream)?;
                *msg = Message::Text(event.to_string().into());
            } else if kind == "input_audio_buffer.append" {
                let data = event["audio"].as_str().ok_or_else(invalid)?;
                let n = STANDARD.decode(data).map_err(|_| invalid())?.len();
                if n % 2 != 0 {
                    return Err(invalid());
                }
                self.first.get_or_insert_with(Instant::now);
                self.audio_us += n as u64 * 500000 / self.rate;
                if self
                    .max_seconds
                    .is_some_and(|max| self.audio_us > u64::from(max) * 1000000)
                {
                    return Err(End::Stop(1009, "duration_limit"));
                }
            } else if kind == "input_audio_buffer.commit" {
                self.commit = Some(Instant::now());
            }
        } else {
            let metrics = &mut trace.usage.service;
            match kind {
                "session.created"
                | "session.updated"
                | "transcription_session.created"
                | "transcription_session.updated" => {
                    if let Some(session) = event.get_mut("session") {
                        rewrite(session, &[&self.upstream], &self.public)
                            .map_err(|_| End::Stop(1011, "unexpected_model"))?;
                        *msg = Message::Text(event.to_string().into());
                    }
                }
                "audio.transcription.revision"
                | "conversation.item.input_audio_transcription.delta" => {
                    if let Some(start) = self.first {
                        metrics
                            .entry("first_partial_ms")
                            .or_insert_with(|| (start.elapsed().as_secs_f64() * 1000.).into());
                    }
                }
                "conversation.item.input_audio_transcription.completed" => {
                    if let Some(start) = self.first {
                        metrics
                            .entry("first_final_ms")
                            .or_insert_with(|| (start.elapsed().as_secs_f64() * 1000.).into());
                    }
                    if let Some(start) = self.commit.take() {
                        metrics
                            .entry("commit_to_final_ms")
                            .or_insert_with(|| (start.elapsed().as_secs_f64() * 1000.).into());
                    }
                }
                "error" => self.errors += 1,
                _ => {}
            }
        }
        Ok(())
    }

    pub fn finish(&self, trace: &mut Trace, outcome: &str) {
        let metrics = &mut trace.usage.service;
        metrics.insert("audio_seconds", (self.audio_us as f64 / 1e6).into());
        metrics.insert("realtime_sessions", 1.into());
        metrics.insert("realtime_errors", self.errors.into());
        metrics.insert("realtime_disconnects", u64::from(outcome != "ok").into());
    }
}
