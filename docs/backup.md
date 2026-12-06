# Backup and restore

A Rusty installation is **a database and a blob store** (plus configuration). Both are needed; neither alone restores mail.

```
scripts/backup.sh  --out /backup/2026-11-15 --blobs /var/lib/rusty/blobs --config-dir /etc/rusty [--include-secrets /etc/rusty/keys]
scripts/restore.sh --from /backup/2026-11-15 --blobs /var/lib/rusty/blobs --config-dir /etc/rusty     # into an EMPTY database and an EMPTY blob directory
rustyctl --config /etc/rusty/rusty.toml blobs verify                                                  # every blob the database references must have its file
```

* **Order is the rule.** `backup.sh` dumps the database **first** (`pg_dump`, one consistent snapshot) and copies the blobs **after**. Blobs are content-addressed and immutable, so a blob newer
  than the dump is harmless (garbage collection removes it later); the reverse would leave messages without their file. The `MANIFEST` records the order and the times.
* The backup directory is mode 0700, must not exist or must be empty, and carries `SHA256SUMS` of everything. `restore.sh` verifies them **before touching anything**, and refuses a non-empty
  database or blob directory: a restore never merges into, or overwrites, live data.
* The database is reached with the usual `PG*` variables; use the owner or a superuser (`rusty_ro` cannot read the sealed secrets, by design). The dump holds no owners and no grants: create the roles
  (`deploy/db/roles.sql`), restore, then run `rustyctl db migrate` to re-apply the privileges. `PG_DUMP`, `PG_RESTORE` and `PSQL` override the commands (for example to go through `docker exec`).
* **Secrets are not copied unless named** (`--include-secrets DIR`: the unsealing key, DKIM key files; copied with 0600 files). Without the unsealing key the sealed DKIM keys and relay passwords in the
  database cannot be opened: **back the key up separately and test that you can**. TLS keys at the edge are the edge's own (ACME renews them; see `docs/acme.md`).
* **`rustyctl blobs verify`** reads the database and the blob store and reports, per the check: how many blobs the database references, how many files exist, how many files nothing references
  (harmless), and the hashes of referenced blobs with **no file** (data that is gone). Exit status 1 when one is missing or a shard cannot be read. It changes nothing.

`scripts/tests/backup-restore.sh` (run by CI) proves the round trip against a throw-away Postgres: rows and blob files come back identical, the database is dumped before the blobs, and every refusal
(non-empty out directory, damaged backup, non-empty database, non-empty blob directory, a directory that is not a blob root) leaves the target untouched.

Not covered: continuous archiving / point-in-time recovery (`pg_basebackup` with WAL archiving is the PostgreSQL way and is compatible with this layout), and S3 blob stores (when blobs move to S3,
versioning or replication of the bucket replaces the file copy; `blobs verify` will need an S3 reader).

## The standalone stack (Docker Compose)

`deploy/standalone/backup.sh` and `restore.sh` do the same for the stack `setup.sh` installs (the commands above are for a database and a blob directory you run yourself).

```sh
./backup.sh --out /backup/2026-11-16 --with-keys        # the services keep running
# ...a new host, or the same one after `docker compose down -v`:
./setup.sh ...the same arguments...                      # then
./restore.sh --from /backup/2026-11-16 --with-keys
docker compose up -d && docker compose run --rm --name rusty-ctl-1 ctl blobs verify
```

* The database is dumped first (`pg_dump -Fc`, one consistent snapshot) and the blob volume (`mail-data`) copied after, for the reason given above. The files are written by whoever runs the script, mode 0600,
  with `SHA256SUMS` and a `MANIFEST`.
* `--with-keys` adds the sealing key pair. **Without it the sealed DKIM keys, relay passwords and S3 keys in the database can never be opened again**; keep that copy apart from the rest.
* `restore.sh` checks `SHA256SUMS` first, makes the roles (`db-init`), refuses a database that already has tables and a blob volume that is not empty, restores the dump **as the schema owner**
  (`rusty_migrator`, so the `SECURITY DEFINER` functions have the right owner), and unpacks the blobs. The next `up` runs the migration job, which applies the privileges again.
* A blob store on S3 is not copied: the bucket's own versioning or replication does that. After any restore `rustyctl blobs verify` reads every store and reports a referenced object that is missing.
* The names matter: `docker compose run` gives containers random names and the database allows its clients by name (`docker.md`), so the scripts and the commands above pass `--name`.

**The drill (2026-11-16, the LAN test server).** A stack with 49 messages, 5 accounts and one domain was backed up, every volume was removed (`down -v`), the stack was restored from the backup alone and
started: the same 49 messages, accounts and blobs came back, IMAP showed the same 28 messages in the mailbox of the test account, `blobs verify` found 49 of 49 blobs, and new mail was accepted and
delivered. Two defects of the first draft of the scripts showed up only in this run (backup files owned by root; the role-creating job started under a random container name and was refused by the
database) and are fixed. Repeat the drill after any change to the stack, on a copy.

## The swarm (`rusty-swarm`)

```sh
./rusty-swarm backup [--with-keys] [--with-blobs] [--keep N]   # a dump of the database in STATE_DIR/backups/<time>/ (and, with --with-blobs, the RustFS volume of the stack)
./rusty-swarm backup verify [FILE]                              # the drill: the newest dump (or FILE) is restored into a scratch database next to the real one, read, and dropped
./rusty-swarm backup install-timer                              # every night at 02:30: backup --keep BACKUP_KEEP (default 14), then verify; needs systemd and a Manager reached as `local`
# with --with-blobs (RustFS in the stack) each backup holds a whole copy of the mail, so only the newest BACKUP_BLOBS_KEEP (default 3) keep it; the older ones keep their database dump (mail is added, not changed)
./rusty-swarm backup fetch [TIME-STAMP|latest]                  # bring a copy back from the bucket (BACKUP_S3_*), decrypted and checked, into STATE_DIR/backups/<time>/
```

* `backup verify` proves what matters: the dump **restores** and its tables **read** (migration count and newest version, domains, accounts, messages are printed, next to the live database's migration
  state). The real database is not touched; the database login needs `CREATEDB` (the stack's own PostgreSQL has it). A backup that is not verified is a hope.
* `--with-blobs` copies the RustFS volume of the stack (a root container with one capability, `DAC_READ_SEARCH`, reading the volume read-only). It is a copy of live files: it holds the mail that existed
  when it began, and the database dump is the exactly consistent part, so restore the dump and the blobs together and run `rustyctl blobs verify` (missing files are reported, extra ones are harmless).
  With an S3 of your own, replicate the bucket there (versioning or cross-site replication).
* `--keep N` removes the oldest backups of this tool (directories named by a time stamp) beyond the newest N. Copy the directory off the machine: a backup on the disk it protects is one disk failure from nothing.
* The sealing key (`STATE_DIR/keys`) is **not** in the dump unless `--with-keys`: without it the sealed DKIM keys and relay passwords in the dump cannot be read. Keep a copy elsewhere and test it.

**The way back** (a new Manager, or after a loss): the same `swarm.env` and `STATE_DIR` (the keys!), the kit of the release, then

```sh
./rusty-swarm init                                              # on a new machine; skip on the one that runs
./rusty-swarm restore STATE_DIR/backups/<time>/rusty.dump      # stops the services itself; then migrate and deploy (never `docker stack rm`: the database goes with it)
./rusty-swarm migrate && ./rusty-swarm deploy
# the mail: unpack blobs.tar.gz into the RustFS volume (or restore your bucket), then
./rusty-swarm verify
```

## The backup of one domain, to the domain's backup S3

Another thing from the backups above: those protect the platform; this one is the **domain administrator's**, for the data of one domain (docs/design-domain-backup.md). In the admin web, the Backup tab of the domain: the administrator enters **a backup S3 of their own**
(an endpoint, a bucket and keys that have nothing to do with the S3 that holds the mail), chooses how often and how many copies to keep, tests the connection, and turns it on. It is **off until then**: mail takes a lot of room.

What one backup is on the bucket (a folder named by its UTC time, `<prefix>/20261203T030000Z/`):

| File | Content |
|---|---|
| `mail/<account>.mbox` | all the mail of the account, every folder (`X-Rusty-Folder` names the folder; the flags are the usual `Status` and `X-Status` headers) |
| `calendars/<account>/<name>.ics` | one calendar: the events and to-dos of a calendar with the time zones they use |
| `contacts/<account>/<name>.vcf` | the vCards of an address book |
| `accounts.json`, `domain.json` | the accounts (address, status), the aliases and the name of the domain; never a password hash or a key |
| `MANIFEST` | put **last**: the format version, the times, the counts and, for every file, its size and SHA-256 |

A folder with no `MANIFEST` is not a backup (the run did not finish) and is never counted or kept as one. Each backup is a whole copy; the copies beyond the number to keep are removed **after** a good run, never before, and a run that fails removes nothing that stands.
Passwords are not in a backup, and the platform does not encrypt it: the bucket's own encryption and access rules are the protection.

**Restore**: download the folder of one backup from the bucket (any S3 tool: `aws s3 sync`, `rclone`, `mc mirror`) and run

```sh
rustyctl domain restore ./20261203T030000Z
```

It checks every file against the `MANIFEST` (size and SHA-256) first: a backup that does not verify restores **nothing**. Then it makes what is missing (the domain, the accounts, the aliases) and imports the mail of each account into its own folders, with its dates and flags. Accounts made this way have **no password**: set one with `rustyctl account set-password`. Run it again and no account is made twice (the mail is added again, so restore into an empty account). `mailbox import <addr> <file.mbox>` now also puts each message in the folder its file names.
Check a file against the `MANIFEST` first: `sha256sum mail/alice.mbox` equals the `sha256` of that file in it. Calendars and address books are imported by any calendar or contacts program.

## A copy off the machine, on an S3 (`BACKUP_S3_*`)

A backup on the disk it protects is one disk failure from nothing. With `BACKUP_S3_BUCKET` in `swarm.env` (and `BACKUP_S3_ENDPOINT`, `BACKUP_S3_ACCESS_KEY`, `BACKUP_S3_SECRET_KEY_FILE`, `BACKUP_ENCRYPT_KEY_FILE`; `swarm.env.example` has them) the tool
puts every backup on the bucket as well, by itself when the nightly timer runs:

* **Encrypted before it leaves**: openssl, AES-256, a key derived (PBKDF2) from the pass phrase in `BACKUP_ENCRYPT_KEY_FILE`. The bucket holds the database dump, the keys (with `--with-keys`) and the mail (with `--with-blobs`) only as
  ciphertext. **The pass phrase is the thing to keep apart**, like the sealing key: lose it and a copy on the bucket cannot be opened.
* **A backup is `<prefix><time stamp>/` with its objects and a `MANIFEST` put last**: a time stamp with no `MANIFEST` was not finished and is not used. The `MANIFEST` has the SHA-256 of every file in clear, so `fetch` proves what it decrypted.
* **`backup fetch [TIME-STAMP|latest]`** brings one back into `STATE_DIR/backups/<time stamp>/`, decrypted and checked, ready for `backup verify FILE` and `restore FILE`. The drill that matters is `fetch` on a machine that has only
  `swarm.env`, the pass phrase and the bucket's credentials.
* Only the newest `BACKUP_S3_KEEP` (default `BACKUP_KEEP`, else 14) stay on the bucket.
* **A failed copy fails the command** (the local backup stays), so the unit of the timer fails and the alert fires; the Backups page says "local only: the copy to S3 FAILED".
* Any S3 will do: a provider's, or the RustFS of the stack to try it (it is on the same machine, so it proves the mechanism, not the protection).
