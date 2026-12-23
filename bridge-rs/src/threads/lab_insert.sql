CREATE TRIGGER lab_history_insert AFTER INSERT ON messages BEGIN
  UPDATE lab_clock SET
    appends=appends+CASE WHEN NEW.id>high_id
      AND (tail_session IS NULL OR tail_session=NEW.session_id)
      AND NEW.role IN ('user','assistant') AND NEW.active=1 AND NEW.compacted=0
      AND NEW._compressed_summary=0 AND NEW.display_kind IS NULL AND NEW.tool_calls IS NULL
      AND typeof(NEW.content)='text' AND instr(NEW.content,char(0))=0 AND {ahead}
      AND NEW.message_uid GLOB 'msg_?*'
      AND NOT EXISTS(SELECT 1 FROM messages WHERE message_uid=NEW.message_uid AND id<>NEW.id)
      AND NOT EXISTS(SELECT 1 FROM messages WHERE session_id=NEW.session_id
                     AND COALESCE(display_order,id)>=COALESCE(NEW.display_order,NEW.id) AND id<>NEW.id)
      -- a clock gone back: a report placed by its time would move
      AND NEW.timestamp>=COALESCE((SELECT timestamp FROM messages WHERE session_id=NEW.session_id AND id<>NEW.id
                                   ORDER BY COALESCE(display_order,id) DESC LIMIT 1),0)-60
    THEN 1 ELSE 0 END,
    high_id=max(high_id,NEW.id), tail_session=NEW.session_id
  WHERE singleton=1;
  SELECT CASE WHEN changes()<>1 THEN RAISE(ABORT,'missing lab history clock') END;
END
