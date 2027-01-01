//! Test candidate bindings before constructing a new immutable package.
use super::*;
use std::{fs, path::Path};
use zato::selection::Candidate;

// A catalog entry can cover several public names and operations. Keep them
// together, without touching another node or modifying any key policies.
pub(super) async fn set_model(
    app: &Runtime,
    s: &Shared,
    d: &Deployment,
    id: String,
    enabled: bool,
) -> Result<String, Fault> {
    let mut disabled = d.disabled_models.clone();
    if enabled {
        if !disabled.remove(&id) {
            return Err(INVALID);
        }
    } else if !d
        .offerings
        .iter()
        .any(|o| d.routes(o) && o.upstream_model == id)
    {
        return Err(INVALID);
    } else {
        disabled.insert(id);
    }
    let mut doc = s.bundle.document.clone();
    let node = doc["registry.yaml"]["deployments"]
        .as_array_mut()
        .ok_or(INVALID)?
        .iter_mut()
        .find(|row| row["id"] == d.id)
        .and_then(Value::as_object_mut)
        .ok_or(INVALID)?;
    if disabled.is_empty() {
        node.remove("disabled_models");
    } else {
        node.insert("disabled_models".into(), json!(disabled));
    }
    finish(app, s, doc, HashSet::new(), None).await
}

// Only an explicit operator request may widen an already published contract.
// Keep the other operations, domain restrictions and capacity limits intact.
pub(super) async fn extend_chat(
    app: &Runtime,
    s: &Shared,
    d: &Deployment,
    o: &Offer,
    max_input_bytes: Option<usize>,
    max_tokens: Option<u32>,
    media: Option<&[String]>,
) -> Result<String, Fault> {
    let mut doc = s.bundle.document.clone();
    let entry = doc["registry.yaml"]["deployments"]
        .as_array_mut()
        .ok_or(INVALID)?
        .iter_mut()
        .find(|row| row["id"] == d.id)
        .ok_or(INVALID)?["offerings"]
        .as_array_mut()
        .ok_or(INVALID)?
        .iter_mut()
        .find(|row| row["id"] == o.id)
        .ok_or(INVALID)?;
    let names = entry["parameters"].as_array_mut().ok_or(INVALID)?;
    for name in crate::chat::parameters(o.features.iter().any(|f| f == "sse")) {
        if !names.iter().any(|p| p == name) {
            names.push(json!(name));
        }
    }
    if let Some(media) = media {
        crate::chat::media::configure(entry, media)?;
    }
    if let Some(size) = max_input_bytes {
        if !(1..=crate::chat::MAX_BYTES).contains(&size) {
            return Err(INVALID);
        }
        entry["limits"]["max_input_bytes"] = json!(size);
    }
    if let Some(max) = max_tokens {
        if max == 0 {
            return Err(INVALID);
        }
        entry["token_hints"]["output"] = json!(max);
    }
    probe(s, d, o, &o.upstream_model).await?;
    finish(app, s, doc, HashSet::from([o.id.clone()]), None).await
}

async fn probe(s: &Shared, d: &Deployment, o: &Offer, id: &str) -> Result<(), Fault> {
    if !s.ready(&d.id) {
        return Err(UNAVAILABLE);
    }
    let _slot = s.global_permit()?;
    let _permit = s.owner_permit(&Candidate {
        deployment: d,
        offer: o,
    })?;
    let path = &s.bundle.binding(d, o).ok_or(INVALID)?.path;
    let mut body = match o.operation.as_str() {
        CHAT => {
            json!({"model":id,"messages":[{"role":"user","content":"Reply with pong."}],"max_tokens":16})
        }
        RESPONSES => {
            json!({"model":id,"input":"Reply with pong.","max_output_tokens":32,"store":false})
        }
        _ => return Err(INVALID),
    };
    for stream in [false, true] {
        if stream {
            if !o.features.iter().any(|f| f == "sse") {
                break;
            }
            body["stream"] = json!(true);
        }
        let bytes = read(
            s.upstreams[&d.id]
                .request(reqwest::Method::POST, path)
                .json(&body),
            if stream {
                "text/event-stream"
            } else {
                "application/json"
            },
            30,
        )
        .await?;
        let valid = if stream {
            if o.operation == CHAT {
                crate::stream::check_chat(&bytes, id, &mut Default::default()).is_ok()
            } else {
                crate::stream::check_responses(&bytes, id)
            }
        } else {
            let v: Value = serde_json::from_slice(&bytes).map_err(|_| UPSTREAM)?;
            if o.operation == CHAT {
                crate::chat::validate_chat_completion(&v, id).is_ok()
            } else {
                matches!(
                    crate::text::terminal(&v, id),
                    Some(crate::text::Terminal::Completed)
                )
            }
        };
        if !valid {
            return Err(UPSTREAM);
        }
    }
    Ok(())
}

async fn probe_vectors(
    s: &Shared,
    d: &Deployment,
    o: &Offer,
    id: &str,
) -> Result<(usize, String), Fault> {
    if !s.ready(&d.id) {
        return Err(UNAVAILABLE);
    }
    let _slot = s.global_permit()?;
    let _permit = s.owner_permit(&Candidate {
        deployment: d,
        offer: o,
    })?;
    let path = &s.bundle.binding(d, o).ok_or(INVALID)?.path;
    vector_test(&s.upstreams[&d.id], path, &d.provider, &d.id, id).await
}
pub(super) async fn vector_test(
    up: &crate::transport::Upstream,
    path: &str,
    provider: &str,
    node: &str,
    id: &str,
) -> Result<(usize, String), Fault> {
    let mut width = 0;
    let mut hash = hmac_sha256::Hash::new();
    hash.update(&serde_json::to_vec(&(provider, node, id)).map_err(|_| INVALID)?);
    for format in ["float", "base64"] {
        let input = if format == "float" {
            json!("test")
        } else {
            json!(["test", "пример"])
        };
        let body = json!({"model":id,"input":input,"encoding_format":format});
        let query: crate::text::Embeddings =
            serde_json::from_value(body.clone()).map_err(|_| INVALID)?;
        let bytes = read(
            up.request(reqwest::Method::POST, path).json(&body),
            "application/json",
            crate::dispatch::EMBED_HEADERS_SECS,
        )
        .await?;
        let answer: Value = serde_json::from_slice(&bytes).map_err(|_| UPSTREAM)?;
        if format == "float" {
            let vector = &answer["data"][0]["embedding"];
            width = vector.as_array().ok_or(UPSTREAM)?.len();
            if !(1..=16384).contains(&width) {
                return Err(UPSTREAM);
            }
            hash.update(vector.to_string().as_bytes());
        }
        if !query.valid_output(&answer, width) || !answer["output_fingerprint"].is_null() {
            return Err(UPSTREAM);
        }
    }
    Ok((width, format!("sha256:{}", zato::hex(&hash.finalize()))))
}

pub(super) async fn prepare(
    app: &Runtime,
    s: &Shared,
    d: &Deployment,
    id: &str,
    prev: Option<&str>,
    vectors: bool,
    inventory: &Scan,
) -> Result<String, Fault> {
    let registry = &s.bundle.registry;
    let mut doc = s.bundle.document.clone();
    let reg = &mut doc["registry.yaml"];
    let mut changed = HashSet::new();
    let operation = if vectors { EMBED } else { CHAT };
    let mut width = None;
    let mut fingerprint = None;
    let selected = d
        .offerings
        .iter()
        .find(|o| {
            supported(o)
                && o.operation == operation
                && prev.is_none_or(|old| o.upstream_model == old)
        })
        .ok_or(INVALID)?;
    let model = if let Some(old) = prev {
        // Never relabel another provider, another operation family or a vector space.
        if registry.deployments.iter().any(|other| {
            other.offerings.iter().any(|o| {
                o.model == selected.model
                    && (other.id != d.id
                        || o.upstream_model != old
                        || !other.routes(o)
                        || !matches!(o.operation.as_str(), CHAT | RESPONSES))
            })
        }) {
            return Err(INVALID);
        }
        for offer in d.offerings.iter().filter(|o| o.model == selected.model) {
            probe(s, d, offer, id).await?;
            changed.insert(offer.id.clone());
        }
        let row = reg["models"]
            .as_array_mut()
            .ok_or(INVALID)?
            .iter_mut()
            .find(|m| m["id"] == selected.model)
            .ok_or(INVALID)?;
        row["revision"] = json!(id);
        selected.model.clone()
    } else {
        let public = if vectors {
            id
        } else {
            family(id).unwrap_or(id)
        };
        if registry.resolve_model(public).is_some()
            || registry.resolve_model(id).is_some()
            || d.offerings.iter().any(|o| o.upstream_model == id)
            || !id.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_./:@+-".contains(&b))
        {
            return Err(INVALID);
        }
        if vectors {
            let (n, fp) = probe_vectors(s, d, selected, id).await?;
            width = Some(n);
            fingerprint = Some(fp);
        } else {
            probe(s, d, selected, id).await?;
        }
        reg["models"]
            .as_array_mut()
            .ok_or(INVALID)?
            .push(json!({"id":public,"revision":id,"operations":[operation],"output_fingerprint":fingerprint}));
        public.to_string()
    };
    let offers = reg["deployments"]
        .as_array_mut()
        .ok_or(INVALID)?
        .iter_mut()
        .find(|n| n["id"] == d.id)
        .ok_or(INVALID)?["offerings"]
        .as_array_mut()
        .ok_or(INVALID)?;
    if prev.is_none() {
        let mut offer = offers
            .iter()
            .find(|o| o["id"] == selected.id)
            .ok_or(INVALID)?
            .clone();
        let name = format!(
            "sync.{}",
            &zato::hex(&hmac_sha256::Hash::hash(
                format!("{}:{id}", d.id).as_bytes()
            ))[..24]
        );
        offer["id"] = json!(name);
        offer["model"] = json!(model);
        offer["upstream_model"] = json!(id);
        // A newly imported sibling must not inherit the template's prices.
        offer.as_object_mut().ok_or(INVALID)?.remove("pricing");
        inventory.price_offer(&mut offer);
        if !vectors {
            offer.as_object_mut().ok_or(INVALID)?.remove("token_hints");
            offer["provider_tokens"] = json!(inventory.tokens[id]);
            crate::chat::media::configure(&mut offer, &inventory.media[id])?;
        }
        if let Some(n) = width {
            offer["parameters"] = json!(["input", "dimensions", "encoding_format"]);
            offer["features"] = json!(["fixed_dimensions", "float", "base64"]);
            offer["domains"] =
                json!({"dimensions":{"min":n,"max":n},"encoding_format":["float","base64"]});
            offer["output_fingerprint"] = json!(fingerprint);
        }
        changed.insert(name);
        offers.push(offer);
    } else {
        for o in offers.iter_mut().filter(|o| o["model"] == model) {
            o["upstream_model"] = json!(id);
            inventory.price_offer(o);
            o["provider_tokens"] = json!(inventory.tokens[id]);
            if o["operation"] == CHAT {
                crate::chat::media::configure(o, &inventory.media[id])?;
            }
        }
    }
    finish(app, s, doc, changed, None).await
}
pub(super) async fn finish(
    app: &Runtime,
    s: &Shared,
    doc: Value,
    changed: HashSet<String>,
    draft: Option<crate::transport::Draft>,
) -> Result<String, Fault> {
    if app.current.read().unwrap().revision != s.revision {
        return Err(CONFLICT);
    }
    let root = app.root.clone();
    let before = s.bundle.digest.clone();
    let digest = tokio::task::spawn_blocking(move || stage(&root, &before, doc, &changed))
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(|_| Fault(400, "invalid_bundle"))?;
    if let Some(pending) = draft {
        pending.persist().map_err(|_| UNAVAILABLE)?
    }
    app.stage(digest.clone()).await?;
    Ok(digest)
}

// Keep the active directory immutable. Reuse evidence only for unchanged
// bindings, preserving its original date, runtime and suite.
pub(crate) fn stage(
    root: &Path,
    before: &str,
    doc: Value,
    changed: &HashSet<String>,
) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let staged = root.join("staged");
    fs::create_dir_all(&staged)?;
    if staged.is_symlink() {
        return Err("invalid stage".into());
    }
    let old = staged.join(before);
    let source = if old.is_dir() { old.as_path() } else { root };
    let prior = Bundle::load(source, false)?;
    if prior.digest != before {
        return Err("active files changed".into());
    }
    prior.check_reports(source)?;
    let temp = tempfile::tempdir_in(&staged)?;
    let path = temp.path();
    fs::create_dir(path.join("apps"))?;
    fs::create_dir(path.join("certificates"))?;
    for (name, data) in doc.as_object().ok_or("bad document")? {
        fs::write(path.join(name), serde_json::to_vec_pretty(data)?)?;
    }
    let next = Bundle::load(path, false)?;
    let stamp: String = rusqlite::Connection::open_in_memory()?.query_row(
        "SELECT strftime('%Y-%m-%dT%H:%M:%SZ','now')",
        [],
        |row| row.get(0),
    )?;
    for d in &next.registry.deployments {
        for o in d.offerings.iter().filter(|o| o.approved) {
            let name = format!("certificates/{}.json", o.id);
            let mut report: Value = if changed.contains(&o.id) {
                let suite = match o.operation.as_str() {
                    EMBED if o.relay.is_some() => {
                        "ZATO peer, model identity, dimensions and advertised formats"
                    }
                    EMBED => "model identity, dimension, float and base64 batch",
                    CHAT | RESPONSES if o.features.iter().any(|f| f == "sse") => {
                        "model identity, JSON and SSE"
                    }
                    CHAT | RESPONSES => "model identity and JSON",
                    _ if o.relay.is_some() => {
                        "ZATO peer catalog, certified route and capability validation"
                    }
                    "audio.realtime" => "WebSocket upgrade and session.created",
                    "audio.transcribe" => "silent WAV and transcription response formats",
                    zato::registry::SPEAKER => "silent WAV, encoder revision and speaker analysis",
                    "audio.speak" => "voice, short speech request and WAV container",
                    crate::audio::DIARIZE | crate::audio::VAD => {
                        "model identity, silent multipart WAV and segment format"
                    }
                    _ => "model identity and JSON",
                };
                json!({"offering":o.id,"model_revision":next.registry.model(&o.model).ok_or("model")?.revision,
                "profile":o.profile,"runtime":d.app,"environment":d.id,"sdk":"ZATO discovery",
                "suite":suite,
                "checked_at":stamp,"tests_passed":true})
            } else {
                serde_json::from_slice(&fs::read(source.join(&name))?)?
            };
            report["contract_sha256"] = json!(next.digest);
            fs::write(path.join(name), serde_json::to_vec_pretty(&report)?)?;
        }
    }
    next.check_reports(path)?;
    let target = staged.join(&next.digest);
    if !target.exists() {
        fs::rename(path, &target)?;
    }
    Ok(next.digest)
}
