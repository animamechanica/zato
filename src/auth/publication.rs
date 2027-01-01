//! Re-evaluate the operator's preview inside the activation transaction.
use super::*;
use std::collections::BTreeSet;

#[derive(Serialize, Ord, PartialOrd, Eq, PartialEq)]
struct Right<'a> {
    model: &'a str,
    operation: &'a str,
    provider: &'a str,
    private: bool,
    aliases: Vec<&'a str>,
}

fn rights<'a>(bundle: &'a Bundle, p: &Policy) -> BTreeSet<Right<'a>> {
    let r = &bundle.registry;
    let mut set = BTreeSet::new();
    for d in r
        .deployments
        .iter()
        .filter(|d| d.enabled && p.providers.contains(&d.provider))
    {
        let private = r
            .provider(&d.provider)
            .is_some_and(|v| v.data_policy == "private" && v.processing_chain_private);
        for o in &d.offerings {
            if d.routes(o)
                && (private
                    || !(p.private_only
                        || crate::registry::private_audio(&o.operation, &o.profile)))
                && p.models.contains(&o.model)
                && p.operations.contains(&o.operation)
            {
                set.insert(Right {
                    model: &o.model,
                    operation: &o.operation,
                    provider: &d.provider,
                    private,
                    aliases: r
                        .aliases
                        .iter()
                        .filter(|(_, id)| **id == o.model)
                        .map(|(a, _)| a.as_str())
                        .collect(),
                });
            }
        }
    }
    set
}

pub struct Publication {
    pub previous: Arc<Bundle>,
    pub resets: Vec<String>,
    pub owners: BTreeSet<jobs::Owner>,
    pub confirmation: Option<String>,
}

impl Publication {
    pub fn report(&self, db: &Connection, next: &Bundle, revision: i64) -> Result<Value> {
        let mut query = db.prepare(
            "SELECT key_id,tenant_id,policy_json,enabled FROM api_keys
            JOIN tenants USING(tenant_id) WHERE revoked_at IS NULL
            AND (expires_at IS NULL OR expires_at>?1) ORDER BY key_id",
        )?;
        let mut rows = query.query([now()?])?;
        let mut changes = Vec::new();
        let mut required = !self.resets.is_empty();
        let mut hash = hmac_sha256::Hash::new();
        while let Some(row) = rows.next()? {
            let key = row.get::<_, String>(0)?;
            hash.update(key.as_bytes());
            let policy: Policy =
                serde_json::from_str(&row.get::<_, String>(2)?).map_err(|_| Error::Unavailable)?;
            let old = rights(&self.previous, &policy);
            let new = rights(next, &policy);
            if old == new {
                continue;
            }
            let added: Vec<_> = new.difference(&old).collect();
            let removed: Vec<_> = old.difference(&new).collect();
            required |= !added.is_empty();
            changes.push(json!({"key":key,"tenant":row.get::<_,String>(1)?,
                "enabled":row.get::<_,bool>(3)?,"added":added,"removed":removed}));
        }
        let mut jobs = db.prepare(
            "SELECT id,tenant_id,signature,deployment,provider,model,operation,profile,private FROM jobs
            WHERE status IN ('indeterminate','queued','running') ORDER BY id",
        )?;
        let mut rows = jobs.query([])?;
        let mut lost = Vec::new();
        while let Some(row) = rows.next()? {
            let owner = jobs::Owner {
                signature: row.get(2)?,
                deployment: row.get(3)?,
                provider: row.get(4)?,
                model: row.get(5)?,
                operation: row.get(6)?,
                profile: row.get(7)?,
                private: row.get(8)?,
            };
            if !self.owners.contains(&owner) {
                lost.push(json!({"id":row.get::<_,String>(0)?,"tenant":row.get::<_,String>(1)?}));
            }
        }
        required |= !lost.is_empty();
        let mut impact = json!({"changes":changes,"resets":self.resets,"jobs":lost,
            "required":required,"revision":revision,"digest":next.digest});
        hash.update(impact.to_string().as_bytes());
        impact["confirmation"] = hex(&hash.finalize()).into();
        Ok(impact)
    }
}

impl Store {
    pub async fn impact(
        &self,
        plan: Publication,
        next: Arc<Bundle>,
        revision: i64,
    ) -> Result<Value> {
        self.run(false, move |db, _| plan.report(db, &next, revision))
            .await
    }
}

// Reconstruct the only mutation delegated to the background scanner from
// committed state. Even without any live keys, a sync cannot add a route,
// change a provider, switch vector spaces, or grant itself automatic mode.
pub(super) fn check_sync(db: &Connection, next: &Bundle, state: &Activation) -> Result<()> {
    let (digest, document, details): (String, String, String) = db.query_row(
        "SELECT digest, document_json, details_json FROM active_config
         JOIN config_revisions USING(revision_id)
         JOIN audit_events ON event_id=activation WHERE singleton=1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let mut previous: Activation =
        serde_json::from_str(&details).map_err(|_| Error::Unavailable)?;
    previous.previous_digest = Some(digest);
    if json!(previous) != json!(state) {
        return Err(Error::Conflict);
    }
    let mut expected: Value = serde_json::from_str(&document).map_err(|_| Error::Unavailable)?;
    let registry = &mut expected["registry.yaml"];
    let mut edit = None;
    for (i, d) in next.registry.deployments.iter().enumerate() {
        if previous.discovery.get(&d.id) != Some(&DiscoveryMode::Auto)
            || previous.drained.contains(&d.id)
            || !d.enabled
            || !next
                .registry
                .provider(&d.provider)
                .is_some_and(|p| p.data_policy == "private" && p.processing_chain_private)
        {
            continue;
        }
        for (j, o) in d.offerings.iter().enumerate() {
            let row = &registry["deployments"][i]["offerings"][j];
            let old = row["upstream_model"].as_str().ok_or(Error::Conflict)?;
            if old == o.upstream_model {
                continue;
            }
            let family = crate::registry::revision_family(old).ok_or(Error::Conflict)?;
            if !d.routes(o)
                || !matches!(
                    o.operation.as_str(),
                    crate::registry::CHAT | crate::registry::RESPONSES
                )
                || crate::registry::revision_family(&o.upstream_model) != Some(family)
            {
                return Err(Error::Conflict);
            }
            let change = (&d.id, &o.model, &o.upstream_model);
            if edit.replace(change).is_some_and(|prior| prior != change) {
                return Err(Error::Conflict);
            }
            let changed = &mut registry["deployments"][i]["offerings"][j];
            changed["upstream_model"] = json!(o.upstream_model);
            if let Some(rate) = o.provider_pricing {
                changed["provider_pricing"] = json!(rate);
            } else {
                changed
                    .as_object_mut()
                    .ok_or(Error::Conflict)?
                    .remove("provider_pricing");
            }
            // Only refresh typed provider metadata on this exact revision change.
            // Operator hints and all routing policy must still compare equal.
            if next.document["registry.yaml"]["deployments"][i]["offerings"][j]
                .get("provider_tokens")
                .is_some()
            {
                changed["provider_tokens"] = json!(o.provider_tokens);
            }
        }
    }
    let (_, model, id) = edit.ok_or(Error::Conflict)?;
    let row = registry["models"]
        .as_array_mut()
        .and_then(|rows| rows.iter_mut().find(|r| r["id"] == *model))
        .ok_or(Error::Conflict)?;
    row["revision"] = json!(id);
    if expected != next.document {
        return Err(Error::Conflict);
    }
    Ok(())
}
