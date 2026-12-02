//! The host names of a domain (docs/design-tenant-hosts.md, step 1b): one **mail host** (the webmail, IMAP, POP3, SMTP submission, CalDAV and CardDAV, the auto-setup: one name for everything people use) and one **admin host**.
//!
//! * `GET /api/v1/domains/{d}/hosts` answers `{"mail":{"host":"mail.d.test","state":"pending"},"admin":null}`: the platform administrator's and the domain's own administrators' read.
//! * `PUT /api/v1/domains/{d}/hosts` with `{"mail_host":"mail.d.test","admin_host":"admin.d.test"}` (**platform administrators only**: a host is a certificate order of the platform): a field that is absent is left as it is, an
//!   empty one removes the host. A changed name starts again as `pending`. A name is refused (`400 invalid`) when it is not a host name of two or more labels in lower case, an address, the same for both roles, or one of the
//!   platform's own names (the mail host and the admin host of the service's configuration, and the name servers); it is refused with `409 conflict` when another domain (or this domain in the other role) has it.
//!
//! The states move by the certificate service (a later step); here a host is only saved.

use std::sync::Arc;

use rusty_http::{Method, Request, Response, Router};
use serde::{Deserialize, Serialize};

use crate::api::AdminApp;
use crate::api::fail;
use crate::manage::{body, err, json, no_query, platform_only, scoped_domain};

#[derive(Serialize)]
struct HostJson {
    host: String,
    state: String,
}

#[derive(Serialize)]
struct HostsJson {
    mail: Option<HostJson>,
    admin: Option<HostJson>,
}

fn hosts_json(rows: Vec<rusty_store::HostRow>) -> HostsJson {
    let pick = |kind: &str| rows.iter().find(|r| r.kind == kind).map(|r| HostJson { host: r.host.clone(), state: r.state.clone() });
    HostsJson { mail: pick("mail"), admin: pick("admin") }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PutHosts {
    #[serde(default)]
    mail_host: Option<String>,
    #[serde(default)]
    admin_host: Option<String>,
}

/// The host of an origin (`https://admin.example.org:8443` is `admin.example.org`).
fn host_of_origin(origin: &str) -> &str {
    let h = origin.split_once("://").map_or(origin, |(_, rest)| rest);
    h.split(['/', ':']).next().unwrap_or(h)
}

/// What the platform keeps for itself: the names of its own configuration.
fn platform_names(app: &AdminApp) -> Vec<String> {
    let mut v = vec![host_of_origin(&app.public_origin).to_ascii_lowercase()];
    if let Some(m) = app.services.as_ref().and_then(|s| s.mail.as_ref()) {
        v.push(m.host.to_ascii_lowercase());
        v.extend(m.name_servers.iter().map(|n| n.to_ascii_lowercase()));
    }
    v
}

/// A name as it may be saved: trimmed and lower-cased, two labels or more, valid characters, not an address.
pub(crate) fn clean_host(raw: &str) -> Option<String> {
    let h = raw.trim().to_ascii_lowercase();
    let ok = h.len() <= 253 && !h.ends_with('.') && h.contains('.') && h.parse::<std::net::IpAddr>().is_err() && rusty_core::config::valid_hostname(&h);
    ok.then_some(h)
}

/// What one request asks for, checked: `(kind, Some(host) | None for remove)` pairs, or the refusal.
pub(crate) fn checked(app: &AdminApp, mail: Option<&str>, admin: Option<&str>) -> Result<Vec<(&'static str, Option<String>)>, Response> {
    let mine = platform_names(app);
    let mut out: Vec<(&'static str, Option<String>)> = Vec::new();
    for (kind, raw) in [("mail", mail), ("admin", admin)] {
        let Some(raw) = raw else { continue };
        if raw.trim().is_empty() {
            out.push((kind, None));
            continue;
        }
        let Some(h) = clean_host(raw) else { return Err(err(400, "invalid")) };
        if mine.contains(&h) {
            return Err(err(400, "invalid"));
        }
        out.push((kind, Some(h)));
    }
    if let [(_, Some(a)), (_, Some(b))] = out.as_slice() {
        if a == b {
            return Err(err(400, "invalid"));
        }
    }
    Ok(out)
}

async fn hosts_get(app: &AdminApp, req: Request) -> Response {
    let (_, p) = match app.require(&req, false).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    if let Err(r) = no_query(&req) {
        return r;
    }
    let Some(s) = app.services.as_ref() else { return err(503, "unavailable") };
    let dom = match scoped_domain(app, &p, req.param("d").unwrap_or_default()).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    match s.hosts.of_domain(dom.id).await {
        Ok(rows) => json(200, &hosts_json(rows)),
        Err(e) => fail(&e),
    }
}

async fn hosts_put(app: &AdminApp, req: Request) -> Response {
    let (_, p) = match app.require(&req, true).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    if let Err(r) = platform_only(&p).and(no_query(&req)) {
        return r;
    }
    let Some(s) = app.services.as_ref() else { return err(503, "unavailable") };
    let dom = match scoped_domain(app, &p, req.param("d").unwrap_or_default()).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    let b: PutHosts = match body(&req) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let wanted = match checked(app, b.mail_host.as_deref(), b.admin_host.as_deref()) {
        Ok(w) => w,
        Err(r) => return r,
    };
    // A name moves between the two roles of one domain only through its removal first: set the removals before the new names.
    for (kind, host) in wanted.iter().filter(|(_, h)| h.is_none()) {
        if let Err(e) = s.hosts.remove(dom.id, kind).await {
            return fail(&e);
        }
        let _ = host;
    }
    for (kind, host) in wanted.iter() {
        if let Some(h) = host {
            if let Err(e) = s.hosts.set(dom.id, kind, h, None).await {
                return fail(&e);
            }
        }
    }
    match s.hosts.of_domain(dom.id).await {
        Ok(rows) => json(200, &hosts_json(rows)),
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
    let router = route!(router, app, Method::Get, "/api/v1/domains/{d}/hosts", |a, r| hosts_get(&a, r).await);
    route!(router, app, Method::Put, "/api/v1/domains/{d}/hosts", |a, r| hosts_put(&a, r).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_is_cleaned_and_only_a_name_of_two_labels_or_more_passes() {
        assert_eq!(clean_host(" Mail.Example.ORG ").as_deref(), Some("mail.example.org"));
        for bad in ["", "nodots", "mail.example.org.", "192.0.2.1", "::1", "a b.example.org", "a_b.example.org", "-a.example.org", "a..example.org", &format!("{}.example.org", "a".repeat(64)), "mail.example.org/x", "mail.example.org:25"] {
            assert_eq!(clean_host(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_host_of_an_origin_is_its_name() {
        assert_eq!(host_of_origin("https://admin.example.org"), "admin.example.org");
        assert_eq!(host_of_origin("https://admin.example.org:8443"), "admin.example.org");
    }
}
