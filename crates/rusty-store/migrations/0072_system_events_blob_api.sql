-- The Errors page also shows what the blob API of the IMAP service could not do for the webmail.
ALTER TABLE system_events DROP CONSTRAINT system_events_source_valid;
ALTER TABLE system_events ADD CONSTRAINT system_events_source_valid CHECK (source IN ('sent-copy', 'storage-check', 'relay-check', 'blob-api'));
-- Additive: a binary of the previous schema only reads the table.
INSERT INTO schema_compat (version, min_binary) VALUES (72, 71);
