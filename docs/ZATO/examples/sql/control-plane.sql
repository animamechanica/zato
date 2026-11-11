-- Reference SQLite control-plane schema, not the app execution queue.
-- Enable foreign_keys on EVERY connection. WAL/disk tuning is deployment work.
PRAGMA foreign_keys = ON;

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
  activated_at INTEGER NOT NULL
);
-- Atomic activation: UPDATE ... WHERE singleton=1 AND revision_id=:expected;
-- accept only when rows_affected == 1, commit, then swap immutable live snapshot.
CREATE TABLE audit_events (
  event_id INTEGER PRIMARY KEY,
  occurred_at INTEGER NOT NULL,
  actor_id TEXT NOT NULL,
  action TEXT NOT NULL,
  target_id TEXT NOT NULL,
  details_json TEXT NOT NULL CHECK(json_valid(details_json))
);

-- Optional resource facade tables. A deployment registry must preserve retired
-- state owners for as long as referenced resources remain accessible.
CREATE TABLE resource_bindings (
  tenant_id TEXT NOT NULL REFERENCES tenants(tenant_id),
  public_id TEXT NOT NULL,
  kind TEXT NOT NULL CHECK(kind IN ('job','response','file','session')),
  owner_deployment TEXT NOT NULL,
  owner_resource_id TEXT,  -- null while initial acceptance is uncertain
  model_id TEXT NOT NULL,
  profile TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('pending','active','indeterminate','closed')),
  created_at INTEGER NOT NULL,
  expires_at INTEGER,
  CHECK(state != 'active' OR owner_resource_id IS NOT NULL),
  CHECK(expires_at IS NULL OR expires_at > created_at),
  PRIMARY KEY(tenant_id, public_id),
  UNIQUE(tenant_id, owner_deployment, kind, owner_resource_id)
);
CREATE TABLE idempotency_records (
  tenant_id TEXT NOT NULL REFERENCES tenants(tenant_id),
  operation TEXT NOT NULL,
  key_digest BLOB NOT NULL CHECK(length(key_digest) = 32),
  request_digest BLOB NOT NULL CHECK(length(request_digest) = 32),
  public_id TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL CHECK(expires_at > created_at),
  PRIMARY KEY(tenant_id, operation, key_digest),
  FOREIGN KEY(tenant_id, public_id)
    REFERENCES resource_bindings(tenant_id, public_id)
);
CREATE INDEX resource_owner_lookup ON resource_bindings(owner_deployment, state);
CREATE INDEX resource_expiry ON resource_bindings(expires_at);
CREATE INDEX key_tenant_lookup ON api_keys(tenant_id, revoked_at);
CREATE INDEX audit_time ON audit_events(occurred_at);
