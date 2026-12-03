-- The state of the certificate service for each host name (docs/design-tenant-hosts.md, section 5): how many orders failed in a row and when the service last tried, so that a restart of the service
-- waits as it waited before (the backoff of crates/rusty-acme). Additive: a binary of the previous schema never reads the columns.
ALTER TABLE domain_hosts
  ADD COLUMN acme_failures integer NOT NULL DEFAULT 0 CONSTRAINT domain_hosts_acme_failures_valid CHECK (acme_failures >= 0),
  ADD COLUMN acme_last_attempt bigint;

INSERT INTO schema_compat (version, min_binary) VALUES (64, 63);
