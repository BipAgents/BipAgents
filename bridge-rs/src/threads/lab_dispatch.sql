-- Private lab, one bridge.db per account. The payload is temporary, never a
-- second copy of the message or its bytes. Preserve seq across offline repair.
CREATE TABLE IF NOT EXISTS lab_dispatch (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    agent TEXT NOT NULL,
    client_id TEXT NOT NULL,
    message_uid TEXT NOT NULL UNIQUE,
    generation INTEGER NOT NULL CHECK (generation >= 0),
    session_id TEXT NOT NULL,
    target_run TEXT,
    phase TEXT NOT NULL CHECK (phase IN ('accepted','reserved','started','needs_review','cancelled')),
    plan TEXT,
    UNIQUE (agent,client_id),
    CHECK ((phase IN ('accepted','reserved')) = (plan IS NOT NULL))
);
CREATE INDEX IF NOT EXISTS lab_pending ON lab_dispatch(agent,seq)
    WHERE phase IN ('accepted','reserved');
CREATE TRIGGER IF NOT EXISTS lab_cancel_send AFTER DELETE ON thread_sends
BEGIN
    UPDATE lab_dispatch SET phase='cancelled',plan=NULL
    WHERE agent=OLD.agent AND client_id=OLD.client_id AND 'm_'||message_uid=OLD.message_id
      AND phase IN ('accepted','reserved');
END;
