//! Select only after the last multipart field. No user paths or named spool files.
use crate::{
    dispatch::Payload,
    http::{Fault, INVALID, TOO_LARGE, present, read_json, single},
};
use axum::extract::Request;
use futures_util::{StreamExt, TryStreamExt};
use reqwest::multipart::{Form, Part};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env, io,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::Duration,
};
use tokio::{
    fs::File,
    io::{AsyncSeekExt, AsyncWriteExt, BufWriter},
    sync::Semaphore,
    time::timeout,
};
use tokio_util::io::{ReaderStream, StreamReader};
use zato::{
    registry::SPEAKER,
    selection::{self, Controls},
};

const MAX_REQUEST: usize = 256 * 1024 * 1024;
const MAX_FIELD: usize = 16 * 1024;
const IDLE: Duration = Duration::from_secs(30);
const SLOW: Fault = Fault(408, "upload_timeout");
const FULL: Fault = Fault(507, "scratch_unavailable");
// Reserve a whole upload before reading, even if the transfer is chunked.
// Shared by all revisions, released with the file, including on cancellation.
static SCRATCH: Semaphore = Semaphore::const_new(2 * 1024 * 1024 * 1024 / MAX_REQUEST);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Speech {
    model: String,
    input: String,
    voice: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    response_format: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    language: Option<String>,
    #[serde(default, skip_serializing)]
    provider: Controls,
}

impl Speech {
    pub fn bind(&mut self, provider: &str, model: &str) -> Result<(), Fault> {
        // This hosted API limits Unicode characters in addition to wire bytes.
        if provider == "neuraldeep" && model == "qwen3-tts" && self.input.chars().count() > 5000 {
            return Err(TOO_LARGE);
        }
        self.model = model.to_owned();
        Ok(())
    }

    pub fn check_audio(
        &self,
        mime: &str,
        headers: &reqwest::header::HeaderMap,
    ) -> Result<zato::usage::Usage, Fault> {
        if self.response_format.as_deref() == Some("wav")
            && !matches!(mime, "audio/wav" | "audio/x-wav")
        {
            return Err(crate::http::UPSTREAM);
        }
        let mut usage = zato::usage::Usage::default();
        usage
            .service
            .insert("tts_characters", self.input.chars().count().into());
        if let Some(engine) = headers.get("x-tts-engine")
            && matches!(engine.as_bytes(), b"qwen" | b"espeech")
        {
            usage.service.insert("tts_qwen", (engine == "qwen").into());
            usage
                .service
                .insert("tts_espeech", (engine == "espeech").into());
        }
        Ok(usage)
    }
}

pub async fn parse(req: Request, q: &mut selection::Request) -> Result<Payload, Fault> {
    if q.profile == crate::audio::ANALYSIS {
        return crate::audio::parse(req, q).await;
    }
    if matches!(
        q.operation.as_str(),
        "audio.transcribe" | SPEAKER | crate::audio::DIARIZE | crate::audio::VAD
    ) {
        return timeout(Duration::from_secs(300), spool(req, q))
            .await
            .map_err(|_| SLOW)?;
    }
    let (mut speech, n) = read_json::<Speech>(req, 1024 * 1024).await?;
    if speech.model.is_empty()
        || speech.model.len() > 256
        || speech.input.trim().is_empty()
        || speech.voice.is_empty()
        || speech.voice.len() > 256
    {
        return Err(INVALID);
    }
    q.model.clone_from(&speech.model);
    q.input_bytes = n as i64;
    q.controls = std::mem::take(&mut speech.provider);
    q.parameters.insert("input".into());
    q.values.insert("voice".into(), json!(speech.voice));
    if let Some(language) = &speech.language {
        if language.trim().is_empty() || language.len() > 64 {
            return Err(INVALID);
        }
        q.values.insert("language".into(), json!(language));
    }
    if let Some(fmt) = &speech.response_format {
        if !matches!(
            fmt.as_str(),
            "wav" | "mp3" | "pcm" | "opus" | "flac" | "aac"
        ) {
            return Err(INVALID);
        }
        q.values.insert("response_format".into(), json!(fmt));
        q.features.insert(fmt.clone());
    }
    q.parameters.extend(q.values.keys().cloned());
    Ok(Payload::Speech(speech))
}

async fn scratch() -> Result<File, Fault> {
    let file = tokio::task::spawn_blocking(|| match env::var_os("ZATO_SCRATCH_DIR") {
        Some(dir) => tempfile::tempfile_in(dir),
        None => tempfile::tempfile(),
    })
    .await
    .map_err(|_| FULL)?
    .map_err(|_| FULL)?;
    Ok(File::from_std(file))
}

async fn spool(req: Request, q: &mut selection::Request) -> Result<Payload, Fault> {
    let h = req.headers();
    if req.uri().query().is_some() || h.contains_key("content-encoding") {
        return Err(INVALID);
    }
    if let Some(len) = single(h, "content-length")?
        && len.parse::<u64>().map_err(|_| INVALID)? > MAX_REQUEST as u64
    {
        return Err(TOO_LARGE);
    }
    let hint = single(h, "x-zato-model")?.map(String::from);
    let boundary =
        multer::parse_boundary(single(h, "content-type")?.ok_or(INVALID)?).map_err(|_| INVALID)?;
    if boundary.is_empty() || boundary.len() > 70 {
        return Err(INVALID);
    }
    let slot = SCRATCH.try_acquire().map_err(|_| FULL)?;
    let mut file = BufWriter::with_capacity(64 * 1024, scratch().await?);
    let read = AtomicUsize::new(0);
    let written = AtomicUsize::new(0);
    // Limit framing bytes too, so a missing boundary or unterminated part
    // header cannot make the parser buffer a file's worth of data in RAM.
    let exceeded = || {
        read.load(Relaxed) > MAX_REQUEST || read.load(Relaxed) - written.load(Relaxed) > 256 * 1024
    };
    let body = StreamReader::new(req.into_body().into_data_stream().map_err(io::Error::other));
    // Limit read-ahead to one chunk per poll. Yield before reading, including
    // EOF: multer may poll twice while looking for the opening boundary. If
    // the second poll delivers both a small file and EOF, it rejects the body.
    // Both next_field and field.chunk can prefetch file bytes while parsing
    // earlier text fields. Keep these reads within the 256 KiB framing budget
    // even with all eight parts, and batch writes to scratch independently.
    let chunks = ReaderStream::with_capacity(body, 8 * 1024);
    let input = futures_util::stream::unfold(chunks, |mut chunks| async move {
        tokio::task::yield_now().await;
        let chunk = chunks.next().await?;
        Some((chunk, chunks))
    })
    .map(|data| {
        let bytes = data?;
        read.fetch_add(bytes.len(), Relaxed);
        if exceeded() {
            return Err(io::Error::other("multipart limit"));
        }
        Ok(bytes)
    });
    let bad = |_| if exceeded() { TOO_LARGE } else { INVALID };
    let mut parts = multer::Multipart::new(input, boundary);
    let mut name = None;
    let mut mime = "application/octet-stream".to_owned();
    let mut form = Form::new();
    let mut count = 0;
    while let Some(mut field) = timeout(IDLE, parts.next_field())
        .await
        .map_err(|_| SLOW)?
        .map_err(bad)?
    {
        count += 1;
        if count > 8 {
            return Err(TOO_LARGE);
        }
        let key = field.name().ok_or(INVALID)?.to_owned();
        if key == "file" {
            if name.is_some() {
                return Err(INVALID);
            }
            let filename = field.file_name().filter(|n| !n.is_empty()).ok_or(INVALID)?;
            let ext = filename
                .rsplit_once('.')
                .map(|(_, x)| x)
                .filter(|x| {
                    !x.is_empty() && x.len() <= 8 && x.bytes().all(|b| b.is_ascii_alphanumeric())
                })
                .unwrap_or("bin");
            name = Some(format!("audio.{ext}"));
            if let Some(ty) = field.content_type()
                && matches!(ty.type_().as_str(), "audio" | "video")
            {
                mime = ty.essence_str().to_owned();
            }
            while let Some(chunk) = timeout(IDLE, field.chunk())
                .await
                .map_err(|_| SLOW)?
                .map_err(bad)?
            {
                file.write_all(&chunk).await.map_err(|_| FULL)?;
                written.fetch_add(chunk.len(), Relaxed);
            }
            q.parameters.insert(key);
            continue;
        }
        let allowed = if q.operation == crate::audio::VAD {
            key == "model"
        } else if q.operation == crate::audio::DIARIZE {
            matches!(key.as_str(), "model" | "response_format")
        } else if q.operation == SPEAKER {
            matches!(key.as_str(), "model" | "dimensions")
        } else {
            matches!(
                key.as_str(),
                "model" | "language" | "prompt" | "response_format" | "temperature"
            )
        };
        if field.file_name().is_some() || !allowed {
            return Err(INVALID);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = timeout(IDLE, field.chunk())
            .await
            .map_err(|_| SLOW)?
            .map_err(bad)?
        {
            if bytes.len() + chunk.len() > MAX_FIELD {
                return Err(TOO_LARGE);
            }
            bytes.extend_from_slice(&chunk);
        }
        let value = String::from_utf8(bytes).map_err(|_| INVALID)?;
        if value.is_empty() {
            return Err(INVALID);
        }
        if key == "model" {
            if !q.model.is_empty()
                || value.len() > 256
                || hint.as_ref().is_some_and(|id| *id != value)
            {
                return Err(INVALID);
            }
            q.model = value;
            continue;
        }
        if !q.parameters.insert(key.clone()) {
            return Err(INVALID);
        }
        let parsed = match key.as_str() {
            "dimensions" => json!(
                value
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=16_384).contains(n))
                    .ok_or(INVALID)?
            ),
            "response_format" if !crate::audio::format(q, &value) => {
                return Err(INVALID);
            }
            "temperature" => json!(
                value
                    .parse::<f64>()
                    .ok()
                    .filter(|v| (0.0..=1.0).contains(v))
                    .ok_or(INVALID)?
            ),
            _ => json!(value),
        };
        q.values.insert(key.clone(), parsed);
        form = form.text(key, value);
    }
    let size = written.load(Relaxed) as u64;
    if size == 0 || q.model.is_empty() {
        return Err(INVALID);
    }
    q.input_bytes = read.load(Relaxed) as i64;
    file.flush().await.map_err(|_| FULL)?;
    let mut file = file.into_inner();
    file.rewind().await.map_err(|_| FULL)?;
    let contents = ReaderStream::with_capacity(file, 64 * 1024).inspect(move |_| {
        let _ = &slot;
    });
    let part = Part::stream_with_length(reqwest::Body::wrap_stream(contents), size)
        .file_name(name.ok_or(INVALID)?)
        .mime_str(&mime)
        .map_err(|_| INVALID)?;
    Ok(Payload::Multipart(Some(form.part("file", part))))
}

pub fn transcription(body: &Value, diarized: bool) -> bool {
    let Some(text) = body["text"].as_str() else {
        return false;
    };
    if body.get("error").is_some() {
        return false;
    }
    if !diarized {
        return true;
    }
    // A plain transcript or unlabeled ASR segments cannot satisfy diarization.
    body["segments"].as_array().is_some_and(|segments| {
        (text.trim().is_empty() || !segments.is_empty())
            && segments.iter().all(|s| {
                s["speaker"].as_str().is_some_and(|v| !v.trim().is_empty())
                    && s["text"].is_string()
                    && matches!((s["start"].as_f64(), s["end"].as_f64()),
                    (Some(start), Some(end)) if start >= 0.0 && end >= start)
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn multipart_file_after_sdk_parameters() {
        let body = format!(
            "--sdk\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nasr\r\n\
             --sdk\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\ndiarized_json\r\n\
             --sdk\r\nContent-Disposition: form-data; name=\"file\"; filename=\"voice.wav\"\r\n\r\n{}\r\n\
             --sdk--\r\n",
            "a".repeat(512 * 1024)
        );
        let size = body.len();
        let req = axum::http::Request::post("/v1/audio/transcriptions")
            .header("content-type", "multipart/form-data; boundary=sdk")
            .body(axum::body::Body::from(body))
            .unwrap();
        let mut q = selection::Request {
            operation: "audio.transcribe".into(),
            ..Default::default()
        };
        assert!(spool(req, &mut q).await.is_ok());
        assert!(q.diarized() && q.model == "asr");
        assert_eq!(q.input_bytes, size as i64);
    }

    #[test]
    fn hosted_tts_bounds_characters_before_dispatch() {
        let mut speech: Speech = serde_json::from_value(json!({
            "model":"tts/qwen3","voice":"serena","input":"я".repeat(5000),"response_format":"wav"
        }))
        .unwrap();
        assert!(speech.bind("neuraldeep", "qwen3-tts").is_ok());
        speech.input.push('!');
        assert!(matches!(
            speech.bind("neuraldeep", "qwen3-tts"),
            Err(Fault(413, _))
        ));
        assert!(speech.bind("home", "other").is_ok());
        assert!(
            speech
                .check_audio("audio/mpeg", &Default::default())
                .is_err()
        );
    }
}
