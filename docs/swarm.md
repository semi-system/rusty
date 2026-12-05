# The swarm form (operator's guide)

The same mail server as `docker.md`, run as a Docker Swarm stack and set up by one tool, `deploy/swarm/rusty-swarm` (`design-swarm.md` has the reasons; this page is what you do). Everything the tool
does is repeatable: run a step again and it changes only what is different.

## Get it

Every release has **one file**, `rusty-deploy-TAG.tar.gz`, listed in `SHA256SUMS` (signed with cosign: `docker.md`). It holds the tool, the database roles, the pinned images of that release
(by digest) and the standalone stack. Nothing else is taken from the repository.

```
tar xzf rusty-deploy-TAG.tar.gz && cd rusty-deploy-TAG
./rusty-swarm init
```

On a machine with a terminal and no `swarm.env` yet, `init` asks what it needs (dialogs when `whiptail` is installed, plain questions otherwise) and writes `swarm.env` (mode 0600). Without a
terminal it reads `swarm.env` (copy `swarm.env.example`). Then it does, in order, and stops at the first thing that is wrong:

1. **Docker**: installed on the nodes that have none (Docker's own apt repository, its signing key checked against the fingerprint of Docker's documentation; `get.docker.com` only on systems that are not Debian or Ubuntu); left alone where it is.
2. **A swarm that exists**: offered for removal (`[y/N]`; `--yes` answers y, no terminal keeps it).
3. **DNS** (`TLS_MODE=acme`): the host names must point at the Manager; the setup waits here until they do (`dns-wait.sh`). Then `cluster check` (what is wrong on the nodes), the swarm and its labels, `cluster verify` (a task on every node, they reach each other).
4. **Secrets** (swarm secrets with versioned names: `pg_imap_v1`; a change is `_v2`) and **configs** (named by the hash of their content): the service passwords, the sealing key, the S3 keys, the
   self-signed certificates, the per-service TOML files, the edge's configuration.
5. With the default PostgreSQL or S3: the stack is started with only those, which are then prepared.
6. **`prepare db`**: the roles of the services in PostgreSQL, each with a random password, and a login check of each.
7. **`migrate`**: the schema, as a job (`replicated-job`) that must finish before the services move.
8. **`deploy`**: the edge and the services, then it waits until every service is at its replicas.

At the end the admin web prints a **setup token** in its log, once (`./rusty-swarm logs admin`): open `https://ADMIN_HOST/` from an allowed network and make the first administrator there. The mail
domains are made in the web, not in `swarm.env`.

## `swarm.env`

A file of shell variables, yours (not in the repository); `swarm.env.example` is the model.

| Variable | Meaning |
|---|---|
| `NODES=("name\|transport\|role\|labels\|public_address" ...)` | transport: `local` (this machine), `ssh:USER@HOST` (a key; root or `sudo` without a password) or `docker:NAME` (the test cluster). One `manager`; labels `outbound=true` (the node whose address mail leaves from), `av=true`, `db=true`, `s3=true` |
| `MAIL_HOST`, `ADMIN_HOST`, `CONTACT`, `ADMIN_ALLOW` | the two host names, the ACME contact, the networks that may open the admin web (empty, the default: everyone; use strong passwords and have administrators turn on the second factor in the webmail) |
| `DB_HOST DB_PORT DB_NAME DB_ADMIN_USER DB_ADMIN_PASSWORD_FILE` | your PostgreSQL. **Empty `DB_HOST`: the stack runs a default PostgreSQL 18** (one instance on the node labelled `db=true`, TLS with its own CA, data in a local volume) |
| `DB_TLS=1\|0` | 1: TLS verified (the system's CAs; `DB_CA` for a private one). 0: plain, with a warning (the services run with `insecure_allow_unverified_tls`); a trusted private network only |
| `S3_ENDPOINT S3_REGION S3_BUCKET S3_ACCESS_KEY S3_SECRET_KEY_FILE` | your S3. **Empty `S3_ENDPOINT`: the stack runs a default RustFS** (one instance on the node labelled `s3=true`; its bucket is made by a job) |
| `TLS_MODE` | `acme` (default): the edge gets and renews the certificates of `MAIL_HOST` and `ADMIN_HOST` from Let's Encrypt (HTTP-01 on port 80; the names must point at the Manager). `self`: self-signed (a test installation). `ACME_DIRECTORY` names another ACME server (the staging one while you try) |
| `FILTER=1`, `VALKEY=1` | the spam and virus filters (a validating resolver, rspamd, ClamAV; the scanners are on an internal network, ClamAV and its updater on the node labelled `av=true`; they need about 3 GB of memory) and the shared key-value store (TLS and one login per service) that makes the sending budget, the login throttle and the admin sessions one for every replica: turn it on when a service has more than one replica |
| `LOG_LEVEL` | `error`, `warn`, `info` (default), `debug` or `trace`: the log level of every service; raise it to see why something is refused, then `prepare configs` and `deploy` |
| `DNS_CHECK`, `DNS_WAIT_MINUTES`, `DNS_EXPECT_IP` | before anything is set up, `init` checks that `MAIL_HOST`, `ADMIN_HOST` and `WEBMAIL_HOST` resolve to the public address of the Manager and **waits until they do** (Let's Encrypt cannot order for a name that points elsewhere): `auto` (default) checks with `TLS_MODE=acme`, `1` forces it, `0` turns it off; `DNS_WAIT_MINUTES` (default 120, 0 fails at once) is how long it waits; `DNS_EXPECT_IP` names the address when the one in `NODES` is not the public one (a machine behind a NAT). `./rusty-swarm dns check` asks once, `dns wait` waits |
| `IMAGE_TAG`, `REGISTRY` | the image tag when the kit has no digests (a checkout; default `main`), the registry |
| `REPLICAS_DEFAULT`, `REPLICAS_ADMIN` | tasks per Rusty service (`smtp-in`, `submission`, `imap`, `outbound`, `gc`): default **2**, so an update never leaves one without a task; the admin console: default 1 (more needs `VALKEY=1`) |
| `STATE_DIR` | where the tool keeps what it makes (default `~/.rusty-swarm`, mode 0700): the service passwords, the keys, the certificates, the generated files |

**The high database login stays yours**: it is used for the preparation only, never put in the swarm, and it is how you reach the database for a manual backup or a repair. With the default
PostgreSQL its password is `STATE_DIR/secrets/pg_postgres`.

**Back up `STATE_DIR/keys/unseal.key`** when the tool tells you it made it: it opens the credentials the tenants stored, and without it they cannot be read.

## Commands

| Command | What it does |
|---|---|
| `init [--yes]` | the whole flow above |
| `inventory` | what the tool understood of `swarm.env` |
| `cluster check / install-docker / init / verify` | the cluster steps alone |
| `prepare db / secrets / configs`, `migrate`, `deploy` | the later steps alone, each repeatable |
| `prune` | removes the old secrets and configs that no service uses (and none that a rollback would go back to); `upgrade` does it at the end |
| `stack` | print the stack file the next `deploy` would use |
| `backup [DIR] [--with-keys] [--with-blobs] [--keep N]`, `backup verify [FILE]`, `backup install-timer`, `restore FILE` | a dump of the database (with the login that stays yours; the sealing key only with `--with-keys`, because it opens the credentials in the dump: keep it elsewhere); the way back. The S3 bucket is not in it: copy it as you copy any bucket |
| `upgrade [--no-backup]` | a new release: backup, secrets, configs, the migration job on the new image, then a rolling update (a service that does not come up is rolled back by itself) |
| `certs sync`, `certs install-timer` | with `acme`: the edge's certificate to the mail services (a new secret version and a rolling update when it changed), and a systemd timer that does it every six hours (a Manager reached as `local`; elsewhere run `certs sync` from cron) |
| `logs SERVICE [LINES]` | the log of a service (`admin`, `smtp-in`, `edge` ...) |
| `verify` | the greetings of ports 25, 587 and 143 through the edge: they only come when the edge reached a service and the service accepted the edge, found **by name** |

## How the pieces find each other

No address is written anywhere. The services trust the edge, and the admin web trusts the edge, **by DNS name** (`[smtp] trusted_proxy_hosts = ["tasks.edge", "edge"]`, `[admin] allowed_hosts`), resolved
again every few seconds; the admin web reads the metrics of every task by `tasks.<service>:9100` and serves them all (`design-metrics.md`). The edge sends each connection to `tasks.<service>`, so every
replica takes its share and a replica that stops answering is taken out.

## Changing something

* **A new configuration or password**: edit `swarm.env` (or a file it names), then `./rusty-swarm prepare secrets`, `prepare configs`, `deploy`. A changed secret or config is a new object with a new name,
  so the affected services are updated one by one (a failed update goes back by itself: `failure_action: rollback`).
* **Replicas and updates**: the Rusty services run two tasks each (`REPLICAS_DEFAULT`) and are updated one task at a time with the new task started before the old one stops (`start-first`, 10 s apart, a task that does
  not stay up for 20 s is rolled back), so a service is never without a task and a client that is cut off reconnects to the other one. Not covered: the **edge** (it holds the host ports, so the old task stops before
  the new one starts), the **database** and the **object store** (one task each, they hold the data): updating those stops them for a moment, and so does the first `upgrade` that moves the stack from one task to two
  (the memory is not doubled: the limits are the same 80 % of the nodes, divided over every task, so each task of a service gets a smaller share, `limits.txt`; a node too small for the minimum of every task makes the command stop and say so, and `REPLICAS_DEFAULT=1` goes back). The admin console is one task: its sessions are in its own memory unless `VALKEY=1`, and the setup token and the live updates belong to one
  process; `REPLICAS_ADMIN=2` is accepted only with `VALKEY=1`. Two tasks count the failed logins of a client separately unless `VALKEY=1` shares the counters.
* **A new release**: unpack its kit and run `./rusty-swarm upgrade` with the same `swarm.env` and `STATE_DIR`: a backup, the secrets, database roles and configs, the migration (on the new image, before any service
  moves), then the rolling update. A migration is forward only: the way back is a restore.

## The ports of the swarm itself

Docker listens on 2377/tcp, 7946/tcp+udp and 4789/udp on every interface, on a single node too. Nothing outside needs them there: close them at the provider's firewall (or `iptables -I INPUT -p tcp --dport 2377 -j DROP` and
the like for the others). With more nodes, open them to those nodes only.

Without `VALKEY=1` the submission service is one task: the sending limit of an account is counted in its memory.

## Limits of the services

`limits.sh` of the standalone stack divides 80 % of the memory and CPUs of the Ready nodes over the services (the default PostgreSQL and S3 included when they are in the stack) and the result goes into the
stack file as `deploy.resources.limits`, with `inflight_message_mib` of the inbound listeners kept well under their container's memory. It is worked out again at every `prepare configs` and `deploy`: after nodes
join or leave, run them.

## What is not there yet

The proof of the encrypted overlay on real machines, and the PROXY authentication and schema compatibility
hardening of `design-swarm.md`, section 11. The single-node swarm test of `.github/workflows/swarm.yml` runs the whole flow nightly on the images of `main`.
