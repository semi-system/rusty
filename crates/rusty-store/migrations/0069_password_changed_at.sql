-- When a password was last set: the webmail ends sessions made before it. NULL: never since this release.
ALTER TABLE accounts ADD COLUMN password_changed_at bigint;
-- The account import sent its lines (with passwords) into the summary of the audit log: wiped.
UPDATE audit_log SET detail = NULL WHERE route = '/api/v1/domains/{d}/accounts/import';
-- Additive: a binary of the previous schema never reads the column.
INSERT INTO schema_compat (version, min_binary) VALUES (69, 68);
