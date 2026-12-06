# One mail service (`rusty`) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task (the owner chose: do it all in one session, one PR per task, merge each when its CI is green, no questions). Steps use checkbox (`- [ ]`) syntax.

**Goal:** the seven mail-side roles (smtp-in, submission, imap, outbound, gc, webmail, dav) run as ONE process, image and Swarm service named `rusty`, configured by environment variables, scalable by `replicas` over nodes.

**Architecture:** a new `rusty serve` runs each role the way its own `main` does today (own `StartupConfig`, own `Store` with the role's own Postgres login), in one tokio runtime, one signal handler, one stop token; any role that ends stops the whole process (Swarm restarts it). Configuration comes from environment variables turned into the same `toml::Table` the roles already read; secrets stay Docker secret files that the variables point to. dns, acme and admin stay separate services with their own images and TOML files.

**Tech Stack:** Rust workspace (tokio, sqlx), Docker Swarm kit in bash (`deploy/swarm/stack.sh`), GitHub Actions.

**Spec:** [docs/design-single-service.md](../../design-single-service.md) (updated in Task 0 with the owner's answers below).

## Decisions of the owner (2026-12-06, all fixed; do not reopen)

1. Roles in the one service: smtp-in, submission, imap (with POP3, ManageSieve), outbound, gc, webmail, dav. **dns, acme and admin stay separate** (dns publishes 53 in host mode per labelled node; acme is one task on the Manager with a local volume).
2. Configuration of the merged service is **environment variables**; `init` makes the random values the first time and writes the env file (`swarm.env`). **Passwords and keys stay Docker secret files; the variables hold the file paths** (chosen by the assistant for scale-out: a secret reaches whichever node a replica lands on and is not visible in `docker inspect`).
3. Metrics: **one endpoint** for the process, each sample labelled by role.
4. A role that ends or panics: **the whole process exits**; Swarm restarts it.
5. Images: **one image `rusty`** for the merged service; admin, dns and acme keep their images.
6. **No upgrade path** from the nine-service stack: the demo VPS is reinstalled. Do not write migration code for it. Do not touch the VPS.
7. Each role keeps **its own Postgres role and pool** in the process (grants and role suites unchanged).

## Global Constraints

- English everywhere in the repo (code, docs, commits, PR text). No `Co-Authored-By` or Claude attribution lines in commits or PR bodies (owner's standing rule, overrides any default).
- Never run `cargo fmt --all` (the repo is not rustfmt-formatted). Regenerate the fuzz lock only inside `fuzz/`.
- Never commit `crates/rusty-store/tests/query_shape.proptest-regressions`. Never commit the audit file or any password. Do not touch the VPS (180.93.116.50).
- Never merge with a red check. A flaky infrastructure failure (for example the runner clock not NTP-synced) is re-run, not bypassed. Wait for `ci-ok`, `single-node swarm`, and the image/docker jobs.
- Rust checks before every push: `cargo clippy --workspace --all-targets -- -D warnings` (WSL: `bash scripts/wsl-cargo.sh`, with `RUSTY_TEST_PG_URL` from `~/.rusty-pg-test-url.dev` after `scripts/pg-up.sh` for database tests). Role suites: `bash scripts/pg-role-suites.sh <role>`.
- Existing gates stay green: migration rules, query-shape budgets, `scripts/check-*.sh`, `shellcheck`/`actionlint`, `scripts/tests/*-gate.sh`.
- Stop and report (do not pick a direction) if a task needs a decision outside this plan, or if a CI failure cannot be fixed within the task.

## Review Focus

- Two roles name the same port (for example both `listen = 0.0.0.0:2525`): the start fails with a message naming both roles, and nothing is left listening.
- Postgres connections: each role's pool times the number of replicas must stay under `max_connections`; the start of a role whose pool cannot open fails the whole process loudly, not one role silently.
- A role that is missing its variables (no `RUSTY_IMAP__...`) is not started, and `--roles` naming a role with no variables fails the start; listing no roles starts every role that has variables.
- `webmail`, `submission` and `dav` keep per-process state without Valkey: with `VALKEY=0` the merged service must have exactly 1 replica.
- A secret file that is missing, empty or unreadable by the container user fails the start with the path (not the content) in the message; a password is never printed in logs or in an error.
- SIGTERM stops every role within the stop timeout, and no role keeps a listener open after the process exits.
- A role that panics ends the process with a non-zero code.

## File Structure

- Create `crates/rusty-core/src/config_env.rs`: environment → `toml::Table` → `StartupConfig` for a role. One responsibility: the mapping and its errors.
- Modify `crates/rusty-core/src/config_role.rs`: `StartupConfig::from_env_for` next to `from_toml_str_for` (shares the allowed-keys check).
- Create `crates/rusty/src/serve.rs`: `rusty serve` (roles, one runtime, stop token, process exit rules). Modify `crates/rusty/src/cli.rs` (dispatch `serve` and `healthcheck --roles`), `crates/rusty/Cargo.toml` (depend on `rusty-webmail`, `rusty-davd`).
- Modify `crates/rusty-metrics/src/lib.rs`: serve several registries on one listener.
- Modify `deploy/docker/Dockerfile` (default target `rusty` carries the webmail files), `.github/workflows/docker.yml`, `scripts/check-service-image.sh` and its callers (one `rusty` image gate).
- Modify `deploy/swarm/stack.sh`, `validate.sh`, `profiles.sh`, `wizard.sh`, `rusty-swarm`, `edge-prost.sh`, `local-cluster.sh`, `monitoring.sh`, `deploy/edge/*`, `deploy/monitoring/*`, `.github/workflows/swarm.yml`, `scripts/tests/swarm-*.sh`.
- Docs: `docs/design-single-service.md`, `docs/design-per-service-images.md` (superseded note), `docs/swarm.md`, `docs/swarm-runbook.md`, `docs/README.md`.

---

### Task 0: Approve the design and the plan (docs only)

**Files:** Modify `docs/design-single-service.md`, `docs/README.md`; Create this plan file.

- [ ] **Step 1:** Update the design to the decisions above (env configuration with secret-file paths; dns and acme separate; one `rusty` image; no upgrade path; whole-process exit) and mark it "approved by the owner 2026-12-06".
- [ ] **Step 2:** Push to the branch of PR #305, wait for green, merge.

### Task 1: Configuration from the environment

**Files:** Create `crates/rusty-core/src/config_env.rs`; Modify `config_role.rs`, `lib.rs` (module); Test: unit tests in `config_env.rs`.

**Interfaces:**
- Produces: `pub fn StartupConfig::from_env_for(role: Role, env: &dyn Fn(&str) -> Option<String>) -> Result<StartupConfig>` and `pub fn env_table_for(role: Role, vars: &[(String, String)]) -> Result<toml::Table>` (the pure part).
- Variable names: shared `RUSTY__<SECTION>__<KEY>` (and `RUSTY__<KEY>` for a top-level key); one role `RUSTY_<ROLE>__<SECTION>__<KEY>` with `<ROLE>` upper case with `_` (`SMTP_IN`, `IMAP`, `WEBMAIL`...). Segments are lower-cased into table keys. A role's variable wins over a shared one. Every value is read as a TOML value (`true`, `25`, `["a","b"]`, `"x"`); text that is not valid TOML is taken as a string (quote to force a string that looks like a number).

- [ ] **Step 1: Failing tests** (names and assertions):
  - `a_shared_and_a_role_variable_make_the_table`: vars `RUSTY__HOSTNAME=mail.one.test`, `RUSTY_IMAP__IMAP__LISTEN_143=0.0.0.0:1143`, `RUSTY_IMAP__STORE__USER=rusty_imap` → table has `hostname = "mail.one.test"`, `imap.listen_143 = "0.0.0.0:1143"`, `store.user = "rusty_imap"`; a `RUSTY_SMTP_IN__...` variable does not appear in the imap table.
  - `the_role_value_wins_over_the_shared_one`.
  - `values_are_toml_and_plain_text_is_a_string`: `true`→bool, `["a","b"]`→array, `mail.one.test`→string, `"123"`→string.
  - `a_section_the_role_does_not_accept_is_refused_by_name`: `RUSTY_IMAP__DNS__LISTEN=...` → `Error::Invalid` containing `[dns] is not accepted in the configuration of the imap service`; the message never contains a variable's value.
  - `an_unknown_variable_name_is_refused_without_echoing_its_value`.
- [ ] **Step 2:** Run `cargo test -p rusty-core config_env` and see the failures.
- [ ] **Step 3: Implement** `env_table_for`: collect `RUSTY__*` first then `RUSTY_<ROLE>__*`, split on `__`, lower-case, insert nested; parse each value with `toml::Value` from `format!("v = {raw}")` and fall back to `String`. Then `from_env_for` runs the existing `role.allows` check and `StartupConfig` deserialisation and `validate()` (refactor `from_toml_str_for` into `from_table_for(role, table)` used by both).
- [ ] **Step 4:** Tests pass; existing `config` tests still pass (`cargo test -p rusty-core`).
- [ ] **Step 5:** Commit; PR "feat(config): a role reads its configuration from environment variables"; merge on green.

### Task 2: `rusty serve`

**Files:** Create `crates/rusty/src/serve.rs`; Modify `cli.rs`, `lib.rs`, `crates/rusty/Cargo.toml`; Test: `crates/rusty/tests/serve.rs`.

**Interfaces:**
- Consumes: `StartupConfig::from_env_for` (Task 1); `start_role` (existing, `daemon.rs`) for the five core roles; `rusty_webmail::run::start(&cfg, &store, token) -> Running`; `rusty_davd::run::start` (same shape).
- Produces: `rusty::serve::run(roles: Vec<Role>, env: &dyn Fn(&str)->Option<String>) -> ExitCode`; CLI `rusty serve [--roles a,b,...]` (default: every role of the seven that has at least one `RUSTY_<ROLE>__` variable); `rusty healthcheck --roles ...`.

- [ ] **Step 1: Failing tests** (database tests, need `RUSTY_TEST_PG_URL`; ports 0 or free ports):
  - `two_roles_run_in_one_process_and_both_answer`: start `serve` with `imap` and `webmail` on loopback ports; `LOGIN` over IMAP works and `GET /api/v1/...` health of the webmail answers; each connection used its own database login (query `pg_stat_activity` for two distinct `usename`s).
  - `a_clash_of_ports_between_two_roles_fails_the_start_naming_both`.
  - `a_role_without_variables_is_not_started_and_naming_it_in_roles_fails`.
  - `a_role_that_ends_stops_the_others_and_the_process_exits_non_zero`.
  - `a_stop_signal_closes_every_listener` (token cancelled → both ports refuse within 10 s).
  - `a_missing_password_file_names_the_path_not_the_password`.
- [ ] **Step 2:** Run and see them fail.
- [ ] **Step 3: Implement** `serve.rs`: for each role `from_env_for` → `Store::open` with that role's `store_config` (as `rusty-webmail/src/main.rs::run` does) → start; collect each `Running.task` into a `JoinSet`; the first to finish cancels the shared token and the process exits (0 only if the signal stopped it). Bind all listeners before serving (the existing "a clash fails the whole start" rule of `daemon.rs::build`); a port clash is checked across roles before any bind by comparing the planned listen addresses. Roles share `Signals::claim()` once.
- [ ] **Step 4:** Tests pass; `bash scripts/pg-role-suites.sh rusty_imap` and `rusty_webmail` still pass.
- [ ] **Step 5:** Commit; PR "feat: rusty serve runs the mail roles in one process"; merge on green.

### Task 3: One metrics endpoint

**Files:** Modify `crates/rusty-metrics/src/lib.rs`, `crates/rusty/src/serve.rs`; Test: `crates/rusty-metrics/tests/` (new `many.rs`).

**Interfaces:** Produces `rusty_metrics::serve_registries(listen, Vec<Arc<Registry>>, allowed_peers, allowed_hosts, shutdown) -> Result<(SocketAddr, JoinHandle<..>)>`: one listener whose body is the dump of every registry; every sample already carries its registry's `service` label (the role).

- [ ] **Step 1:** Test `one_endpoint_shows_every_registry_with_its_service_label`: two registries `imap` and `webmail`, each with a counter; the scrape text contains both, each with its `service="..."` label, HELP/TYPE lines once per metric name; a peer not allowed gets 403.
- [ ] **Step 2:** Run, see it fail. **Step 3:** implement; `serve.rs` uses one `[metrics]` (shared `RUSTY__METRICS__LISTEN`) and serves all role registries. **Step 4:** tests pass. **Step 5:** Commit; PR; merge on green.

### Task 4: One `rusty` image

**Files:** Modify `deploy/docker/Dockerfile`, `.github/workflows/docker.yml`, `scripts/check-service-image.sh` (and `check-webmail-image.sh`, `check-dav-image.sh` removed or folded into one `check-rusty-image.sh`), `scripts/check-docker-pins.sh` if it names targets.

- [ ] **Step 1:** Make the default target `rusty` carry the webmail files (the SPA from `web/webmail/dist`) and the binary `rusty`; `ENTRYPOINT ["/usr/local/bin/rusty","serve"]`; keep `rustyctl`.
- [ ] **Step 2:** `check-rusty-image.sh`: the image runs `rusty --version`, has no shell, runs as a numeric non-root user, and `rusty serve` with no variables exits non-zero with a message (no role configured), not a panic.
- [ ] **Step 3:** `docker.yml`: build, scan (Trivy), sign, SBOM for `rusty` once; drop the per-service matrix entries for the seven merged services; admin, dns, acme stay.
- [ ] **Step 4:** Run the docker job locally if possible (`bash scripts/check-image.sh`); push; PR; merge on green (the `docker` workflow must be green, it builds the image).

### Task 5: The kit: one service `rusty`

**Files:** Modify `deploy/swarm/stack.sh` (`gen_rusty_service`, `gen_stack`, `conf_*` → env, `replicas_of`), `validate.sh`, `profiles.sh`, `wizard.sh`, `rusty-swarm`, `edge-prost.sh`, `local-cluster.sh`, `monitoring.sh`, `deploy/edge/*`, `deploy/monitoring/*`, `swarm.env.example`; Test: `scripts/tests/swarm-stack.sh`, `scripts/tests/swarm-wizard.sh`.

**Interfaces:** Produces the stack file with services `db`, `s3`, `edge`, `rusty`, `admin`, `dns`, `acme`, `resolver` (as before for the rest); the env of `rusty` is generated by `stack.sh` as `environment:` entries (non-secret) and `*_FILE`-style keys pointing to `/run/secrets/...` (the config key `password_file` of each role's `store`); `rusty` gets the union of the networks the seven had (`backend`, `filter` when FILTER=1, `kv` when VALKEY=1, the edge network).

- [ ] **Step 1: Failing test** in `scripts/tests/swarm-stack.sh`: the generated stack has exactly one service `rusty` with the ports' targets of the seven roles unpublished (the edge reaches them by name), `environment` contains `RUSTY_IMAP__STORE__USER=rusty_imap` and `RUSTY_IMAP__STORE__PASSWORD_FILE=/run/secrets/pg_imap`, no `POSTGRES` password value appears anywhere in the output, `replicas` is 1 when `VALKEY=0` and `REPLICAS_DEFAULT` when `VALKEY=1`, and there is no service named `smtp-in`, `submission`, `imap`, `outbound`, `gc`, `webmail` or `dav`.
- [ ] **Step 2:** Run, see it fail.
- [ ] **Step 3:** Implement: replace `gen_rusty_service` calls and `conf_*` generators for the seven roles by one `gen_rusty_merged_service` and `env_for_role` helpers; secrets stay `y_secret pg_<role>`, `s3_*`, `unseal_key`, `webmail_totp`, `blob_token`, `tls_*`, `kv_<role>` mounted into the one service. HAProxy backends and the Prost/edge configs point at `rusty:<port>`; the admin's `metrics.scrape` lists `rusty:9100` plus dns and acme; monitoring rules use the `service` label as before (it is the role). `cmd_watch` and `verify` look for the service `rusty`. Remove the nine-service migration/retarget code that only existed for the old names; do not write an upgrade path.
- [ ] **Step 4:** `bash scripts/tests/swarm-stack.sh`, `swarm-wizard.sh`, `shellcheck`, `actionlint` pass.
- [ ] **Step 5:** Commit; PR; merge on green (the `single-node swarm` job deploys it: it must pass).

### Task 6: Replicas test and documentation

**Files:** Modify `.github/workflows/swarm.yml`, `deploy/swarm/rusty-swarm` (a `verify` that checks every replica), docs (`docs/swarm.md`, `docs/swarm-runbook.md`, `docs/README.md`, `docs/design-per-service-images.md` superseded note, `docs/design-single-service.md` status "Built").

- [ ] **Step 1:** In `swarm.yml`, after deploy with `VALKEY=1` and `REPLICAS_DEFAULT=2`: send a mail by SMTP, read it by IMAP, log in to the webmail, then kill one replica task and check the second still answers and Swarm brings the first back.
- [ ] **Step 2:** Run the workflow on the PR; it must be green (re-run only for infrastructure flakes).
- [ ] **Step 3:** Update the docs; the memory note (`project_single-service-2026-12-06.md`) records what shipped.
- [ ] **Step 4:** Commit; PR; merge on green. Then report to the owner: what shipped, what the VPS reinstall needs (kit name, `init`, `deploy`), and nothing else.

---

## Self-review

- Spec coverage: roles, env configuration, metrics, exit rule, image, no upgrade, per-role DB pools: Tasks 1-5; replicas and docs: Task 6. Review Focus lines are pinned by tests in Tasks 1, 2 and 5 (port clash, missing role, whole-process exit, signal, missing secret, replicas with `VALKEY=0`); the Postgres connection-count line is documented in `swarm.md` (Task 6) because the right number depends on the host.
- Types: `from_env_for`/`env_table_for` (Task 1) are the ones Task 2 calls; `serve_registries` (Task 3) is the one Task 2's `serve.rs` calls (Task 2 first uses one registry per role and Task 3 replaces it).
- Open to the executor, by design: the exact variable names for each key beyond the pattern; they follow the TOML key names.
