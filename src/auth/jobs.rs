//! Durable reservations and owner bindings. Only the successful creator may
//! submit a job. A lost acknowledgement leaves its original binding intact.
use super::{Error, Identity, Result, Store, now};
use hmac_sha256::HMAC;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use subtle::ConstantTimeEq;

#[derive(Clone, Debug, PartialEq, Eq, Ord, PartialOrd)]
pub struct Owner {
    pub provider: String,
    pub deployment: String,
    pub model: String,
    pub operation: String,
    pub profile: String,
    pub signature: String,
    pub private: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub id: String,
    pub owner: Owner,
    pub upstream: Option<String>,
    pub status: String,
}

#[derive(Clone, Copy)]
pub struct JobRequest {
    key: [u8; 32],
    payload: [u8; 32],
}

impl JobRequest {
    // Equal inputs from different tenants must not leave matching digests.
    fn scoped(self, tenant: &str) -> Self {
        Self {
            key: HMAC::mac(tenant.as_bytes(), self.key),
            payload: HMAC::mac(tenant.as_bytes(), self.payload),
        }
    }
}

pub fn valid_upstream(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && !matches!(id, "." | "..")
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

fn authorize(identity: &Identity, owner: &Owner) -> Result<()> {
    let policy = &identity.policy;
    if !policy.models.contains(&owner.model)
        || !policy.operations.contains(&owner.operation)
        || !policy.providers.contains(&owner.provider)
        || policy.private_only && !owner.private
    {
        return Err(Error::JobHidden);
    }
    Ok(())
}

fn load(db: &Connection, id: &str, tenant: Option<&str>) -> Result<Job> {
    db.query_row(
        "SELECT provider,deployment,model,operation,profile,signature,private,upstream,status
         FROM jobs WHERE id=?1 AND (?2 IS NULL OR tenant_id=?2)",
        params![id, tenant],
        |r| {
            Ok(Job {
                id: id.into(),
                owner: Owner {
                    provider: r.get(0)?,
                    deployment: r.get(1)?,
                    model: r.get(2)?,
                    operation: r.get(3)?,
                    profile: r.get(4)?,
                    signature: r.get(5)?,
                    private: r.get(6)?,
                },
                upstream: r.get(7)?,
                status: r.get(8)?,
            })
        },
    )
    .optional()?
    .ok_or(Error::JobHidden)
}

fn replay(db: &Connection, identity: &Identity, request: JobRequest) -> Result<Option<Job>> {
    let row: Option<(String, Vec<u8>)> = db
        .query_row(
            "SELECT id, request_digest FROM jobs WHERE tenant_id=?1 AND key_digest=?2",
            params![identity.tenant_id, request.key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((id, digest)) = row else {
        return Ok(None);
    };
    let job = load(db, &id, Some(&identity.tenant_id))?;
    authorize(identity, &job.owner)?;
    if !bool::from(digest.ct_eq(&request.payload)) {
        return Err(Error::JobConflict);
    }
    Ok(Some(job))
}

impl Store {
    /// Bind Jobs to the credential in memory without persisting it or a reusable
    /// verifier. Derive a separate HMAC key for this purpose.
    pub fn job_credential_tag(&self, authorization: &[u8]) -> [u8; 32] {
        HMAC::mac(authorization, self.mac("zato/jobs/owner-credential/v1"))
    }

    pub fn job_request(&self, route: &str, key: &str, payload: &Value) -> JobRequest {
        // serde_json::Value uses sorted object keys, including nested objects.
        // Include the route and separate the key and request HMAC domains.
        let key = serde_json::to_string(&("jobs/key/v1", route, key)).expect("serializable key");
        let body = serde_json::to_string(&("jobs/request/v1", route, payload))
            .expect("serializable JSON payload");
        JobRequest {
            key: self.mac(&key),
            payload: self.mac(&body),
        }
    }

    pub async fn job(&self, token: String, id: String) -> Result<Job> {
        self.run(false, move |db, store| {
            let identity = store.identity(db, &token)?;
            let job = load(db, &id, Some(&identity.tenant_id))?;
            authorize(&identity, &job.owner)?;
            Ok(job)
        })
        .await
    }

    pub async fn job_replay(&self, token: String, request: JobRequest) -> Result<Option<Job>> {
        self.run(false, move |db, store| {
            let identity = store.identity(db, &token)?;
            replay(db, &identity, request.scoped(&identity.tenant_id))
        })
        .await
    }

    pub async fn job_begin(
        &self,
        token: String,
        revision: i64,
        request: JobRequest,
        owner: Owner,
    ) -> Result<(Job, bool)> {
        self.job_begin_limited(token, revision, request, owner, None)
            .await
    }

    pub async fn job_begin_limited(
        &self,
        token: String,
        revision: i64,
        request: JobRequest,
        owner: Owner,
        limit: Option<u32>,
    ) -> Result<(Job, bool)> {
        self.run(true, move |db, store| {
            let identity = store.identity(db, &token)?;
            let request = request.scoped(&identity.tenant_id);
            // Repeat lookup under BEGIN IMMEDIATE. Another submitter might
            // already have reserved the job while routing this request.
            if let Some(job) = replay(db, &identity, request)? {
                return Ok((job, false));
            }
            authorize(&identity, &owner)?;
            let current: Option<i64> = db
                .query_row(
                    "SELECT activation FROM active_config WHERE singleton=1",
                    [],
                    |r| r.get(0),
                )
                .optional()?;
            if current != Some(revision) {
                return Err(Error::Conflict);
            }
            if owner.signature.len() != 64
                || !owner.signature.bytes().all(|c| c.is_ascii_hexdigit())
            {
                return Err(Error::Invalid);
            }
            let stamp=now()?;
            if let Some(max)=limit {
                let used:i64=db.query_row("SELECT count(*) FROM jobs WHERE tenant_id=?1 AND operation=?2 AND created_at>=?3",
                    params![identity.tenant_id,owner.operation,stamp-stamp%86400],|row|row.get(0))?;
                if used>=i64::from(max){return Err(Error::JobLimit)}
            }
            let id = format!("job_{}", uuid::Uuid::new_v4().simple());
            db.execute(
                "INSERT INTO jobs(id,tenant_id,key_digest,request_digest,provider,deployment,
                    model,operation,profile,signature,private,status,created_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,'indeterminate',?12)",
                params![
                    id,
                    identity.tenant_id,
                    request.key,
                    request.payload,
                    owner.provider,
                    owner.deployment,
                    owner.model,
                    owner.operation,
                    owner.profile,
                    owner.signature,
                    owner.private,
                    stamp
                ],
            )?;
            Ok((
                Job {
                    id,
                    owner,
                    upstream: None,
                    status: "indeterminate".into(),
                },
                true,
            ))
        })
        .await
    }

    /// Only for validated replies from this job's pinned owner. Persist evidence
    /// of acceptance even if the submitting key was revoked during the request.
    #[cfg(test)]
    pub async fn job_update(&self, id: String, upstream: String, status: String) -> Result<Job> {
        self.job_transition(id, upstream, status)
            .await
            .map(|(job, _)| job)
    }

    pub async fn job_transition(
        &self,
        id: String,
        upstream: String,
        status: String,
    ) -> Result<(Job, bool)> {
        let terminal = matches!(status.as_str(), "succeeded" | "failed" | "cancelled");
        if !valid_upstream(&upstream)
            || !(terminal || matches!(status.as_str(), "queued" | "running"))
        {
            return Err(Error::Invalid);
        }
        self.run(true, move |db, _| {
            let mut row = load(db, &id, None)?;
            if row.upstream.as_ref().is_some_and(|old| *old != upstream) {
                return Err(Error::JobConflict);
            }
            let advance = match row.status.as_str() {
                "indeterminate" => true,
                "queued" => status != "queued",
                "running" => terminal,
                _ => false,
            };
            if advance {
                let changed = db.execute(
                    "UPDATE OR IGNORE jobs SET upstream=?1,status=?2 WHERE id=?3",
                    params![upstream, status, id],
                )?;
                if changed == 0 {
                    return Err(Error::JobConflict);
                }
                row.upstream = Some(upstream);
                row.status = status;
            }
            let completed = advance && row.status == "succeeded";
            Ok((row, completed))
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::Bundle;
    use serde_json::json;
    use std::{fs, path::Path, sync::Arc};

    const ROUTE: &str = "/api/v1/music/generations";
    const KEY: &str = "private-idempotency-marker";
    const PROMPT: &str = "private-lyrics-marker";

    fn store(path: &Path) -> Store {
        Store::new(path.to_owned(), "2a".repeat(32)).unwrap()
    }

    fn fixture(path: &Path) -> (Store, String, i64) {
        let db = store(&path.join("control.db"));
        let op = db.operator_key(false).unwrap()["secret"]
            .as_str()
            .unwrap()
            .to_owned();
        let bundle = Bundle::load(Path::new("docs/ZATO/examples"), true).unwrap();
        let rev = db.startup(&bundle).unwrap();
        (db, op, rev)
    }

    fn owner() -> Owner {
        Owner {
            provider: "private-lab".into(),
            deployment: "private-music".into(),
            model: "demo/music@r1".into(),
            operation: "music.generate".into(),
            profile: "zato.music-job.v1".into(),
            signature: "ab".repeat(32),
            private: true,
        }
    }

    async fn grant(db: &Store, op: &str, tenant: &str, patch: Value) -> String {
        let mut policy = json!({
            "models":["demo/music@r1","demo/music@r2"],"operations":["music.generate"],
            "providers":["private-lab"],"private_only":false,"allow_fallbacks":false,
            "max_inflight":2
        });
        for (k, v) in patch.as_object().unwrap() {
            policy[k] = v.clone();
        }
        let body = json!({"tenant_id":tenant,"expires_at":null,"policy":policy});
        let key = db
            .issue(op.to_owned(), serde_json::from_value(body).unwrap())
            .await
            .unwrap();
        key["secret"].as_str().unwrap().to_owned()
    }

    #[tokio::test]
    async fn daily_credit_survives_unknown_result_and_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let (db, op, rev) = fixture(dir.path());
        let a = grant(&db, &op, "blue", json!({})).await;
        let b = grant(&db, &op, "blue", json!({})).await;
        let x = db.job_request(ROUTE, KEY, &json!({"prompt":PROMPT}));
        let y = db.job_request(ROUTE, "different-key", &json!({"prompt":PROMPT}));
        let (one, two) = tokio::join!(
            db.job_begin_limited(a, rev, x, owner(), Some(1)),
            db.job_begin_limited(b.clone(), rev, y, owner(), Some(1))
        );
        let (won, lost, request) = if one.is_ok() {
            (one, two, x)
        } else {
            (two, one, y)
        };
        assert!(matches!(lost, Err(Error::JobLimit)));
        let (job, first) = won.unwrap();
        assert!(first);
        drop(db);
        let db = store(&dir.path().join("control.db"));
        let replay = db
            .job_begin_limited(b, rev, request, owner(), Some(1))
            .await
            .unwrap();
        assert_eq!(replay, (job, false));
    }

    #[tokio::test]
    async fn one_reservation_and_monotonic_replies_under_contention() {
        let dir = tempfile::tempdir().unwrap();
        let (db, op, rev) = fixture(dir.path());
        let token = grant(&db, &op, "blue", json!({})).await;
        let request = db.job_request(ROUTE, KEY, &json!({"prompt":PROMPT}));
        let reserve = || db.job_begin(token.clone(), rev, request, owner());
        let (left, right) = tokio::join!(reserve(), reserve());
        let (job, first) = left.unwrap();
        let (same, second) = right.unwrap();
        assert_ne!(first, second);
        assert_eq!(job, same);
        assert!(job.id.starts_with("job_"));
        assert_eq!(job.status, "indeterminate");
        assert!(job.upstream.is_none());
        let update = |s: &str| db.job_update(job.id.clone(), "upstream-1".into(), s.to_owned());
        assert_eq!(update("queued").await.unwrap().status, "queued");
        assert_eq!(update("running").await.unwrap().status, "running");
        assert_eq!(update("queued").await.unwrap().status, "running");
        let (a, b) = tokio::join!(update("succeeded"), update("cancelled"));
        let winner = a.unwrap();
        assert_eq!(winner, b.unwrap());
        assert!(matches!(winner.status.as_str(), "succeeded" | "cancelled"));
        assert_eq!(update("failed").await.unwrap(), winner);
        assert_eq!(reserve().await.unwrap(), (winner, false));
        assert_eq!(update("unknown").await, Err(Error::Invalid));
        assert_eq!(
            db.job_update(job.id, "different".into(), "failed".into())
                .await,
            Err(Error::JobConflict)
        );
    }

    #[tokio::test]
    async fn two_store_handles_share_reservation_owner_and_revocation() {
        let dir = tempfile::tempdir().unwrap();
        let (a, op, rev) = fixture(dir.path());
        // Separate connections and reader pools, one local authority.
        let b = store(&dir.path().join("control.db"));
        let token = grant(&a, &op, "blue", json!({})).await;
        let body = json!({"prompt":PROMPT});
        let req_a = a.job_request(ROUTE, KEY, &body);
        let req_b = b.job_request(ROUTE, KEY, &body);
        let other = Owner {
            deployment: "second-music".into(),
            signature: "cd".repeat(32),
            ..owner()
        };
        let (first, second) = tokio::join!(
            a.job_begin(token.clone(), rev, req_a, owner()),
            b.job_begin(token.clone(), rev, req_b, other.clone())
        );
        let (job, new_a) = first.unwrap();
        let (replay, new_b) = second.unwrap();
        assert_ne!(new_a, new_b);
        assert_eq!(job, replay);
        assert_eq!(job.owner, if new_a { owner() } else { other });
        let accepted = a
            .job_update(job.id.clone(), "upstream-1".into(), "running".into())
            .await
            .unwrap();
        assert_eq!(
            b.job(token.clone(), job.id.clone()).await.unwrap(),
            accepted
        );
        assert_eq!(
            a.job(token.clone(), job.id.clone()).await.unwrap(),
            accepted
        );
        b.revoke(
            op.clone(),
            token.split_once('.').unwrap().0.into(),
            "rotate".into(),
        )
        .await
        .unwrap();
        assert_eq!(a.job(token.clone(), job.id).await, Err(Error::Denied));
        assert_eq!(a.job_replay(token.clone(), req_a).await, Err(Error::Denied));
        assert_eq!(
            a.job_begin(token, rev, req_a, owner()).await,
            Err(Error::Denied)
        );
        let replacement = grant(&b, &op, "blue", json!({})).await;
        assert_eq!(
            a.job_begin(replacement, rev, req_a, owner()).await.unwrap(),
            (accepted, false)
        );
    }

    #[tokio::test]
    async fn current_policy_and_tenant_control_access_including_replays() {
        let dir = tempfile::tempdir().unwrap();
        let (db, op, rev) = fixture(dir.path());
        let token = grant(&db, &op, "blue", json!({})).await;
        let request = db.job_request(ROUTE, KEY, &json!({"prompt":PROMPT}));
        let other_body = db.job_request(ROUTE, KEY, &json!({"prompt":"different"}));
        let external = Owner {
            private: false,
            ..owner()
        };
        let (job, _) = db
            .job_begin(token.clone(), rev, request, external.clone())
            .await
            .unwrap();
        for patch in [
            json!({"private_only":true}),
            json!({"providers":["other"]}),
            json!({"models":["demo/music@r2"]}),
            json!({"operations":["llm.chat"]}),
        ] {
            let narrow = grant(&db, &op, "blue", patch).await;
            assert_eq!(
                db.job(narrow.clone(), job.id.clone()).await,
                Err(Error::JobHidden)
            );
            assert_eq!(
                db.job_replay(narrow, other_body).await,
                Err(Error::JobHidden)
            );
        }
        let foreign = grant(&db, &op, "red", json!({})).await;
        assert_eq!(
            db.job(foreign.clone(), job.id.clone()).await,
            Err(Error::JobHidden)
        );
        assert_eq!(db.job_replay(foreign.clone(), request).await.unwrap(), None);
        let (other, created) = db.job_begin(foreign, rev, request, external).await.unwrap();
        assert!(created && other.id != job.id);
        db.revoke(
            op.clone(),
            token.split_once('.').unwrap().0.into(),
            "rotate".into(),
        )
        .await
        .unwrap();
        assert_eq!(
            db.job(token.clone(), job.id.clone()).await,
            Err(Error::Denied)
        );
        assert_eq!(
            db.job_replay(token.clone(), request).await,
            Err(Error::Denied)
        );
        assert_eq!(
            db.job_begin(token, rev, request, owner()).await,
            Err(Error::Denied)
        );
        let active = db
            .job_update(job.id.clone(), "remote".into(), "queued".into())
            .await
            .unwrap();
        let replacement = grant(&db, &op, "blue", json!({})).await;
        assert_eq!(db.job(replacement.clone(), job.id).await.unwrap(), active);
        assert_eq!(
            db.job_replay(replacement, request).await.unwrap(),
            Some(active)
        );
        assert_eq!(
            db.job_update(other.id, "remote".into(), "running".into())
                .await,
            Err(Error::JobConflict)
        );
    }

    #[tokio::test]
    async fn original_owner_survives_alias_changes_and_reordered_json() {
        let dir = tempfile::tempdir().unwrap();
        let (db, op, rev) = fixture(dir.path());
        let token = grant(&db, &op, "blue", json!({})).await;
        let body = json!({"model":"music/default","controls":{"a":1,"b":2}});
        let request = db.job_request(ROUTE, KEY, &body);
        let (job, _) = db
            .job_begin(token.clone(), rev, request, owner())
            .await
            .unwrap();
        let next = dir.path().join("next");
        fs::create_dir_all(next.join("apps")).unwrap();
        let root = Path::new("docs/ZATO/examples");
        for app in fs::read_dir(root.join("apps")).unwrap() {
            let file = app.unwrap();
            fs::copy(file.path(), next.join("apps").join(file.file_name())).unwrap();
        }
        fs::copy(root.join("routes.yaml"), next.join("routes.yaml")).unwrap();
        let changed = fs::read_to_string(root.join("registry.yaml"))
            .unwrap()
            .replace("demo/music@r1", "demo/music@r2")
            .replace("private-music", "second-music");
        fs::write(next.join("registry.yaml"), changed).unwrap();
        let bundle = Arc::new(Bundle::load(&next, true).unwrap());
        let current = db.activate(op, rev, bundle, vec![], None).await.unwrap();
        let candidate = Owner {
            model: "demo/music@r2".into(),
            deployment: "second-music".into(),
            signature: "cd".repeat(32),
            ..owner()
        };
        let reordered =
            serde_json::from_str(r#"{"controls":{"b":2, "a":1},"model":"music/default"}"#).unwrap();
        let retry = db.job_request(ROUTE, KEY, &reordered);
        assert_eq!(
            db.job_begin(token.clone(), current, retry, candidate.clone())
                .await
                .unwrap(),
            (job, false)
        );
        let different = db.job_request(ROUTE, KEY, &json!({"model":"music/default"}));
        assert_eq!(
            db.job_replay(token.clone(), different).await,
            Err(Error::JobConflict)
        );
        assert_eq!(
            db.job_begin(token.clone(), current, different, candidate)
                .await,
            Err(Error::JobConflict)
        );
        let another_route = db.job_request("/other", KEY, &body);
        assert_eq!(
            db.job_begin(token.clone(), rev, another_route, owner())
                .await,
            Err(Error::Conflict)
        );
        assert_eq!(db.job_replay(token, another_route).await.unwrap(), None);
    }

    #[tokio::test]
    async fn upgrade_restart_and_restore_do_not_repeat_uncertain_submissions() {
        let dir = tempfile::tempdir().unwrap();
        let (db, op, rev) = fixture(dir.path());
        let token = grant(&db, &op, "blue", json!({})).await;
        let bundle = Bundle::load(Path::new("docs/ZATO/examples"), true).unwrap();
        // Simulate an existing v1 control DB with an active revision.
        db.open(false)
            .unwrap()
            .execute_batch("DROP TABLE jobs")
            .unwrap();
        assert_eq!(db.startup(&bundle).unwrap(), rev);
        let body = json!({"prompt":PROMPT});
        let request = db.job_request(ROUTE, KEY, &body);
        let (job, _) = db
            .job_begin(token.clone(), rev, request, owner())
            .await
            .unwrap();
        let snapshot = dir.path().join("snapshot.db");
        let restored = dir.path().join("restored.db");
        db.snapshot(&snapshot).unwrap();
        drop(db);
        store(&snapshot).snapshot(&restored).unwrap();
        for path in [dir.path().join("control.db"), restored] {
            let reopened = store(&path);
            assert_eq!(reopened.startup(&bundle).unwrap(), rev);
            let retry = reopened.job_request(ROUTE, KEY, &body);
            assert_eq!(
                reopened
                    .job_begin(token.clone(), rev, retry, owner())
                    .await
                    .unwrap(),
                (job.clone(), false)
            );
        }
        for entry in fs::read_dir(dir.path()).unwrap() {
            let bytes = fs::read(entry.unwrap().path()).unwrap();
            let contents = String::from_utf8_lossy(&bytes);
            for value in [KEY, PROMPT, &token, &op] {
                assert!(!contents.contains(value));
            }
        }
    }

    #[test]
    fn credential_tags_are_scoped_to_the_master_and_purpose() {
        let a = store(Path::new("unused"));
        let b = Store::new("unused".into(), "ff".repeat(32)).unwrap();
        let auth = b"Bearer test-credential";
        let tag = a.job_credential_tag(auth);
        assert_eq!(tag, a.job_credential_tag(auth));
        assert_ne!(tag, a.job_credential_tag(b"Bearer other"));
        assert_ne!(tag, b.job_credential_tag(auth));
        assert_ne!(tag, a.mac("Bearer test-credential"));
    }

    #[test]
    fn upstream_ids_are_single_path_segments() {
        for bad in [
            "",
            ".",
            "..",
            "a/b",
            "a?b",
            "#fragment",
            "%2f",
            "é",
            &"x".repeat(129),
        ] {
            assert!(!valid_upstream(bad));
        }
        assert!(valid_upstream("a.B-0_1"));
        assert!(valid_upstream(&"a".repeat(128)));
    }
}
