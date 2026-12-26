//! Opt-in OTLP/HTTP JSON export of completed, sanitized request summaries.
//! Never send raw log lines. The request path neither waits nor retries.
use reqwest::{
    Client, Url,
    header::{AUTHORIZATION, HeaderValue},
};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::Read,
    net::IpAddr,
    path::Path,
    sync::{
        Arc,
        atomic::{
            AtomicU64,
            Ordering::{AcqRel, Acquire, Relaxed},
        },
    },
    time::Duration,
};
use tokio::sync::mpsc;

const QUEUE: usize = 1024;
const BATCH: usize = 128;
const DELAY: Duration = Duration::from_millis(250);

#[derive(Default)]
struct State {
    // Odd generations are enabled. Re-enabling never revives older entries.
    generation: AtomicU64,
    sent: AtomicU64,
    dropped: AtomicU64,
    failed_batches: AtomicU64,
}

impl State {
    fn account(&self, count: u64, rejected: Option<u64>) {
        let lost = rejected.filter(|n| *n <= count).unwrap_or(count);
        self.sent.fetch_add(count - lost, Relaxed);
        if lost > 0 {
            self.dropped.fetch_add(lost, Relaxed);
            self.failed_batches.fetch_add(1, Relaxed);
        }
    }
}

#[derive(Clone)]
pub struct Exporter {
    destination: Url,
    queue: mpsc::Sender<(u64, Arc<crate::usage::Encoded>)>,
    state: Arc<State>,
}

impl Exporter {
    pub fn from_env() -> Result<Option<Self>, &'static str> {
        let Some(raw) = env::var_os("ZATO_OTLP_LOGS_ENDPOINT") else {
            return Ok(None);
        };
        let destination = endpoint(raw.to_str().ok_or("invalid ZATO_OTLP_LOGS_ENDPOINT")?)?;
        let bearer = env::var_os("ZATO_OTLP_BEARER_FILE")
            .map(|path| authorization(Path::new(&path)))
            .transpose()?;
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| "cannot build OTLP transport")?;
        let (queue, rx) = mpsc::channel(QUEUE);
        let state = Arc::new(State::default());
        tokio::spawn(worker(
            client,
            destination.clone(),
            bearer,
            state.clone(),
            rx,
        ));
        Ok(Some(Self {
            destination,
            queue,
            state,
        }))
    }

    pub fn destination(&self) -> &str {
        self.destination.as_str()
    }

    pub fn enabled(&self) -> bool {
        self.state.generation.load(Acquire) & 1 == 1
    }

    pub fn set_enabled(&self, enabled: bool) {
        let _ = self.state.generation.fetch_update(AcqRel, Acquire, |n| {
            (n & 1 != u64::from(enabled)).then_some(n.wrapping_add(1))
        });
    }

    pub(crate) fn record(&self, row: &Arc<crate::usage::Encoded>) {
        let n = self.state.generation.load(Acquire);
        if n & 1 == 0 {
            return;
        }
        if let Ok(slot) = self.queue.try_reserve() {
            slot.send((n, row.clone()));
        } else {
            self.state.dropped.fetch_add(1, Relaxed);
        }
    }

    pub fn dropped(&self) -> u64 {
        self.state.dropped.load(Relaxed)
    }
    pub fn sent(&self) -> u64 {
        self.state.sent.load(Relaxed)
    }
    pub fn failed_batches(&self) -> u64 {
        self.state.failed_batches.load(Relaxed)
    }
}

fn endpoint(raw: &str) -> Result<Url, &'static str> {
    let bad = "expected ZATO_OTLP_LOGS_ENDPOINT with HTTPS or loopback HTTP and /v1/logs";
    let url = Url::parse(raw).map_err(|_| bad)?;
    let host = url.host_str().ok_or(bad)?;
    let local = host
        .trim_matches(['[', ']'])
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback());
    let port = url.port_or_known_default().ok_or(bad)?;
    let origin = url.origin().ascii_serialization();
    // Exact origin comparison also rejects userinfo, aliases of literal IPs,
    // dot segments, queries and fragments. Accept explicit default ports.
    if port == 0
        || !(url.scheme() == "https" || url.scheme() == "http" && local)
        || (raw != format!("{origin}/v1/logs") && raw != format!("{origin}:{port}/v1/logs"))
    {
        return Err(bad);
    }
    Ok(url)
}

fn authorization(path: &Path) -> Result<HeaderValue, &'static str> {
    let bad = "invalid ZATO_OTLP_BEARER_FILE";
    if !path.is_absolute() || !path.symlink_metadata().map_err(|_| bad)?.is_file() {
        return Err(bad);
    }
    let mut raw = String::new();
    fs::File::open(path)
        .map_err(|_| bad)?
        .take(4097)
        .read_to_string(&mut raw)
        .map_err(|_| bad)?;
    let token = raw.trim_end_matches(['\r', '\n']);
    if raw.len() > 4096 || token.is_empty() || !token.bytes().all(|c| c.is_ascii_graphic()) {
        return Err(bad);
    }
    let mut header = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| bad)?;
    header.set_sensitive(true);
    Ok(header)
}

async fn worker(
    client: Client,
    url: Url,
    bearer: Option<HeaderValue>,
    state: Arc<State>,
    mut rx: mpsc::Receiver<(u64, Arc<crate::usage::Encoded>)>,
) {
    let mut batch = Vec::with_capacity(BATCH);
    while rx.recv_many(&mut batch, BATCH).await > 0 {
        let _ = tokio::time::timeout(DELAY, async {
            while batch.len() < BATCH {
                let left = BATCH - batch.len();
                if rx.recv_many(&mut batch, left).await == 0 {
                    break;
                }
            }
        })
        .await;
        let generation = state.generation.load(Acquire);
        let size = batch.len();
        let records = batch
            .drain(..)
            .filter(|(n, _)| *n == generation)
            .filter_map(|(_, row)| log_record(row.value()))
            .collect::<Vec<_>>();
        let count = records.len() as u64;
        state.dropped.fetch_add(size as u64 - count, Relaxed);
        if count == 0 {
            continue;
        }
        let body = json!({"resourceLogs":[{
            "resource":{"attributes":[{"key":"service.name","value":{"stringValue":"zato"}}]},
            "scopeLogs":[{"scope":{"name":"zato"},"logRecords":records}]
        }]});
        let mut request = client.post(url.clone()).json(&body);
        if let Some(value) = &bearer {
            request = request.header(AUTHORIZATION, value.clone());
        }
        if state.generation.load(Acquire) != generation {
            state.dropped.fetch_add(count, Relaxed);
            continue;
        }
        state.account(count, send(request).await);
    }
}

async fn send(request: reqwest::RequestBuilder) -> Option<u64> {
    let mut response = request.send().await.ok()?;
    if response.status() != 200 {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > 65536 - bytes.len() {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    rejected(&bytes)
}

fn rejected(bytes: &[u8]) -> Option<u64> {
    let reply: Value = serde_json::from_slice(bytes).ok()?;
    let Some(partial) = reply.as_object()?.get("partialSuccess") else {
        return Some(0);
    };
    match partial.as_object()?.get("rejectedLogRecords") {
        None => Some(0),
        Some(Value::String(n)) => n.parse().ok(),
        Some(n) => n.as_u64(),
    }
}

fn label(key: &str, value: &str) -> bool {
    if key == "key_id" {
        return value
            .strip_prefix("zk_")
            .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./:@+-".contains(&b))
        && value.parse::<IpAddr>().is_err()
        && !["zk_", "op_", "zs_", "sk-"]
            .iter()
            .any(|prefix| value.starts_with(prefix))
}

fn numeric(value: &Value) -> Option<Value> {
    if let Some(b) = value.as_bool() {
        return Some(json!({"boolValue":b}));
    }
    if let Some(n) = value.as_u64() {
        return (n <= i64::MAX as u64).then(|| json!({"intValue":n.to_string()}));
    }
    value
        .as_f64()
        .filter(|x| *x >= 0.0 && x.is_finite())
        .map(|n| json!({"doubleValue":n}))
}

fn log_record(row: &Value) -> Option<Value> {
    let nanos = row["at"].as_u64()?.checked_mul(1_000_000)?;
    let mut attributes = Vec::new();
    for key in [
        "id",
        "operation",
        "model",
        "resolved",
        "node",
        "provider",
        "tenant",
        "key_id",
        "outcome",
        "failure",
        "usage_source",
    ] {
        if let Some(s) = row[key].as_str().filter(|v| label(key, v)) {
            attributes.push(json!({"key":key,"value":{"stringValue":s}}));
        }
    }
    for (source, prefix, fields) in [
        (
            row,
            "",
            &[
                "code",
                "ms",
                "gateway_ms",
                "gateway_ttft_ms",
                "gateway_stream_ms",
                "sse_events",
                "sse_full_parse",
                "wire_bytes",
                "wire_output_bytes",
                "upstream_status",
                "retry_after_secs",
                "dialed",
                "upstream_ms",
                "headers_ms",
                "ttfb_ms",
                "ttft_ms",
                "input_bytes",
                "output_bytes",
                "attempts",
                "revision",
            ][..],
        ),
        (
            &row["stage_ms"],
            "stage_ms.",
            &[
                "auth",
                "upload",
                "inflate",
                "compress",
                "parse",
                "routing",
                "serialize",
                "connect",
                "headers",
                "body",
                "response",
                "downstream",
            ][..],
        ),
        (
            &row["usage"],
            "usage.",
            &[
                "prompt_tokens",
                "completion_tokens",
                "input_uncached",
                "input_cache_read",
                "input_cache_write",
                "output_reasoning",
                "output_text",
                "complete",
            ][..],
        ),
        (&row["usage"]["gufo"], "usage.gufo.", GUFO),
    ] {
        for &key in fields {
            if let Some(value) = numeric(&source[key]) {
                attributes.push(json!({"key":format!("{prefix}{key}"),"value":value}));
            }
        }
    }
    let (level, text) = if row["outcome"] == "ok" {
        (9, "INFO")
    } else if row["code"].as_u64().is_some_and(|s| s >= 500) {
        (17, "ERROR")
    } else {
        (13, "WARN")
    };
    Some(
        json!({"timeUnixNano":nanos.to_string(),"severityNumber":level,"severityText":text,
                "body":{"stringValue":"zato.request.finished"},"attributes":attributes}),
    )
}

// Keep this independent of new fields added to the local observer. Only these
// numeric or boolean counters may leave the process.
const GUFO: &[&str] = &[
    "prompt_tokens_per_second",
    "completion_tokens_per_second",
    "draft_tokens",
    "draft_tokens_accepted",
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
    "cache_hit",
    "cache_disk_hit",
    "lookup_tokens",
    "lookup_tokens_accepted",
    "prompt_per_token_ms",
    "predicted_per_token_ms",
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
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_cannot_smuggle_credentials_paths_or_plaintext_off_host() {
        assert!(endpoint("http://127.0.0.1:4318/v1/logs").is_ok());
        assert!(endpoint("http://[::1]:4318/v1/logs").is_ok());
        assert_eq!(
            endpoint("https://collector.example:443/v1/logs")
                .unwrap()
                .as_str(),
            "https://collector.example/v1/logs"
        );
        for raw in [
            "http://192.168.1.1/v1/logs",
            "http://127.0.0.1.example/v1/logs",
            "http://127.1:4318/v1/logs",
            "http://127.0.0.1:0/v1/logs",
            "https://secret@collector.example/v1/logs",
            "https://collector.example/v1/logs?token=hidden",
            "https://collector.example/v1/logs#hidden",
            "https://collector.example/tenant/../v1/logs",
            "https://collector.example/v1/traces",
            "file:///v1/logs",
        ] {
            assert!(endpoint(raw).is_err());
        }
    }

    #[test]
    fn bearer_is_a_single_sensitive_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("token");
        fs::write(&path, "test-only\n").unwrap();
        let header = authorization(&path).unwrap();
        assert_eq!(header, "Bearer test-only");
        assert!(header.is_sensitive());
        for invalid in ["", "test\ninjected", "Bearer value", &"x".repeat(4097)] {
            fs::write(&path, invalid).unwrap();
            assert!(authorization(&path).is_err());
        }
        assert!(authorization(Path::new("relative")).is_err());
        assert!(authorization(dir.path()).is_err());
    }

    #[test]
    fn log_has_typed_metadata_only() {
        let id = "zk_11111111111111111111111111111111";
        let row = json!({
            "at":1700000000123u64, "outcome":"ok", "tenant":"demo", "key_id":id,
            "node":"192.168.1.1", "model":"chat/default", "provider":"zs_secret.hidden",
            "code":200, "input_bytes":6, "ms":5, "ttft_ms":null,
            "gateway_ms":0.157, "upstream_ms":4.968,
            "stage_ms":{"auth":0.019,"hidden":42},"rejected":[["not_ready","hidden"]],
            "ip":"192.168.1.1", "authorization":"Bearer hidden", "body":"hidden",
            "usage":{"prompt_tokens":12,"complete":true,"output_text":"hidden",
                     "gufo":{"queue_ms":2.5,"cache_hit":false,"hidden":42}}
        });
        let log = log_record(&row).unwrap();
        assert_eq!(log["timeUnixNano"], "1700000000123000000");
        assert_eq!(log["severityNumber"], 9);
        assert_eq!(log["body"]["stringValue"], "zato.request.finished");
        let attrs = log["attributes"].as_array().unwrap();
        let attr = |name| &attrs.iter().find(|a| a["key"] == name).unwrap()["value"];
        assert_eq!(attr("key_id")["stringValue"], id);
        assert_eq!(attr("gateway_ms")["doubleValue"], 0.157);
        assert_eq!(attr("stage_ms.auth")["doubleValue"], 0.019);
        assert_eq!(attr("upstream_ms")["doubleValue"], 4.968);
        assert_eq!(attr("usage.prompt_tokens")["intValue"], "12");
        assert_eq!(attr("usage.gufo.queue_ms")["doubleValue"], 2.5);
        assert_eq!(attr("usage.gufo.cache_hit")["boolValue"], false);
        for text in [
            "hidden",
            "192.168.1.1",
            "authorization",
            "ttft_ms",
            "output_text",
        ] {
            assert!(!log.to_string().contains(text));
        }
        assert!(log_record(&json!({"at":u64::MAX})).is_none());
    }

    #[test]
    fn collector_rejections_and_malformed_replies() {
        let state = State::default();
        for (body, expected) in [
            ("{}", Some(0)),
            (r#"{"partialSuccess":{"errorMessage":"warning"}}"#, Some(0)),
            (r#"{"partialSuccess":{"rejectedLogRecords":"1"}}"#, Some(1)),
            (r#"{"partialSuccess":{"rejectedLogRecords":2}}"#, Some(2)),
            (r#"{"partialSuccess":{"rejectedLogRecords":-1}}"#, None),
            ("invalid", None),
        ] {
            let actual = rejected(body.as_bytes());
            assert_eq!(actual, expected);
            state.account(3, actual);
        }
        state.account(3, Some(99));
        assert_eq!(state.sent.load(Relaxed), 9);
        assert_eq!(state.dropped.load(Relaxed), 12);
        assert_eq!(state.failed_batches.load(Relaxed), 5);
    }

    #[tokio::test]
    async fn bounded_queue_and_consent_generation() {
        let (queue, rx) = mpsc::channel(1);
        let exporter = Exporter {
            destination: endpoint("http://127.0.0.1:4318/v1/logs").unwrap(),
            queue,
            state: Arc::default(),
        };
        let row = crate::usage::Encoded::restored(json!({"at":100,"code":200,"outcome":"ok"}));
        exporter.record(&row);
        assert!(!exporter.enabled() && rx.is_empty());
        exporter.set_enabled(true);
        exporter.record(&row);
        exporter.record(&row);
        assert_eq!(exporter.dropped(), 1);
        exporter.clone().set_enabled(false);
        exporter.set_enabled(true);
        let state = exporter.state.clone();
        let url = exporter.destination.clone();
        drop(exporter);
        worker(Client::new(), url, None, state.clone(), rx).await;
        assert_eq!(state.dropped.load(Relaxed), 2);
        assert_eq!(state.failed_batches.load(Relaxed), 0);
        assert_eq!(state.sent.load(Relaxed), 0);
    }
}
