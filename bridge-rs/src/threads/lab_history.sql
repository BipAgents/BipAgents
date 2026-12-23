-- Only counters and the session of the last insert, in the existing profile clock.
-- `appends`: the ticks of writes that only add at the end. Keep the high-water mark
-- even after deletion. REPLACE need not fire DELETE.
ALTER TABLE lab_clock ADD COLUMN high_id INTEGER NOT NULL DEFAULT 0;
ALTER TABLE lab_clock ADD COLUMN tail_session TEXT;
ALTER TABLE lab_clock ADD COLUMN appends INTEGER NOT NULL DEFAULT 0;
-- Read by 1.3.1 on a place put back.
ALTER TABLE lab_clock ADD COLUMN counts INTEGER NOT NULL DEFAULT 0;
ALTER TABLE lab_clock ADD COLUMN native INTEGER NOT NULL DEFAULT 0;
ALTER TABLE lab_clock ADD COLUMN usages INTEGER NOT NULL DEFAULT 0;
UPDATE lab_clock SET high_id=COALESCE((SELECT MAX(id) FROM messages),0);
CREATE INDEX lab_history_uid ON messages(message_uid);
CREATE INDEX lab_history_order ON messages(session_id,COALESCE(display_order,id));

CREATE TRIGGER lab_history_move AFTER UPDATE ON messages WHEN NEW.id<>OLD.id BEGIN
  UPDATE lab_clock SET high_id=max(high_id,NEW.id) WHERE singleton=1;
  SELECT CASE WHEN changes()<>1 THEN RAISE(ABORT,'missing lab history clock') END;
END;
