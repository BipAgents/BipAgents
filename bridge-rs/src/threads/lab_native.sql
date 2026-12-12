-- Only the session bookkeeping performed by StateDb::insert_message and
-- add_usage_for_model. {same} includes every other column in this schema.
CREATE TRIGGER lab_history_native AFTER UPDATE ON sessions
WHEN NEW.rowid=OLD.rowid AND {same}
BEGIN
  UPDATE lab_clock SET native=native+1
    WHERE singleton=1 AND tail_session=NEW.id
      AND NEW.message_count=OLD.message_count+1
      AND NEW.transcript_revision=OLD.transcript_revision+1
      AND NEW.last_activity_at=NEW.ended_at
      AND NEW.ended_at=(SELECT timestamp FROM messages WHERE id=high_id AND session_id=NEW.id)
      AND OLD.api_call_count IS NEW.api_call_count
      AND OLD.input_tokens IS NEW.input_tokens AND OLD.output_tokens IS NEW.output_tokens
      AND OLD.cache_read_tokens IS NEW.cache_read_tokens AND OLD.cache_write_tokens IS NEW.cache_write_tokens
      AND OLD.reasoning_tokens IS NEW.reasoning_tokens;
  UPDATE lab_clock SET usages=usages+1
    WHERE singleton=1 AND tail_session=NEW.id
      AND OLD.message_count IS NEW.message_count AND OLD.transcript_revision IS NEW.transcript_revision
      AND OLD.ended_at IS NEW.ended_at AND NEW.last_activity_at>=OLD.last_activity_at
      AND NEW.api_call_count=OLD.api_call_count+1
      AND NEW.input_tokens>=OLD.input_tokens AND NEW.output_tokens>=OLD.output_tokens
      AND NEW.cache_read_tokens>=OLD.cache_read_tokens AND NEW.cache_write_tokens>=OLD.cache_write_tokens
      AND NEW.reasoning_tokens>=OLD.reasoning_tokens;
END;
