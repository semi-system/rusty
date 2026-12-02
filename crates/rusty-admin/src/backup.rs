//! The backup of a domain to the domain's own S3 (docs/design-domain-backup.md, step 1): the settings a **domain administrator** (or a platform administrator) enters. Off until turned on, and it can be turned on only after a
//! check of the connection passed; nothing runs from here yet (the run is a later step).
//!
//! * `GET .../backup`: the settings, which keys are set (they are never returned), the check, the state of the schedule and the last runs. `configured: false` until the first `PUT`.
//! * `PUT .../backup`: the S3 (obeying `rusty_core::storage_policy`: https, a public host, S3-valid names), the interval, the hour (UTC) and the copies to keep. The two keys are sealed and only ever overwritten; they are
//!   required the first time and optional after (both or neither). A change of the S3 or of the keys clears the check and turns the backup off.
//! * `POST .../backup/check`: asks for a test; the service that holds the unsealing key and the mailboxes does it and the result shows in `GET`.
//! * `POST .../backup/run`: asks for a backup now (`400 invalid` unless it is on); the service that holds the mailboxes starts it at its next look.
//! * `POST .../backup/switch` with `{"enabled": true|false}`: `400 invalid` when turning on without a passed check, `404` when nothing is set.
//!
//! A deployment without `[sealing]` answers `503 unavailable` where a secret would be sealed.

use std::sync::Arc;

use rusty_core::storage_policy::validate_tenant_s3;
use rusty_http::{Method, Request, Response, Router};
use rusty_store::{BackupSettings, DomainBackup, BACKUP_ACCESS_KEY_PURPOSE, BACKUP_INTERVALS, BACKUP_SECRET_KEY_PURPOSE, BACKUP_SECRET_OWNER};
use serde::{Deserialize, Serialize};

use crate::api::{fail, AdminApp, Services};
use crate::manage::{body, err, json, no_query, scoped_domain};

const MAX_KEY: usize = 256;

#[derive(Serialize)]
struct RunJson {
    started_at: i64,
    finished_at: Option<i64>,
    state: String,
    word: String,
    accounts: i32,
    messages: i64,
    bytes: i64,
}

#[derive(Serialize)]
struct SettingsJson {
    endpoint: String,
    region: String,
    bucket: String,
    prefix: String,
    path_style: bool,
    interval_hours: i32,
    start_hour: i32,
    keep: i32,
}

#[derive(Serialize)]
struct BackupJson {
    configured: bool,
    /// The platform lets domains run backups (off: none runs, and the settings stay).
    platform_enabled: bool,
    enabled: bool,
    settings: Option<SettingsJson>,
    access_key_set: bool,
    secret_key_set: bool,
    /// `unchecked`, `ok` or the fixed category of a failure; with its time.
    check_status: String,
    checked_at: Option<i64>,
    next_run_at: Option<i64>,
    /// `never`, `ok` or `failed`, with the fixed word of a failure.
    last_state: String,
    last_word: String,
    runs: Vec<RunJson>,
}

async fn state_of(s: &Services, domain: rusty_core::DomainId) -> Result<BackupJson, Response> {
    let row: Option<DomainBackup> = s.domain_backups.get(domain).await.map_err(|e| fail(&e))?;
    let meta = s.sealed.meta(BACKUP_SECRET_OWNER, domain.0).await.map_err(|e| fail(&e))?;
    let has = |purpose: &str| meta.iter().any(|m| m.purpose == purpose);
    let runs = s
        .domain_backups
        .runs(domain)
        .await
        .map_err(|e| fail(&e))?
        .into_iter()
        .map(|r| RunJson { started_at: r.started_at, finished_at: r.finished_at, state: r.state, word: r.word, accounts: r.accounts, messages: r.messages, bytes: r.bytes })
        .collect();
    // The platform's own switch (the Protocols page): on unless it was turned off.
    let platform_enabled = s.settings.protocols().await.map_err(|e| fail(&e))?.iter().find(|(k, _)| k == "domain_backup").is_none_or(|(_, on)| *on);
    let (access_key_set, secret_key_set) = (has(BACKUP_ACCESS_KEY_PURPOSE), has(BACKUP_SECRET_KEY_PURPOSE));
    Ok(match row {
        None => BackupJson {
            configured: false,
            platform_enabled,
            enabled: false,
            settings: None,
            access_key_set,
            secret_key_set,
            check_status: "unchecked".into(),
            checked_at: None,
            next_run_at: None,
            last_state: "never".into(),
            last_word: String::new(),
            runs,
        },
        Some(b) => BackupJson {
            configured: true,
            platform_enabled,
            enabled: b.enabled,
            settings: Some(SettingsJson { endpoint: b.endpoint, region: b.region, bucket: b.bucket, prefix: b.prefix, path_style: b.path_style, interval_hours: b.interval_hours, start_hour: b.start_hour, keep: b.keep }),
            access_key_set,
            secret_key_set,
            check_status: b.check_status,
            checked_at: b.checked_at,
            next_run_at: b.next_run_at,
            last_state: b.last_state,
            last_word: b.last_word,
            runs,
        },
    })
}

fn services(app: &AdminApp) -> Result<&Services, Response> {
    app.services.as_ref().ok_or_else(|| err(503, "unavailable"))
}

async fn backup_get(app: &AdminApp, req: Request) -> Response {
    let (_, p) = match app.require(&req, false).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    if let Err(r) = no_query(&req) {
        return r;
    }
    let s = match services(app) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let dom = match scoped_domain(app, &p, req.param("d").unwrap_or_default()).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    match state_of(s, dom.id).await {
        Ok(st) => json(200, &st),
        Err(r) => r,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PutBackup {
    endpoint: String,
    region: String,
    bucket: String,
    #[serde(default)]
    prefix: String,
    #[serde(default)]
    path_style: bool,
    interval_hours: i32,
    start_hour: i32,
    keep: i32,
    #[serde(default)]
    access_key: Option<String>,
    #[serde(default)]
    secret_key: Option<String>,
}

fn key_ok(k: &str) -> bool {
    !k.is_empty() && k.len() <= MAX_KEY && !k.chars().any(char::is_control)
}

async fn backup_put(app: &AdminApp, req: Request) -> Response {
    let (_, p) = match app.require(&req, true).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    if let Err(r) = no_query(&req) {
        return r;
    }
    let dom = match scoped_domain(app, &p, req.param("d").unwrap_or_default()).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    let b: PutBackup = match body(&req) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let s3 = match validate_tenant_s3(&b.endpoint, &b.region, &b.bucket, &b.prefix, b.path_style) {
        Ok(x) => x,
        Err(e) => return fail(&e),
    };
    if !BACKUP_INTERVALS.contains(&b.interval_hours) || !(0..=23).contains(&b.start_hour) || !(1..=30).contains(&b.keep) {
        return err(400, "invalid");
    }
    // Both keys or neither; and the first time both.
    let keys = match (b.access_key.as_deref(), b.secret_key.as_deref()) {
        (Some(a), Some(k)) if key_ok(a) && key_ok(k) => Some((a, k)),
        (None, None) => None,
        _ => return err(400, "invalid"),
    };
    let s = match services(app) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if keys.is_none() {
        let meta = match s.sealed.meta(BACKUP_SECRET_OWNER, dom.id.0).await {
            Ok(m) => m,
            Err(e) => return fail(&e),
        };
        if !(meta.iter().any(|m| m.purpose == BACKUP_ACCESS_KEY_PURPOSE) && meta.iter().any(|m| m.purpose == BACKUP_SECRET_KEY_PURPOSE)) {
            return err(400, "invalid");
        }
    }
    let seal = match (keys, s.sealing.as_ref()) {
        (Some(_), None) => return err(503, "unavailable"),
        (_, seal) => seal,
    };
    let settings = BackupSettings { endpoint: s3.endpoint, region: s3.region, bucket: s3.bucket, prefix: s3.prefix, path_style: s3.path_style, interval_hours: b.interval_hours, start_hour: b.start_hour, keep: b.keep };
    if let Err(e) = s.domain_backups.put_settings(dom.id, &settings, None).await {
        return fail(&e);
    }
    if let (Some((access, secret)), Some(seal)) = (keys, seal) {
        for (purpose, value) in [(BACKUP_ACCESS_KEY_PURPOSE, access), (BACKUP_SECRET_KEY_PURPOSE, secret)] {
            let sealed = match rusty_seal::Context::new(BACKUP_SECRET_OWNER, dom.id.0, purpose).and_then(|c| seal.seal(&c, value.as_bytes())) {
                Ok(x) => x,
                Err(e) => return fail(&e),
            };
            if let Err(e) = s.sealed.put(BACKUP_SECRET_OWNER, dom.id.0, purpose, &seal.id().to_hex(), &sealed).await {
                return fail(&e);
            }
        }
        // New keys: the connection has to be checked again.
        if let Err(e) = s.domain_backups.keys_changed(dom.id, None).await {
            return fail(&e);
        }
    }
    match state_of(s, dom.id).await {
        Ok(st) => json(200, &st),
        Err(r) => r,
    }
}

async fn backup_check(app: &AdminApp, req: Request) -> Response {
    let (_, p) = match app.require(&req, true).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    if let Err(r) = no_query(&req) {
        return r;
    }
    let s = match services(app) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let dom = match scoped_domain(app, &p, req.param("d").unwrap_or_default()).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    match s.domain_backups.request_check(dom.id, None).await {
        Ok(true) => {}
        Ok(false) => return err(404, "not_found"),
        Err(e) => return fail(&e),
    }
    json(200, &serde_json::json!({ "queued": true }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Switch {
    enabled: bool,
}

async fn backup_switch(app: &AdminApp, req: Request) -> Response {
    let (_, p) = match app.require(&req, true).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    if let Err(r) = no_query(&req) {
        return r;
    }
    let s = match services(app) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let dom = match scoped_domain(app, &p, req.param("d").unwrap_or_default()).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    let b: Switch = match body(&req) {
        Ok(b) => b,
        Err(r) => return r,
    };
    match s.domain_backups.set_enabled(dom.id, b.enabled, None).await {
        Ok(true) => {}
        Ok(false) => return err(404, "not_found"),
        Err(e) => return fail(&e),
    }
    match state_of(s, dom.id).await {
        Ok(st) => json(200, &st),
        Err(r) => r,
    }
}

async fn backup_run(app: &AdminApp, req: Request) -> Response {
    let (_, p) = match app.require(&req, true).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    if let Err(r) = no_query(&req) {
        return r;
    }
    let s = match services(app) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let dom = match scoped_domain(app, &p, req.param("d").unwrap_or_default()).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    let row = match s.domain_backups.get(dom.id).await {
        Ok(Some(b)) => b,
        Ok(None) => return err(404, "not_found"),
        Err(e) => return fail(&e),
    };
    // Only a backup that is on is run.
    if !row.enabled {
        return err(400, "invalid");
    }
    match s.domain_backups.request_run(dom.id, None).await {
        Ok(_) => json(200, &serde_json::json!({ "queued": true })),
        Err(e) => fail(&e),
    }
}

macro_rules! route {
    ($router:expr, $app:expr, $method:expr, $path:expr, |$a:ident, $r:ident| $call:expr) => {{
        let app = $app.clone();
        $router.route($method, $path, rusty_http::handler(move |$r: Request| {
            let $a = app.clone();
            async move { $call }
        }))
    }};
}

pub fn routes(app: Arc<AdminApp>, router: Router) -> Router {
    let router = route!(router, app, Method::Get, "/api/v1/domains/{d}/backup", |a, r| backup_get(&a, r).await);
    let router = route!(router, app, Method::Put, "/api/v1/domains/{d}/backup", |a, r| backup_put(&a, r).await);
    let router = route!(router, app, Method::Post, "/api/v1/domains/{d}/backup/check", |a, r| backup_check(&a, r).await);
    let router = route!(router, app, Method::Post, "/api/v1/domains/{d}/backup/run", |a, r| backup_run(&a, r).await);
    route!(router, app, Method::Post, "/api/v1/domains/{d}/backup/switch", |a, r| backup_switch(&a, r).await)
}
