-- "Send later" of the webmail (docs/design-webmail.md): a queued message is not taken before this time (unix seconds; NULL: at once).
ALTER TABLE webmail_outbox ADD COLUMN send_after bigint;
-- Additive: a binary of the previous schema ignores the column (during a rolling update it could send a scheduled message early).
INSERT INTO schema_compat (version, min_binary) VALUES (67, 66);
