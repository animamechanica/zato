//! Only admitted inference work. No bodies, secrets or per-chunk updates.
use super::{Recent, Trace};
use serde::Serialize;
use serde_json::{Value, json};
use std::time::Instant;
use tokio::sync::watch;
use uuid::Uuid;

#[derive(Clone, Serialize)]
pub(super) struct Active {
    #[serde(skip)]
    started: Instant,
    #[serde(skip)]
    stop: watch::Sender<bool>,
    trace_id: String,
    tenant: Option<String>,
    key_id: Option<String>,
    app: Option<String>,
    model: Option<String>,
    node: Option<String>,
    operation: String,
    stage: &'static str,
}

impl Recent {
    pub fn active(&self) -> Vec<Value> {
        let rows = self.active.lock().unwrap().clone();
        rows.into_iter()
            .map(|(id, r)| {
                let mut row = json!(r);
                row["id"] = json!(id.to_string());
                row["ms"] = json!(r.started.elapsed().as_millis());
                row["stopping"] = json!(*r.stop.borrow());
                row
            })
            .collect()
    }

    pub fn stop(&self, id: Uuid) -> bool {
        let guard = self.active.lock().unwrap();
        let Some(row) = guard.get(&id) else {
            return false;
        };
        row.stop.send_replace(true);
        true
    }
}

impl Trace {
    pub fn trace_id(&self) -> &str {
        self.meta
            .trace_id
            .as_deref()
            .unwrap_or(&self.meta.request_id)
    }

    pub fn link(&mut self, root: Uuid) {
        self.meta.trace_id = Some(root.to_string());
    }

    pub fn track(&mut self) -> watch::Receiver<bool> {
        let (stop, rx) = watch::channel(false);
        let m = &self.meta;
        let row = Active {
            started: self.started,
            stop,
            trace_id: self.trace_id().to_owned(),
            tenant: m.tenant_id.clone(),
            key_id: m.key_id.clone(),
            app: m.app.clone(),
            model: None,
            node: None,
            operation: m.operation.clone(),
            stage: "routing",
        };
        self.recent.active.lock().unwrap().insert(self.id, row);
        self.tracked = true;
        rx
    }

    pub fn stream_signal(&self, stage: &'static str) -> watch::Sender<bool> {
        if self.tracked
            && let Some(row) = self.recent.active.lock().unwrap().get_mut(&self.id)
        {
            row.stage = stage;
            return row.stop.clone();
        }
        // Artifact downloads have a separate job lifecycle.
        watch::channel(false).0
    }

    pub(super) fn stage(&self, stage: &'static str) {
        if self.tracked
            && let Some(row) = self.recent.active.lock().unwrap().get_mut(&self.id)
        {
            row.stage = stage;
            if stage == "headers" {
                row.model.clone_from(&self.meta.requested_model);
                row.node.clone_from(&self.meta.deployment);
            }
        }
    }
}
