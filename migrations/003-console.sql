CREATE TABLE IF NOT EXISTS console_sessions (
  session_id TEXT NOT NULL PRIMARY KEY,
  operator_id TEXT NOT NULL,
  verifier BLOB NOT NULL CHECK(length(verifier) = 32),
  expires_at INTEGER NOT NULL
);
