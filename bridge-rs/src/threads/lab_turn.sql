-- Only the most recent text receipt can explain a completed turn. The ordinary
-- owner tick still advances on every write, including each credited write.
ALTER TABLE lab_agent_clock ADD COLUMN turn_start INTEGER;
ALTER TABLE lab_agent_clock ADD COLUMN turn_writes INTEGER NOT NULL DEFAULT 0;
ALTER TABLE lab_agent_clock ADD COLUMN turn_bumps INTEGER NOT NULL DEFAULT 0;
ALTER TABLE lab_agent_clock ADD COLUMN turn_thread TEXT;
ALTER TABLE lab_agent_clock ADD COLUMN turn_user TEXT;
ALTER TABLE lab_agent_clock ADD COLUMN turn_run TEXT;
ALTER TABLE lab_agent_clock ADD COLUMN turn_reply TEXT;

CREATE TRIGGER IF NOT EXISTS lab_turn_bump AFTER UPDATE OF updated_at ON threads
WHEN NEW.version=OLD.version+1 AND NEW.rowid=OLD.rowid
  AND OLD.id=NEW.id AND OLD.agent=NEW.agent AND OLD.kind=NEW.kind AND NEW.kind='main'
  AND OLD.hidden=NEW.hidden AND NEW.hidden=0 AND OLD.title IS NEW.title
  AND OLD.origin IS NEW.origin AND OLD.created_at=NEW.created_at
BEGIN
  UPDATE lab_agent_clock SET turn_writes=turn_writes+1,turn_bumps=turn_bumps+1
    WHERE agent=NEW.agent AND turn_thread=NEW.id AND turn_run IS NOT NULL AND turn_bumps<2;
END;

CREATE TRIGGER IF NOT EXISTS lab_turn_reply AFTER INSERT ON notifications
WHEN NEW.type='reply' AND NEW.message_id IS NOT NULL AND NEW.state='open' AND NEW.hidden=0
BEGIN
  UPDATE lab_agent_clock SET turn_writes=turn_writes+1,turn_reply=NEW.message_id
    WHERE agent=NEW.agent AND turn_thread=NEW.thread_id AND turn_run=NEW.ref_id AND turn_reply IS NULL;
END;

CREATE TRIGGER IF NOT EXISTS lab_turn_push AFTER UPDATE OF push ON notifications
WHEN OLD.push='pending' AND NEW.push<>'pending' AND OLD.type='reply'
  AND NEW.rowid=OLD.rowid AND OLD.id=NEW.id AND OLD.agent=NEW.agent AND OLD.type=NEW.type
  AND OLD.thread_id=NEW.thread_id AND OLD.message_id=NEW.message_id AND OLD.ref_id=NEW.ref_id
  AND OLD.session_id IS NEW.session_id AND OLD.title IS NEW.title AND OLD.body_key IS NEW.body_key
  AND OLD.preview IS NEW.preview AND OLD.args IS NEW.args AND OLD.state=NEW.state
  AND OLD.created_at=NEW.created_at AND OLD.read_at IS NEW.read_at AND OLD.hidden=NEW.hidden
  AND OLD.dedupe_key IS NEW.dedupe_key
BEGIN
  UPDATE lab_agent_clock SET turn_writes=turn_writes+1
    WHERE agent=NEW.agent AND turn_thread=NEW.thread_id AND turn_run=NEW.ref_id AND turn_reply=NEW.message_id;
END;
