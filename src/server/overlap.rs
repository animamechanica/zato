//! Two generations, each the sole writer of its own snapshot. An admission
//! locks both snapshots until it publishes its increment. Releases can race
//! a reader safely (it will at worst see a larger count). No I/O in solo mode.
use super::{Fault, Live, UNAVAILABLE};
use std::{
    collections::HashMap,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Counts {
    pub global: usize,
    #[serde(default)]
    pub buffers: [usize; 2],
    pub tenants: HashMap<String, usize>,
    pub keys: HashMap<String, usize>,
    pub offers: HashMap<String, usize>,
    pub nodes: HashMap<String, usize>,
    pub groups: HashMap<String, usize>,
    pub owners: HashMap<String, usize>,
    pub streams: HashMap<String, String>,
    #[serde(default)]
    pub realtime: HashMap<String, std::collections::BTreeMap<String, String>>,
}

pub(super) struct Overlap {
    dir: PathBuf,
    own: PathBuf,
    peer: PathBuf,
}

impl Overlap {
    #[cfg(unix)]
    pub fn join(dir: &Path, first: bool) -> Self {
        let old = dir.join("old");
        let new = dir.join("new");
        let (own, peer) = if first { (old, new) } else { (new, old) };
        Self {
            dir: dir.into(),
            own,
            peer,
        }
    }

    fn publish(&self, counts: &Counts) -> io::Result<()> {
        let tmp = self.own.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec(counts)?)?;
        fs::rename(tmp, &self.own)
    }

    pub fn read(&self) -> io::Result<Counts> {
        Ok(serde_json::from_slice(&fs::read(&self.peer)?)?)
    }

    pub fn stop_one(&self, id: uuid::Uuid) -> bool {
        let id = id.to_string();
        self.read().is_ok_and(|peer| peer.streams.contains_key(&id))
            && File::create(self.dir.join(id)).is_ok()
    }
    pub fn stop(&self, key: &str) -> usize {
        let Ok(peer) = self.read() else { return 0 };
        peer.streams
            .iter()
            .filter(|(id, k)| {
                *k == key
                    && uuid::Uuid::parse_str(id).is_ok()
                    && File::create(self.dir.join(id)).is_ok()
            })
            .count()
    }
}

impl Live {
    pub(super) fn publish(&self) -> Result<(), Fault> {
        if let Some(pair) = &self.pair {
            pair.publish(&self.counts).map_err(|_| UNAVAILABLE)?;
        }
        Ok(())
    }

    pub(super) fn acquire(&self) -> Result<Option<(File, Counts)>, Fault> {
        let Some(pair) = &self.pair else {
            return Ok(None);
        };
        let lock = File::create(pair.dir.join("lock")).map_err(|_| UNAVAILABLE)?;
        lock.lock().map_err(|_| UNAVAILABLE)?;
        Ok(Some((lock, pair.read().map_err(|_| UNAVAILABLE)?)))
    }

    #[cfg(unix)]
    pub(super) fn check_stops(&self) {
        if let Some(pair) = &self.pair {
            for (id, (_, tx)) in &self.streams {
                if fs::remove_file(pair.dir.join(id.to_string())).is_ok() {
                    let _ = tx.send(true);
                }
            }
        }
    }
}

pub(super) fn count(map: &HashMap<String, usize>, key: &str) -> usize {
    map.get(key).copied().unwrap_or_default()
}

pub(super) fn merge(map: &mut HashMap<String, usize>, other: &HashMap<String, usize>) {
    for (id, n) in other {
        *map.entry(id.clone()).or_default() += n;
    }
}
