//! Optional operator constraints. Never grant access beyond a certified route.
use serde::Deserialize;
use std::{
    collections::HashMap,
    time::{SystemTime, UNIX_EPOCH},
};
use zato::selection::Observations;

#[derive(Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Sharing {
    pub tenants: HashMap<String, Limits>,
    pub windows: HashMap<String, Window>,
    pub reserve_for: HashMap<String, String>,
    pub affinity: bool,
}

#[derive(Clone, Default, Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub parallel: Option<usize>,
    pub output: Option<u32>,
    pub music_per_day: Option<u32>,
}

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    // Monday = 0, UTC. The end hour is exclusive.
    pub days: Vec<i64>,
    pub start: i64,
    pub end: i64,
    pub until: Option<i64>,
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

impl Window {
    pub fn valid(&self) -> bool {
        self.start >= 0
            && self.end <= 24
            && self.start < self.end
            && !self.days.is_empty()
            && self.days.iter().all(|d| (0..7).contains(d))
    }
    pub fn next(&self, at: i64) -> Option<i64> {
        let today = at.div_euclid(86400);
        for day in today..=today + 7 {
            let start = (day * 86400 + self.start * 3600).max(at);
            if self.days.contains(&((day + 3) % 7))
                && start < day * 86400 + self.end * 3600
                && self.until.is_none_or(|t| start < t)
            {
                return Some(start);
            }
        }
        None
    }
}

impl Sharing {
    pub fn load() -> Result<Self, Box<dyn std::error::Error>> {
        let Some(path) = std::env::var_os("ZATO_SHARING_FILE") else {
            return Ok(Self::default());
        };
        let rules: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        if rules.windows.values().any(|w| !w.valid())
            || rules
                .tenants
                .values()
                .any(|t| t.output == Some(0) || t.parallel == Some(0))
        {
            return Err("invalid sharing limits or UTC hours".into());
        }
        Ok(rules)
    }
    pub fn next(&self, node: &str, at: i64) -> Option<i64> {
        self.windows.get(node).map_or(Some(at), |w| w.next(at))
    }
    pub fn apply(&self, obs: &mut Observations, tenant: &str, at: i64) {
        for (node, w) in &self.windows {
            if w.next(at) != Some(at) {
                obs.states.insert(node.clone(), "closed".into());
            }
        }
        for (group, owner) in &self.reserve_for {
            if owner != tenant {
                obs.reserved.insert(group.clone());
            }
        }
    }
}

#[test]
fn weekly_boundaries() {
    let mut w = Window {
        days: vec![0],
        start: 19,
        end: 22,
        until: None,
    };
    let monday = 4 * 86400;
    let open = monday + 19 * 3600;
    assert_eq!(w.next(monday), Some(open));
    assert_eq!(w.next(open), Some(open));
    assert_eq!(w.next(open + 10800), Some(open + 7 * 86400));
    w.until = Some(open + 100);
    assert_eq!(w.next(open + 100), None);
}
