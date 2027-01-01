//! Lossy operational events. Never persist bodies or use these for billing.
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicU64, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

pub fn stderr_enabled() -> bool {
    static ENABLED: LazyLock<bool> =
        LazyLock::new(|| std::env::var("ZATO_STDERR_LOGS").as_deref() == Ok("1"));
    *ENABLED
}

static DROPPED: AtomicU64 = AtomicU64::new(0);
static LOG: LazyLock<SyncSender<String>> = LazyLock::new(|| {
    let (writer, reader) = sync_channel(4096);
    std::thread::spawn(move || {
        for event in reader {
            if writeln!(std::io::stderr(), "{event}").is_err() {
                DROPPED.fetch_add(1, Ordering::Relaxed);
            }
        }
    });
    writer
});

#[derive(Default, Serialize, Debug)]
pub struct Usage {
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub input_uncached: Option<u64>,
    pub input_cache_read: Option<u64>,
    pub input_cache_write: Option<u64>,
    pub output_reasoning: Option<u64>,
    pub output_text: Option<u64>,
    pub complete: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub gufo: BTreeMap<&'static str, Value>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub service: BTreeMap<&'static str, Value>,
    #[serde(skip)]
    pub(crate) from_timings: bool,
    #[serde(skip)]
    pub(crate) reported_usd: Option<f64>,
}

impl Usage {
    fn source(&self) -> &'static str {
        if self.from_timings {
            "timings"
        } else if self.service.contains_key("tts_characters") {
            "gateway"
        } else if self.service.contains_key("diarized_segments") {
            if self.service.keys().any(|k| !k.starts_with("diarized_")) {
                "mixed"
            } else {
                "gateway"
            }
        } else if self.prompt_tokens.is_some()
            || self.completion_tokens.is_some()
            || !self.service.is_empty()
        {
            "provider"
        } else {
            "unknown"
        }
    }
    pub fn from_chat(raw: &Value) -> Self {
        Self::generated(
            raw,
            "prompt_tokens",
            "completion_tokens",
            "prompt_tokens_details",
            "completion_tokens_details",
        )
    }

    pub fn from_responses(raw: &Value) -> Self {
        Self::generated(
            raw,
            "input_tokens",
            "output_tokens",
            "input_tokens_details",
            "output_tokens_details",
        )
    }

    pub fn from_neuraldeep_decisions(raw: &Value) -> Self {
        // State tokens omit the questions and are not the total input.
        let mut usage = Self::from_responses(raw);
        for key in ["questions", "options", "state_tokens", "units_charged"] {
            if let Some(n) = raw[key].as_u64() {
                usage.service.insert(key, n.into());
            }
        }
        if let Some(truncated) = raw["state_truncated"].as_bool() {
            usage.service.insert("state_truncated", truncated.into());
        }
        usage
    }

    pub fn from_embeddings(raw: &Value) -> Self {
        let prompt_tokens = raw["prompt_tokens"].as_u64();
        Self {
            reported_usd: crate::pricing::reported(raw),
            prompt_tokens,
            complete: prompt_tokens.is_some()
                && raw
                    .get("total_tokens")
                    .is_none_or(|v| v.as_u64() == prompt_tokens),
            ..Default::default()
        }
    }

    fn audio_duration(&mut self, body: &Value) -> Option<f64> {
        let usage = &body["usage"];
        self.reported_usd = crate::pricing::reported(usage);
        let seconds = [
            body["duration"].as_f64(),
            usage["seconds"]
                .as_f64()
                .filter(|_| usage["type"] == "duration"),
            usage["audio_seconds"].as_f64(),
        ]
        .into_iter()
        .flatten()
        .find(|s| (0.0..=86400.0).contains(s))?;
        self.service.insert("audio_seconds", seconds.into());
        Some(seconds)
    }

    fn audio_timing(&mut self, name: &'static str, ms: Option<f64>) {
        if let Some(ms) = ms.filter(|ms| (0.0..=120_000.0).contains(ms)) {
            self.service.entry(name).or_insert_with(|| ms.into());
        }
    }

    pub fn audio_metrics(&mut self, pcm_ms: Option<u64>, processing_ms: f64) {
        if let Some(ms) = pcm_ms {
            self.service
                .insert("audio_seconds", (ms as f64 / 1000.).into());
        }
        if let Some(seconds) = self
            .service
            .get("audio_seconds")
            .and_then(Value::as_f64)
            .filter(|s| *s > 0.0)
        {
            self.service.insert("processing_ms", processing_ms.into());
            self.service
                .insert("rtf", (processing_ms / 1000. / seconds).into());
        }
    }

    pub fn from_speaker(body: &Value, quality: &Value) -> Self {
        let mut usage = Self::default();
        for name in ["normalize_ms", "embedding_ms"] {
            usage.audio_timing(name, body["timings"][name].as_f64());
        }
        let duration = usage.audio_duration(body);
        for name in ["speech_ratio", "overlap_ratio", "noise_ratio"] {
            if let Some(n) = quality[name].as_f64().filter(|n| (0.0..=1.0).contains(n)) {
                usage.service.insert(name, n.into());
            }
        }
        if let Some(ms) = quality["clean_duration_ms"].as_u64()
            && ms as f64 <= (duration.unwrap_or(86400.0) * 1000.0).round()
        {
            usage.service.insert("clean_duration_ms", ms.into());
        }
        if let Some(single) = quality["single_speaker"].as_bool() {
            usage
                .service
                .insert("single_speaker", u8::from(single).into());
        }
        usage
    }

    pub fn from_transcription(body: &Value, diarized: bool) -> Self {
        let mut usage = Self::default();
        usage.audio_duration(body);
        for name in ["normalize_ms", "vad_ms", "decode_ms"] {
            usage.audio_timing(name, body["timings"][name].as_f64());
        }
        // Labels are local to a single validated recording. Retain only counts.
        if diarized && let Some(segments) = body["segments"].as_array() {
            usage.audio_timing("diarization_ms", body["timings"]["diarization_ms"].as_f64());
            let speakers: BTreeSet<_> = segments
                .iter()
                .filter_map(|s| s["speaker"].as_str())
                .collect();
            usage
                .service
                .insert("diarized_segments", segments.len().into());
            usage
                .service
                .insert("diarized_speakers", speakers.len().into());
        }
        usage
    }

    pub fn audio_server_timing(&mut self, header: &str, speaker: bool, diarized: bool) {
        for item in timing_fields(header, ',') {
            let mut fields = timing_fields(item, ';');
            let name = match fields.next().unwrap_or_default().trim() {
                "separate" => "separate_ms",
                "normalize" => "normalize_ms",
                "api_queue" => "api_queue_ms",
                "upstream" => "upstream_ms",
                "embedding" if speaker => "embedding_ms",
                "vad" if !speaker => "vad_ms",
                "decode" if !speaker => "decode_ms",
                "diarization" if !speaker && diarized => "diarization_ms",
                _ => continue,
            };
            let ms = fields
                .filter_map(|field| field.split_once('='))
                .find(|(key, _)| key.trim().eq_ignore_ascii_case("dur"))
                .and_then(|(_, value)| value.trim().parse().ok());
            self.audio_timing(name, ms);
        }
    }

    fn generated(
        raw: &Value,
        prompt: &str,
        completion: &str,
        input_details: &str,
        output_details: &str,
    ) -> Self {
        let input = raw[prompt].as_u64();
        let output = raw[completion].as_u64();
        let cached = raw[input_details]
            .get("cached_tokens")
            .or_else(|| raw.get("cached_tokens"));
        let writes = raw[input_details].get("cache_write_tokens");
        let input_cache_write = writes.and_then(Value::as_u64);
        let reasoning = raw[output_details].get("reasoning_tokens");
        let split = |count: Option<u64>, detail: Option<&Value>| {
            let part = detail.and_then(Value::as_u64);
            let remaining = count.zip(part).and_then(|(total, n)| total.checked_sub(n));
            (remaining, part)
        };
        let (input_uncached, input_cache_read) = split(input, cached);
        let (output_text, output_reasoning) = split(output, reasoning);
        let sum = input.zip(output).and_then(|(i, o)| i.checked_add(o));
        let complete = sum.is_some()
            && raw.get("total_tokens").is_none_or(|v| v.as_u64() == sum)
            && (cached.is_none() || input_uncached.is_some())
            && (writes.is_none()
                || input_cache_write
                    .zip(input)
                    .is_some_and(|(n, total)| n <= total))
            && (reasoning.is_none() || output_text.is_some());
        Self {
            reported_usd: crate::pricing::reported(raw),
            prompt_tokens: input,
            completion_tokens: output,
            input_uncached,
            input_cache_read,
            input_cache_write,
            output_reasoning,
            output_text,
            complete,
            ..Default::default()
        }
    }

    // Chat streams can deliver timings on finish_reason and usage in a
    // separate chunk. The explicit provider counters always take precedence.
    pub fn observe_chat(&mut self, body: &Value) {
        let raw = &body["usage"];
        if !raw.is_null() {
            let gufo = std::mem::take(&mut self.gufo);
            *self = Self::from_chat(raw);
            self.gufo = gufo;
        }
        let timings = &body["timings"];
        if timings["component_cache"].is_object() {
            if raw.is_null() && self.prompt_tokens.is_none() {
                self.timing_counts(timings);
            }
            self.timings(timings);
        }
        let gufo = &raw["gufo"];
        if gufo.is_object() {
            for name in [
                "prompt_tokens_per_second",
                "completion_tokens_per_second",
                "draft_tokens",
                "draft_tokens_accepted",
            ] {
                self.metric(name, &raw[name]);
            }
            for name in [
                "cache_common_prefix_tokens",
                "cache_checkpoint_tokens",
                "cache_restore_bytes",
                "cache_snapshot_bytes",
                "cache_disk_queued_bytes",
                "cache_shared_bytes",
                "cache_restore_ms",
                "cache_snapshot_ms",
                "cache_disk_enqueue_ms",
                "draft_rounds",
                "prefill_tokens",
                "prefill_chunks",
                "active_decode_prefill_chunks",
                "max_prefill_chunk_tokens",
                "max_prefill_layer_groups",
                "prefill_yield_rounds",
                "queue_depth_at_submit",
                "client_queue_depth_at_submit",
                "resident_requests_at_admission",
                "requested_logical_concurrency",
                "physical_execution_width",
                "queue_ms",
                "shared_prefix_wait_ms",
                "prefill_ms",
                "decode_ms",
                "ttft_ms",
                "mean_inter_token_ms",
                "max_inter_token_ms",
            ] {
                self.metric(name, &gufo[name]);
            }
            for name in ["cache_hit", "cache_disk_hit"] {
                if let Some(flag) = gufo[name].as_bool() {
                    self.gufo.insert(name, flag.into());
                }
            }
            self.cache(&gufo["component_cache"]);
        }
    }

    pub fn response_body(body: &Value) -> Self {
        let mut usage = Self::from_responses(&body["usage"]);
        if body["timings"]["component_cache"].is_object() {
            usage.timings(&body["timings"]);
        }
        usage
    }

    // Gufo reports uncached prefill as prompt_n. These are operational
    // counts only, and do not imply a complete usage report.
    fn timing_counts(&mut self, timings: &Value) {
        let (Some(prefill), Some(cached), Some(output)) = (
            timings["prompt_n"].as_u64(),
            timings["cache_n"].as_u64(),
            timings["predicted_n"].as_u64(),
        ) else {
            return;
        };
        let Some(input) = prefill.checked_add(cached) else {
            return;
        };
        let cache = &timings["component_cache"];
        if input.checked_add(output).is_none()
            || cache
                .get("selected_tokens")
                .is_some_and(|v| v.as_u64() != Some(cached))
            || cache
                .get("prefilled_tokens")
                .is_some_and(|v| v.as_u64() != Some(prefill))
        {
            return;
        }
        self.prompt_tokens = Some(input);
        self.completion_tokens = Some(output);
        self.input_uncached = Some(prefill);
        self.input_cache_read = Some(cached);
        self.from_timings = true;
    }

    fn timings(&mut self, timings: &Value) {
        for (key, name) in [
            ("prompt_n", "prefill_tokens"),
            ("prompt_ms", "prefill_ms"),
            ("predicted_ms", "decode_ms"),
            ("prompt_per_second", "prompt_tokens_per_second"),
            ("predicted_per_second", "completion_tokens_per_second"),
            ("draft_n", "draft_tokens"),
            ("draft_n_accepted", "draft_tokens_accepted"),
            ("lookup_n", "lookup_tokens"),
            ("lookup_n_accepted", "lookup_tokens_accepted"),
        ] {
            self.metric(name, &timings[key]);
        }
        for name in [
            "prompt_per_token_ms",
            "predicted_per_token_ms",
            "draft_rounds",
            "cache_restore_ms",
            "cache_snapshot_ms",
            "cache_disk_enqueue_ms",
        ] {
            self.metric(name, &timings[name]);
        }
        if let Some(read) = self.input_cache_read {
            self.gufo.insert("cache_hit", (read > 0).into());
        }
        self.cache(&timings["component_cache"]);
    }

    // component_cache also contains host-wide counters and nested maps.
    // Only the following request-local scalar fields can enter a trace.
    fn cache(&mut self, cache: &Value) {
        for name in [
            "selection_reason",
            "deepest_live_tokens",
            "deepest_ram_tokens",
            "deepest_disk_tokens",
            "selected_tokens",
            "restored_bytes",
            "remapped_bytes",
            "prefilled_tokens",
            "captures",
            "captured_capacity_bytes",
            "borrowed_capacity_bytes",
            "copied_payload_bytes",
            "shared_payload_bytes",
        ] {
            self.metric(name, &cache[name]);
        }
    }

    fn metric(&mut self, name: &'static str, value: &Value) {
        let valid = if name.ends_with("_ms") || name.ends_with("_per_second") {
            value.as_f64().is_some_and(|x| x.is_finite() && x >= 0.0)
        } else {
            value.as_u64().is_some()
        };
        if valid {
            self.gufo.insert(name, value.clone());
        }
    }

    pub fn server_timing(&mut self, header: &str) {
        if self.gufo.is_empty() {
            return;
        }
        for item in header.split(',') {
            let Some((key, raw)) = item.trim().split_once(";dur=") else {
                continue;
            };
            let name = match key {
                "ttft" => "ttft_ms",
                "inter_token" => "mean_inter_token_ms",
                "max_inter_token" => "max_inter_token_ms",
                _ => continue,
            };
            if let Ok(ms) = raw.parse::<f64>()
                && ms.is_finite()
                && ms >= 0.0
            {
                self.gufo.entry(name).or_insert_with(|| ms.into());
            }
        }
    }
}

// Commas and semicolons in quoted descriptions cannot start metrics or parameters.
fn timing_fields(header: &str, separator: char) -> impl Iterator<Item = &str> {
    let (mut quoted, mut escaped) = (false, false);
    header.split(move |c| {
        if escaped {
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        }
        !quoted && c == separator
    })
}

mod active;
mod recent;
pub(crate) use recent::Encoded;
pub use recent::Recent;
use recent::RecentRecord;

/// Time spent in transport calls. The upload stream shares its counter with
/// the trace. Count partial waits even if a timeout or disconnect drops them.
#[derive(Default)]
pub struct WaitTime(AtomicU64);

impl WaitTime {
    fn add(&self, elapsed: Duration) {
        self.0
            .fetch_add(elapsed.as_nanos() as u64, Ordering::Relaxed);
    }

    fn elapsed(&self) -> Duration {
        Duration::from_nanos(self.0.load(Ordering::Relaxed))
    }

    pub async fn measure<F: Future>(&self, future: F) -> F::Output {
        self.measure_since(Instant::now(), future).await
    }

    async fn measure_since<F: Future>(&self, start: Instant, future: F) -> F::Output {
        struct Guard<'a>(&'a WaitTime, Instant);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.add(self.1.elapsed());
            }
        }
        let _guard = Guard(self, start);
        future.await
    }
}

#[derive(Serialize)]
struct Context {
    instructions: usize,
    messages: usize,
}

#[derive(Default, Serialize)]
struct TraceMeta {
    operation: String,
    profile: String,
    route: String,
    request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    trace_id: Option<String>,
    config_revision: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_limit: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_chars: Option<Context>,
    #[serde(skip_serializing_if = "Option::is_none")]
    app: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    check_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tenant_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    key_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    generations: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    requested_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deployment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_bytes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    upstream_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    headers_ms: Option<u128>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ttfb_ms: Option<u128>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ttft_ms: Option<u128>,
    #[serde(skip_serializing_if = "Option::is_none")]
    gateway_ttft_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    close_code: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cancel_requested: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cancel_confirmed: Option<Option<bool>>,
}

#[derive(Serialize)]
struct TraceEvent<'a> {
    service: &'static str,
    #[serde(flatten)]
    meta: &'a TraceMeta,
    #[serde(flatten)]
    diagnostics: &'a Diagnostics,
    event: &'a str,
    timestamp_ms: i64,
    outcome: &'a str,
    duration_ms: u128,
    attempts: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    attempt_id: Option<usize>,
    http_status: Option<u16>,
    output_bytes: usize,
    usage: &'a Usage,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_limit_exceeded: Option<bool>,
    usage_complete: bool,
    usage_source: &'static str,
    dropped_events: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    gateway_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    upstream_ms: Option<Option<f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sse_events: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    gateway_stream_ms: Option<f64>,
}

/// Only gateway-defined field names and reason codes. Never provider text.
#[derive(Default, Serialize)]
pub struct Diagnostics {
    #[serde(
        skip_serializing_if = "BTreeMap::is_empty",
        serialize_with = "stage_millis"
    )]
    stage_ms: BTreeMap<&'static str, Duration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wire_bytes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dialed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoding: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_encoding: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wire_output_bytes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sse_full_parse: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rejected: Vec<(&'static str, String)>,
}
// Sum before rounding. Per-chunk floating point additions can change on
// a JSON round trip and lose sub-microsecond work on long streams.
fn stage_millis<S: serde::Serializer>(
    times: &BTreeMap<&'static str, Duration>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_map(times.iter().map(|(k, t)| (k, t.as_micros() as f64 / 1000.)))
}
impl Diagnostics {
    pub fn add(&mut self, stage: &'static str, duration: Duration) {
        *self.stage_ms.entry(stage).or_default() += duration;
    }
}
pub struct Trace {
    pub quote: Option<Box<crate::pricing::Quote>>,
    pub diagnostics: Diagnostics,
    downstream: Duration,
    header_wait: Duration,
    recent: Recent,
    pub id: Uuid,
    started: Instant,
    client_wait: Arc<WaitTime>,
    upstream_wait: WaitTime,
    handed_off: Option<Instant>,
    sse_start_us: Option<u128>,
    sse_events: Option<u64>,
    first_token: bool,
    meta: TraceMeta,
    attempt: Option<Instant>,
    attempts: usize,
    tracked: bool,
    finished: bool,
    stream_outcome: Option<&'static str>,
    pub status: Option<u16>,
    pub bytes: usize,
    pub usage: Usage,
}

impl Trace {
    pub fn start(
        id: Uuid,
        revision: i64,
        recent: Recent,
        route: &crate::registry::Binding,
    ) -> Self {
        Self::begin(
            id,
            revision,
            recent,
            &route.operation,
            &route.profile,
            &route.path,
        )
    }

    // Mark resource actions separately. Never include a public or native job ID
    // in the path used by logs or metrics.
    pub fn begin(
        id: Uuid,
        revision: i64,
        recent: Recent,
        operation: &str,
        profile: &str,
        path: &str,
    ) -> Self {
        let trace = Self {
            quote: None,
            diagnostics: Diagnostics::default(),
            downstream: Duration::ZERO,
            header_wait: Duration::ZERO,
            recent,
            id,
            started: Instant::now(),
            client_wait: Arc::default(),
            upstream_wait: WaitTime::default(),
            handed_off: None,
            sse_start_us: None,
            sse_events: None,
            first_token: false,
            attempt: None,
            attempts: 0,
            tracked: false,
            finished: false,
            stream_outcome: None,
            status: None,
            bytes: 0,
            usage: Usage::default(),
            meta: TraceMeta {
                operation: operation.into(),
                profile: profile.into(),
                route: path.into(),
                request_id: id.to_string(),
                config_revision: revision,
                ..Default::default()
            },
        };
        trace.emit("request_started", "started", trace.started);
        trace
    }
    pub fn output_limit(&mut self, limit: &Value) {
        // Zero can delegate to the engine. Only report positive budgets.
        self.meta.output_limit = limit.as_u64().filter(|n| *n > 0);
    }
    pub fn context(&mut self, system: usize, messages: usize) {
        self.meta.context_chars = Some(Context {
            instructions: system,
            messages,
        });
    }
    pub fn check_mode(&mut self, stream: bool, variant: &str) {
        self.meta.app = Some("zato-check".to_owned());
        let format = if stream { "sse" } else { "json" };
        self.meta.check_mode = Some(if variant.is_empty() {
            format.to_owned()
        } else {
            format!("{format} · {variant}")
        });
    }
    pub fn task(&mut self, id: Uuid) {
        self.meta.task_id = Some(id.to_string());
    }
    pub fn identify(&mut self, tenant: &str, key: &str, app: String) {
        self.meta.app = Some(app);
        self.meta.tenant_id = Some(tenant.to_owned());
        self.meta.key_id = Some(key.to_owned());
    }
    pub fn app(&self) -> &str {
        self.meta.app.as_deref().unwrap_or("unknown")
    }
    pub fn upstream_ms(&self) -> f64 {
        self.upstream_wait.elapsed().as_secs_f64() * 1000.
    }
    pub fn elapsed(&self) -> std::time::Duration {
        self.started.elapsed()
    }

    pub fn upload_time(&self) -> Duration {
        self.client_wait.elapsed()
    }

    pub fn client_wait(&self) -> Arc<WaitTime> {
        self.client_wait.clone()
    }

    // Exclude the gap until the next downstream poll, also on early drop.
    // The full request duration remains unchanged.
    pub fn hand_off(&mut self) {
        self.handed_off = Some(Instant::now());
    }

    // Measure the relay separately from authentication, upload and routing.
    // Reuse the same boundary as the first downstream hand-off.
    pub fn start_sse(&mut self) {
        let now = Instant::now();
        self.sse_start_us = Some(self.gateway_time(now).as_micros());
        self.handed_off = Some(now);
    }

    pub async fn upstream<F: Future>(&mut self, future: F) -> F::Output {
        let start = Instant::now();
        if let Some(at) = self.handed_off.take() {
            self.downstream += start.duration_since(at);
        }
        self.upstream_wait.measure_since(start, future).await
    }

    // Wall time inside this handler (including local storage and scheduling),
    // not CPU time. Subtract waits once, before rounding to microseconds.
    fn gateway_time(&self, end: Instant) -> Duration {
        let elapsed = self.handed_off.unwrap_or(end).duration_since(self.started);
        elapsed.saturating_sub(
            self.client_wait.elapsed() + self.downstream + self.upstream_wait.elapsed(),
        )
    }

    pub fn model_revision(&mut self, model: Option<&crate::registry::Model>) {
        self.meta.model_revision = model.map(|m| m.revision.clone());
    }
    pub fn generations(&mut self, count: usize) {
        self.meta.generations = Some(count);
    }
    pub fn requested(&mut self, requested: &str, model: &str, input: usize) {
        self.meta.requested_model = Some(requested.to_owned());
        self.meta.model = Some(model.to_owned());
        self.meta.input_bytes = Some(input);
    }
    pub fn attempt(
        &mut self,
        requested: &str,
        model: &str,
        provider: &str,
        deployment: &str,
        input: usize,
    ) {
        self.attempt = Some(Instant::now());
        self.attempts += 1;
        self.requested(requested, model, input);
        self.meta.provider = Some(provider.to_owned());
        self.meta.deployment = Some(deployment.to_owned());
        self.stage("headers");
    }
    pub fn headers(&mut self, status: u16) {
        self.header_wait = self.upstream_wait.elapsed();
        self.meta.upstream_status = Some(status);
        self.stage("body");
        self.meta.headers_ms = Some(self.started.elapsed().as_millis());
    }
    pub fn record(&mut self, n: usize) {
        if self.bytes == 0 && n > 0 {
            self.meta.ttfb_ms = Some(self.started.elapsed().as_millis());
        }
        self.bytes += n;
    }
    pub fn stream_progress(
        &mut self,
        token: bool,
        terminal: Option<&'static str>,
        events: Option<u64>,
    ) {
        if token && !self.first_token {
            self.first_token = true;
            let now = Instant::now();
            self.meta.ttft_ms = Some(now.duration_since(self.started).as_millis());
            self.meta.gateway_ttft_ms = Some(self.gateway_time(now).as_micros() as f64 / 1000.);
        }
        self.sse_events = events;
        self.stream_outcome = terminal;
    }
    pub fn websocket_end(&mut self, input: usize, code: u16, outcome: &str) {
        self.meta.input_bytes = Some(input);
        self.meta.close_code = Some(code);
        self.finish(101, outcome)
    }
    pub fn retry(&mut self) {
        self.emit("attempt_finished", "connect_failed", Instant::now());
        self.attempt = None;
    }
    pub fn finish(&mut self, status: u16, outcome: &str) {
        self.status = Some(status);
        self.end(outcome);
    }
    fn end(&mut self, outcome: &str) {
        if self.finished {
            return;
        }
        self.finished = true;
        if self.tracked {
            self.recent.active.lock().unwrap().remove(&self.id);
        }
        if outcome == "operator_stopped" {
            self.meta.cancel_requested = Some(true);
            self.meta.cancel_confirmed = Some(None);
        }
        let end = Instant::now();
        let upload = self.client_wait.elapsed();
        if !upload.is_zero() {
            self.diagnostics.add("upload", upload);
        }
        if self.attempts > 0 {
            let wait = self.upstream_wait.elapsed();
            if self.meta.headers_ms.is_some() {
                self.diagnostics.add("headers", self.header_wait);
                self.diagnostics
                    .add("body", wait.saturating_sub(self.header_wait));
            } else {
                self.diagnostics.add("headers", wait);
            }
        }
        if self.status != Some(101) && (self.handed_off.is_some() || !self.downstream.is_zero()) {
            let tail = self
                .handed_off
                .map_or(Duration::ZERO, |t| end.duration_since(t));
            self.diagnostics.add("downstream", self.downstream + tail);
        }
        if self.attempt.is_some() {
            self.emit("attempt_finished", outcome, end);
            self.attempt = None;
        }
        self.emit("request_finished", outcome, end);
    }
    fn emit(&self, event: &str, outcome: &str, end: Instant) {
        if event != "request_finished" && !stderr_enabled() {
            return;
        }
        let row = RecentRecord::new(self, end, outcome);
        if event == "request_finished" {
            self.recent.record(&row);
        }
        if !stderr_enabled() {
            return;
        }
        let finished = event == "request_finished";
        let line = TraceEvent {
            service: "zato",
            meta: &self.meta,
            diagnostics: &self.diagnostics,
            event,
            timestamp_ms: row.at,
            outcome,
            duration_ms: row.ms,
            attempts: self.attempts,
            attempt_id: self.attempt.map(|_| self.attempts),
            http_status: self.status,
            output_bytes: self.bytes,
            usage: &self.usage,
            output_limit_exceeded: row.output_limit_exceeded,
            usage_complete: self.usage.complete,
            usage_source: row.usage_source,
            dropped_events: DROPPED.load(Ordering::Relaxed),
            gateway_ms: finished.then_some(row.gateway_ms),
            upstream_ms: finished.then_some(row.upstream_ms),
            sse_events: row.sse_events.filter(|_| finished),
            gateway_stream_ms: row.gateway_stream_ms.filter(|_| finished),
        };
        if LOG
            .try_send(serde_json::to_string(&line).expect("trace event"))
            .is_err()
        {
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Drop for Trace {
    fn drop(&mut self) {
        if !self.finished {
            // An SDK may stop polling as soon as it sees the terminal SSE
            // event. The transport need not have reached EOF at that point.
            if let Some(outcome) = self.stream_outcome {
                self.end(outcome);
                return;
            }
            if self.status != Some(101) && self.diagnostics.failure.is_none() {
                self.diagnostics.failure = Some("downstream_closed");
            }
            self.meta.cancel_requested = Some(self.attempt.is_some());
            self.meta.cancel_confirmed = Some(None);
            self.end(if self.status.is_some() {
                "incomplete"
            } else {
                "disconnected"
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compression_timing_rounds_only_at_serialization() {
        let mut d = Diagnostics::default();
        for _ in 0..84 {
            d.add("compress", Duration::from_nanos(500));
        }
        let row = serde_json::to_value(&d).unwrap();
        assert_eq!(row["stage_ms"]["compress"], 0.042);
        assert_eq!(
            serde_json::from_str::<Value>(&row.to_string()).unwrap(),
            row
        );
    }
    use serde_json::json;

    #[test]
    fn gateway_time_excludes_upload_retries_and_downstream_idle() {
        let recent = Recent::default();
        let mut trace = Trace::begin(Uuid::new_v4(), 1, recent.clone(), "chat", "test", "/test");
        let us = Duration::from_micros;
        trace.started -= us(40_000);
        let start = trace.started;
        trace.client_wait.add(us(8_000));
        assert_eq!(trace.gateway_time(start + us(8_123)), us(123));
        trace.attempt("m", "m", "a", "a", 0);
        trace.upstream_wait.add(us(2_000));
        trace.retry();
        trace.attempt("m", "m", "b", "b", 0);
        trace.upstream_wait.add(us(10_432));
        // The SDK stopped polling after a terminal event. Time until the
        // response is dropped belongs to neither the gateway nor upstream.
        trace.handed_off = Some(start + us(21_000));
        trace.status = Some(200);
        trace.stream_progress(true, Some("ok"), Some(1));
        drop(trace);
        let row = &recent.snapshot()[0];
        assert_eq!(row["attempts"], 2);
        assert_eq!(row["gateway_ms"], 0.568);
        assert_eq!(row["upstream_ms"], 12.432);
        assert_eq!(row["outcome"], "ok");
    }

    #[tokio::test]
    async fn cancellation_keeps_partial_waits_separate_from_gateway_time() {
        let recent = Recent::default();
        let mut trace = Trace::begin(Uuid::new_v4(), 1, recent.clone(), "chat", "test", "/test");
        trace.attempt("m", "m", "a", "a", 0);
        trace.hand_off();
        let delay = Duration::from_millis(8);
        tokio::time::sleep(delay).await;
        let pending = trace.upstream(std::future::pending::<()>());
        assert!(tokio::time::timeout(delay, pending).await.is_err());
        drop(trace);
        let row = &recent.snapshot()[0];
        let upstream = row["upstream_ms"].as_f64().unwrap();
        let gateway = row["gateway_ms"].as_f64().unwrap();
        assert!(upstream >= 7.0);
        assert!(row["ms"].as_f64().unwrap() - gateway - upstream >= 6.0);
        assert_eq!(row["outcome"], "disconnected");
    }

    #[test]
    fn operator_history_is_bounded_and_only_includes_public_identifiers() {
        let recent = Recent::default();
        for i in 1..=51 {
            let mut t = Trace::begin(
                Uuid::from_u128(i),
                1,
                recent.clone(),
                "chat",
                "hidden-profile",
                "/hidden-path",
            );
            t.identify("demo", "public-id", "app".into());
            t.finish(200, "ok");
        }
        let rows = recent.snapshot();
        assert_eq!(rows.len(), 50);
        assert_eq!(rows[0]["id"], Uuid::from_u128(51).to_string());
        assert_eq!(rows[0]["key_id"], "public-id");
        assert_eq!(rows[0]["tenant"], "demo");
        assert_eq!(rows[49]["id"], Uuid::from_u128(2).to_string());
        assert!(!json!(rows).to_string().contains("hidden"));
    }

    #[test]
    fn speech_metrics_reject_invalid_measurements_and_keep_observed_zeroes() {
        let speaker = Usage::from_speaker(
            &json!({
                "usage": {"audio_seconds":0.5},
                "timings": {"normalize_ms":-1, "embedding_ms":120001, "decode_ms":10}
            }),
            &json!({"speech_ratio":-0.1, "overlap_ratio":1.1, "clean_duration_ms":501,
                    "single_speaker":1, "noise_ratio":"1", "extra":1}),
        );
        assert_eq!(json!(speaker.service), json!({"audio_seconds":0.5}));
        let speaker = Usage::from_speaker(
            &json!({"usage": {"audio_seconds":1e300}}),
            &json!({"noise_ratio":0.0, "single_speaker":true}),
        );
        assert_eq!(
            json!(speaker.service),
            json!({"noise_ratio":0.0,"single_speaker":1})
        );
        let body = json!({"duration":-1, "segments":[], "timings":{
            "normalize_ms":1e300, "vad_ms":true, "decode_ms":"42", "diarization_ms":-1, "embedding_ms":1
        }});
        assert!(Usage::from_transcription(&body, false).service.is_empty());
        assert_eq!(
            json!(Usage::from_transcription(&body, true).service),
            json!({"diarized_segments":0,"diarized_speakers":0})
        );
        let body = json!({"timings":{"decode_ms":120000,"vad_ms":0,"diarization_ms":42}});
        assert_eq!(
            json!(Usage::from_transcription(&body, false).service),
            json!({"decode_ms":120000.0,"vad_ms":0.0})
        );
    }

    #[test]
    fn speech_timing_is_allowlisted_and_never_overwrites_body_metrics() {
        let body = json!({"duration":1.4, "usage":{"type":"duration","seconds":2},
                          "timings":{"decode_ms":0}});
        let mut usage = Usage::from_transcription(&body, true);
        usage.audio_server_timing(
            r#"other;desc="private\", vad;dur=2, x", normalize;desc=";dur=5;";dur=1.1,
               decode;dur=100, api_queue;dur=-1, upstream;dur=120001, vad;dur=NaN,
               diarization; dur = 4, embedding;dur=10, ttft;dur=2, audio_seconds;dur=5"#,
            false,
            true,
        );
        assert_eq!(
            json!(usage.service),
            json!({"audio_seconds":1.4,"decode_ms":0.0,"normalize_ms":1.1,"diarization_ms":4.0})
        );
        let body = json!({"duration":-1,"usage":{"type":"tokens","seconds":7}});
        assert!(Usage::from_transcription(&body, false).service.is_empty());
        let body = json!({"usage":{"type":"duration","seconds":0}});
        assert_eq!(
            json!(Usage::from_speaker(&body, &Value::Null).service),
            json!({"audio_seconds":0.0})
        );
    }

    #[test]
    fn missing_not_free() {
        let missing = Usage::from_chat(&Value::Null);
        assert!(missing.prompt_tokens.is_none() && !missing.complete);
        let partial = Usage::from_chat(&json!({"prompt_tokens":0}));
        assert_eq!(partial.prompt_tokens, Some(0));
        assert!(partial.completion_tokens.is_none() && !partial.complete);
        let plain = Usage::from_chat(&json!({"prompt_tokens":0,"completion_tokens":0}));
        assert!(plain.complete && plain.input_cache_read.is_none());
    }
    #[test]
    fn subset_counters_are_not_additive() {
        let usage = Usage::from_chat(
            &json!({"prompt_tokens":1250,"completion_tokens":600,"total_tokens":1850,
            "prompt_tokens_details":{"cached_tokens":250},"completion_tokens_details":{"reasoning_tokens":100}}),
        );
        assert!(usage.complete);
        assert_eq!(usage.input_uncached, Some(1000));
        assert_eq!(usage.output_text, Some(500));
        assert_eq!(usage.prompt_tokens, Some(1250));
    }
    #[test]
    fn impossible_counts_are_incomplete() {
        for raw in [
            json!({"prompt_tokens":1,"completion_tokens":2,"prompt_tokens_details":{"cached_tokens":3}}),
            json!({"prompt_tokens":1,"completion_tokens":2,"cached_tokens":3}),
            json!({"prompt_tokens":1,"completion_tokens":2,"total_tokens":4}),
            json!({"prompt_tokens":u64::MAX,"completion_tokens":1}),
            json!({"prompt_tokens":1,"completion_tokens":-1}),
        ] {
            assert!(!Usage::from_chat(&raw).complete);
        }
    }

    #[test]
    fn gufo_metrics_only_keep_numeric_request_counters() {
        let mut usage = Usage::default();
        usage.observe_chat(&json!({
            "usage": {
                "prompt_tokens":10,"completion_tokens":3,"cached_tokens":4,
                "prompt_tokens_per_second": 123.5, "completion_tokens_per_second":34,
                "draft_tokens":8, "draft_tokens_accepted":3,
                "gufo":{"cache_hit":true,"cache_disk_hit":false,"ttft_ms":11.1234,
                    "queue_ms":2.5,"prefill_ms":-3,"shared_prefix_wait_ms":"hidden",
                    "decode_ms":{"secret":"hidden"},"prefill_chunks":1.5,
                    "execution_plan":"hidden","unknown_number":99,
                    "component_cache":{"selected_tokens":4,"global_ram_bytes":999,
                        "global_spill":{"idle_bytes":888},"global_categories":{"body":"hidden"}}
                }
            },
            "timings":{"cache_snapshot_ms":2,"component_cache":{"captures":4}}
        }));
        usage.server_timing(
            "ttft;dur=11.123, inter_token;dur=7.8, max_inter_token;dur=NaN, secret;dur=2",
        );
        assert!(usage.complete);
        assert_eq!(usage.input_cache_read, Some(4));
        assert_eq!(usage.input_uncached, Some(6));
        assert_eq!(
            json!(usage.gufo),
            json!({
                "prompt_tokens_per_second":123.5,"completion_tokens_per_second":34,
                "draft_tokens":8,"draft_tokens_accepted":3,"cache_hit":true,"cache_disk_hit":false,
                "ttft_ms":11.1234,"queue_ms":2.5,"selected_tokens":4,"cache_snapshot_ms":2,
                "captures":4,"mean_inter_token_ms":7.8
            })
        );
    }

    #[test]
    fn timing_fallback_is_checked_and_yields_to_explicit_usage() {
        let mut usage = Usage::default();
        let mut frame = json!({"timings":{
            "prompt_n":3,"cache_n":5,"predicted_n":7,
            "component_cache":{"selected_tokens":5,"prefilled_tokens":3},
            "draft_n":11,"draft_n_accepted":6,"predicted_per_second":45.7
        }});
        for invalid in [json!(-1), json!(4), json!(u64::MAX)] {
            frame["timings"]["cache_n"] = invalid;
            usage.observe_chat(&frame);
            assert!(usage.prompt_tokens.is_none() && !usage.from_timings);
        }
        frame["timings"]["cache_n"] = json!(5);
        usage.observe_chat(&frame);
        assert!(usage.from_timings && !usage.complete);
        assert_eq!(usage.prompt_tokens, Some(8));
        assert_eq!(usage.completion_tokens, Some(7));
        assert_eq!(usage.input_cache_read, Some(5));
        assert_eq!(usage.input_uncached, Some(3));
        assert_eq!(usage.gufo["cache_hit"], true);
        usage.observe_chat(&json!({"usage":{
            "prompt_tokens":8,"completion_tokens":8,"prompt_tokens_details":{"cached_tokens":5},
            "completion_tokens_details":{"reasoning_tokens":3}
        }}));
        assert!(usage.complete && !usage.from_timings);
        assert_eq!(usage.completion_tokens, Some(8));
        assert_eq!(usage.output_text, Some(5));
        assert_eq!(usage.gufo["draft_tokens_accepted"], 6);
        assert_eq!(usage.gufo["completion_tokens_per_second"], 45.7);
    }

    #[test]
    fn responses_keeps_cache_writes_and_header_timings() {
        let mut usage = Usage::response_body(&json!({
            "usage":{"input_tokens":8,"output_tokens":5,
                "input_tokens_details":{"cached_tokens":0,"cache_write_tokens":8}},
            "timings":{"prompt_ms":20.1,"predicted_ms":9.2,"component_cache":{"captures":2}}
        }));
        usage.server_timing("ttft;dur=21.5, inter_token;dur=1.84, max_inter_token;dur=2.7");
        assert!(usage.complete);
        assert_eq!(usage.input_cache_read, Some(0));
        assert_eq!(usage.input_cache_write, Some(8));
        assert_eq!(usage.gufo["cache_hit"], false);
        assert_eq!(usage.gufo["ttft_ms"], 21.5);
        assert_eq!(usage.gufo["prefill_ms"], 20.1);
        assert_eq!(usage.gufo["decode_ms"], 9.2);
    }
}
