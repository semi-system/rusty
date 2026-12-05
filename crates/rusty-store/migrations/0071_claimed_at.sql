-- When a worker took an export, import or search: one that is stuck is told by how long it has run, not by how long ago it was asked for.
ALTER TABLE mailbox_transfers ADD COLUMN claimed_at bigint;
ALTER TABLE message_searches ADD COLUMN claimed_at bigint;
-- Additive: a binary of the previous schema never reads the columns.
INSERT INTO schema_compat (version, min_binary) VALUES (71, 70);
