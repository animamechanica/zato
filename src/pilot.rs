//! A single-model Chat snapshot. No production registry or dynamic discovery.
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    net::{IpAddr, SocketAddr},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub alias: String,
    pub model: String,
    pub policy: Policy,
    pub targets: Vec<Target>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    operations: Vec<String>,
    models: Vec<String>,
    providers: Vec<String>,
    private_only: bool,
    allow_fallbacks: bool,
    pub max_inflight: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub provider: String,
    pub deployment: String,
    pub address: SocketAddr,
    pub upstream_model: String,
    pub max_tokens: u32,
    pub processing_chain_private: bool,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Controls {
    only: Vec<String>,
    ignore: Vec<String>,
    order: Vec<String>,
    allow_fallbacks: bool,
    require_parameters: Option<bool>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Chat {
    pub model: String,
    messages: Vec<Message>,
    pub max_tokens: u32,
    #[serde(default)]
    stream: bool,
    #[serde(default, skip_serializing)]
    provider: Controls,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Message {
    role: String,
    content: String,
}

#[derive(Debug, PartialEq)]
pub enum Reject {
    Invalid,
    Hidden,
    Forbidden,
    Unavailable,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./:@+".contains(&b))
}

impl Snapshot {
    pub fn validate(&self, probe: Option<SocketAddr>) -> Result<(), &'static str> {
        if !valid_id(&self.model)
            || !valid_id(&self.alias)
            || self.alias == self.model
            || self.targets.is_empty()
            || !(1..=16).contains(&self.policy.max_inflight)
            || !self.policy.private_only
            || self.policy.allow_fallbacks
        {
            return Err("invalid pilot model or policy");
        }
        let mut ids = HashSet::new();
        for t in &self.targets {
            let ip = t.address.ip();
            let allowed = match probe {
                None => ip.is_loopback(),
                Some(pin) => {
                    t.address == pin
                        && self.targets.len() == 1
                        && matches!(ip, IpAddr::V4(v) if matches!(v.octets(), [100,64..=127,_,_]))
                }
            };
            if !allowed
                || t.address.port() == 0
                || !ids.insert(&t.deployment)
                || !valid_id(&t.provider)
                || !valid_id(&t.deployment)
                || !valid_id(&t.upstream_model)
                || !(1..=128).contains(&t.max_tokens)
            {
                return Err("invalid or unpinned pilot target");
            }
        }
        Ok(())
    }

    fn permitted(&self, target: &Target) -> bool {
        target.processing_chain_private && self.policy.providers.contains(&target.provider)
    }

    pub fn visible(&self) -> bool {
        self.policy.models.contains(&self.model)
            && self.policy.operations.iter().any(|op| op == "llm.chat")
            && self.targets.iter().any(|t| self.permitted(t))
    }

    pub fn select(
        &self,
        req: &Chat,
        provider: Option<&str>,
        deployment: Option<&str>,
    ) -> Result<&Target, Reject> {
        if req.model != self.alias && req.model != self.model
            || !self.policy.models.contains(&self.model)
        {
            return Err(Reject::Hidden);
        }
        if !self.policy.operations.iter().any(|op| op == "llm.chat") {
            return Err(Reject::Forbidden);
        }
        let c = &req.provider;
        for values in [&c.only, &c.ignore, &c.order] {
            if values.iter().collect::<HashSet<_>>().len() != values.len()
                || values
                    .iter()
                    .any(|p| !self.targets.iter().any(|t| &t.provider == p))
            {
                return Err(Reject::Invalid);
            }
        }
        let included = |p: &str| {
            (c.only.is_empty() || c.only.iter().any(|v| v == p)) && !c.ignore.iter().any(|v| v == p)
        };
        if req.stream
            || req.max_tokens == 0
            || req.messages.is_empty()
            || req
                .messages
                .iter()
                .any(|m| !matches!(m.role.as_str(), "user" | "system" | "assistant"))
            || c.allow_fallbacks
            || c.require_parameters == Some(false)
            || c.only.iter().any(|p| c.ignore.contains(p))
            || provider
                .is_some_and(|p| !included(p) || !self.targets.iter().any(|t| t.provider == p))
            || self.targets.iter().any(|t| {
                deployment == Some(&t.deployment)
                    && (!included(&t.provider) || provider.is_some_and(|p| p != t.provider))
            })
        {
            return Err(Reject::Invalid);
        }
        let mut eligible = self
            .targets
            .iter()
            .filter(|t| {
                self.permitted(t)
                    && included(&t.provider)
                    && provider.is_none_or(|p| p == t.provider)
                    && deployment.is_none_or(|d| d == t.deployment)
            })
            .peekable();
        if eligible.peek().is_none() {
            return Err(Reject::Unavailable);
        }
        eligible
            .filter(|t| req.max_tokens <= t.max_tokens)
            .min_by_key(|t| {
                (
                    c.order
                        .iter()
                        .position(|p| p == &t.provider)
                        .unwrap_or(usize::MAX),
                    &t.provider,
                    &t.deployment,
                )
            })
            .ok_or(Reject::Invalid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn snapshot() -> Snapshot {
        serde_json::from_value(json!({
            "model":"demo/chat-small@r1-q4", "alias":"chat/default",
            "policy":serde_json::from_str::<serde_json::Value>(
                include_str!("../docs/ZATO/examples/api/key-policy.json")).unwrap(),
            "targets":[{"provider":"home","deployment":"a","address":"127.0.0.1:8123",
                "upstream_model":"local","max_tokens":8,"processing_chain_private":true}]
        }))
        .unwrap()
    }
    fn chat() -> Chat {
        serde_json::from_value(json!({"model":"chat/default","max_tokens":8,
            "messages":[{"role":"user","content":"test"}]}))
        .unwrap()
    }

    #[test]
    fn private_chain_and_model_scope_filter_catalog_and_dispatch() {
        let mut s = snapshot();
        assert!(s.visible());
        s.targets[0].processing_chain_private = false;
        assert!(!s.visible());
        assert_eq!(
            s.select(&chat(), None, None).err(),
            Some(Reject::Unavailable)
        );
        s.targets[0].processing_chain_private = true;
        s.model = "new-revision".into();
        assert!(!s.visible());
        assert_eq!(s.select(&chat(), None, None).err(), Some(Reject::Hidden));
    }

    #[test]
    fn no_remote_target_without_matching_private_probe() {
        let mut s = snapshot();
        assert!(s.validate(None).is_ok());
        let addr = "100.96.42.129:8080".parse().unwrap();
        s.targets[0].address = addr;
        assert!(s.validate(None).is_err());
        assert!(s.validate(Some(addr)).is_ok());
        assert!(
            s.validate(Some("100.96.42.128:8080".parse().unwrap()))
                .is_err()
        );
        let public = "192.0.2.1:80".parse().unwrap();
        s.targets[0].address = public;
        assert!(s.validate(Some(public)).is_err());
    }

    #[test]
    fn strict_parameter_bounds_and_policy() {
        let mut s = snapshot();
        let mut q = chat();
        assert!(s.select(&q, None, None).is_ok());
        q.max_tokens = 9;
        assert_eq!(s.select(&q, None, None).err(), Some(Reject::Invalid));
        s.policy.operations.clear();
        assert_eq!(s.select(&chat(), None, None).err(), Some(Reject::Forbidden));
    }
}
