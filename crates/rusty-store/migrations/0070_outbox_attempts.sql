-- How often a message of the webmail was put back to be tried again after a passing failure.
ALTER TABLE webmail_outbox ADD COLUMN attempts int NOT NULL DEFAULT 0;
-- Additive: a binary of the previous schema never reads the column.
INSERT INTO schema_compat (version, min_binary) VALUES (70, 69);
