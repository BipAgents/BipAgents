-- Lab only. One row per presented action, replacing both entries of the JSON
-- book. The private snapshot is discarded as soon as it can no longer be used.
CREATE TABLE IF NOT EXISTS lab_held_cards (
    id TEXT NOT NULL PRIMARY KEY,
    agent TEXT NOT NULL,
    author TEXT NOT NULL CHECK(author='owner'),
    generation INTEGER NOT NULL CHECK(generation>=0),
    origin_generation INTEGER NOT NULL CHECK(origin_generation>0),
    action_hash TEXT NOT NULL,
    snapshot TEXT,
    expires REAL NOT NULL,
    choice TEXT CHECK(choice IN ('deny','once')),
    decided REAL,
    resume_run TEXT UNIQUE,
    resume_generation INTEGER,
    consumed REAL,
    receipt_hash TEXT,
    CHECK((choice IS NULL) = (decided IS NULL)),
    CHECK(decided IS NULL OR decided<expires),
    CHECK((resume_run IS NULL) = (resume_generation IS NULL)),
    CHECK(resume_run IS NULL OR (choice IS 'once' AND resume_generation>0)),
    CHECK(consumed IS NULL OR (resume_run IS NOT NULL AND consumed>=decided AND consumed<expires)),
    CHECK(receipt_hash IS NULL OR (consumed IS NOT NULL AND length(receipt_hash)=64)),
    CHECK(snapshot IS NULL OR (choice IS NOT 'deny' AND consumed IS NULL))
);
CREATE INDEX IF NOT EXISTS lab_held_pending ON lab_held_cards(generation,agent,expires) WHERE choice IS NULL;
