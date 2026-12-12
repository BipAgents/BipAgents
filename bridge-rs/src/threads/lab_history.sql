-- Only counters and the session of the last insert, in the existing profile clock.
-- Keep the high-water mark even after deletion. REPLACE need not fire DELETE.
ALTER TABLE lab_clock ADD COLUMN high_id INTEGER NOT NULL DEFAULT 0;
ALTER TABLE lab_clock ADD COLUMN tail_session TEXT;
ALTER TABLE lab_clock ADD COLUMN appends INTEGER NOT NULL DEFAULT 0;
ALTER TABLE lab_clock ADD COLUMN counts INTEGER NOT NULL DEFAULT 0;
UPDATE lab_clock SET high_id=COALESCE((SELECT MAX(id) FROM messages),0);
CREATE INDEX lab_history_uid ON messages(message_uid);
CREATE INDEX lab_history_order ON messages(session_id,COALESCE(display_order,id));

CREATE TRIGGER lab_history_move AFTER UPDATE ON messages WHEN NEW.id<>OLD.id BEGIN
  UPDATE lab_clock SET high_id=max(high_id,NEW.id) WHERE singleton=1;
  SELECT CASE WHEN changes()<>1 THEN RAISE(ABORT,'missing lab history clock') END;
END;

-- Native text turns
ALTER TABLE lab_clock ADD COLUMN native INTEGER NOT NULL DEFAULT 0;
ALTER TABLE lab_clock ADD COLUMN usages INTEGER NOT NULL DEFAULT 0;
DROP TRIGGER IF EXISTS lab_history_insert;
CREATE TRIGGER lab_history_insert AFTER INSERT ON messages BEGIN
  UPDATE lab_clock SET
    appends=appends+CASE WHEN NEW.id>high_id
      AND (tail_session IS NULL OR tail_session=NEW.session_id)
      AND NEW.role IN ('user','assistant') AND NEW.active=1 AND NEW.compacted=0
      AND NEW._compressed_summary=0 AND NEW.display_kind IS NULL AND NEW.tool_calls IS NULL
      -- Machine notes can restart a turn or replace a much earlier row.
      AND typeof(NEW.content)='text' AND instr(NEW.content,char(0))=0
      -- The native bridge prefixes a single clock line. Reject a second
      -- note, a multiline prefix, rescue input and carried/steered words.
      AND (instr(NEW.content,'<!--')=0 OR (
        NEW.role='user' AND NEW.content GLOB '<!--bip:now ?*-->'||char(10)||'?*'
        AND instr(NEW.content,char(10))=instr(NEW.content,'-->')+3
        AND instr(substr(NEW.content,2),'<!--')=0))
      AND instr(NEW.content,'[bipagents:')=0 AND instr(NEW.content,'[OUT-OF-BAND USER MESSAGE')=0
      AND NEW.message_uid GLOB 'msg_?*'
      AND NOT EXISTS(SELECT 1 FROM messages WHERE message_uid=NEW.message_uid AND id<>NEW.id)
      AND NOT EXISTS(SELECT 1 FROM messages WHERE session_id=NEW.session_id
                     AND COALESCE(display_order,id)>=COALESCE(NEW.display_order,NEW.id) AND id<>NEW.id)
    THEN 1 ELSE 0 END,
    high_id=max(high_id,NEW.id), tail_session=NEW.session_id
  WHERE singleton=1;
  SELECT CASE WHEN changes()<>1 THEN RAISE(ABORT,'missing lab history clock') END;
END;
