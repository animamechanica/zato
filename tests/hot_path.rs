//! Run with cargo test --release --test hot_path -- --ignored --nocapture --test-threads=1
//! CPU includes blocking workers on Linux. No live credentials or services required.
use serde_json::json;
use std::{hint::black_box, time::Instant};
use zato::{
    auth::{Grant, Store},
    registry::Registry,
    selection::{Observations, Policy, Request, select},
    usage::{Recent, Trace},
};

fn cpu() -> Option<f64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let fields = stat.rsplit_once(')')?.1.split_whitespace();
    let hz = std::process::Command::new("getconf")
        .arg("CLK_TCK")
        .output()
        .ok()?;
    let hz: f64 = std::str::from_utf8(&hz.stdout).ok()?.trim().parse().ok()?;
    Some(
        fields
            .skip(11)
            .take(2)
            .map(|v| v.parse::<f64>().unwrap())
            .sum::<f64>()
            / hz,
    )
}

fn measure(label: &str, n: usize, mut run: impl FnMut()) {
    for _ in 0..10 {
        run()
    }
    let before = cpu();
    let start = Instant::now();
    for _ in 0..n {
        run()
    }
    let elapsed = start.elapsed().as_secs_f64();
    let us = 1e6 / n as f64;
    let cpu = before
        .zip(cpu())
        .filter(|(a, b)| b - a >= 0.05)
        .map_or(String::new(), |(a, b)| {
            format!(" cpu={:.3}us", (b - a) * us)
        });
    println!("{label} n={n} wall={:.3}us{cpu}", elapsed * us);
}

fn policy(model: &str) -> Policy {
    Policy {
        gateway: false,
        operations: vec!["llm.chat".into()],
        models: vec![model.into()],
        providers: vec!["local".into()],
        private_only: true,
        allow_fallbacks: false,
        max_inflight: 8,
    }
}

#[test]
#[ignore = "release microbenchmark"]
fn stages() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("control.db"), "01".repeat(32)).unwrap();
    let operator = store.operator_key(false).unwrap()["secret"]
        .as_str()
        .unwrap()
        .to_owned();
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let policy = policy("test");
    let raw = serde_json::to_string(&policy).unwrap();
    let grant = Grant {
        tenant_id: "example".into(),
        new_tenant: None,
        expires_at: None,
        policy,
    };
    let key = rt.block_on(store.issue(operator.clone(), grant)).unwrap()["secret"]
        .as_str()
        .unwrap()
        .to_owned();
    measure("parse+schema", 100_000, || {
        assert!(
            serde_json::from_str::<Policy>(black_box(&raw))
                .unwrap()
                .valid()
        );
    });
    let db = rusqlite::Connection::open(store.path()).unwrap();
    let id = key.split_once('.').unwrap().0;
    measure("sqlite lookup only", 50_000, || {
        let row: String = db
            .query_row(
                "SELECT policy_json FROM api_keys JOIN tenants USING(tenant_id)
             WHERE key_id=?1 AND enabled=1 AND revoked_at IS NULL",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        black_box(row);
    });
    measure("auth pair", 20_000, || {
        rt.block_on(async {
            let first = store.authenticate(key.clone()).await.unwrap();
            assert!(first == store.authenticate(key.clone()).await.unwrap());
        })
    });
    let mut policy = crate::policy("test");
    policy.models = (0..128).map(|i| format!("test/model-{i}")).collect();
    let grant = Grant {
        tenant_id: "example".into(),
        new_tenant: None,
        expires_at: None,
        policy,
    };
    let key = rt.block_on(store.issue(operator, grant)).unwrap()["secret"]
        .as_str()
        .unwrap()
        .to_owned();
    measure("auth pair/128 models", 5000, || {
        rt.block_on(async {
            let first = store.authenticate(key.clone()).await.unwrap();
            assert!(first == store.authenticate(key.clone()).await.unwrap());
        })
    });
    let recent = Recent::default();
    measure("trace and recent", 100_000, || {
        let mut t = Trace::begin(
            uuid::Uuid::nil(),
            1,
            recent.clone(),
            "llm.chat",
            "openai.chat.v1",
            "/v1/chat/completions",
        );
        t.identify("example", "test", "example".into());
        t.attempt("chat/default", "test", "local", "node", 1024);
        t.headers(200);
        t.record(1024);
        t.finish(200, "ok");
    });
    assert_eq!(recent.snapshot().len(), 50);
}

#[test]
#[ignore = "release microbenchmark"]
fn registry_scale() {
    for n in [10usize, 100, 1000, 10000] {
        let models: Vec<_> = (0..n)
            .map(|i| json!({"id":format!("m{i}"),"revision":"v1","operations":["llm.chat"]}))
            .collect();
        let offers: Vec<_> = (0..n)
            .map(|i| {
                json!({
                    "id":format!("o{i}"),"model":format!("m{i}"),"operation":"llm.chat",
                    "profile":"openai.chat.v1","upstream_model":"test","approved":true,
                    "parameters":[],"features":[],"limits":{"max_input_bytes":4096,"max_inflight":2}
                })
            })
            .collect();
        let r: Registry = serde_json::from_value(json!({
            "fixture_only":true,"aliases":{},"models":models,
            "providers":[{"id":"local","data_policy":"private","processing_chain_private":true}],
            "capacity_groups":{"shared":8},
            "deployments":[{"id":"node","app":"chat","provider":"local","auth":{"mode":"none"},
                "base_url":"http://127.0.0.1","enabled":true,"capacity_group":"shared",
                "observed_state":"ready","offerings":offers}]
        }))
        .unwrap();
        let q = Request {
            model: format!("m{}", n - 1),
            operation: "llm.chat".into(),
            profile: "openai.chat.v1".into(),
            ..Default::default()
        };
        let p = policy(&q.model);
        let obs = Observations::default();
        measure(&format!("route/{n}"), (2_000_000 / n).max(2000), || {
            let result = select(black_box(&r), &q, &p, &obs, true).unwrap();
            assert_eq!(result.candidates[0].offer.model, q.model);
        });
    }
}
