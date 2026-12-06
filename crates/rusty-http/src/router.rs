//! Routing on a path that was checked first. The checks come before any route is looked at, so a request
//! the server refuses never reaches a handler and a route table cannot be tricked by the spelling of a path.

use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;

use crate::request::{Method, Params, Request};
use crate::response::Response;

#[async_trait]
pub trait Handler: Send + Sync {
    async fn call(&self, req: Request) -> Response;
}

struct FnHandler<F>(F);

#[async_trait]
impl<F, Fut> Handler for FnHandler<F>
where
    F: Fn(Request) -> Fut + Send + Sync,
    Fut: Future<Output = Response> + Send,
{
    async fn call(&self, req: Request) -> Response {
        (self.0)(req).await
    }
}

/// A handler from an async closure or function.
pub fn handler<F, Fut>(f: F) -> Arc<dyn Handler>
where
    F: Fn(Request) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Response> + Send + 'static,
{
    Arc::new(FnHandler(f))
}

enum Seg {
    Lit(String),
    Param(String),
}

struct Route {
    pattern: String,
    method: Method,
    segs: Vec<Seg>,
    handler: Arc<dyn Handler>,
    upload: Option<Arc<Upload>>,
}

/// The bounds of a route that takes a large body.
pub(crate) struct Upload {
    pub(crate) max_bytes: usize,
    permits: Arc<tokio::sync::Semaphore>,
    /// One address may hold at most half of the places (at least one): the route is open before the handler has checked the login, so one anonymous sender must not take them all.
    per_ip: usize,
    held: std::sync::Mutex<std::collections::HashMap<std::net::IpAddr, usize>>,
}

/// A place taken by one upload; it is given back when dropped.
pub(crate) struct Place {
    _permit: tokio::sync::OwnedSemaphorePermit,
    upload: Arc<Upload>,
    ip: std::net::IpAddr,
}

impl Upload {
    /// Take a place for `ip`, or `None` when none is free or the address holds its share already.
    pub(crate) fn take(self: &Arc<Self>, ip: std::net::IpAddr) -> Option<Place> {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let n = held.entry(ip).or_insert(0);
        if *n >= self.per_ip {
            return None;
        }
        let permit = self.permits.clone().try_acquire_owned().ok()?;
        *n += 1;
        Some(Place { _permit: permit, upload: self.clone(), ip })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut held = self.upload.held.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = held.get_mut(&self.ip) {
            *n -= 1;
            if *n == 0 {
                held.remove(&self.ip);
            }
        }
    }
}

/// What the router decided about one request.
pub(crate) enum Routed {
    Found { handler: Arc<dyn Handler>, params: Params, upload: Option<Arc<Upload>> },
    NotFound,
    MethodNotAllowed { allow: Vec<Method> },
    /// The path is not acceptable at all (see [`check_path`]).
    BadPath,
}

#[derive(Default)]
pub struct Router {
    routes: Vec<Route>,
    fallback: Option<Arc<dyn Handler>>,
}

impl Router {
    pub fn new() -> Router {
        Router::default()
    }

    /// The handler for a `GET` or `HEAD` whose (checked) path matches no route at all: the static files and the
    /// single-page fallback. A path that does match a route with another method is still `405`, never this.
    pub fn fallback(mut self, handler: Arc<dyn Handler>) -> Router {
        self.fallback = Some(handler);
        self
    }

    /// Add a route. `pattern` is `/literal/{param}/...`: no trailing slash, no empty segment. A bad pattern is a
    /// programming error and stops the process at start-up. `HEAD` is served by the `GET` route.
    pub fn route(mut self, method: Method, pattern: &str, handler: Arc<dyn Handler>) -> Router {
        assert!(method != Method::Head, "HEAD is served by the GET route");
        let segs = match split(pattern) {
            Some(s) => s,
            None => panic!("route pattern {pattern:?} is not a valid path"),
        };
        let segs = segs
            .into_iter()
            .map(|s| match s.strip_prefix('{').and_then(|r| r.strip_suffix('}')) {
                Some(name) if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => Seg::Param(name.to_owned()),
                Some(_) => panic!("route pattern {pattern:?} has a bad parameter name"),
                None => Seg::Lit(s.to_owned()),
            })
            .collect();
        self.routes.push(Route { pattern: pattern.to_owned(), method, segs, handler, upload: None });
        self
    }

    /// A route that takes a body of up to `max_bytes` (the others keep the server's small limit). At most `concurrent` such bodies are read and handled at once, so the memory they take is bounded; one more is
    /// refused with `503`.
    pub fn route_upload(mut self, method: Method, pattern: &str, handler: Arc<dyn Handler>, max_bytes: usize, concurrent: usize) -> Router {
        self = self.route(method, pattern, handler);
        if let Some(r) = self.routes.last_mut() {
            r.upload = Some(Arc::new(Upload { max_bytes, permits: Arc::new(tokio::sync::Semaphore::new(concurrent)), per_ip: concurrent.div_ceil(2).max(1), held: Default::default() }));
        }
        self
    }

    /// Replace every route's handler by `f(method, pattern, handler)`: a wrapper that sees the registered pattern (the audit log of the admin web uses it). The fallback is left as it is.
    pub fn wrap_routes(mut self, f: impl Fn(Method, &str, Arc<dyn Handler>) -> Arc<dyn Handler>) -> Router {
        for r in &mut self.routes {
            r.handler = f(r.method, &r.pattern, r.handler.clone());
        }
        self
    }

    pub(crate) fn find(&self, method: Method, path: &str) -> Routed {
        let Some(raw) = check_path(path) else { return Routed::BadPath };
        let lookup = if method == Method::Head { Method::Get } else { method };
        let mut allow: Vec<Method> = Vec::new();
        for r in &self.routes {
            if r.segs.len() != raw.len() {
                continue;
            }
            let mut params = Vec::new();
            let mut ok = true;
            for (seg, (raw_seg, decoded)) in r.segs.iter().zip(raw.iter()) {
                match seg {
                    // Literals are compared as sent: a path spelt with escapes does not match.
                    Seg::Lit(l) => {
                        if l != raw_seg {
                            ok = false;
                            break;
                        }
                    }
                    Seg::Param(name) => params.push((name.clone(), decoded.clone())),
                }
            }
            if !ok {
                continue;
            }
            if r.method == lookup {
                return Routed::Found { handler: r.handler.clone(), params: Params(params), upload: r.upload.clone() };
            }
            if !allow.contains(&r.method) {
                allow.push(r.method);
            }
        }
        if allow.is_empty() {
            return match (&self.fallback, lookup) {
                (Some(h), Method::Get) => Routed::Found { handler: h.clone(), params: Params::default(), upload: None },
                _ => Routed::NotFound,
            };
        }
        if allow.contains(&Method::Get) {
            allow.push(Method::Head);
        }
        let order = |m: &Method| match m {
            Method::Get => 0,
            Method::Head => 1,
            Method::Post => 2,
            Method::Put => 3,
            Method::Delete => 4,
            Method::Options => 5,
            Method::Propfind => 6,
            Method::Proppatch => 7,
            Method::Report => 8,
            Method::Mkcol => 9,
            Method::Mkcalendar => 10,
            Method::Copy => 11,
            Method::Move => 12,
        };
        allow.sort_by_key(order);
        Routed::MethodNotAllowed { allow }
    }
}

/// `/a/b` to `["a", "b"]`, `/` to `[]`; `None` for anything else (no leading slash, an empty segment).
fn split(path: &str) -> Option<Vec<&str>> {
    let rest = path.strip_prefix('/')?;
    if rest.is_empty() {
        return Some(Vec::new());
    }
    let segs: Vec<&str> = rest.split('/').collect();
    if segs.iter().any(|s| s.is_empty()) {
        return None;
    }
    Some(segs)
}

/// The decoded form of one path segment, or `None` when it is not acceptable: bad or incomplete escape, not
/// UTF-8, a control character, a slash or backslash (encoded or not), or a dot segment.
fn decode_segment(raw: &str) -> Option<String> {
    let mut out: Vec<u8> = Vec::with_capacity(raw.len());
    let mut it = raw.bytes();
    while let Some(b) = it.next() {
        if b == b'%' {
            let hi = hex(it.next()?)?;
            let lo = hex(it.next()?)?;
            out.push(hi << 4 | lo);
        } else if b > 0x20 && b < 0x7f {
            out.push(b);
        } else {
            return None;
        }
    }
    let s = String::from_utf8(out).ok()?;
    if s == "." || s == ".." || s.chars().any(|c| c.is_control() || c == '/' || c == '\\') {
        return None;
    }
    Some(s)
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Every segment of `path` as `(as sent, decoded)`, or `None` when the path is not acceptable.
pub(crate) fn check_path(path: &str) -> Option<Vec<(String, String)>> {
    split(path)?.into_iter().map(|s| decode_segment(s).map(|d| (s.to_owned(), d))).collect()
}

#[cfg(test)]
mod upload_tests {
    use super::*;

    #[test]
    fn one_address_cannot_take_every_place() {
        let up = Arc::new(Upload { max_bytes: 1, permits: Arc::new(tokio::sync::Semaphore::new(4)), per_ip: 2, held: Default::default() });
        let a: std::net::IpAddr = "192.0.2.1".parse().unwrap();
        let b: std::net::IpAddr = "192.0.2.2".parse().unwrap();
        let (p1, _p2) = (up.take(a).unwrap(), up.take(a).unwrap());
        assert!(up.take(a).is_none(), "a third place for the same address");
        let (_q1, _q2) = (up.take(b).unwrap(), up.take(b).unwrap());
        assert!(up.take(b).is_none(), "all four places are taken");
        drop(p1);
        assert!(up.take(a).is_some(), "a place given back is free again");
    }
}
