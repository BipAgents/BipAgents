-- Only installed in a laboratory bridge.db. A missing marker leaves the account read-only.
CREATE TABLE IF NOT EXISTS lab_migration (
  singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
  phase TEXT NOT NULL,
  generation INTEGER NOT NULL,
  dirty INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS lab_requests (
  agent TEXT NOT NULL,
  thread_id TEXT NOT NULL,
  client_id TEXT NOT NULL,
  input_hash TEXT NOT NULL,
  message_uid TEXT NOT NULL,
  run_id TEXT,
  PRIMARY KEY (agent, client_id)
);
CREATE TABLE IF NOT EXISTS lab_windows (
  agent TEXT NOT NULL,
  thread_id TEXT NOT NULL,
  generation INTEGER NOT NULL,
  revision INTEGER NOT NULL,
  sync_cursor TEXT NOT NULL UNIQUE,
  snapshot TEXT NOT NULL,
  PRIMARY KEY (agent, thread_id, generation, revision)
);
CREATE TABLE IF NOT EXISTS lab_deletions (
  agent TEXT NOT NULL,
  thread_id TEXT NOT NULL,
  item_id TEXT NOT NULL,
  version INTEGER NOT NULL,
  PRIMARY KEY (agent, thread_id, item_id)
);
CREATE TABLE IF NOT EXISTS lab_uploads (
  agent TEXT NOT NULL,
  upload_id TEXT NOT NULL,
  hash TEXT NOT NULL,
  result TEXT,
  PRIMARY KEY (agent,upload_id)
);
