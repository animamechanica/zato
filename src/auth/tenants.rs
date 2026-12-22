//! Operator directory. Never return credentials, verifiers or job payloads.
use super::*;

impl Store {
    /// Operator reports include retired keys. Number siblings in issue order
    /// across all periods so filtering a report never renumbers a key.
    pub fn analytics_key_names(&self, ids: &[&str]) -> Result<BTreeMap<String, String>> {
        if ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        let db = self.open(false)?;
        let mut stmt = db.prepare(
            "WITH wanted AS (SELECT value FROM json_each(?1)),
             numbered AS (
               SELECT key_id, tenant_id,
                      row_number() OVER (PARTITION BY tenant_id ORDER BY created_at, rowid) AS num,
                      count(*) OVER (PARTITION BY tenant_id) AS siblings
               FROM api_keys
               WHERE tenant_id IN (SELECT tenant_id FROM api_keys WHERE key_id IN wanted)
             )
             SELECT key_id, tenant_id, num, siblings FROM numbered WHERE key_id IN wanted",
        )?;
        let rows = stmt.query_map([json!(ids).to_string()], |row| {
            let mut name: String = row.get(1)?;
            if row.get::<_, i64>(3)? > 1 {
                name.push_str(&format!(" · {}", row.get::<_, i64>(2)?));
            }
            Ok((row.get(0)?, name))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub async fn directory(&self, operator: String, search: String, offset: u32) -> Result<Value> {
        if search.len() > 128 {
            return Err(Error::Invalid);
        }
        self.run(false, move |db, s| {
            s.operator(db,&operator)?;
            let mut query=db.prepare(
                "SELECT t.tenant_id,enabled,key_id,policy_json,expires_at
                 FROM tenants t LEFT JOIN api_keys k ON k.tenant_id=t.tenant_id
                 AND k.revoked_at IS NULL AND (k.expires_at IS NULL OR k.expires_at>?1)
                 WHERE instr(lower(t.tenant_id),lower(?2)) OR instr(k.key_id,?2)
                 ORDER BY t.tenant_id,k.rowid DESC LIMIT 26 OFFSET ?3")?;
            let mut rows=query.query(params![now()?,search,offset])?;
            let mut items=Vec::new();
            while let Some(row)=rows.next()? {
                if items.len()==25 {
                    return Ok(json!({"items":items,"more":true}));
                }
                let policy = row.get::<_, Option<String>>(3)?
                    .map(|raw| serde_json::from_str::<Policy>(&raw))
                    .transpose().map_err(|_| Error::Unavailable)?;
                items.push(json!({"tenant":row.get::<_,String>(0)?,"enabled":row.get::<_,bool>(1)?,
                 "id":row.get::<_,Option<String>>(2)?,"policy":policy,"expires":row.get::<_,Option<i64>>(4)?}));
            }
            Ok(json!({"items":items,"more":false}))
        }).await
    }

    pub async fn tenant_access(
        &self,
        operator: String,
        tenant: String,
        enabled: bool,
        reason: String,
    ) -> Result<Value> {
        if reason.trim().is_empty() || reason.len() > 512 {
            return Err(Error::Invalid);
        }
        self.run(true, move |db, s| {
            let actor = s.operator(db, &operator)?;
            if db.execute(
                "UPDATE tenants SET enabled=?2 WHERE tenant_id=?1 AND enabled<>?2",
                params![tenant, enabled],
            )? != 1
            {
                return Err(Error::Conflict);
            }
            audit(
                db,
                &actor,
                if enabled {
                    "tenant.resume"
                } else {
                    "tenant.pause"
                },
                &tenant,
                json!({"reason":reason}),
            )?;
            Ok(json!({"tenant":tenant,"enabled":enabled}))
        })
        .await
    }
}
