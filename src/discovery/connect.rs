//! Connect only after a catalog lookup, a synthetic request and explicit
//! publication. Provider metadata never supplies paths or trusted credentials.
use super::*;
use crate::{
    audio::{DIARIZE, VAD},
    sharing::Window,
    transport::{Draft, Upstream},
};
use zato::registry::{CHAT_PROFILE, DECISION};

pub(super) fn profiles(row: &Value, external: bool) -> Vec<String> {
    if row["task"] == "tts" {
        return vec!["audio.speak".into()];
    }
    let Some(caps) = row["capabilities"].as_array().filter(|v| !v.is_empty()) else {
        return [CHAT, EMBED, DECISION].map(str::to_string).to_vec();
    };
    let mut out = Vec::new();
    let transcribes = caps
        .iter()
        .any(|v| v == "transcription" || v == "audio.transcribe");
    // On an ASR model "diarization" qualifies the transcript. A distinct
    // audio.diarize capability can still advertise standalone turns.

    for cap in caps {
        let op = match cap.as_str() {
            Some(
                "chat" | "chat_completion" | "chat.completions" | "chat_completions" | "completion",
            ) => CHAT,
            Some("embedding" | "embeddings" | "text_embedding") => EMBED,
            Some("tts" | "audio.speak") => "audio.speak",
            Some("transcription" | "audio.transcribe") if !external => audio::ASR,
            Some("realtime" | "audio.realtime") if !external => audio::LIVE,
            Some("audio_embedding" | "audio.embed.speaker") if !external => zato::registry::SPEAKER,
            Some("diarization") if !external && !transcribes => DIARIZE,
            Some("audio.diarize") if !external => DIARIZE,
            Some("vad" | "audio.vad") if !external => VAD,
            Some("decisions" | "decision") => DECISION,
            _ => continue,
        };
        if !out.iter().any(|s| s == op) {
            out.push(op.to_owned())
        }
    }
    out
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RequestBody {
    node: String,
    provider: Option<String>,
    kind: Option<credential::Kind>,
    gateway: Option<String>,
    remote_revision: Option<i64>,
    imports: Vec<relay::Selection>,
    audio_imports: Vec<audio::Import>,
    origin: Option<String>,
    key: String,
    external: bool,
    slots: Option<usize>,
    window: Option<Window>,
    model: Option<String>,
    operation: String,
    voice: Option<String>,
    max_input_chars: Option<usize>,
    max_output_bytes: Option<usize>,
    stream: bool,
    public: Option<String>,
    owner: Option<String>,
}

fn valid_node_id(id: &str) -> bool {
    id.starts_with(|c: char| c.is_ascii_lowercase())
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

pub(super) fn name_ok(id: &str) -> bool {
    id.len() <= 256
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./:@+-".contains(&b))
}

async fn test_chat(up: &Upstream, path: &str, id: &str, stream: bool) -> Result<(), Fault> {
    let mut body = json!({"model":id,"messages":[{"role":"user","content":"Reply with pong."}],"max_tokens":512});
    for streaming in [false, true] {
        if streaming {
            if !stream {
                break;
            }
            body["stream"] = json!(true);
        }
        let bytes = read(
            up.request(reqwest::Method::POST, path).json(&body),
            if streaming {
                "text/event-stream"
            } else {
                "application/json"
            },
            30,
        )
        .await?;
        if streaming {
            crate::stream::check_chat(&bytes, id, &mut Default::default()).map_err(|_| UPSTREAM)?;
        } else {
            let v: Value = serde_json::from_slice(&bytes).map_err(|_| UPSTREAM)?;
            crate::chat::validate_chat_completion(&v, id).map_err(|_| UPSTREAM)?;
        }
    }
    Ok(())
}

async fn test_decision(
    up: &Upstream,
    path: &str,
    id: &str,
    offer: &Value,
    model: &Value,
) -> Result<(), Fault> {
    let body = json!({"model":id,"state":"The order arrived.","questions":{
        "received":{"type":"noul","instructions":"Was the order delivered?"},
        "team":{"type":"choice","instructions":"Choose the topic.","criteria":{"order":"Order","other":"Other"}},
        "urgency":{"type":"score","instructions":"Rate urgency.","criteria":["Low","Medium","High"]}}});
    let query: crate::decisions::Decision =
        serde_json::from_value(body.clone()).map_err(|_| INVALID)?;
    let bytes = read(
        up.request(reqwest::Method::POST, path).json(&body),
        "application/json",
        45,
    )
    .await?;
    let answer = crate::decisions::response(&bytes)?;
    query.validate(
        &answer,
        &serde_json::from_value(model.clone()).map_err(|_| INVALID)?,
        &serde_json::from_value(offer.clone()).map_err(|_| INVALID)?,
    )?;
    Ok(())
}

pub async fn connect(
    State(app): State<Runtime>,
    State(s): State<Shared>,
    h: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    if crate::admin::expected(&h)? != s.revision {
        return Err(CONFLICT);
    }
    let (q, _) = http::read_json::<RequestBody>(req, 1024 * 1024).await?;
    let _guard = s.discovery.lock.try_lock().map_err(|_| UNAVAILABLE)?;
    if app.current.read().unwrap().revision != s.revision {
        return Err(CONFLICT);
    }
    if !q.audio_imports.is_empty()
        && (q.model.is_some()
            || q.public.is_some()
            || !q.operation.is_empty()
            || q.stream
            || q.external
            || q.kind == Some(credential::Kind::Zato))
    {
        return Err(INVALID);
    }
    let node = &q.node;
    let registry = &s.bundle.registry;
    if let Some(public) = q.public.as_ref().or(q.model.as_ref()) {
        if !name_ok(public) {
            return Err(Fault(400, "invalid_model_name"));
        }
        if registry.resolve_model(public).is_some() {
            return Err(Fault(400, "model_name_taken"));
        }
    }
    if q.audio_imports.iter().any(|i| {
        registry
            .resolve_model(i.public.as_ref().unwrap_or(&i.model))
            .is_some()
    }) {
        return Err(Fault(400, "model_name_taken"));
    }
    let mut doc = s.bundle.document.clone();
    let mut draft = None;
    let slots = q.slots.unwrap_or(1);
    let kind = q.kind.unwrap_or_default();
    let gateway = kind == credential::Kind::Zato;
    if q.max_input_chars
        .is_some_and(|n| q.operation != "audio.speak" || !(1..=1048576).contains(&n))
        || q.max_output_bytes.is_some_and(|n| {
            q.operation != "audio.speak" || !(1..=zato::registry::MAX_SPEECH_BYTES).contains(&n)
        })
        || (q.operation == "audio.speak") != q.voice.is_some()
    {
        return Err(INVALID);
    }
    if q.origin.is_some() {
        credential::validate(&s, &q.key, gateway, q.external).await?;
    }
    let mut _permit = None;
    let mut _slot = None;
    let (up, app_id, provider, limit) = if let Some(origin) = q.origin {
        if !valid_node_id(node)
            || !(1..=64).contains(&slots)
            || q.window
                .as_ref()
                .is_some_and(|w| !w.valid() || w.until.is_some_and(|t| t <= crate::sharing::now()))
            || s.sharing.windows.contains_key(node)
            || s.sharing.reserve_for.contains_key(node)
            || registry.deployments.iter().any(|d| d.id == *node)
            || (q.provider.is_none() && registry.provider(node).is_some())
            || registry.capacity_groups.contains_key(node)
        {
            return Err(INVALID);
        }
        // A provider scopes access. Reusing one must not change its trust,
        // owner, node credentials or capacity allocation.
        let provider = q.provider.unwrap_or_else(|| node.clone());
        let policy = if q.external { "external" } else { "private" };
        if let Some(existing) = registry.provider(&provider) {
            if existing.data_policy != policy
                || existing.processing_chain_private == q.external
                || q.owner.is_some()
            {
                return Err(Fault(400, "provider_conflict"));
            }
        } else {
            let owner = q.owner.unwrap_or_else(|| provider.clone());
            if !valid_node_id(&provider)
                || owner.trim().is_empty()
                || owner.len() > 128
                || owner.chars().any(char::is_control)
            {
                return Err(INVALID);
            }
            doc["registry.yaml"]["providers"].as_array_mut().ok_or(INVALID)?.push(json!({
                "id":provider,"label":owner,"data_policy":policy,"processing_chain_private":!q.external
            }));
        }
        let origin = origin.trim_end_matches('/').trim_end_matches("/v1");
        let app_id = format!("linked-{}", uuid::Uuid::new_v4().simple());
        let auth = if q.key.is_empty() {
            json!({"mode":"none","ref":null})
        } else {
            json!({"mode":"file","ref":"file:/run/secrets/key"})
        };
        let deploy = json!({"id":node,"provider":provider,"app":app_id,"base_url":origin,"auth":auth,"capacity_group":node,"enabled":true,"offerings":[]});
        let d: Deployment = serde_json::from_value(deploy.clone()).map_err(|_| INVALID)?;
        let store = s.store.clone();
        let pending = tokio::task::spawn_blocking(move || {
            Draft::open(&store, &d, &q.key, q.external, gateway, q.window)
        })
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(|_| Fault(400, "invalid_connection"))?;
        let reg = &mut doc["registry.yaml"];
        reg["capacity_groups"][node] = json!(slots);
        reg["deployments"]
            .as_array_mut()
            .ok_or(INVALID)?
            .push(deploy);
        doc[format!("apps/{app_id}.app.yaml")] = json!({"api_version":"zato.app/v1alpha1","kind":"AppManifest","id":app_id,"version":"1.0.0",
            "management":{"mode":"external","health_path":"/v1/models"},"operations":[]});
        let target = &draft.insert(pending).target;
        (target, app_id, provider, slots)
    } else {
        let d = registry
            .deployments
            .iter()
            .find(|d| d.id == *node)
            .ok_or(INVALID)?;
        if external(&s, d) && !q.external
            || !q.key.is_empty()
            || q.slots.is_some()
            || q.window.is_some()
            || q.owner.is_some()
            || q.provider.is_some()
            || q.model
                .as_ref()
                .is_some_and(|id| d.disabled_models.contains(id))
            || q.audio_imports
                .iter()
                .any(|item| d.disabled_models.contains(&item.model))
        {
            return Err(INVALID);
        }
        if !s.ready(node) {
            return Err(UNAVAILABLE);
        }
        _slot = Some(s.global_permit()?);
        _permit = Some(s.owner_permit(&zato::selection::Candidate {
            deployment: d,
            offer: d.offerings.iter().find(|o| o.approved).ok_or(INVALID)?,
        })?);
        (
            &s.upstreams[node],
            d.app.clone(),
            d.provider.clone(),
            registry.capacity_groups[&d.capacity_group],
        )
    };
    if q.kind.is_some() && gateway != up.gateway.is_some() {
        return Err(INVALID);
    }
    let catalog = inventory(up).await?;
    if let Some(id) = catalog.gateway.as_ref() {
        if id == &s.gateway_id.to_string() {
            return Err(crate::peer::LOOP);
        }
        if !q.audio_imports.is_empty()
            || q.model.is_some()
            || !q.operation.is_empty()
            || q.stream
            || q.public.is_some()
        {
            return Err(INVALID);
        }
        if q.imports.is_empty() {
            return Ok(Json(relay::list(
                &catalog,
                registry.deployments.iter().find(|d| d.id == *node),
            )));
        }
        if q.gateway.as_ref() != Some(id) || q.remote_revision != catalog.revision {
            return Err(Fault(409, "peer_changed"));
        }
        if let Some(draft) = draft.as_mut() {
            draft.target.gateway = Some(id.clone());
        }
        let up = if let Some(draft) = draft.as_ref() {
            &draft.target
        } else {
            &s.upstreams[node]
        };
        let start = std::time::Instant::now();
        let imports = relay::Import {
            up,
            node,
            app_id: &app_id,
            limit,
            catalog: &catalog,
        };
        let offers = imports.prepare(&s, &mut doc, &q.imports).await?;
        let ids = offers
            .iter()
            .map(|o| o["id"].as_str().unwrap().to_string())
            .collect();
        let digest = package::finish(&app, &s, doc, ids, draft).await?;
        return Ok(Json(
            json!({"digest":digest,"elapsed_ms":start.elapsed().as_millis(),"offer":offers[0],"offers":offers}),
        ));
    }
    if !q.imports.is_empty() || q.gateway.is_some() || q.remote_revision.is_some() {
        return Err(INVALID);
    }
    if !q.audio_imports.is_empty() || audio::supported(&q.operation) {
        if q.stream || up.external {
            return Err(INVALID);
        }
        let items = if let Some(model) = q.model {
            vec![audio::Import {
                model,
                public: q.public,
                operation: Some(q.operation),
            }]
        } else {
            q.audio_imports
        };
        let start = std::time::Instant::now();
        let offers = audio::prepare(up, &catalog, &mut doc, node, &app_id, limit, items).await?;
        let ids = offers
            .iter()
            .map(|o| o["id"].as_str().unwrap().to_owned())
            .collect();
        let digest = package::finish(&app, &s, doc, ids, draft).await?;
        return Ok(Json(
            json!({"digest":digest,"elapsed_ms":start.elapsed().as_millis(),"offer":offers[0],"offers":offers}),
        ));
    }
    let Some(id) = q.model else {
        let models = catalog
            .ids
            .iter()
            .map(|id| json!({"id":id,"profiles":catalog.profiles[id],"media":catalog.media[id],"token_hints":catalog.tokens[id],"audio_info":catalog.audio_info.get(id)}))
            .collect::<Vec<_>>();
        return Ok(Json(json!({"models":models})));
    };
    let public = q.public.as_deref().unwrap_or(&id);
    let operation = q.operation.as_str();
    if !catalog
        .profiles
        .get(&id)
        .is_some_and(|p| p.contains(&q.operation))
        || q.stream && operation != CHAT
        || registry.deployments.iter().any(|d| {
            d.id == *node
                && d.offerings
                    .iter()
                    .any(|o| o.upstream_model == id && o.operation == operation)
        })
    {
        return Err(INVALID);
    }
    let (profile, path, response) = match operation {
        CHAT => (CHAT_PROFILE, "/v1/chat/completions", "json-or-sse"),
        EMBED => ("openai.embeddings.v1", "/v1/embeddings", "json"),
        "audio.speak" => ("openai.speech.v1", "/v1/audio/speech", "binary"),
        DECISION => ("typesafe.evaluate.v1", "/v1/systemone", "json"),
        _ => return Err(INVALID),
    };
    let request = "json";
    let routes = doc["routes.yaml"]["routes"].as_array_mut().ok_or(INVALID)?;
    if !routes
        .iter()
        .any(|r| r["path"] == path && r["operation"] == operation && r["profile"] == profile)
    {
        routes.push(json!({"operation":operation,"profile":profile,"method":"POST","path":path,"request":request,"response":response,"model_selector":format!("{request}.model")}))
    }
    let manifest = doc
        .as_object_mut()
        .ok_or(INVALID)?
        .iter_mut()
        .find(|(k, v)| k.starts_with("apps/") && v["id"] == app_id)
        .ok_or(INVALID)?
        .1;
    let bindings = manifest["operations"].as_array_mut().ok_or(INVALID)?;
    let endpoint = if let Some(b) = bindings
        .iter()
        .find(|b| b["id"] == operation && b["profile"] == profile)
    {
        b["path"].as_str().ok_or(INVALID)?
    } else {
        bindings.push(json!({"id":operation,"profile":profile,"path":path,"method":"POST","request":request,"response":response}));
        path
    };
    let name = format!(
        "sync.{}",
        &zato::hex(&hmac_sha256::Hash::hash(
            format!("{node}:{operation}:{id}").as_bytes()
        ))[..24]
    );
    let mut offer = json!({"id":name,"operation":operation,"model":public,"upstream_model":id,"profile":profile,"approved":true,
        "parameters":[],"features":[],"limits":{"max_input_bytes":1048576,"max_inflight":limit},"output_fingerprint":null});
    let mut model =
        json!({"id":public,"revision":id,"operations":[operation],"output_fingerprint":null});
    let start = std::time::Instant::now();
    match operation {
        CHAT => {
            test_chat(up, endpoint, &id, q.stream).await?;
            offer["provider_tokens"] = json!(catalog.tokens[&id]);
            offer["parameters"] = json!(crate::chat::parameters(q.stream));
            offer["limits"]["max_input_bytes"] = json!(crate::chat::MAX_BYTES);
            if q.stream {
                offer["features"] = json!(["sse"]);
            }
            crate::chat::media::configure(&mut offer, &catalog.media[&id])?;
        }
        EMBED => {
            let (n, fp) = package::vector_test(up, endpoint, &provider, node, &id).await?;
            offer["parameters"] = json!(["input", "dimensions", "encoding_format"]);
            offer["features"] = json!(["fixed_dimensions", "float", "base64"]);
            offer["domains"] =
                json!({"dimensions":{"min":n,"max":n},"encoding_format":["float","base64"]});
            offer["output_fingerprint"] = json!(fp);
        }
        "audio.speak" => {
            let voice = q
                .voice
                .as_deref()
                .filter(|v| {
                    !v.is_empty()
                        && v.len() <= 128
                        && v.bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
                })
                .ok_or(INVALID)?;
            let body = json!({"model":id,"input":"Hello.","voice":voice,"response_format":"wav"});
            let wav = read(
                up.request(reqwest::Method::POST, endpoint).json(&body),
                "audio/wav",
                90,
            )
            .await?;
            if !wav.starts_with(b"RIFF") || wav.get(8..12) != Some(b"WAVE") || wav.len() <= 44 {
                return Err(UPSTREAM);
            }
            offer["parameters"] = json!(["input", "voice", "response_format"]);
            offer["features"] = json!(["wav"]);
            offer["domains"] = json!({"voice":[voice],"response_format":["wav"]});
            offer["limits"]["max_input_bytes"] = json!(16384);
            if let Some(max) = q.max_output_bytes {
                if wav.len() > max {
                    return Err(UPSTREAM);
                }
                offer["limits"]["max_output_bytes"] = json!(max);
            }
            if let Some(max) = q.max_input_chars {
                offer["limits"]["max_input_chars"] = json!(max);
            }
        }
        DECISION => {
            offer["features"] = json!(["choice", "score", "noul"]);
            offer["parameters"] = json!(["state", "questions"]);
            offer["output_fingerprint"] = json!(format!(
                "typesafe:{}",
                zato::hex(&hmac_sha256::Hash::hash(format!("{node}:{id}").as_bytes()))
            ));
            model["output_fingerprint"] = offer["output_fingerprint"].clone();
            test_decision(up, endpoint, &id, &offer, &model).await?;
        }
        _ => return Err(INVALID),
    }
    let ms = start.elapsed().as_millis();
    catalog.price_offer(&mut offer);
    model["output_fingerprint"] = offer["output_fingerprint"].clone();
    let reg = &mut doc["registry.yaml"];
    reg["models"].as_array_mut().ok_or(INVALID)?.push(model);
    reg["deployments"]
        .as_array_mut()
        .ok_or(INVALID)?
        .iter_mut()
        .find(|d| d["id"] == *node)
        .ok_or(INVALID)?["offerings"]
        .as_array_mut()
        .ok_or(INVALID)?
        .push(offer.clone());
    let digest = package::finish(&app, &s, doc, HashSet::from([name]), draft).await?;
    Ok(Json(json!({"digest":digest,"elapsed_ms":ms,"offer":offer})))
}
