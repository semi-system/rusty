-- The host names of a domain (docs/design-tenant-hosts.md): each domain has one MAIL host (the webmail, IMAP, POP3, SMTP submission, CalDAV and CardDAV, the auto-setup: one name for everything people use) and one ADMIN host,
-- both entered when the domain is made. A host is a row of its own, so that a name belongs to ONE domain in ONE role (the primary key), and a domain has one host of each kind.
CREATE TABLE domain_hosts (
  host       text COLLATE "C" PRIMARY KEY CONSTRAINT domain_hosts_host_valid CHECK (length(host) BETWEEN 3 AND 253 AND host ~ '^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$'),
  domain_id  bigint NOT NULL REFERENCES domains(id) ON DELETE CASCADE,
  kind       text COLLATE "C" NOT NULL CONSTRAINT domain_hosts_kind_valid CHECK (kind IN ('mail', 'admin')),
  -- pending: saved, the DNS does not point at the platform yet; dns_ok: it does, the certificate is being ordered; ready: there is a certificate (set by the certificate service).
  state      text COLLATE "C" NOT NULL DEFAULT 'pending' CONSTRAINT domain_hosts_state_valid CHECK (state IN ('pending', 'dns_ok', 'ready')),
  created_at bigint NOT NULL,
  updated_at bigint NOT NULL,
  CONSTRAINT domain_hosts_one_of_a_kind UNIQUE (domain_id, kind)
);
-- Additive: a binary of the previous schema never reads the table.
INSERT INTO schema_compat (version, min_binary) VALUES (60, 59);
