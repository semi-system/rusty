# Rusty - one binary and one image per service (design, for the owner's approval)

Status: **proposal, no code changed.** Written 2026-11-14; the owner's answers to the five open questions of the first
draft are recorded in section 10 and applied below (smtp crates split, per-service roles, any S3 with RustFS as the
test server, rusty-ctl image, NOTIFY instead of a poll). The owner writes Vietnamese; answer in Vietnamese.

## 1. Decisions in force (not up for debate here)

- One separate binary and one image per service; no shared multi-call binary in production (a shared binary is one
  exploitation point). The all-in-one (`rusty d`, `--dev`) is dropped; development runs through compose with many containers.
- The number of services is kept small on purpose, but "10" is a guard against sprawl, not a hard limit (owner, 2026-11-14:
  "10 is not a problem, I only put it there so the service count does not overflow"). Adding a service needs a technical
  reason, not a free slot; the current plan has 9.
- Postgres is the only database. Blobs will be S3 only; S3 credentials come from environment variables
  (plus a `*_FILE` form), per service, never from the database. Any S3-compatible server is supported (on-premises
  operators bring their own); the server used in tests and CI is **RustFS** (decided 2026-11-14).
- The admin web is one service. The webmail is its **own** service (not the admin image). Webmail reads blobs through its
  backend (no presigned URLs, no client-side MIME parsing).
- The installer is a plain bash script. The admin web and the webmail each get their own design document.

## 2. The services

| # | Image (one binary each) | Ports | Role | Notes |
|---|---|---|---|---|
| 1 | `rusty-smtp-in` | 25 | unauthenticated inbound mail | the most exposed process; no AUTH, no DKIM key, no relay credentials |
| 2 | `rusty-submission` | 587, 465 | authenticated submission | password verification; enqueues outbound jobs; no DKIM key |
| 3 | `rusty-imap` | 143, 993 | IMAP | TLS key; IDLE fan-out |
| 4 | `rusty-outbound` | none (dials out) | delivery worker, DKIM signing, DSN | the only holder of DKIM private keys and relay credentials |
| 5 | `rusty-gc` | none | blob and row garbage collection, periodic jobs (`dns.check` later) | singleton by lease (section 7.3) |
| 6 | PostgreSQL | 5432 (internal) | database | external image, pinned digest |
| 7 | `rusty-admin` | 443 (via edge) | admin web (server-rendered), W2 | own design document |
| 8 | `rusty-webmail` | 443 (via edge) | webmail BE+FE | own design document, later |
| 9 | HAProxy | 25, 80, 110, 143, 443, 465, 587, 993, 995 | edge (TLS, PROXY v2, limits) | already built and tested; the owner's `prost` proxy is a candidate for later |
| 10 | PgBouncer | 6432 (internal) | connection pooling in front of Postgres (transaction mode), the default path of every runtime service | section 5b; owner's decision 2026-11-14 |

Count: 10 containers. S3 is external and not counted. In the development compose the edge is left out (ports published
directly), so a dev stack with an S3 server is also 10.

`rustyctl` stays its own binary and image (`rusty-ctl`): the one-shot `db migrate` job and operator commands. It is the only
place that holds the migrator role's credentials. It is not a long-running service and is not in the count.

## 3. Crate layout

Today `crates/rusty` is both the library and the multi-call binary (`daemon.rs` composes everything; `cli.rs` parses
`rusty d|ctl|healthcheck`). The protocol crates (`rusty-smtp`, `rusty-imap`, `rusty-svc`, `rusty-store`, `rusty-directory`)
already contain all service logic behind traits and facades, so the split is another composition root, as the crate
comment says.

```
crates/rusty-runtime/     NEW library, extracted from crates/rusty: config loading, store open (roles), TLS provider,
                          logging, signals, health probe, Context building. No service logic, no binary.
crates/rusty/             REMOVED at the end (its tests move, see section 8).
bin/rusty-smtp-in/        thin main: Role::SmtpIn  -> listener 25 + InboundHandler
bin/rusty-submission/     thin main: Role::Submission -> 587/465 + InboundHandler::submission + JobOutbound
bin/rusty-imap/           thin main: Role::Imap -> 143/993 + ImapHandler + change listener
bin/rusty-outbound/       thin main: Role::Outbound -> OutboundWorker + DKIM keyring + relay secrets
bin/rusty-gc/             thin main: Role::Gc -> GcService + periodic jobs
bin/rusty-ctl/            existing rusty-ctl crate as its own bin
```

Each `bin/*` depends only on the crates its service needs. Examples: `rusty-imap` must not depend on the DKIM signer or on
`mail-auth`; `rusty-smtp-in` must not depend on `rusty-imap`; only `rusty-outbound` links the DKIM keyring. A CI gate checks
this from `cargo tree` (allow-list per binary), in the spirit of the existing `scripts/check-service-crates.sh`.

### 3.1 `rusty-smtp` becomes four crates (owner's decision, question 1)

Today `crates/rusty-smtp` is one crate of about 5,800 lines. `session.rs` (796) and `inbound.rs` (723) serve both port 25 and
submission through one handler in two modes, and `Context::new` always builds `LocalAuthenticator` (argon2), so even a
binary that never authenticates links the password code. The end state:

```
rusty-smtp-core        wire primitives: codec (line, command, data), reply, limits and MemoryBudget, message,
                       filter, authres. No AUTH, no DKIM signing, no queue.
rusty-smtp-inbound     the port-25 session (no AUTH), delivery to mailboxes, inbound SPF/DKIM/DMARC checking (verify only).
rusty-smtp-submission  AUTH (sasl), the submission session, JobOutbound enqueue, submission limiter.
rusty-smtp-outbound    worker, client, routing, TLS upgrade, DSN, DKIM signing (keyring), payload.
```

Rules that make the split real and keep it so (enforced by the dependency gate of section 8):
- `rusty-smtp-inbound` has no path to `argon2`, the DKIM signer or `rusty-imap`; `rusty-smtp-submission` has no path to the DKIM
  signer; only `rusty-smtp-outbound` links it.
- This forces two more cuts, found while reading the code: `rusty-directory` keeps lookups but `LocalAuthenticator` (argon2) moves
  to a small `rusty-auth` crate, and `Context` stops being one fat struct: each role builds only the facades it uses (a per-role
  context built from the same pieces).
- It is a **behaviour-neutral** refactor of the most fuzzed and tested code: the tests and the fuzz targets move with their code
  and keep their names, `fuzz/Cargo.lock` and the mutation tables stay green, no assertion is edited to make it pass.

I have **not** yet read `session.rs` and `inbound.rs` closely enough to say where the two modes are tangled; the first PR of
this step is therefore the dependency gate itself with the end-state allow-lists (`cargo tree` per binary), committed as a report
of the violations, which then drives the moves (tests first: the gate is the failing test).

## 4. Configuration

One file per service (`/etc/rusty/<service>.toml`), plus environment for secrets. `StartupConfig::for_role(Role)` accepts only
the sections that belong to the role and **rejects the others** (an `imap.toml` with `[outbound]` is an error), so a service
cannot be handed a secret it does not use. Shared keys (`hostname`, `[store]`, `[tls]` where used, `[limits]`, logging) are
allowed everywhere. Secrets (database password, S3 keys, DKIM key paths, relay credentials) are only read by the role that
needs them; the Debug and log redaction rules that exist stay.

## 5. Database roles (least privilege per service)

Today there are three Postgres roles: `rusty_migrator` (DDL), `rusty_app` (all runtime DML) and `rusty_ro`. Per-service roles
split `rusty_app` into `rusty_smtp_in`, `rusty_submission`, `rusty_imap`, `rusty_outbound`, `rusty_gc` (`rusty_admin` later).
`deploy/db/roles.sql` and `crates/rusty-store/grants_pg.sql` get one grants block per role.

I did **not** derive the privilege matrix cell by cell yet; guessing it would be wrong in places (for example the delivery
path and the definer triggers of migration 0016). The way to derive it, and to keep it true:

1. List the statements each service issues (the repositories' SQL is in constants; the tests already count statements).
2. Generate the grants from that list, then run each service's conformance and process tests **connected as its own role**;
   a missing privilege fails a test, an extra one is found by the same generator.
3. Keep `rusty_app` until all five are green, then drop it.

## 5b. PgBouncer is the default path to Postgres (owner's decision, 2026-11-14)

Every runtime service connects to PgBouncer in **transaction pooling** mode, not to Postgres. The reason is the connection
arithmetic, not throughput: services x replicas x `pool_size` plus one `LISTEN` connection per process exceeds the default
`max_connections` (100) at two replicas per service, and every Postgres connection is a process with its own memory.

Two connections must **not** go through the pooler (they need a session):
1. the change feed's `LISTEN` connection (section 7.1): in transaction mode the `LISTEN` is lost between transactions and
   notifications silently never arrive. The timers (IDLE 30 s, worker 2 s) would keep the system correct but slow, which is
   the worst kind of failure: it looks fine;
2. `rustyctl db migrate` and `db status` (DDL, the migrator role).

What this means for the code and the deployment (none of it exists yet):
- **Configuration.** `[store]` gets a second endpoint for the direct connections (for example `direct_url`) and a flag that the
  main `url` is a pooler. When the flag is set the change feed and `rusty-ctl` use the direct endpoint, and a start-up check
  refuses a configuration that says "pooler" without one. `PgChangeFeed::new` today reuses the store pool's connect options, so it
  must take the direct options instead (follow-up of step 1).
- **Authentication per service role.** Each service role (section 5) logs in through PgBouncer, which passes the identity on
  so the role's privileges and its role-level timeouts apply. `auth_type = scram-sha-256` with either an `auth_query` (one
  small privileged lookup role) or a generated user list. Server connections are pooled per (database, role): the number of
  server connections is the SUM over roles of their `default_pool_size`, set per role.
- **Prepared statements, the real risk (not verified).** sqlx keeps a cache of server-side prepared statements per connection.
  Behind a transaction pooler that needs PgBouncer 1.21 or later with `max_prepared_statements`. Switching the cache off is NOT an alternative: sqlx then parses and binds the unnamed statement in two round trips, which a transaction pooler may send to two different server connections (found 2026-12-03, the red PgBouncer job).
  Nothing here has been tried with sqlx 0.9. This must be proven before the default is relied upon: run the **whole test
  suite through PgBouncer in CI** (the test harness keeps a direct admin URL for `CREATE DATABASE` and the migrator, and a pooled URL
  for the code under test), the long-planned PG8a.
- **No session state in the code.** `lock_timeout` is applied per transaction, `statement_timeout` and
  `idle_in_transaction_session_timeout` are role-level, and no code issues `SET`; this was built for a pooler and is what the
  tests of step 1 for the cancellation sweep also exercise.
- **Security.** PgBouncer holds credentials, so it is internal only (no published port), TLS is verified on both hops
  (service to PgBouncer, PgBouncer to Postgres, `verify-full`), its admin console is off or limited to a local role, and
  the image is pinned by digest and verified, not copied (`deploy/images.lock`).
- **Availability.** PgBouncer is stateless: one per node (a sidecar of the services on that node) or two behind the compose or
  cluster network; it is not a single point of failure by design, but its health check belongs in the dependency order of the
  stack (Postgres, then PgBouncer, then the services).

## 6. S3 credentials per service (when the S3 blob store lands)

| Service | S3 rights |
|---|---|
| smtp-in, submission | put (new objects only; `If-None-Match: *` on put) |
| imap, webmail, outbound | get, ranged get |
| gc | list and delete |

This split is enforced by S3 only on a server that can give a credential Put without Delete. The local benchmark
(2026-11-14) showed RustFS can (IAM policy on `s3:PutObject` without `s3:DeleteObject`) and SeaweedFS with a static `s3.json`
cannot (its "Write" includes delete).

Decision (2026-11-14): any S3-compatible server is supported and the split is a **recommendation** in the operator
documentation, not a start-up requirement. **Tests and CI use RustFS** (pinned by digest in `deploy/images.lock`), which is also
what lets a test prove the split: a put-only credential must be refused on delete. Known caveat from the benchmark: on the
WSL2 disk RustFS PUT was about 10 times slower than SeaweedFS (suspected `fsync`; not checked on an SSD), so CI timeouts for
the blob tests must not be tuned on a desktop run.

## 7. What breaks when the all-in-one goes away, and the fix

### 7.1 IMAP IDLE (the delivery must wake the IMAP process)

`MailboxHub` is a per-process `watch` channel map; `ChangeNotifier::changed(mailbox, seq)` is called after a commit in the same
process. With separate processes, smtp-in delivers and imap never hears about it.

Fix, in order of preference:
- A trigger on `change_log` insert calls `pg_notify('rusty_mailbox', mailbox_id || ':' || seq)`. `NOTIFY` is delivered **at commit**,
  so it cannot announce a rolled-back change. The IMAP service keeps **one** `LISTEN` connection (sqlx `PgListener`) and feeds
  `MailboxHub::notify`. New migration **0017**.
- NOTIFY is not durable and a listener can reconnect, so IDLE must never depend on it for correctness: on (re)connect the
  listener re-notifies every subscribed mailbox, and IDLE sessions also re-check the change log on a slow timer (for example 30 s).
- `LISTEN` needs a session connection: with PgBouncer in transaction mode this one connection bypasses the pooler.

### 7.2 Outbound wake-up

`Wake` is a per-process `Notify`; the worker polls every 2 s (`WorkerOptions.poll`, line 89 of `worker.rs`), so correctness
holds without it. Decision (2026-11-14): remove the delay with the **same Postgres mechanism as 7.1**: a `jobs` insert trigger
calls `pg_notify('rusty_jobs')` and `rusty-outbound` keeps one `LISTEN` connection that wakes the worker. The 2 s poll stays as the
fallback (NOTIFY is not durable). One mechanism, one listener implementation, both notifications in migration 0017.

**Why not a message queue such as MQTT** (the owner offered it as an alternative): it adds a broker, a new stateful component to run, secure
and monitor (the service count is not the objection: 10 is a guard, not a limit); it has its own authentication and failure
modes; and a publish from the application is not part of the database transaction, so it can announce a change before the commit
or be lost after it, while `NOTIFY` is delivered at commit. If the broker is wanted later for other reasons (webmail push, for
example), the listener sits behind a small trait, so the source of notifications can change without touching the services.

### 7.3 GC is a singleton

Today the singleton is a file lock on the blob volume (`.gc.lock`), which means nothing on S3 and nothing across hosts. Replace
by a lease row in Postgres with an epoch (the same fencing idea the job queue uses): the holder renews, a stale holder's
writes are rejected. New migration **0018**. The GC itself becomes database-driven (`blobs.refcount`, `zero_since`) with S3
`list`/`delete`; that part belongs to the S3 design.

### 7.4 Per-process limits multiply with replicas

`AuthThrottle`, `SubmissionLimiter`, `RateLimiter` and `MemoryBudget` are in memory per process (seams exist). N replicas mean
N times the limit. Acceptable for the first release; the edge's per-IP limits stay global; a Postgres-backed limiter is a
later item. To be written in the operator documentation.

## 8. Images, build, CI

- One `Dockerfile` with one build stage (zig cross-compile to musl, as today) and one final stage per service: distroless
  "static", numeric non-root user, the **single** binary of that service and nothing else. `docker build --target rusty-imap`.
- One version tag for all images, built from one commit; each image signed (cosign keyless) with an SBOM.
- `HEALTHCHECK` through the binary itself (`rusty-imap healthcheck`): distroless has no shell. Probe logic comes from
  `crates/rusty/src/health.rs`.
- New or changed gates: each image contains exactly one executable; per-binary dependency allow-list from `cargo tree`;
  per-binary symbol gate (no `rusty_imap` in smtp-in, no DKIM signing code outside outbound); `check-image.sh` runs per image;
  the Docker pin and release workflows build the matrix.
- Process-level tests of `crates/rusty` (`daemon.rs`, `cli.rs`, `ctl.rs`) become tests of `rusty-runtime`, started in-process
  per role against the test Postgres, plus one smoke test per image in CI. `local-run.sh`, `quickstart.sh` and
  `deploy/dev/rusty.compose.yaml` become a compose file with Postgres, an S3 server, and the five mail services.

## 9. Migration steps (each is a PR with tests first and a green CI; nothing ships half-way)

1. **Cross-process notifications** (migration 0017: the mailbox and the jobs triggers, one listener implementation, resync and
   fallback timers): extend `smtp_wakes_idle` so smtp and imap are separate `Context`s over one database, and add the same for
   the outbound wake-up. This lands **first**: without it a split deployment silently loses IDLE.
2. **`rusty-runtime` extraction**: behaviour-neutral refactor; the all-in-one still works; all tests green.
3. **`Role` and per-role configuration** (`for_role`, rejection of foreign sections) with tests.
4. **Split `rusty-smtp` into four crates** (section 3.1): first the dependency gate with the end-state allow-lists, then the moves
   (`rusty-auth`, per-role context, the four SMTP crates), tests and fuzz targets moving with their code. Behaviour-neutral.
5. **Five thin binaries + multi-target Dockerfile + the per-image gates**; at the end `rusty d` and `crates/rusty` are removed
   and the dev compose replaces the dev profile.
6a. **PgBouncer by default** (section 5b): first a spike that runs the suite through it and settles the prepared-statement question,
   then `direct_url` plus the change feed on the direct endpoint, then the compose profile and a CI job through the pooler.
6. **GC lease** (migration 0018).
7. **Per-service database roles** with each service's tests running as its own role (section 5), then drop `rusty_app`.
8. **S3 blob store** (own design, RustFS in tests): trait change, DB-driven GC, ranged reads.
9. **Compose for development, installer script**, then the admin web and the webmail services.

Steps 1 to 4 are refactors under the existing tests; step 5 is the visible change. Steps 1 to 3 need no further decision.

## 10. The owner's decisions (2026-11-14) and what is still open

| # | Question | Decision | Effect on this design |
|---|---|---|---|
| 1 | smtp-in and submission share the `rusty-smtp` code? | **No: separate crates** | section 3.1 and step 4: four crates, `rusty-auth`, per-role context |
| 2 | one role per service or one `rusty_app`? | **One role per service** | section 5, step 7 |
| 3 | which S3? | **Any S3-compatible server; RustFS in tests** | section 6 |
| 4 | the `rusty-ctl` image with the migrator credentials? | **Yes** | section 2 |
| 5 | the 2 s outbound poll? | **Remove the delay (NOTIFY); a message queue such as MQTT was offered as an alternative** | section 7.2: NOTIFY chosen (confirmed by the owner), MQTT rejected with technical reasons |
| 6 | add PgBouncer? | **Yes, as the default path** | section 5b, the direct exceptions, the PG8a suite through it |

Still open:
1. Question 5: the owner chose NOTIFY on 2026-11-14 (the choice "NOTIFY or MQTT" was left open; NOTIFY needs no new component). Closed.
2. Question 1 widens the work: step 4 touches the most fuzzed code. The owner accepted the cost; the order (gate first, then moves)
   is mine and can be changed.

## 11. What I verified and what I did not

Read and checked: `crates/rusty/src/daemon.rs` and `cli.rs`, `rusty-svc` `hub.rs`, `gc.rs`, `context.rs`, `plan.rs`,
`outbound/worker.rs` (the 2 s poll), `deploy/db/roles.sql`, `deploy/docker/Dockerfile`, `scripts/check-image.sh`.
Also read: the module list and sizes of `rusty-smtp` and the fuzz targets, but **not** `session.rs` and `inbound.rs` in detail.
Not verified: where the two SMTP modes are tangled, the exact per-service SQL privileges, whether a `change_log` trigger fits the existing write path and the
definer triggers without a measurable cost, PgBouncer behaviour with `LISTEN`, and the size of each final image.
