//! The Errors page of the admin web: the mail that did not go or did not get in (the lines of the delivery log that are not a delivery, kept 30 days), with filters. A platform administrator sees every
//! domain; a domain administrator its own.

use std::sync::Arc;

use rusty_http::{handler, Method, Request, Response, Router};
use serde::Serialize;

use crate::api::{fail, AdminApp};
use crate::auth::Scope;

const PAGE: usize = 50;
/// The delivery log is kept this long.
const KEPT_DAYS: i64 = 30;

fn err(status: u16, code: &'static str) -> Response {
    Response::error(status, code).with_header("cache-control", "no-store")
}

#[derive(Serialize)]
struct LineJson {
    id: i64,
    domain: String,
    direction: String,
    at: i64,
    sender: String,
    recipient: String,
    event: String,
    remote: Option<String>,
    status: Option<String>,
    detail: Option<String>,
}

#[derive(Serialize)]
struct SystemJson {
    id: i64,
    domain: Option<String>,
    at: i64,
    source: String,
    detail: String,
}

#[derive(Serialize)]
struct ErrorsJson {
    items: Vec<LineJson>,
    /// What went wrong on the server's side in the same period and domain (the newest, on the first page only).
    system: Vec<SystemJson>,
    /// The `before=` of the next page, or `null` at the end.
    next: Option<i64>,
}

/// `GET /api/v1/errors?domain=&event=&q=&days=&before=`.
async fn list(app: &AdminApp, req: Request) -> Response {
    let (_, p) = match app.require(&req, false).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let Some(services) = app.services.as_ref() else { return err(503, "busy") };
    let (mut before, mut domain, mut event, mut needle, mut days) = (None, None, None, None, KEPT_DAYS);
    for part in req.query.as_deref().unwrap_or_default().split('&').filter(|x| !x.is_empty()) {
        let Some((name, value)) = part.split_once('=') else { return err(400, "invalid") };
        let Some(value) = crate::queue::percent_decode(value).filter(|v| v.len() <= 320) else { return err(400, "invalid") };
        match name {
            "before" => match value.parse::<i64>() {
                Ok(n) => before = Some(n),
                Err(_) => return err(400, "invalid"),
            },
            "days" => match value.parse::<i64>() {
                Ok(n) if (1..=KEPT_DAYS).contains(&n) => days = n,
                _ => return err(400, "invalid"),
            },
            "event" if ["deferred", "bounced", "expired"].contains(&value.as_str()) => event = Some(value),
            "domain" if !value.is_empty() => domain = Some(value),
            "q" => needle = Some(value.to_lowercase()).filter(|v| !v.is_empty()),
            _ => return err(400, "invalid"),
        }
    }
    let mut filter = match p.scope {
        Scope::Domain(d) => Some(d),
        Scope::Platform => None,
    };
    if let Some(name) = domain {
        let found = match app.directory.find_domain(&name).await {
            Ok(f) => f,
            Err(rusty_core::Error::Invalid(_)) => None,
            Err(e) => return fail(&e),
        };
        match found {
            Some(d) if p.scope.allows(d.id) => filter = Some(d.id),
            _ => return err(404, "not_found"),
        }
    }
    let now = match services.jobs.now().await {
        Ok(n) => n,
        Err(e) => return fail(&e),
    };
    let limit = i64::try_from(PAGE + 1).unwrap_or(51);
    let system = if before.is_some() {
        Vec::new()
    } else {
        match services.queue.system_events(filter, now.saturating_sub(days * 86_400), 50).await {
            Ok(r) => r.into_iter().map(|e| SystemJson { id: e.id, domain: e.domain, at: e.at, source: e.source, detail: e.detail }).collect(),
            Err(e) => return fail(&e),
        }
    };
    let mut rows = match services.queue.errors(filter, event.as_deref(), now.saturating_sub(days * 86_400), needle.as_deref(), before, limit).await {
        Ok(r) => r,
        Err(e) => return fail(&e),
    };
    let next = (rows.len() > PAGE).then(|| rows.get(PAGE - 1).map(|(_, r)| r.id)).flatten();
    rows.truncate(PAGE);
    let items = rows.into_iter().map(|(domain, r)| LineJson { id: r.id, domain, direction: r.direction, at: r.at, sender: r.sender, recipient: r.recipient, event: r.event, remote: r.remote, status: r.status, detail: r.detail }).collect();
    Response::json(200, &ErrorsJson { items, system, next }).with_header("cache-control", "no-store")
}

pub fn routes(app: Arc<AdminApp>, router: Router) -> Router {
    router.route(Method::Get, "/api/v1/errors", handler(move |req| {
        let app = app.clone();
        async move { list(&app, req).await }
    }))
}
