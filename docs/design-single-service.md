# One service for the mail side (design, for the owner's approval)

Status: **proposal, no code changed.** Written 2026-12-06 after the owner's decision: "one service only, but keep running replicas over several nodes".
This **replaces** the decision "one binary and one image per service, no shared binary in production" of [design-per-service-images.md](design-per-service-images.md) for the mail side.

## Decided by the owner

- One image, one binary (`rusty`), one Swarm service for the mail side: SMTP in, submission, IMAP (with POP3 and ManageSieve), outbound, the collector, the webmail, DAV, the name server and the certificate service.
- Replicas stay: `replicas: N`, on one node or on several. Every replica runs every role.
- Each role keeps **its own PostgreSQL role** (and its own pool) inside the process: the grants and the role suites of CI stay as they are.
- The **admin web stays a separate service** (its own image, host and optional IP allow-list).

## How it runs

`rusty serve [--roles smtp-in,submission,imap,...]` (default: every role the configuration has a file for). For each role it does what that service's `main` does today: reads `/etc/rusty/<role>.toml`
(`StartupConfig::load_for(role)`), opens a `Store` with that file's database login, and starts the role's listeners and background services. The roles share the process, the runtime, the signal handling,
the metrics registry (labelled by role) and the stop token; they do not share a `Store`.

The role code does not change: `start_role` (`crates/rusty/src/daemon.rs`) already starts one role or, with `None`, all of the first five; the webmail, DAV, DNS and ACME crates expose `run::start`. The binaries
`rusty-webmail`, `rusty-dav`, `rusty-dns`, `rusty-acmed` become thin wrappers or are removed once `rusty serve` covers them.

`--roles` keeps a split possible: the same image started with one role in one service is today's layout. That is how a role can be given its own replicas (for example the name server on more nodes) later, and how
the split mode stays tested.

## What changes in the deployment

- `stack.sh`: one service `rusty` instead of nine; the ports 25, 465, 587, 143, 993, 110, 995, 4190 and the web listeners are published from it (the edge and HAProxy route by port and by host, as now).
- One image in `deploy/images.lock`, one Trivy report, one SBOM, one signature; the per-service image gates (`check-*-image.sh`) become one.
- Secrets: the secrets of every role are mounted into the one service (each role reads only its own files).
- Health: one healthcheck that asks every listener of the roles that run.
- Replicas: nothing singleton may assume one process. The collector already runs under a lease, the outbound worker claims jobs with a fence, IDLE crosses processes through `LISTEN/NOTIFY`, the DNS and ACME
  roles are the ones to check (the ACME order must be single: a lease like the collector's).

## What it costs (the owner chose it knowing this)

The old design separated the exposed process from the secrets for a reason: *smtp-in has no DKIM key, no relay credentials, no TLS key of other hosts*. In one process they are in the same memory as the code that
parses what port 25 sends. A memory-safety or logic fault in any parser may reach them. What stays: the database grants (a role cannot do what another role may), the sealed secrets in the database, the
read-only root file system and the dropped capabilities of the container. What goes: the isolation of keys by process.

Mitigations that are cheap and kept in scope: the DKIM and relay secrets are read by the outbound role only (not held by the others, even though they are in the process; Rust gives no memory wall, so this is
hygiene, not a boundary); `--roles` lets an operator run `outbound` and `gc` alone again when they want that boundary back.

Other costs: a crash or a full memory of one role stops all of them (a restart policy and per-role limits inside the process help; a runaway role cannot be limited by the container alone); one rolling update
restarts every role at once (with replicas, `update_config` keeps some running).

## Steps

1. `rusty serve` with the five roles that `rusty` already has (one process, one image for them); the wrappers and CI keep working.
2. Bring in the webmail, DAV, DNS and ACME roles as library calls; replicas checks for each (leases where a role must be single).
3. The kit: one service in `stack.sh`, one image gate, upgrade path from the nine-service stack (`upgrade` removes the old services and creates `rusty`), docs and runbook.
4. Tests: a swarm CI job with two replicas that sends a mail, reads it over IMAP, opens the webmail and the DNS answer, and kills one replica.

Each step is its own PR with the whole CI green.

## Open points

- Ports: all roles bind their own ports in one process; the existing `listener_plan` already allows it. A port clash between two roles' files must fail the start with a named message.
- The metrics: one endpoint with a `role` label, or one per role on the ports of today (the dashboards and the Prometheus rules of `deploy/` know the second).
- The edge (HAProxy, later Prost) is a separate service and stays.
