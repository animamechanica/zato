use super::*;
use crate::{
    audio::{DIARIZE, TIMINGS, VAD},
    transport::Upstream,
};
use serde::Serialize;
use zato::registry::SPEAKER;

pub(super) const ASR: &str = "audio.transcribe";
pub(super) const LIVE: &str = "audio.realtime";
pub(super) fn supported(op: &str) -> bool {
    matches!(op, ASR | LIVE | DIARIZE | VAD | SPEAKER)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Import {
    pub model: String,
    pub public: Option<String>,
    pub operation: Option<String>,
}

#[derive(Clone, Serialize)]
pub(super) struct Info {
    #[serde(skip)]
    invalid_limit: bool,
    revision: Option<String>,
    dimensions: Option<u64>,
    response_formats: Option<Vec<String>>,
    max_seconds: Option<u64>,
}
impl Info {
    pub fn parse(row: &Value) -> Self {
        Self {
            invalid_limit: !row["max_seconds"].is_null()
                && row["max_seconds"].as_u64().is_none_or(|n| n == 0),
            revision: row["revision"]
                .as_str()
                .filter(|v| connect::name_ok(v))
                .map(str::to_owned),
            dimensions: row["dimensions"]
                .as_u64()
                .filter(|v| (1..=16384).contains(v)),
            max_seconds: row["max_seconds"].as_u64().filter(|v| *v > 0),
            response_formats: row.get("response_formats").map(|v| {
                ["json", "verbose_json", "diarized_json", "ambient_json"]
                    .into_iter()
                    .filter(|f| {
                        v.as_array()
                            .is_some_and(|a| a.iter().any(|item| item == *f))
                    })
                    .map(str::to_owned)
                    .collect()
            }),
        }
    }
}

// Exercise the exact multipart path without sending an operator's recording.
async fn probe(up: &Upstream, path: &str, id: &str, fmt: Option<&str>) -> Result<Value, Fault> {
    use reqwest::multipart::{Form, Part};
    // Two seconds of silence, 16 kHz PCM16 mono.
    let mut wav = b"RIFF\x24\xfa\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\0\xfa\0\0".to_vec();
    wav.resize(44 + 64000, 0);
    let file = Part::bytes(wav)
        .file_name("audio.wav")
        .mime_str("audio/wav")
        .map_err(|_| INVALID)?;
    let mut form = Form::new().text("model", id.to_owned()).part("file", file);
    if let Some(value) = fmt {
        form = form.text("response_format", value.to_owned());
        if value == "diarized_json" {
            form = form.text("chunking_strategy", "auto");
        }
    }
    let data = read(
        up.request(reqwest::Method::POST, path).multipart(form),
        "application/json",
        90,
    )
    .await?;
    let body: Value = serde_json::from_slice(&data).map_err(|_| UPSTREAM)?;
    Ok(body)
}

fn profile(op: &str) -> Result<(&'static str, &'static str), Fault> {
    Ok(match op {
        ASR => ("openai.transcription.v1", "/v1/audio/transcriptions"),
        LIVE => ("openai.realtime-transcription.v1", "/v1/realtime"),
        SPEAKER => ("zato.speaker-embeddings.v1", "/api/v1/audio/embeddings"),
        DIARIZE => ("zato.diarization.v1", "/v1/audio/diarize"),
        VAD => ("zato.vad.v1", "/v1/audio/vad"),
        _ => return Err(INVALID),
    })
}

fn bind(doc: &mut Value, app: &str, op: &str) -> Result<(String, String), Fault> {
    let (mut profile, mut public) = profile(op)?;
    let path = if op == SPEAKER {
        "/v1/audio/embeddings"
    } else {
        public
    };
    let (method, request, response) = if op == LIVE {
        ("GET", "query", "websocket")
    } else {
        ("POST", "multipart", "json")
    };
    let routes = doc["routes.yaml"]["routes"].as_array_mut().ok_or(INVALID)?;
    if op == SPEAKER
        && routes
            .iter()
            .any(|r| r["path"] == path && r["profile"] == profile)
    {
        public = path;
    }
    if op == ASR
        && routes
            .iter()
            .any(|r| r["path"] == path && r["profile"] == TIMINGS)
    {
        profile = TIMINGS
    }
    let mut binding = json!({"operation":op,"profile":profile,"method":method,"request":request,"response":response,"path":public,"model_selector":format!("{request}.model")});
    if let Some(old) = routes.iter().find(|r| r["path"] == public) {
        if old["operation"] != op || old["profile"] != profile {
            return Err(INVALID);
        }
    } else {
        routes.push(binding.clone());
    }
    // Ambient sends JSON and the SDK sends multipart. Both select the same
    // checked speaker space. Existing JSON-only manifests are left untouched.
    if op == SPEAKER && !routes.iter().any(|r| r["path"] == path) {
        binding["path"] = json!(path);
        routes.push(binding.clone());
    }
    let bindings = doc
        .as_object_mut()
        .ok_or(INVALID)?
        .iter_mut()
        .find(|(k, v)| k.starts_with("apps/") && v["id"] == app)
        .ok_or(INVALID)?
        .1["operations"]
        .as_array_mut()
        .ok_or(INVALID)?;
    if let Some(b) = bindings
        .iter()
        .find(|b| b["id"] == op && b["profile"] == profile)
    {
        return Ok((profile.into(), b["path"].as_str().ok_or(INVALID)?.into()));
    }
    bindings.push(json!({"id":op,"profile":profile,"method":method,"request":request,"response":response,"path":path}));
    Ok((profile.into(), path.into()))
}

async fn asr(
    up: &Upstream,
    path: &str,
    id: &str,
    info: &Info,
    offer: &mut Value,
) -> Result<(), Fault> {
    let required = info.response_formats.as_deref();
    let mut formats = vec![];
    let mut features = vec![];
    for fmt in ["json", "verbose_json", "diarized_json", "ambient_json"] {
        if required.is_some_and(|list| !list.iter().any(|v| v == fmt))
            || required.is_none() && fmt == "diarized_json"
        {
            continue;
        }
        let result = probe(up, path, id, Some(fmt)).await;
        let ok = result.is_ok_and(|v| {
            crate::upload::transcription(&v, fmt == "diarized_json")
                && match fmt {
                    "ambient_json" => v["ambient"].is_object() && v["words"].is_array(),
                    "verbose_json" => {
                        v["duration"].is_number()
                            && (v["words"].is_array() || v["segments"].is_array())
                    }
                    _ => true,
                }
        });
        if !ok {
            if required.is_some() || fmt == "json" {
                return Err(UPSTREAM);
            }
            continue;
        }
        formats.push(fmt);
        if fmt == "diarized_json" {
            features.push("diarization")
        }
        if fmt == "ambient_json" {
            features.push(TIMINGS)
        }
    }
    if formats.is_empty() {
        return Err(INVALID);
    }
    offer["features"] = json!(features);
    offer["parameters"] = json!([
        "file",
        "language",
        "response_format",
        "chunking_strategy",
        "timestamp_granularities[]"
    ]);
    offer["domains"] = json!({"response_format":formats,"chunking_strategy":["auto"]});
    Ok(())
}

async fn speaker(
    up: &Upstream,
    path: &str,
    id: &str,
    info: &Info,
    offer: &mut Value,
) -> Result<(), Fault> {
    let n = info.dimensions.ok_or(INVALID)?;
    let revision = info.revision.as_ref().ok_or(INVALID)?;
    let value = probe(up, path, id, None).await?;
    let actual = value["model"]
        .as_str()
        .filter(|v| connect::name_ok(v))
        .ok_or(UPSTREAM)?;
    let analysis = &value["analysis"];
    let vector = &analysis["embedding"];
    if value["object"] != "list"
        || value["model_revision"] != *revision
        || !value["data"].is_array()
        || value.get("error").is_some()
        || !analysis["quality"].is_object()
        || analysis.get("embedding").is_none()
        || (vector.is_null() && value["data"] != json!([]))
        || (!vector.is_null()
            && (vector["dimension"] != n
                || vector["model_id"] != actual
                || vector["model_version"] != *revision
                || !crate::text::float_vector(&vector["values"], n as usize)
                || value["data"][0]["embedding"] != vector["values"]))
    {
        return Err(UPSTREAM);
    }
    let space = serde_json::to_vec(&(actual, revision, n)).map_err(|_| INVALID)?;
    offer["audio_response_model"] = json!(actual);
    offer["output_fingerprint"] = json!(format!(
        "speaker:{}",
        zato::hex(&hmac_sha256::Hash::hash(&space))
    ));
    offer["features"] = json!(["float", "fixed_dimensions"]);
    offer["parameters"] = json!(["file", "dimensions", "audio_base64"]);
    offer["domains"] = json!({"dimensions":{"min":n,"max":n}});
    Ok(())
}

pub(super) async fn prepare(
    up: &Upstream,
    catalog: &Scan,
    doc: &mut Value,
    node: &str,
    app: &str,
    limit: usize,
    items: Vec<Import>,
) -> Result<Vec<Value>, Fault> {
    if items.is_empty() || items.len() > 32 {
        return Err(INVALID);
    }
    let mut all = Vec::new();
    for item in items {
        let id = &item.model;
        let public = item.public.as_ref().unwrap_or(id);
        if !connect::name_ok(public) {
            return Err(Fault(400, "invalid_model_name"));
        }
        let reg = &doc["registry.yaml"];
        if reg["aliases"].get(public).is_some()
            || reg["models"]
                .as_array()
                .ok_or(INVALID)?
                .iter()
                .any(|m| m["id"] == *public)
        {
            return Err(Fault(400, "model_name_taken"));
        }
        let info = catalog.audio_info.get(id).ok_or(INVALID)?;
        if info.invalid_limit {
            return Err(INVALID);
        }
        let operations: Vec<_> = catalog.profiles[id]
            .iter()
            .map(String::as_str)
            .filter(|op| supported(op) && item.operation.as_deref().is_none_or(|v| v == *op))
            .collect();
        if operations.is_empty() {
            return Err(INVALID);
        }
        let mut model = json!({"id":public,"revision":info.revision.as_ref().unwrap_or(id),"operations":operations,"output_fingerprint":null});
        for &op in &operations {
            if doc["registry.yaml"]["deployments"]
                .as_array()
                .ok_or(INVALID)?
                .iter()
                .filter(|d| d["id"] == node)
                .any(|d| {
                    d["offerings"].as_array().is_some_and(|a| {
                        a.iter()
                            .any(|o| o["upstream_model"] == *id && o["operation"] == op)
                    })
                })
            {
                return Err(INVALID);
            }
            let (profile, path) = bind(doc, app, op)?;
            let name = format!(
                "sync.{}",
                &zato::hex(&hmac_sha256::Hash::hash(
                    format!("{node}:{op}:{id}").as_bytes()
                ))[..24]
            );
            let (mib, seconds) = match op {
                SPEAKER => (12, 10),
                VAD => (32, 120),
                LIVE => (256, 3600),
                _ => (256, 14400),
            };
            let mut offer = json!({"id":name,"operation":op,"model":public,"upstream_model":id,"profile":profile,"approved":true,
                "parameters":["file"],"features":[],"limits":{"max_input_bytes":mib*1024*1024,"max_audio_seconds":info.max_seconds.unwrap_or(seconds).min(seconds),"max_inflight":limit},"output_fingerprint":null});
            match op {
                ASR => asr(up, &path, id, info, &mut offer).await?,
                LIVE => {
                    crate::websocket::probe(up, &path, id).await?;
                    offer["features"] = json!(["pcm16"]);
                    offer["parameters"] = json!([]);
                }
                SPEAKER => {
                    speaker(up, &path, id, info, &mut offer).await?;
                    model["output_fingerprint"] = offer["output_fingerprint"].clone();
                }
                DIARIZE | VAD => {
                    let response = probe(up, &path, id, None).await?;
                    let q = zato::selection::Request {
                        operation: op.into(),
                        ..Default::default()
                    };
                    if response["model"] != *id || !crate::audio::valid_segments(&response, &q) {
                        return Err(UPSTREAM);
                    }
                    if op == DIARIZE {
                        offer["parameters"] = json!(["file", "response_format"]);
                        let mut formats = vec!["json"];
                        let advertised = info.response_formats.as_ref();
                        if advertised.is_some_and(|fs| !fs.iter().any(|f| f == "json")) {
                            return Err(INVALID);
                        }
                        if advertised.is_none_or(|fs| fs.iter().any(|f| f == "ambient_json")) {
                            let mut ambient = q;
                            ambient
                                .values
                                .insert("response_format".into(), json!("ambient_json"));
                            if probe(up, &path, id, Some("ambient_json"))
                                .await
                                .is_ok_and(|v| crate::audio::valid_segments(&v, &ambient))
                            {
                                formats.push("ambient_json");
                            } else if advertised.is_some() {
                                return Err(UPSTREAM);
                            }
                        }
                        offer["domains"] = json!({"response_format":formats});
                    }
                    if info.revision.is_none()
                        && let Some(v) = response["model_revision"]
                            .as_str()
                            .filter(|v| connect::name_ok(v))
                    {
                        model["revision"] = json!(v)
                    }
                }
                _ => return Err(INVALID),
            }
            catalog.price_offer(&mut offer);
            doc["registry.yaml"]["deployments"]
                .as_array_mut()
                .ok_or(INVALID)?
                .iter_mut()
                .find(|d| d["id"] == node)
                .ok_or(INVALID)?["offerings"]
                .as_array_mut()
                .ok_or(INVALID)?
                .push(offer.clone());
            all.push(offer);
        }
        doc["registry.yaml"]["models"]
            .as_array_mut()
            .ok_or(INVALID)?
            .push(model);
    }
    Ok(all)
}
