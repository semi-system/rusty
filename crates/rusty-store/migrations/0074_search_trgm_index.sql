-- no-transaction
-- The trigram index of the search in the headers (0073). One statement: a CONCURRENTLY build cannot run in a multi-statement file.
CREATE INDEX CONCURRENTLY messages_search_trgm ON messages USING gin (search_text gin_trgm_ops) WHERE deleted_at IS NULL;
