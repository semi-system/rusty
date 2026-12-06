-- no-transaction
-- The look for messages that are not read yet for the search (0073): it shrinks as they are read.
CREATE INDEX CONCURRENTLY messages_search_todo ON messages (mailbox_id, id) WHERE search_text IS NULL AND deleted_at IS NULL;
