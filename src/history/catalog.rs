//! Keep catalog changes separate from request bodies and keys.
use super::*;
use rusqlite::OptionalExtension;
use std::collections::{BTreeMap, BTreeSet};

impl History {
    pub fn catalog(&self, node: &str, ids: Option<&BTreeSet<String>>) -> Result<Vec<Value>> {
        let mut db = self.connect(ids.is_some())?;
        if let Some(ids) = ids {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let raw: Option<String> = tx
                .query_row("SELECT ids FROM catalogs WHERE node=?1", [node], |r| {
                    r.get(0)
                })
                .optional()?;
            if let Some(raw) = raw {
                let old: BTreeSet<String> =
                    serde_json::from_str(&raw).map_err(|_| Error::InvalidQuery)?;
                let mut removed = old.difference(ids).collect::<BTreeSet<_>>();
                let mut added = ids.difference(&old).collect::<BTreeSet<_>>();
                let unique = |names: &BTreeSet<String>| {
                    let mut map = BTreeMap::<String, Vec<String>>::new();
                    for name in names {
                        if let Some(family) = crate::registry::revision_family(name) {
                            map.entry(family.to_string())
                                .or_default()
                                .push(name.clone());
                        }
                    }
                    map
                };
                let before = unique(&old);
                let at = now();
                let save = |kind: &str, id: &str, previous: Option<&str>| {
                    tx.execute(
                    "INSERT INTO catalog_events(node,at,kind,model,previous) VALUES(?1,?2,?3,?4,?5)",
                    params![node,at,kind,id,previous])
                };
                for (family, new) in unique(ids) {
                    if let Some(prev) = before.get(&family)
                        && prev.len() == 1
                        && new.len() == 1
                        && prev != &new
                    {
                        save("changed", &new[0], Some(&prev[0]))?;
                        removed.remove(&prev[0]);
                        added.remove(&new[0]);
                    }
                }
                for name in removed {
                    save("removed", name, None)?;
                }
                for name in added {
                    save("added", name, None)?;
                }
                tx.execute(
                    "DELETE FROM catalog_events WHERE node=?1 AND rowid NOT IN
                    (SELECT rowid FROM catalog_events WHERE node=?1 ORDER BY rowid DESC LIMIT 200)",
                    [node],
                )?;
            }
            tx.execute(
                "INSERT OR REPLACE INTO catalogs(node,ids) VALUES(?1,?2)",
                params![node, json!(ids).to_string()],
            )?;
            tx.commit()?;
        }
        let mut query=db.prepare("SELECT at,kind,model,previous FROM catalog_events WHERE node=?1 ORDER BY rowid DESC LIMIT 200")?;
        query
            .query_map([node], |r| {
                Ok(json!({"at":r.get::<_,i64>(0)?,"kind":r.get::<_,String>(1)?,
            "model":r.get::<_,String>(2)?,"previous":r.get::<_,Option<String>>(3)?}))
            })?
            .collect()
    }

    pub fn coverage(&self, start: i64, end: i64, step: i64) -> Result<(Vec<i64>, Vec<i64>)> {
        if start < 0
            || step <= 0
            || end <= start
            || (end - start) % step != 0
            || (end - start) / step > 4096
        {
            return Err(Error::InvalidQuery);
        }
        // Old uptime rows lack a version and durable loss accounting.
        let mut conn = self.connect(false)?;
        let db = conn.transaction()?;
        let mut seen = vec![0; ((end - start) / step) as usize];
        let mut q =
            db.prepare("SELECT first,last FROM collector WHERE version=2 AND first<?2 AND last>?1 ORDER BY first")?;
        let mut rows = q.query([start, end])?;
        let mut cursor = start;
        while let Some(row) = rows.next()? {
            let mut at = row.get::<_, i64>(0)?.max(cursor);
            let stop = row.get::<_, i64>(1)?.min(end);
            while at < stop {
                let i = ((at - start) / step) as usize;
                let next = stop.min(start + (i as i64 + 1) * step);
                seen[i] += next - at;
                at = next;
            }
            cursor = cursor.max(stop);
        }
        let mut lost = vec![0; seen.len()];
        let mut query = db.prepare("SELECT at,n FROM losses WHERE at>=?1 AND at<?2")?;
        let mut rows = query.query([start, end])?;
        while let Some(row) = rows.next()? {
            let i = ((row.get::<_, i64>(0)? - start) / step) as usize;
            lost[i] += row.get::<_, i64>(1)?;
        }
        Ok((seen, lost))
    }
}
