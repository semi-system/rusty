-- The backup of a domain to the domain's own S3 (docs/design-domain-backup.md): set by the domain administrator, OFF until turned on. The non-secret settings and the state of the schedule are one row per domain;
-- the two keys are sealed secrets (owner kind 'domain', purposes 'backup-access-key' and 'backup-secret-key': they go with the domain). The history of the runs is a table of its own.
CREATE TABLE domain_backups (
  domain_id      bigint PRIMARY KEY REFERENCES domains(id) ON DELETE CASCADE,
  enabled        boolean NOT NULL DEFAULT false,
  endpoint       text COLLATE "C" NOT NULL CONSTRAINT domain_backups_endpoint_valid CHECK (length(endpoint) BETWEEN 9 AND 300 AND endpoint LIKE 'https://%'),
  region         text COLLATE "C" NOT NULL CONSTRAINT domain_backups_region_valid CHECK (region ~ '^[a-z0-9-]{1,32}$'),
  bucket         text COLLATE "C" NOT NULL CONSTRAINT domain_backups_bucket_valid CHECK (length(bucket) BETWEEN 3 AND 63),
  prefix         text COLLATE "C" NOT NULL DEFAULT '' CONSTRAINT domain_backups_prefix_valid CHECK (length(prefix) <= 256),
  path_style     boolean NOT NULL DEFAULT false,
  -- every day, 3 days, week, 2 weeks, 30 days; and the hour (UTC) the run starts.
  interval_hours integer NOT NULL DEFAULT 168 CONSTRAINT domain_backups_interval_valid CHECK (interval_hours IN (24, 72, 168, 336, 720)),
  start_hour     integer NOT NULL DEFAULT 3 CONSTRAINT domain_backups_hour_valid CHECK (start_hour BETWEEN 0 AND 23),
  keep           integer NOT NULL DEFAULT 2 CONSTRAINT domain_backups_keep_valid CHECK (keep BETWEEN 1 AND 30),
  -- The result of the last connection check; a change of the S3 settings starts it again at 'unchecked'.
  check_status   text COLLATE "C" NOT NULL DEFAULT 'unchecked' CONSTRAINT domain_backups_check_valid CHECK (check_status ~ '^[a-z0-9-]{1,32}$'),
  checked_at     bigint,
  -- Asked for by the administrator, done (and cleared) by the service that holds the mailboxes and the unsealing key: the table is the queue, as for the transfers of a mailbox.
  check_requested_at bigint,
  run_requested_at   bigint,
  next_run_at    bigint,
  running_since  bigint,
  -- never, ok, failed; with the fixed word of a failure.
  last_state     text COLLATE "C" NOT NULL DEFAULT 'never' CONSTRAINT domain_backups_state_valid CHECK (last_state IN ('never', 'ok', 'failed')),
  last_word      text COLLATE "C" NOT NULL DEFAULT '' CONSTRAINT domain_backups_word_valid CHECK (length(last_word) <= 32),
  created_at     bigint NOT NULL,
  updated_at     bigint NOT NULL,
  -- A backup runs only against an S3 that passed a check.
  CONSTRAINT domain_backups_enabled_checked CHECK (NOT enabled OR check_status = 'ok')
);

CREATE TABLE domain_backup_runs (
  id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  domain_id   bigint NOT NULL REFERENCES domains(id) ON DELETE CASCADE,
  started_at  bigint NOT NULL,
  finished_at bigint,
  state       text COLLATE "C" NOT NULL DEFAULT 'running' CONSTRAINT domain_backup_runs_state_valid CHECK (state IN ('running', 'ok', 'failed')),
  word        text COLLATE "C" NOT NULL DEFAULT '' CONSTRAINT domain_backup_runs_word_valid CHECK (length(word) <= 32),
  accounts    integer NOT NULL DEFAULT 0,
  messages    bigint NOT NULL DEFAULT 0,
  bytes       bigint NOT NULL DEFAULT 0
);
CREATE INDEX domain_backup_runs_by_domain ON domain_backup_runs (domain_id, id DESC);
-- Additive: a binary of the previous schema never reads the tables.
INSERT INTO schema_compat (version, min_binary) VALUES (62, 61);

-- The platform's switch of the feature (docs/design-domain-backup.md, section 6): on by default like the protocols, kept in the same table.
ALTER TABLE platform_settings DROP CONSTRAINT platform_settings_key_valid;
ALTER TABLE platform_settings ADD CONSTRAINT platform_settings_key_valid CHECK (key IN ('protocol_pop3', 'protocol_domain_backup'));
