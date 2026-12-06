# One service for the mail side (design)

Status: **approved by the owner 2026-12-06; being built** (plan: [superpowers/plans/2026-12-06-single-service.md](superpowers/plans/2026-12-06-single-service.md)).
This **replaces** the decision "one binary and one image per service, no shared binary in production" of [design-per-service-images.md](design-per-service-images.md) for the mail side.

## Decided by the owner

- One image, one binary (`rusty`), one Swarm service `rusty` for: SMTP in, submission, IMAP (with POP3 and ManageSieve), outbound, the collector, the webmail and DAV.
- **Stay separate:** the admin web, the name server (UDP/TCP 53 in host mode on the nodes labelled `dns=true`) and the certificate service (one task with a volume on the Manager). Each keeps its image and its TOML file.
- Replicas stay: `replicas: N`, on one node or on several; every replica runs every role. Without Valkey (sessions and rate limits are per process) the service has one replica, as the webmail, submission and DAV have today.
- Each role keeps **its own PostgreSQL role** and pool inside the process: the grants and the role suites of CI stay as they are.
- A role that ends or panics ends the process; Swarm restarts it. The other replicas keep serving meanwhile.
- One metrics endpoint for the process, every sample labelled by the role (`service`).
- **No upgrade path** from the nine-service stack: the demo server is installed again.

## Configuration: environment variables

The merged service reads its configuration from the environment, and the roles keep reading the same `StartupConfig` (the environment is turned into the table a TOML file would give). Shared: `RUSTY__<SECTION>__<KEY>` (and `RUSTY__<KEY>`); one role: `RUSTY_<ROLE>__<SECTION>__<KEY>` (`SMTP_IN`, `IMAP`...), which wins over the shared one. Values are TOML (`true`, `25`, `["a","b"]`); text that is not valid TOML is a string.

**Passwords and keys are not in the environment.** The variables hold the paths of Docker secret files (`RUSTY_IMAP__STORE__PASSWORD_FILE=/run/secrets/pg_imap`): a secret goes to whichever node a replica lands on, and it is not visible in `docker inspect`. `init` makes the random values the first time and writes the env file (`swarm.env`) and the secret files.

## How it runs

`rusty serve [--roles a,b,...]` (default: every role that has variables). For each role it does what that service's `main` does today: reads the role's configuration, opens a `Store` with the role's database login and starts its listeners and background services. The roles share the process, the runtime, the signal handling and the stop token; they do not share a `Store`. A clash of ports between two roles fails the start and names both. `--roles` keeps a split possible (the same image with one role), which is how the split mode stays tested.

## What it costs

The old design kept the exposed process apart from the secrets: *smtp-in has no DKIM key, no relay credentials*. In one process they share memory with the code that parses what port 25 sends. What stays: the database grants (a role cannot do what another may), the sealed secrets in the database, the read-only root file system and the dropped capabilities of the container. What goes: the isolation of keys by process. Also: a crash or a full memory of one role stops all of them in that replica, and each role's pool times the replicas must stay under `max_connections` of PostgreSQL.

## Steps

See the plan: configuration from the environment; `rusty serve`; one metrics endpoint; one image; the kit; the test with two replicas and the documents. Each is its own PR with the whole CI green.
