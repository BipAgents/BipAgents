CREATE TRIGGER lab_owner_tick_notifications_UPDATE AFTER UPDATE ON notifications
-- A reply's first read changes the badge, never the private timeline.
-- Unknown schema, mixed updates and moves must still tick every owner.
WHEN NOT (
  OLD.type IS 'reply' AND OLD.state IS 'open' AND OLD.hidden IS 0
  AND OLD.thread_id IS NOT NULL AND OLD.message_id IS NOT NULL
  AND OLD.read_at IS NULL AND typeof(NEW.read_at)='text' AND length(NEW.read_at)>0
  AND OLD.rowid IS NEW.rowid AND OLD.id IS NEW.id AND OLD.agent IS NEW.agent
  AND OLD.type IS NEW.type AND OLD.thread_id IS NEW.thread_id AND OLD.message_id IS NEW.message_id
  AND OLD.ref_id IS NEW.ref_id AND OLD.session_id IS NEW.session_id AND OLD.title IS NEW.title
  AND OLD.body_key IS NEW.body_key AND OLD.preview IS NEW.preview AND OLD.args IS NEW.args
  AND OLD.state IS NEW.state AND OLD.created_at IS NEW.created_at AND OLD.hidden IS NEW.hidden
  AND OLD.push IS NEW.push AND OLD.dedupe_key IS NEW.dedupe_key
  AND OLD.push_attempts IS NEW.push_attempts
  AND (SELECT count(*) FROM pragma_table_xinfo('notifications'))=18
)
BEGIN
  INSERT INTO lab_agent_clock(agent,tick)
    SELECT owner,1 FROM (SELECT OLD.agent AS owner UNION SELECT NEW.agent) WHERE true
    ON CONFLICT(agent) DO UPDATE SET tick=tick+1;
  SELECT CASE WHEN changes()<>1+(OLD.agent<>NEW.agent) THEN RAISE(ABORT,'missing lab agent clock') END;
END
