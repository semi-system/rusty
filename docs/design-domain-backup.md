# Backup of a domain to the domain's own S3

Status: **design, decided by the owner** (2026-12-02), in progress. The backup S3 is **a separate S3 address that the domain administrator enters** (its own endpoint, bucket and keys), not the S3 that holds the domain's mailboxes (`blob_stores`): the two are independent, and may be different providers. The backup of the platform's own database that `rusty-swarm backup` makes (`docs/backup.md`, with its optional copy on an S3) is the operator's and is another thing.

## 1. The decision

* A **domain administrator** (or a platform administrator, for any domain) turns the backup **of their domain** on, names **an S3 of their own** and **chooses how often** it runs. **It is off for every domain until it is turned on**: a mail server is heavy in storage and in
  bandwidth, and a backup is a full read of all of it, so it is the domain's choice and the domain's S3 that carries it.
* **What is in it**: the whole domain, in standard formats (section 3): the mail of every account as mbox, the calendars and address books as `.ics` and `.vcf`, the accounts and the settings of the domain as JSON.
* **Full every time**: each run is a whole, self-standing copy (the simplest to restore, and to read with any other tool); the domain's `keep` (how many copies stay on the bucket) is what holds the storage down.
* **Not encrypted by the platform**: the S3 is the domain's, and so is its protection (the bucket's own encryption and access rules). The page says so, in words, before the first run.

## 2. What the domain administrator sets

On the domain's page, a panel **Backup** (off, with the words of the decision above, until turned on):

| Field | Rule |
|---|---|
| **Turn on** | off by default; turning it on needs the fields below to be valid and a **connection check** to have passed |
| **S3 endpoint, region, bucket, prefix, path style** | the endpoint is checked like the one of a blob store (`https` and a public host: the policy of `rusty_core::storage_policy::validate_tenant_s3`) |
| **Access key and secret key** | sealed (section 4); never shown again, only replaced |
| **How often** | every day, every 3 days, every week, every 2 weeks, every month; and **at which hour (UTC)** it starts (default 03) |
| **Copies to keep** | 1 to 30, default 2 |
| **Check the connection** | puts a small object, reads it back and removes it; answers in fixed words |
| **Back up now** | queues a run at once (at most one runs at a time for a domain) |
| **The last runs** | the last 20: when, how long, how many messages and bytes, ok or the word of the failure |

## 3. What one backup is on the bucket

```
<prefix><time stamp>/            e.g. rusty-backup/20261203T030000Z/
  domain.json                    the domain's settings (the fields of the admin web, without secrets), its aliases and lists
  accounts.json                  every account: address, status, plan, quota, its aliases; no password hash, no key
  mail/<account>.mbox            all the mail of the account, every folder (the mbox of docs/design-mailbox-tools.md: X-Rusty-Folder and flags)
                                 (in a file name every byte but letters, digits and `. - _ +` is written `~` and its hex, so no two accounts share a file)
  calendars/<account>/<name>.ics every calendar: one VCALENDAR with the events, to-dos and the time zones they use
  contacts/<account>/<name>.vcf  every address book: the vCards one after the other
  MANIFEST                       put LAST: the files with their sizes and SHA-256, the counts, the start and end of the run, the version of this format
```

A time stamp with no `MANIFEST` was not finished and is not counted, listed as a backup or kept as one (the next run, or the retention, removes it). **Passwords are not in a backup** (the hashes are not data a bucket of
the domain should hold): a restore sets new passwords.

## 4. The model

Migration `domain_backups`:

* `domain_backups(domain_id PK references domains ON DELETE CASCADE, enabled bool NOT NULL DEFAULT false, endpoint, region, bucket, prefix, path_style, interval_hours, start_hour, keep, next_run_at, running_since, last_state, last_word, created_at, updated_at)`: the non-secret part.
* `domain_backup_runs(id, domain_id, started_at, finished_at, state, word, accounts, messages, bytes)`: the history (the last 20 per domain are kept; the collector removes the rest).
* **The keys are sealed secrets** (`docs/sealed-secrets.md`; owner kind `domain`, so they go with the domain; purposes `backup-access-key` and `backup-secret-key`), written by the admin service, which cannot read them back, and opened only by the service that runs the backup, as the keys of a tenant's blob store are.
* **The admin web never reads mail** (the rule of `docs/design-mailbox-transfers.md`): it asks (the table), and the service that holds the mailboxes does the work.

## 5. Who does it

The **IMAP service** (it holds the mailboxes and the unsealing key, and already runs the export of a mailbox, `TransferService`) gets a `DomainBackupService`:

* It looks every minute for the domains that are **due** (`enabled`, `next_run_at <= now`, not running, or "run now" asked) and takes a **lease** on one (`running_since`, with a timeout) so that two replicas never run the same domain.
* A run goes **account by account**, **streaming**: the mbox of an account is written to the bucket in parts as it is read (an S3 multipart upload with parts of 8 MiB; at most a few parts in memory), never to a local disk and never whole in memory; the object store a message body lives in is
  read through the same `BlobStore` the IMAP service uses.
* **The load is bounded**: at most `[backup] max_parallel` runs at once on one service (default 1), so a night with many domains is a queue, not a spike; a run reads at a pace that leaves the mail service its share (a limit of messages per second, `[backup] read_rate`).
* The calendars and address books are read from their tables, the accounts and the settings from the directory.
* **The end**: the `MANIFEST` is put, `last_state` is set, `next_run_at = now + interval` (kept to the hour asked for), and **only after a good run** the copies beyond `keep` are removed (the oldest time stamps, whole). A failed run never removes a copy that stands.
* **Failures are words**, never text from the bucket: `unreachable`, `refused` (credentials or rights), `no_bucket`, `too_large` (an object over what the bucket takes), `failed`. A run that stopped half way (the service was restarted) is marked failed by the lease timeout and the next run starts again.

## 6. The platform's say

* A switch of the **platform** on the Protocols page (`domain_backup`, **on by default**, as the other protocols are): off, the panel is not offered and no run starts; the settings of the domains stay.
* The audit log records who turned a backup on or off, changed the S3 and asked for a run (never the keys).
* A domain administrator sees only their own domain's backup; a platform administrator sees every domain's state on the monitor page (last run, failures).

## 7. Restore

`rustyctl domain restore <dir>` (built): it verifies the downloaded folder against the manifest, makes the missing domain, accounts (with no password) and aliases, and imports each `mail/<account>.mbox` into its folders. Calendars and address books are imported by any client.
the `.ics` and `.vcf` files are imported by any calendar or contacts program (or put through CalDAV). `docs/backup.md` gets the page for it. A `rustyctl domain restore` that does all of this from the bucket is a later step.

## 8. Steps (each a pull request with tests)

1. **The model and the settings**: the tables, the sealed keys, the admin API (`GET/PUT /api/v1/domains/{d}/backup`, `POST .../backup/check`), the panel with the fields and the connection check; nothing runs yet.
2. **The run for the mail**: `DomainBackupService`, the streaming multipart upload of the mbox of every account, the `MANIFEST`, the lease and the history.
3. **The rest of the domain**: calendars, address books, `accounts.json`, `domain.json`.
4. **The schedule**: the interval and hour, retention, "back up now", the history in the panel, the failure words.
5. **The platform's say**: the switch, the limits, the audit, the monitor page; `docs/backup.md` with the restore page.

## 9. Open (not decided, not needed first)

* **Incremental copies** (only the mail new since the last run) if full copies prove too heavy: a later format version, with `MANIFEST` pointing at the run it builds on.
* **Encryption by the platform** is not offered (decided); a domain that wants it uses its bucket's.
* **A restore command** (section 7).
