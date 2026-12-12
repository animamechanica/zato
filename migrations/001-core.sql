CREATE TABLE tenants (
  tenant_id TEXT NOT NULL PRIMARY KEY,
  enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0,1))
);
CREATE TABLE api_keys (
  key_id TEXT NOT NULL PRIMARY KEY,
  tenant_id TEXT NOT NULL REFERENCES tenants(tenant_id),
  -- Verify a high-entropy random secret; store a keyed verifier, not bearer value.
  verifier BLOB NOT NULL CHECK(length(verifier) = 32),
  policy_json TEXT NOT NULL CHECK(json_valid(policy_json)),
  created_at INTEGER NOT NULL,
  expires_at INTEGER,
  revoked_at INTEGER,
  CHECK(expires_at IS NULL OR expires_at > created_at),
  CHECK(revoked_at IS NULL OR revoked_at >= created_at),
  UNIQUE(tenant_id, key_id)
);
CREATE TABLE config_revisions (
  revision_id INTEGER PRIMARY KEY,
  digest TEXT NOT NULL UNIQUE CHECK(length(digest) = 64),
  document_json TEXT NOT NULL CHECK(json_valid(document_json)),
  created_at INTEGER NOT NULL,
  created_by TEXT NOT NULL
);
CREATE TABLE active_config (
  singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
  revision_id INTEGER NOT NULL REFERENCES config_revisions(revision_id),
  activated_at INTEGER NOT NULL,
  activation INTEGER NOT NULL REFERENCES audit_events(event_id)
);
-- Atomic activation: UPDATE ... WHERE singleton=1 AND activation=:expected;
-- accept only when rows_affected == 1, commit, then swap immutable live snapshot.
CREATE TABLE audit_events (
  event_id INTEGER PRIMARY KEY,
  occurred_at INTEGER NOT NULL,
  actor_id TEXT NOT NULL,
  action TEXT NOT NULL,
  target_id TEXT NOT NULL,
  details_json TEXT NOT NULL CHECK(json_valid(details_json))
);

CREATE TABLE operator (
  singleton INTEGER PRIMARY KEY CHECK(singleton=1),
  key_id TEXT NOT NULL UNIQUE,
  verifier BLOB NOT NULL CHECK(length(verifier)=32),
  master_check BLOB NOT NULL CHECK(length(master_check)=32)
);
CREATE INDEX key_tenant_lookup ON api_keys(tenant_id, revoked_at);
CREATE INDEX audit_time ON audit_events(occurred_at);
PRAGMA user_version=1;
