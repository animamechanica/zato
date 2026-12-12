//! Differential runner for tests/parity.py. No server, DB or credentials.
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, BufRead};
use zato::{
    registry::Registry,
    selection::{Observations, Policy, Request, select},
};

#[derive(Deserialize)]
struct Case {
    registry: Registry,
    request: Request,
    policy: Policy,
    inflight: std::collections::HashMap<String, usize>,
    allow_fixture: bool,
    expected: Value,
}
fn main() {
    let mut count = 0;
    for line in io::stdin().lock().lines() {
        let c: Case = serde_json::from_str(&line.unwrap()).unwrap();
        let obs = Observations {
            inflight: c.inflight,
            ..Default::default()
        };
        let result=match select(&c.registry,&c.request,&c.policy,&obs,c.allow_fixture){
            Err(code)=>json!({"code":code,"reasons":[]}),
            Ok(s) if s.candidates.is_empty()=>json!({"code":"no_eligible_offering",
                "reasons":s.rejected.iter().map(|r|format!("{}:{}",r.offering,r.reason)).collect::<Vec<_>>()}),
            Ok(s)=>Value::Array(s.candidates.iter().map(|c|json!({
                "provider":c.deployment.provider,"deployment":c.deployment.id,
                "offering":c.offer.id,"model":c.offer.model,"upstream_model":c.offer.upstream_model,
                "capacity_group":c.deployment.capacity_group
            })).collect()),
        };
        count += 1;
        assert_eq!(result, c.expected, "selection case {count}");
    }
    assert!(count > 0);
    println!("PASS: {count} Python/Rust selection comparisons");
}
