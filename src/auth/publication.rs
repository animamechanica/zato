//! Re-evaluate the operator's preview inside the activation transaction.
use super::*;
use crate::registry::SPEAKER;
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
            if o.approved
                && (private || !(p.private_only || o.operation == SPEAKER))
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
