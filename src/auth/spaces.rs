//! Pin vector spaces to the committed configuration history. An intermediate
//! revision without an alias cannot release that name for a different index.
use super::{Error, Result, Store};
use crate::registry::{Bundle, Registry, embedding};
use rusqlite::Connection;
use std::{collections::BTreeMap, sync::Arc};

#[derive(PartialEq)]
struct Space<'a> {
    model: &'a str,
    revision: &'a str,
    fingerprint: &'a str,
}

#[derive(Default)]
struct Index<'a> {
    names: BTreeMap<&'a str, Space<'a>>,
    widths: BTreeMap<&'a str, (&'a str, usize)>,
}

impl<'a> Index<'a> {
    fn new(r: &'a Registry) -> Self {
        let mut index = Self::default();
        for m in r
            .models
            .iter()
            .filter(|m| m.operations.iter().any(|op| embedding(op)))
        {
            let Some(fingerprint) = m.output_fingerprint.as_deref() else {
                continue;
            };
            let names = r
                .aliases
                .iter()
                .filter(|(_, id)| **id == m.id)
                .map(|(alias, _)| alias.as_str())
                .chain([m.id.as_str()]);
            for name in names {
                index.names.insert(
                    name,
                    Space {
                        model: &m.id,
                        revision: &m.revision,
                        fingerprint,
                    },
                );
            }
        }
        for o in r
            .deployments
            .iter()
            .flat_map(|d| &d.offerings)
            .filter(|o| embedding(&o.operation))
        {
            if let (Some(fp), Some(n)) = (&o.output_fingerprint, o.dimensions()) {
                index.widths.insert(fp, (&o.operation, n));
            }
        }
        index
    }
}

pub(super) fn check(db: &Connection, bundle: &Bundle) -> Result<()> {
    let next = Index::new(&bundle.registry);
    if next.names.is_empty() {
        return Ok(());
    }
    // Only on publication / preview. Stream one previous registry at a time.
    let mut statement = db.prepare(
        r#"SELECT json_extract(document_json, '$."registry.yaml"')
           FROM config_revisions WHERE digest != ?1 AND (
           instr(document_json,'"text.embed"') OR instr(document_json,'"audio.embed.speaker"'))"#,
    )?;
    let mut rows = statement.query([&bundle.digest])?;
    while let Some(row) = rows.next()? {
        let raw: String = row.get(0)?;
        let registry: Registry = serde_json::from_str(&raw).map_err(|_| Error::Unavailable)?;
        let old = Index::new(&registry);
        if next
            .names
            .iter()
            .any(|(name, space)| old.names.get(name).is_some_and(|s| s != space))
            || next
                .widths
                .iter()
                .any(|(fp, n)| old.widths.get(fp).is_some_and(|width| width != n))
        {
            return Err(Error::SpaceConflict);
        }
    }
    Ok(())
}

impl Store {
    pub async fn check_spaces(&self, bundle: Arc<Bundle>) -> Result<()> {
        self.run(false, move |db, _| check(db, &bundle)).await
    }
}
