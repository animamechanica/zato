//! A group edit never materializes inherited node settings.
use super::{Activation, Fault, INVALID, Mutation, Prepared, Runtime, Shared, count};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeSet;

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Action {
    Create,
    Update,
    Delete,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    action: Action,
    id: String,
    limit: Option<usize>,
    reserve_for: Option<String>,
    #[serde(default)]
    add_nodes: BTreeSet<String>,
    reason: String,
}

pub(super) fn reservation(
    old: &Shared,
    state: &mut Activation,
    id: &str,
    limit: usize,
    owner: Option<String>,
) -> Result<(), Fault> {
    let fixed = old.rules.reserve_for.contains_key(id);
    if let Some(owner) = owner {
        if fixed
            || owner.len() > 128
            || !owner
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return Err(INVALID);
        }
        if owner.is_empty() {
            state.reserve_for.remove(id);
        } else {
            state.reserve_for.insert(id.to_owned(), owner);
        }
    }
    if limit < 2 && (fixed || state.reserve_for.contains_key(id)) {
        return Err(INVALID);
    }
    Ok(())
}

// The publication writer serializes edits. Close admission on just the
// moving nodes during the SQLite commit. Release even on a failed commit.
pub(super) struct Moving(Shared);

impl Drop for Moving {
    fn drop(&mut self) {
        self.0.live.lock().unwrap().moving.clear();
    }
}

impl Edit {
    pub(super) async fn prepare(
        self,
        app: &Runtime,
        old: &Shared,
    ) -> Result<(Prepared, Activation, Mutation, Moving), Fault> {
        let Self {
            action,
            id,
            limit,
            reserve_for,
            add_nodes,
            reason,
        } = self;
        if reason.trim().is_empty() || reason.len() > 512 {
            return Err(INVALID);
        }
        let registry = &old.bundle.registry;
        if action == Action::Create {
            if id.is_empty()
                || id.len() > 128
                || !id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
                || registry.capacity_groups.contains_key(&id)
                || old.sharing.reserve_for.contains_key(&id)
            {
                return Err(INVALID);
            }
        } else if !registry.capacity_groups.contains_key(&id) {
            return Err(Fault(404, "group_not_found"));
        }
        let mut state = old.activation.clone();
        let mut doc = old.bundle.document.clone();
        let reg = &mut doc["registry.yaml"];
        if action == Action::Delete {
            if registry.deployments.iter().any(|d| d.capacity_group == id)
                || old.rules.reserve_for.contains_key(&id)
                || !add_nodes.is_empty()
                || limit.is_some()
                || reserve_for.is_some()
            {
                return Err(INVALID);
            }
            reg["capacity_groups"]
                .as_object_mut()
                .ok_or(INVALID)?
                .remove(&id);
            state.reserve_for.remove(&id);
        } else {
            let limit = limit.filter(|v| (1..=65535).contains(v)).ok_or(INVALID)?;
            reservation(old, &mut state, &id, limit, reserve_for)?;
            reg["capacity_groups"][&id] = json!(limit);
            let mut found = 0;
            for d in reg["deployments"].as_array_mut().ok_or(INVALID)? {
                let node = d["id"].as_str().ok_or(INVALID)?;
                let moving = add_nodes.contains(node);
                if (moving || d["capacity_group"] == id)
                    && state
                        .settings
                        .get(node)
                        .is_some_and(|s| s.max_inflight > limit)
                {
                    return Err(INVALID);
                }
                if moving {
                    if d["capacity_group"] == id {
                        return Err(INVALID);
                    }
                    d["capacity_group"] = json!(id);
                    found += 1;
                }
            }
            if found != add_nodes.len() {
                return Err(INVALID);
            }
        }
        // Avoid staging a package for an already busy node. Admission stays
        // open during preparation, so check again under the commit guard.
        let ensure_idle = |live: &super::Live| {
            if add_nodes.iter().any(|n| count(&live.counts.nodes, n) != 0) {
                return Err(Fault(409, "node_in_use"));
            }
            Ok(())
        };
        if !add_nodes.is_empty() {
            ensure_idle(&old.live.lock().unwrap())?;
        }
        let bundle = app.stage_capacity(old, doc).await?;
        if bundle.digest != old.bundle.digest {
            state.previous_digest = Some(old.bundle.digest.clone());
        }
        let next = Prepared {
            rules: old.rules.clone(),
            bundle,
            upstreams: old.upstreams.clone(),
        };
        let mut live = old.live.lock().unwrap();
        ensure_idle(&live)?;
        live.moving = add_nodes;
        Ok((
            next,
            state,
            Mutation::Group(id, reason),
            Moving(old.clone()),
        ))
    }
}
