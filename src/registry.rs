//! Offline compilation of a file-first v3 bundle. No secrets or network I/O.
use hmac_sha256::Hash;
use jsonschema::Validator;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    io::Read,
    path::Path,
    sync::LazyLock,
};

pub const EMBED: &str = "text.embed";
pub const DECISION: &str = "decision.evaluate";
pub const MAX_SPEECH_BYTES: usize = 256 * 1024 * 1024;
pub const SPEAKER: &str = "audio.embed.speaker";

pub fn private_audio(operation: &str, profile: &str) -> bool {
    matches!(operation, SPEAKER | "audio.diarize" | "audio.vad")
        || profile == "zato.audio-timings.v1"
}
pub const RESPONSES: &str = "llm.responses";
pub const CHAT: &str = "llm.chat";
pub const CHAT_PROFILE: &str = "openai.chat.v1";

pub fn revision_family(id: &str) -> Option<&str> {
    let (base, hash) = id.rsplit_once("-sha256-")?;
    (!base.is_empty()
        && hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f')))
    .then_some(base)
}

pub fn embedding(operation: &str) -> bool {
    matches!(operation, EMBED | SPEAKER)
}

pub fn schema(text: &str) -> Validator {
    let source = serde_json::from_str(text).expect("embedded schema JSON");
    jsonschema::draft202012::options()
        .should_validate_formats(true)
        .build(&source)
        .expect("embedded schema")
}

macro_rules! contract {
    ($name:ident, $file:literal) => {
        static $name: LazyLock<Validator> = LazyLock::new(|| {
            schema(include_str!(concat!(
                "../docs/ZATO/schemas/",
                $file,
                ".schema.json"
            )))
        });
    };
}
contract!(REGISTRY, "registry");
contract!(ROUTES, "routes");
contract!(APP, "app");
contract!(REPORT, "certification");

// Derived indexes reference positions in the original document. Never sort or
// serialize them: digest, publication and ordered diagnostics use source order.
type Position = (usize, usize);
type ByModel = HashMap<String, Vec<Position>>;

#[derive(Deserialize)]
#[serde(from = "RegistryData")]
pub struct Registry {
    data: RegistryData,
    provider_ids: HashMap<String, usize>,
    model_ids: HashMap<String, usize>,
    deployment_ids: HashMap<String, usize>,
    offers: HashMap<String, Position>,
    by_model: ByModel,
    by_route: HashMap<String, HashMap<String, ByModel>>,
}

impl std::ops::Deref for Registry {
    type Target = RegistryData;
    fn deref(&self) -> &RegistryData {
        &self.data
    }
}

impl From<RegistryData> for Registry {
    fn from(data: RegistryData) -> Self {
        let mut registry = Self {
            provider_ids: data
                .providers
                .iter()
                .enumerate()
                .map(|(i, p)| (p.id.clone(), i))
                .collect(),
            model_ids: data
                .models
                .iter()
                .enumerate()
                .map(|(i, m)| (m.id.clone(), i))
                .collect(),
            deployment_ids: data
                .deployments
                .iter()
                .enumerate()
                .map(|(i, d)| (d.id.clone(), i))
                .collect(),
            offers: HashMap::new(),
            by_model: HashMap::new(),
            by_route: HashMap::new(),
            data,
        };
        for (di, d) in registry.data.deployments.iter_mut().enumerate() {
            for (oi, o) in d.offerings.iter_mut().enumerate() {
                // Older signed bundles included probe budgets as parameter domains.
                // Normalize once at load time, without changing the signed document.
                let fields: &[&str] = match o.operation.as_str() {
                    CHAT => &["max_tokens", "max_completion_tokens"],
                    RESPONSES => &["max_output_tokens"],
                    _ => &[],
                };
                for &field in fields {
                    o.domains.remove(field);
                    if !o.parameters.iter().any(|p| p == field) {
                        o.parameters.push(field.into());
                    }
                }
                registry.offers.insert(o.id.clone(), (di, oi));
                registry
                    .by_model
                    .entry(o.model.clone())
                    .or_default()
                    .push((di, oi));
                registry
                    .by_route
                    .entry(o.operation.clone())
                    .or_default()
                    .entry(o.profile.clone())
                    .or_default()
                    .entry(o.model.clone())
                    .or_default()
                    .push((di, oi));
            }
        }
        registry
    }
}

#[derive(Deserialize)]
pub struct RegistryData {
    pub fixture_only: bool,
    pub providers: Vec<Provider>,
    pub models: Vec<Model>,
    pub aliases: BTreeMap<String, String>,
    pub deployments: Vec<Deployment>,
    pub capacity_groups: BTreeMap<String, usize>,
}

#[derive(Deserialize)]
pub struct Provider {
    pub public_owner: Option<String>,
    pub id: String,
    pub data_policy: String,
    pub processing_chain_private: bool,
}

#[derive(Deserialize)]
pub struct Model {
    pub id: String,
    pub revision: String,
    pub operations: Vec<String>,
    pub output_fingerprint: Option<String>,
}

#[derive(Deserialize)]
pub struct Deployment {
    pub id: String,
    pub provider: String,
    pub app: String,
    pub base_url: String,
    pub auth: Credential,
    pub enabled: bool,
    pub observed_state: Option<String>,
    pub capacity_group: String,
    #[serde(default)]
    pub disabled_models: BTreeSet<String>,
    pub offerings: Vec<Offer>,
}

impl Deployment {
    // Disabling an upstream model stops new requests on this node only.
    // Keep approval evidence and the bindings of already accepted jobs.
    pub fn routes(&self, offer: &Offer) -> bool {
        self.enabled && offer.approved && !self.disabled_models.contains(&offer.upstream_model)
    }
}

#[derive(Deserialize)]
pub struct Credential {
    pub mode: String,
    #[serde(rename = "ref")]
    pub reference: Option<String>,
}

#[derive(Deserialize, PartialEq)]
pub struct Relay {
    pub output_limit: Option<std::num::NonZeroU32>,
    pub deployment: String,
    pub response_model: String,
}

/// Advisory only. Neither value participates in admission or routing.
#[derive(Clone, Copy, Default, Deserialize, serde::Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TokenHints {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<std::num::NonZeroU32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<std::num::NonZeroU32>,
}

#[derive(Deserialize, PartialEq)]
pub struct Offer {
    #[serde(default)]
    pub pricing: crate::pricing::Pricing,
    pub provider_pricing: Option<crate::pricing::Rates>,
    #[serde(default)]
    pub token_hints: TokenHints,
    #[serde(default)]
    pub provider_tokens: TokenHints,
    pub audio_response_model: Option<String>,
    pub relay: Option<Relay>,
    pub id: String,
    pub operation: String,
    pub profile: String,
    pub model: String,
    pub upstream_model: String,
    pub parameters: Vec<String>,
    pub features: Vec<String>,
    #[serde(default)]
    pub domains: BTreeMap<String, Domain>,
    pub output_fingerprint: Option<String>,
    pub limits: Limits,
    pub approved: bool,
}

impl Offer {
    pub fn response_model(&self) -> &str {
        self.relay.as_ref().map_or_else(
            || {
                self.audio_response_model
                    .as_deref()
                    .unwrap_or(&self.upstream_model)
            },
            |r| &r.response_model,
        )
    }
    // A discovered speaker space is pinned to the provider's canonical ID.
    // Only legacy configurations can also identify it by the public name.
    pub fn matches_speaker_model(&self, reported: &Value) -> bool {
        reported == self.response_model()
            || (self.audio_response_model.is_none() && reported == &self.model)
    }

    pub fn dimensions(&self) -> Option<usize> {
        match self.domains.get("dimensions")? {
            Domain::Range { min, max } if min == max && (1..=16384).contains(min) => {
                Some(*min as usize)
            }
            _ => None,
        }
    }
}

#[derive(Deserialize, serde::Serialize, PartialEq)]
#[serde(untagged)]
pub enum Domain {
    Range { min: i64, max: i64 },
    Enum(Vec<String>),
}
#[derive(Deserialize, PartialEq)]
pub struct Limits {
    pub max_input_bytes: u64,
    pub max_input_chars: Option<usize>,
    pub max_output_bytes: Option<usize>,
    pub max_audio_seconds: Option<u32>,
    pub max_inflight: usize,
}

#[derive(Deserialize)]
pub struct App {
    pub id: String,
    pub management: Management,
    pub operations: Vec<Binding>,
}
#[derive(Deserialize)]
pub struct Management {
    pub mode: String,
    pub health_path: String,
}
#[derive(Deserialize)]
pub struct Binding {
    #[serde(alias = "id")]
    pub operation: String,
    pub profile: String,
    pub method: String,
    pub path: String,
    pub request: String,
    pub response: String,
    model_selector: Option<String>,
}

impl Binding {
    fn matches(&self, o: &Offer) -> bool {
        self.operation == o.operation && self.profile == o.profile
    }
}
pub struct Bundle {
    pub registry: Registry,
    pub apps: BTreeMap<String, App>,
    pub routes: Vec<Binding>,
    route_ids: HashMap<String, HashMap<String, usize>>,
    paths: HashMap<String, usize>,
    pub digest: String,
    pub document: Value,
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    let err = || format!("cannot read regular file {}", path.display());
    if !path.symlink_metadata().map_err(|_| err())?.is_file() {
        return Err(err());
    }
    fs::File::open(path)
        .map_err(|_| err())?
        .take(1024 * 1024 + 1)
        .read_to_end(&mut data)
        .map_err(|_| err())?;
    if data.len() > 1024 * 1024 {
        return Err(format!("{} exceeds 1 MiB", path.display()));
    }
    Ok(data)
}

fn parse_yaml(path: &Path, data: &[u8], schema: &Validator) -> Result<Value, String> {
    let options = serde_saphyr::options! {
        duplicate_keys: serde_saphyr::options::DuplicateKeyPolicy::Error,
        strict_booleans: true,
    };
    let value: Value = serde_saphyr::from_slice_with_options(data, options)
        .map_err(|_| format!("{}: invalid YAML or duplicate key", path.display()))?;
    schema.validate(&value).map_err(|e| {
        format!(
            "{}: schema mismatch at {}",
            path.display(),
            e.instance_path()
        )
    })?;
    Ok(value)
}

fn unique<'a>(ids: impl Iterator<Item = &'a str>, kind: &str) -> Result<(), String> {
    let mut seen = HashSet::new();
    for id in ids {
        if !seen.insert(id) {
            return Err(format!("duplicate {kind}: {id}"));
        }
    }
    Ok(())
}

impl Bundle {
    pub fn load(root: &Path, allow_fixtures: bool) -> Result<Self, String> {
        // The installer creates a single fixed, route-free starting point.
        // Staged packages always have to pass the normal schema and reports.
        if !root
            .join("registry.yaml")
            .try_exists()
            .map_err(|_| "invalid registry path")?
            && root.join("zato.setup").is_file()
            && read(&root.join("zato.setup"))? == b"zato.setup/v1\n"
        {
            let document = json!({
              "registry.yaml":{"api_version":"zato.registry/v1alpha1","fixture_only":false,
                  "providers":[],"deployments":[],"models":[],"capacity_groups":{},"aliases":{}},
              "routes.yaml":{"api_version":"zato.routes/v1alpha1","routes":[]}
            });
            return Ok(Self {
                registry: serde_json::from_value(document["registry.yaml"].clone())
                    .expect("fixed setup registry"),
                apps: BTreeMap::new(),
                routes: Vec::new(),
                route_ids: Default::default(),
                paths: Default::default(),
                digest: crate::hex(&Hash::hash(document.to_string().as_bytes())),
                document,
            });
        }
        let mut files = vec!["registry.yaml".to_owned(), "routes.yaml".to_owned()];
        let entries = fs::read_dir(root.join("apps")).map_err(|_| "missing apps directory")?;
        for entry in entries {
            let name = entry
                .map_err(|_| "cannot read apps")?
                .file_name()
                .into_string()
                .map_err(|_| "invalid app filename")?;
            if name.ends_with(".app.yaml") {
                files.push(format!("apps/{name}"));
            }
        }
        files[2..].sort();
        let mut hash = Hash::new();
        let mut document = Value::Object(Default::default());
        let mut size = 0;
        for name in files {
            let path = root.join(&name);
            let data = read(&path)?;
            size += data.len();
            if size > 8 * 1024 * 1024 {
                return Err("bundle exceeds 8 MiB".into());
            }
            for part in [name.as_bytes(), &data] {
                hash.update((part.len() as u64).to_be_bytes());
                hash.update(part);
            }
            let contract = match name.as_str() {
                "registry.yaml" => &REGISTRY,
                "routes.yaml" => &ROUTES,
                _ => &APP,
            };
            document[&name] = parse_yaml(&path, &data, contract)?;
        }
        let mut registry: RegistryData = serde_json::from_value(document["registry.yaml"].clone())
            .map_err(|_| "invalid registry, check limits and capacity_groups")?;
        // Interpret old bundles without rewriting their signed documents.
        for d in &mut registry.deployments {
            for o in &mut d.offerings {
                for (key, domain) in &o.domains {
                    if !o.parameters.contains(key)
                        || matches!(domain,Domain::Range{min,max} if min>max)
                    {
                        return Err("invalid parameter domain".into());
                    }
                }
                if o.operation == "audio.speak" {
                    o.limits.max_output_bytes.get_or_insert(MAX_SPEECH_BYTES);
                }
                if o.operation != "audio.speak" && o.limits.max_input_chars.is_some() {
                    return Err("max_input_chars requires audio.speak".into());
                }
                if o.operation == "audio.speak"
                    && d.provider == "neuraldeep"
                    && o.upstream_model == "qwen3-tts"
                {
                    o.limits.max_input_chars.get_or_insert(5000);
                }
            }
        }
        if registry.fixture_only && !allow_fixtures {
            return Err("fixture registry forbidden".into());
        }
        let routes: Vec<Binding> =
            serde_json::from_value(document["routes.yaml"]["routes"].clone())
                .map_err(|_| "invalid routes")?;
        let mut apps = BTreeMap::new();
        for (path, value) in document.as_object().unwrap() {
            if path.starts_with("apps/") {
                let app: App = serde_json::from_value(value.clone()).map_err(|_| "invalid app")?;
                let mut keys = HashSet::new();
                for op in &app.operations {
                    if !keys.insert((&op.operation, &op.profile)) {
                        return Err(format!("duplicate operation/profile in {}", app.id));
                    }
                }
                if apps.insert(app.id.clone(), app).is_some() {
                    return Err("duplicate app".into());
                }
            }
        }
        let mut route_ids: HashMap<String, HashMap<String, usize>> = HashMap::new();
        let mut paths = HashMap::new();
        for (i, b) in routes.iter().enumerate() {
            route_ids
                .entry(b.operation.clone())
                .or_default()
                .entry(b.profile.clone())
                .or_insert(i);
            paths.entry(b.path.clone()).or_insert(i);
        }
        let bundle = Self {
            registry: registry.into(),
            route_ids,
            paths,
            routes,
            apps,
            document,
            digest: crate::hex(&hash.finalize()),
        };
        bundle.check()?;
        Ok(bundle)
    }

    pub fn route(&self, o: &Offer) -> Option<&Binding> {
        let i = self.route_ids.get(&o.operation)?.get(&o.profile)?;
        self.routes.get(*i)
    }
    pub fn route_at(&self, path: &str) -> Option<&Binding> {
        self.routes.get(*self.paths.get(path)?)
    }

    pub fn binding(&self, d: &Deployment, o: &Offer) -> Option<&Binding> {
        self.apps
            .get(&d.app)?
            .operations
            .iter()
            .find(|b| b.matches(o))
    }

    fn check(&self) -> Result<(), String> {
        let r = &self.registry;
        unique(r.providers.iter().map(|p| p.id.as_str()), "provider")?;
        unique(r.models.iter().map(|m| m.id.as_str()), "model")?;
        unique(r.deployments.iter().map(|d| d.id.as_str()), "deployment")?;
        unique(
            r.deployments
                .iter()
                .flat_map(|d| d.offerings.iter().map(|o| o.id.as_str())),
            "offering",
        )?;
        for (alias, target) in &r.aliases {
            if alias.is_empty()
                || alias.len() > 256
                || !alias
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_./:@+-".contains(&b))
                || r.model(alias).is_some()
                || r.model(target).is_none()
            {
                return Err("invalid or indirect alias".into());
            }
        }
        let mut widths = BTreeMap::new();
        for m in &r.models {
            if m.operations
                .iter()
                .any(|op| embedding(op) || op == DECISION)
                && m.output_fingerprint.as_deref().is_none_or(|f| {
                    f.is_empty() || f.len() > 256 || !f.bytes().all(|b| b.is_ascii_graphic())
                })
            {
                return Err("invalid output fingerprint".into());
            }
        }
        for p in &r.providers {
            if p.data_policy == "external" && p.processing_chain_private {
                return Err("external provider claims private chain".into());
            }
        }
        let mut paths = HashSet::new();
        for b in &self.routes {
            if !paths.insert((&b.method, &b.path)) {
                return Err("duplicate public route".into());
            }
            if !(b.path.starts_with("/v1/") || b.path.starts_with("/api/v1/"))
                || b.path.contains("/admin")
                || b.path.contains("/metrics")
                || b.path.contains("//")
                || b.path.contains("/./")
                || matches!(b.path.as_str(), "/v1/models" | "/api/v1/catalog")
            {
                return Err("reserved or invalid route".into());
            }
            if b.model_selector.as_ref() != Some(&format!("{}.model", b.request)) {
                return Err("request selector mismatch".into());
            }
        }
        for d in &r.deployments {
            if r.provider(&d.provider).is_none() || !self.apps.contains_key(&d.app) {
                return Err(format!("{}: unknown provider/app", d.id));
            }
            if !r.capacity_groups.contains_key(&d.capacity_group) {
                return Err("undefined capacity group".into());
            }
            if r.fixture_only != d.observed_state.is_some() {
                return Err("observed_state is required only in fixtures".into());
            }
            check_origin(d)?;
            if d.disabled_models.iter().any(|id| {
                !d.offerings
                    .iter()
                    .any(|o| o.approved && o.upstream_model == *id)
            }) {
                return Err(format!("{}: unknown disabled model", d.id));
            }
            for o in &d.offerings {
                if [o.pricing.rate, o.pricing.reference, o.provider_pricing]
                    .into_iter()
                    .flatten()
                    .any(|r| !r.valid_for(&o.operation))
                    || o.pricing.reference.is_some()
                        && !r.provider(&d.provider).is_some_and(|p| {
                            p.data_policy == "private" && p.processing_chain_private
                        })
                {
                    return Err(format!(
                        "{}: invalid pricing for operation or provider",
                        o.id
                    ));
                }
                if !matches!(o.operation.as_str(), CHAT | RESPONSES)
                    && (o.token_hints != TokenHints::default()
                        || o.provider_tokens != TokenHints::default())
                {
                    return Err("token hints require a text generation operation".into());
                }
                if o.audio_response_model.is_some() && (o.operation != SPEAKER || o.relay.is_some())
                {
                    return Err("invalid speaker response identity".into());
                }
                let m = r.model(&o.model).ok_or("unknown offering model")?;
                if !m.operations.contains(&o.operation)
                    || m.output_fingerprint != o.output_fingerprint
                {
                    return Err(format!("{}: operation or fingerprint mismatch", o.id));
                }
                if embedding(&o.operation) && !r.fixture_only {
                    let width = o
                        .dimensions()
                        .ok_or("expected fixed embedding dimensions")?;
                    let space = (&o.operation, width);
                    if widths
                        .insert(&m.output_fingerprint, space)
                        .is_some_and(|prev| prev != space)
                    {
                        return Err("inconsistent embedding operation or dimensions".into());
                    }
                }
                let op = self.binding(d, o).ok_or("unsupported app profile")?;
                if o.operation != "audio.speak"
                    && o.limits.max_output_bytes.is_some()
                    && !matches!(op.response.as_str(), "json" | "json-or-sse")
                {
                    return Err("max_output_bytes requires audio.speak or buffered JSON".into());
                }
                let mut matches = self.routes.iter().filter(|b| b.matches(o)).peekable();
                if matches.peek().is_none() {
                    return Err("no public route for offering".into());
                }
                if matches.any(|b| {
                    b.method != op.method || b.request != op.request || b.response != op.response
                }) {
                    return Err("route/app transport mismatch".into());
                }
            }
        }
        Ok(())
    }

    pub fn check_reports(&self, root: &Path) -> Result<(), String> {
        if self.registry.fixture_only {
            return Err("fixtures cannot be certified".into());
        }
        for d in &self.registry.deployments {
            for o in d.offerings.iter().filter(|o| o.approved) {
                let path = root.join("certificates").join(format!("{}.json", o.id));
                let report: Value = serde_json::from_slice(&read(&path)?)
                    .map_err(|_| "invalid certificate JSON")?;
                if !REPORT.is_valid(&report)
                    || report["contract_sha256"] != self.digest
                    || report["offering"] != o.id
                    || report["profile"] != o.profile
                    || report["model_revision"] != self.registry.model(&o.model).unwrap().revision
                {
                    return Err(format!("{}: certificate mismatch", o.id));
                }
            }
        }
        Ok(())
    }

    pub fn summary(&self) -> Value {
        let r = &self.registry;
        json!({"digest":self.digest,"fixture_only":r.fixture_only,"apps":self.apps.len(),
            "providers":r.providers.len(),"models":r.models.len(),"deployments":r.deployments.len(),
            "offerings":r.deployments.iter().map(|d|d.offerings.len()).sum::<usize>(),
            "routes":self.routes.len()})
    }
}

fn check_origin(d: &Deployment) -> Result<(), String> {
    let origin = reqwest::Url::parse(&d.base_url).map_err(|_| "invalid upstream origin")?;
    let authority = d
        .base_url
        .split_once("://")
        .ok_or("invalid upstream origin")?
        .1;
    if !matches!(origin.scheme(), "http" | "https")
        || !origin.has_host()
        || origin.port() == Some(0)
        || authority
            .trim_end_matches('/')
            .contains(['@', '/', '?', '#', '\\'])
        || authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
        || authority.ends_with("//")
    {
        return Err(format!(
            "{}: expected HTTP(S) origin without userinfo or path",
            d.id
        ));
    }
    match (d.auth.mode.as_str(), d.auth.reference.as_deref()) {
        ("none", None) => Ok(()),
        ("file", Some(s)) if s.starts_with("file:/") && !s.split('/').any(|p| p == "..") => Ok(()),
        _ => Err("invalid credential reference".into()),
    }
}

impl Registry {
    // A literal name (including legacy names containing slashes) always wins.
    // Strip at most one known provider. Never resolve a chain of prefixes.
    fn named_model(&self, name: &str) -> Option<&Model> {
        self.model(self.aliases.get(name).map_or(name, String::as_str))
    }
    pub fn resolve_model(&self, name: &str) -> Option<(&Model, Option<&String>)> {
        if let Some(m) = self.named_model(name) {
            return Some((m, None));
        }
        let (prefix, rest) = name.split_once('/')?;
        let provider = self.provider(prefix)?;
        Some((self.named_model(rest)?, Some(&provider.id)))
    }
    pub fn qualified_name(&self, provider: &str, name: &str, sole: bool) -> Option<String> {
        // Already qualified literal IDs are common in external bundles.
        if sole
            && name
                .split_once('/')
                .is_some_and(|(prefix, _)| prefix == provider)
        {
            return Some(name.to_string());
        }
        let qualified = format!("{provider}/{name}");
        (qualified.len() <= 256 && self.named_model(&qualified).is_none()).then_some(qualified)
    }
    pub fn provider(&self, id: &str) -> Option<&Provider> {
        self.providers.get(*self.provider_ids.get(id)?)
    }
    pub fn model(&self, id: &str) -> Option<&Model> {
        self.models.get(*self.model_ids.get(id)?)
    }

    pub fn deployment(&self, id: &str) -> Option<&Deployment> {
        self.deployments.get(*self.deployment_ids.get(id)?)
    }
    fn at(&self, (di, oi): Position) -> (&Deployment, &Offer) {
        let d = &self.deployments[di];
        (d, &d.offerings[oi])
    }
    pub fn offer(&self, id: &str) -> Option<(&Deployment, &Offer)> {
        Some(self.at(*self.offers.get(id)?))
    }
    pub fn offerings(
        &self,
        model: &str,
        route: Option<(&str, &str)>,
    ) -> impl Iterator<Item = (&Deployment, &Offer)> {
        let positions = match route {
            Some((op, profile)) => self
                .by_route
                .get(op)
                .and_then(|p| p.get(profile))
                .and_then(|m| m.get(model)),
            None => self.by_model.get(model),
        };
        positions.into_iter().flatten().map(|&pos| self.at(pos))
    }
}
