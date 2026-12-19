//! Private gateway protocol. A relay key is never a fallback client key.
//! Stripping the trace, or changing the receiving gateway, fails closed.
use crate::http::{Fault, INVALID, single};
use axum::http::HeaderMap;
use uuid::Uuid;

pub const LOOP: Fault = Fault(508, "routing_loop");
pub const PATH: &str = "x-zato-path";
pub const TARGET: &str = "x-zato-target";
const MAX: usize = 4;

pub fn incoming(h: &HeaderMap, here: Uuid, gateway: bool) -> Result<Vec<Uuid>, Fault> {
    let path = single(h, PATH)?;
    let target = single(h, TARGET)?;
    if !gateway {
        return if path.is_none() && target.is_none() {
            Ok(vec![])
        } else {
            Err(INVALID)
        };
    }
    let required = Fault(403, "gateway_path_required");
    if target != Some(here.to_string().as_str()) {
        return Err(required);
    }
    let mut ids = Vec::new();
    for s in path.ok_or(required)?.split(',') {
        if ids.len() >= MAX - 1 {
            return Err(LOOP);
        }
        let id = Uuid::parse_str(s).map_err(|_| INVALID)?;
        if id.to_string() != s || id.is_nil() {
            return Err(INVALID);
        }
        if id == here || ids.contains(&id) {
            return Err(LOOP);
        }
        ids.push(id);
    }
    Ok(ids)
}

pub fn outgoing(path: &[Uuid], here: Uuid, next: &str) -> Result<String, Fault> {
    let next = Uuid::parse_str(next).map_err(|_| INVALID)?;
    if path.len() + 1 >= MAX || here == next || path.contains(&next) {
        return Err(LOOP);
    }
    Ok(path
        .iter()
        .chain([&here])
        .map(Uuid::to_string)
        .collect::<Vec<_>>()
        .join(","))
}
