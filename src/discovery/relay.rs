//! Import the authenticated offer set. Never copy a remote URL, app manifest,
//! credentials, or key policy. The local allowlist owns all public routes.
use super::*;
use crate::transport::Upstream;
use zato::registry::Binding;

const INCOMPATIBLE: Fault = Fault(400, "gateway_key_required");

pub(super) async fn inventory(up: &Upstream, expected: &str) -> Result<Scan, Fault> {
    let raw = read(
        up.request(reqwest::Method::GET, "/api/v1/catalog"),
        "application/json",
        8,
    )
    .await?;
    let body: Value = serde_json::from_slice(&raw).map_err(|_| UPSTREAM)?;
    let id = body["gateway"]["id"].as_str().ok_or(INCOMPATIBLE)?;
    let uuid = uuid::Uuid::parse_str(id).map_err(|_| INCOMPATIBLE)?;
    if body["gateway"]["protocol"] != 1 || uuid.is_nil() || id != uuid.to_string() {
        return Err(INCOMPATIBLE);
    }
    if !expected.is_empty() && id != expected {
        return Err(Fault(409, "peer_changed"));
    }
    let mut scan = Scan {
        gateway: Some(id.into()),
        revision: Some(body["revision"].as_i64().ok_or(UPSTREAM)?),
        ..Default::default()
    };
    let offers = body["offers"].as_array().ok_or(UPSTREAM)?;
    if offers.len() > 2048
        || body["has_more"] == true
        || !body["next"].is_null()
        || !body["error"].is_null()
    {
        return Err(UPSTREAM);
    }
    let key_limit = body["key_parallel"].as_u64().ok_or(UPSTREAM)?;
    let limit = body["tenant_parallel"]
        .as_u64()
        .unwrap_or(key_limit)
        .min(key_limit);
    for row in offers {
        let model = row["model"]
            .as_str()
            .filter(|m| connect::name_ok(m))
            .ok_or(UPSTREAM)?;
        let op = row["operation"].as_str().ok_or(UPSTREAM)?;
        if !row["domains"].is_object()
            || !row["parameters"].is_array()
            || !row["features"].is_array()
            || !row["revision"].is_string()
            || !row["relay"]["deployment"].is_string()
            || !row["relay"]["response_model"].is_string()
        {
            return Err(UPSTREAM);
        }
        let mut row = row.clone();
        let mut route = row["route"].clone();
        if !route.is_object() {
            return Err(UPSTREAM);
        }
        route["operation"] = json!(op);
        route["profile"] = row["profile"].clone();
        let b: Binding = serde_json::from_value(route).map_err(|_| UPSTREAM)?;
        let private = row["private"].as_bool().ok_or(UPSTREAM)?;
        scan.ids.insert(model.into());
        let profiles = scan.profiles.entry(model.into()).or_default();
        let available = http::supported(&b)
            && b.response != "native-job"
            && (private || up.external)
            && !(up.external && zato::registry::private_audio(op, &b.profile));
        if available && !profiles.iter().any(|p| p == op) {
            profiles.push(op.into());
        }
        row["supported"] = json!(available);
        if op == "audio.speak" && row["max_output_bytes"].is_null() {
            row["max_output_bytes"] = json!(zato::registry::MAX_SPEECH_BYTES);
        }
        row["max_inflight"] = json!(row["max_inflight"].as_u64().ok_or(UPSTREAM)?.min(limit));
        if matches!(op, CHAT | RESPONSES) {
            row["relay"]
                .as_object_mut()
                .ok_or(UPSTREAM)?
                .remove("output_limit");
            if let Some(max) = [
                body["output_limit"].as_u64(),
                row["peer_output_limit"].as_u64(),
            ]
            .into_iter()
            .flatten()
            .min()
            {
                row["relay"]["output_limit"] = json!(max);
                row["peer_output_limit"] = json!(max);
            }
        }
        let rows = scan.capabilities.entry(model.into()).or_default();
        if rows.iter().any(|v| {
            v["relay"]["deployment"] == row["relay"]["deployment"]
                && v["operation"] == op
                && v["profile"] == row["profile"]
        }) {
            return Err(UPSTREAM);
        }
        rows.push(row);
    }
    for (alias, m) in body["aliases"].as_object().ok_or(UPSTREAM)? {
        let m = m.as_str().ok_or(UPSTREAM)?;
        if scan.ids.contains(m) && connect::name_ok(alias) {
            scan.aliases
                .entry(m.into())
                .or_default()
                .push(alias.clone());
        }
    }
    Ok(scan)
}

pub(super) fn hints(row: &Value) -> TokenHints {
    serde_json::from_value(row["token_hints"].clone()).unwrap_or_default()
}

pub(super) fn output_limit(row: &Value) -> Option<std::num::NonZeroU32> {
    serde_json::from_value(row["relay"]["output_limit"].clone()).ok()
}

pub(super) fn same(o: &Offer, row: &Value) -> bool {
    row["supported"] == true
        && row["max_input_chars"] == json!(o.limits.max_input_chars)
        && row["max_output_bytes"] == json!(o.limits.max_output_bytes)
        && row["operation"] == o.operation
        && row["profile"] == o.profile
        && row["output_fingerprint"] == json!(o.output_fingerprint)
        && o.relay.as_ref().is_some_and(|r| {
            row["relay"]["deployment"] == r.deployment
                && row["relay"]["response_model"] == r.response_model
        })
}
impl Scan {
    pub(super) fn missing_offers(&self, d: &Deployment) -> HashSet<String> {
        if self.gateway.is_none() {
            return missing(d, &self.ids);
        }
        d.offerings
            .iter()
            .filter(|o| {
                o.approved
                    && !self
                        .capabilities
                        .get(&o.upstream_model)
                        .is_some_and(|rows| rows.iter().any(|r| same(o, r)))
            })
            .map(|o| o.id.clone())
            .collect()
    }
}
fn pending(d: Option<&Deployment>, id: &str, row: &Value) -> bool {
    row["supported"] == true
        && !d.is_some_and(|d| {
            d.disabled_models.contains(id)
                || d.offerings
                    .iter()
                    .any(|o| o.approved && o.upstream_model == id && same(o, row))
        })
}

fn capabilities(scan: &Scan, d: Option<&Deployment>, id: &str) -> Value {
    let rows=scan.capabilities[id].iter().map(|r|json!({
        "operation":r["operation"],"profile":r["profile"],"provider":r["provider"],
        "ready":r["ready"],"private":r["private"],"features":r["features"],
        "next_open":r["next_open"],"until":r["until"],"max_inflight":r["max_inflight"],
        "max_output_bytes":r["max_output_bytes"],
        "parameters":r["parameters"],"domains":r["domains"],"max_input_bytes":r["max_input_bytes"],"max_input_chars":r["max_input_chars"],
        "supported":r["supported"],"available":pending(d,id,r)
    })).collect::<Vec<_>>();
    json!({"id":id,"aliases":scan.aliases.get(id),"profiles":scan.profiles[id],"capabilities":rows})
}
pub(super) fn list(scan: &Scan, d: Option<&Deployment>) -> Value {
    let models = scan
        .ids
        .iter()
        .map(|id| capabilities(scan, d, id))
        .collect::<Vec<_>>();
    json!({"gateway":scan.gateway,"remote_revision":scan.revision,"models":models})
}
pub(super) fn rows(d: &Deployment, scan: &Scan) -> Vec<Value> {
    let mut out = Vec::new();
    for id in &scan.ids {
        let mut row = capabilities(scan, Some(d), id);
        let known = d
            .offerings
            .iter()
            .any(|o| o.upstream_model == *id && o.approved);
        let added = scan.capabilities[id]
            .iter()
            .any(|r| pending(Some(d), id, r));
        row["status"] = json!(if d.disabled_models.contains(id) {
            "disabled"
        } else if added || !known {
            "new"
        } else {
            "active"
        });
        row["connected"] = json!(known);
        row["peer"] = json!(true);
        out.push(row);
    }
    for id in d.disabled_models.difference(&scan.ids) {
        out.push(json!({"id":id,"status":"disabled","peer":true}));
    }
    for o in &d.offerings {
        if scan.missing.contains(&o.id) && !d.disabled_models.contains(&o.upstream_model) {
            out.push(json!({"id":o.upstream_model,"status":"missing","gated":true,"peer":true,"operation":o.operation}));
        }
    }
    out
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    model: String,
    public: String,
}

pub(super) struct Import<'a> {
    pub up: &'a Upstream,
    pub node: &'a str,
    pub app_id: &'a str,
    pub limit: usize,
    pub catalog: &'a Scan,
}

impl Import<'_> {
    pub async fn prepare(
        &self,
        s: &Shared,
        doc: &mut Value,
        items: &[Selection],
    ) -> Result<Vec<Value>, Fault> {
        let node = self.node;
        let old = s.bundle.registry.deployments.iter().find(|d| d.id == node);
        let mut selected = HashSet::new();
        let mut names = HashSet::new();
        let mut offers = Vec::new();
        for Selection { model, public } in items {
            if !connect::name_ok(public) || !selected.insert(model) {
                return Err(INVALID);
            }
            if s.bundle.registry.resolve_model(public).is_some() || !names.insert(public) {
                return Err(Fault(400, "model_name_taken"));
            }
            if !self
                .catalog
                .capabilities
                .get(model)
                .is_some_and(|rows| rows.iter().any(|r| pending(old, model, r)))
            {
                return Err(INVALID);
            }
        }
        // Validate the entire selection before spending any provider capacity.
        for Selection { model, public } in items {
            let rows = &self.catalog.capabilities[model];
            let mut operations = BTreeSet::new();
            let start = offers.len();
            for row in rows.iter().filter(|r| pending(old, model, r)) {
                let op = row["operation"].as_str().ok_or(INVALID)?;
                let profile = &row["profile"];
                let route = &row["route"];
                let path = route["path"].as_str().ok_or(INVALID)?;
                let public_route = json!({"operation":op,"profile":profile,"method":route["method"],"path":path,
                    "request":route["request"],"response":route["response"],
                    "model_selector":format!("{}.model",route["request"].as_str().ok_or(INVALID)?)});
                let routes = doc["routes.yaml"]["routes"].as_array_mut().ok_or(INVALID)?;
                if !routes.iter().any(|b| b["path"] == path) {
                    routes.push(public_route)
                }
                let bindings = doc
                    .as_object_mut()
                    .ok_or(INVALID)?
                    .iter_mut()
                    .find(|(k, v)| k.starts_with("apps/") && v["id"] == self.app_id)
                    .ok_or(INVALID)?
                    .1["operations"]
                    .as_array_mut()
                    .ok_or(INVALID)?;
                if !bindings
                    .iter()
                    .any(|b| b["id"] == op && b["profile"] == *profile)
                {
                    bindings.push(
                        json!({"id":op,"profile":profile,"path":path,"method":route["method"],
                        "request":route["request"],"response":route["response"]}),
                    );
                }
                let identity =
                    serde_json::to_vec(&(node, model, op, profile, &row["relay"]["deployment"]))
                        .map_err(|_| INVALID)?;
                let id = format!(
                    "relay.{}",
                    &zato::hex(&hmac_sha256::Hash::hash(&identity))[..24]
                );
                let mut limits = json!({"max_input_bytes":row["max_input_bytes"],
                    "max_inflight":self.limit.min(row["max_inflight"].as_u64().ok_or(INVALID)? as usize)});
                if !row["max_input_chars"].is_null() {
                    limits["max_input_chars"] = row["max_input_chars"].clone();
                }
                if !row["max_output_bytes"].is_null() {
                    limits["max_output_bytes"] = row["max_output_bytes"].clone();
                }
                if !row["max_audio_seconds"].is_null() {
                    limits["max_audio_seconds"] = row["max_audio_seconds"].clone();
                }
                let mut offer = json!({"id":id,"model":public,"upstream_model":model,"operation":op,"profile":profile,
                    "parameters":row["parameters"],"features":row["features"],"domains":row["domains"],
                    "limits":limits,"output_fingerprint":row["output_fingerprint"],"relay":row["relay"],"approved":true});
                if matches!(op, CHAT | RESPONSES) {
                    offer["provider_tokens"] = json!(hints(row));
                }
                let o: Offer = serde_json::from_value(offer.clone()).map_err(|_| UPSTREAM)?;
                if matches!(op, CHAT | RESPONSES | EMBED) {
                    probe(self.up, s.gateway_id, &o, path).await?;
                }
                operations.insert(op);
                offers.push(offer);
            }
            if offers.len() == start {
                return Err(INVALID);
            }
            let reg = &mut doc["registry.yaml"];
            reg["models"]
                .as_array_mut()
                .ok_or(INVALID)?
                .push(json!({"id":public,
                "revision":rows[0]["revision"],"operations":operations,
                "output_fingerprint":rows[0]["output_fingerprint"]}));
            reg["deployments"]
                .as_array_mut()
                .ok_or(INVALID)?
                .iter_mut()
                .find(|d| d["id"] == node)
                .ok_or(INVALID)?["offerings"]
                .as_array_mut()
                .ok_or(INVALID)?
                .extend_from_slice(&offers[start..]);
        }
        Ok(offers)
    }
}

async fn probe(up: &Upstream, here: uuid::Uuid, o: &Offer, path: &str) -> Result<(), Fault> {
    let id = &o.upstream_model;
    let expected = o.response_model();
    let chat = o.operation == CHAT;
    let param = if chat {
        "max_tokens"
    } else {
        "max_output_tokens"
    };
    let tokens = match o.domains.get(param) {
        Some(zato::registry::Domain::Range { min, max }) if *min > 0 && min <= max => {
            32.clamp(*min, *max)
        }
        _ => 32,
    };
    let tokens = o
        .relay
        .as_ref()
        .and_then(|r| r.output_limit)
        .map_or(tokens, |n| tokens.min(i64::from(n.get())));
    let mut verified = false;
    for extra in [false, true] {
        let mut body = json!({"model":id});
        if o.operation == EMBED {
            let format = if extra { "base64" } else { "float" };
            if !o.features.iter().any(|f| f == format) {
                continue;
            }
            if o.parameters.iter().any(|k| k == "encoding_format") {
                body["encoding_format"] = json!(format);
            } else if extra {
                return Err(UPSTREAM);
            }
            body["input"] = if extra {
                json!(["test", "пример"])
            } else {
                json!("test")
            };
        } else {
            if extra {
                if !o.features.iter().any(|f| f == "sse") {
                    break;
                }
                body["stream"] = json!(true);
            }
            if o.parameters.iter().any(|k| k == param) {
                body[param] = json!(tokens)
            }
            if chat {
                body["messages"] = json!([{"role":"user","content":"Reply with pong."}])
            } else {
                body["input"] = json!("Reply with pong.");
                body["store"] = json!(false);
            }
        }
        let stream = extra && o.operation != EMBED;
        let bytes = read(
            up.routed(path, here, &[], o)?.json(&body),
            if stream {
                "text/event-stream"
            } else {
                "application/json"
            },
            60,
        )
        .await?;
        let valid = if stream {
            if chat {
                crate::stream::check_chat(&bytes, expected, &mut Default::default()).is_ok()
            } else {
                crate::stream::check_responses(&bytes, expected)
            }
        } else {
            let v: Value = serde_json::from_slice(&bytes).map_err(|_| UPSTREAM)?;
            if o.operation == EMBED {
                body["model"] = json!(expected);
                let query: crate::text::Embeddings =
                    serde_json::from_value(body).map_err(|_| INVALID)?;
                query.valid_output(&v, o.dimensions().ok_or(INVALID)?)
            } else if chat {
                crate::chat::validate_chat_completion(&v, expected).is_ok()
            } else {
                crate::text::terminal(&v, expected).is_some()
            }
        };
        if !valid {
            return Err(UPSTREAM);
        }
        verified = true;
    }
    if !verified {
        return Err(UPSTREAM);
    }
    Ok(())
}
