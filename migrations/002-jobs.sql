-- Additive to control v1. A v1 snapshot taken before Jobs remains restorable.
CREATE TABLE IF NOT EXISTS jobs (
  id TEXT PRIMARY KEY NOT NULL,
  tenant_id TEXT NOT NULL REFERENCES tenants(tenant_id),
  key_digest BLOB NOT NULL CHECK(length(key_digest) = 32),
  request_digest BLOB NOT NULL CHECK(length(request_digest) = 32),
  provider TEXT NOT NULL,
  deployment TEXT NOT NULL,
  model TEXT NOT NULL,
  operation TEXT NOT NULL,
  profile TEXT NOT NULL,
  signature TEXT NOT NULL CHECK(length(signature) = 64),
  private INTEGER NOT NULL CHECK(private IN (0,1)),
  upstream TEXT,
  status TEXT NOT NULL CHECK(status IN
    ('indeterminate','queued','running','succeeded','failed','cancelled')),
  created_at INTEGER NOT NULL,
  CHECK((status = 'indeterminate') = (upstream IS NULL)),
  UNIQUE(tenant_id, key_digest),
  UNIQUE(provider, deployment, upstream)
);
CREATE INDEX IF NOT EXISTS jobs_daily ON jobs(tenant_id, operation, created_at);
