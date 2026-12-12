-- Per account (bridge.db), per agent, one decision per producer result.
-- The temporary payload has no credentials, and disappears on publication.
CREATE TABLE IF NOT EXISTS lab_deliveries (
    agent TEXT NOT NULL,
    work_key TEXT NOT NULL,
    generation INTEGER NOT NULL,
    source_session TEXT,
    source_thread TEXT,
    thread_id TEXT NOT NULL,
    session_id TEXT,
    run_id TEXT,
    phase TEXT NOT NULL CHECK(phase IN ('writing','ready','published')),
    pending TEXT,
    reply_id TEXT,
    message_id TEXT,
    notification_id TEXT UNIQUE,
    PRIMARY KEY(agent, work_key),
    CHECK ((phase='published' AND pending IS NULL AND message_id IS NOT NULL AND notification_id IS NOT NULL)
        OR (phase<>'published' AND pending IS NOT NULL AND message_id IS NULL AND notification_id IS NULL))
);
CREATE INDEX IF NOT EXISTS lab_deliveries_pending ON lab_deliveries(agent,phase) WHERE phase<>'published';
CREATE UNIQUE INDEX IF NOT EXISTS lab_deliveries_reply ON lab_deliveries(agent,reply_id) WHERE reply_id IS NOT NULL;

-- Only new, unsent alerts. Legacy 'pending' could already have reached a phone.
CREATE INDEX IF NOT EXISTS lab_ready_alerts ON notifications(agent) WHERE push='lab:ready';
