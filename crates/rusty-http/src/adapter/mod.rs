//! The only module that names the third-party HTTP library. Everything it takes or returns is Rusty-owned;
//! nothing here is `pub`.

use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Frame, Incoming};
use hyper::header::{HeaderName, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use rusty_svc::{BoxedStream, PeerInfo};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::request::{Headers, Method, Params, Request};
use crate::response::Response;
use crate::server::Core;

/// Serve one connection until it ends, or until `shutdown` is cancelled (then the request in flight finishes,
/// an idle connection closes at once, and nothing new is read).
pub(crate) async fn serve(stream: BoxedStream, peer: PeerInfo, shutdown: CancellationToken, core: Arc<Core>) {
    let limits = core.limits.clone();
    let served = Arc::new(AtomicU32::new(0));
    let svc_core = core.clone();
    let service = service_fn(move |req: hyper::Request<Incoming>| {
        let (core, served) = (svc_core.clone(), served.clone());
        async move { Ok::<_, Infallible>(respond(&core, peer, &served, req).await) }
    });
    let mut builder = http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(limits.head_timeout)
        .max_buf_size(limits.max_head_bytes)
        .max_headers(limits.max_headers)
        .keep_alive(true)
        .half_close(false);
    let conn = builder.serve_connection(TokioIo::new(stream), service);
    tokio::pin!(conn);
    tokio::select! {
        res = conn.as_mut() => {
            if let Err(e) = res {
                tracing::debug!(error = %e, "http connection ended with an error");
            }
        }
        _ = shutdown.cancelled() => {
            conn.as_mut().graceful_shutdown();
            let _ = tokio::time::timeout(limits.request_timeout, conn).await;
        }
    }
}

async fn respond(core: &Core, peer: PeerInfo, served: &AtomicU32, req: hyper::Request<Incoming>) -> hyper::Response<Body> {
    let n = served.fetch_add(1, Ordering::SeqCst).saturating_add(1);
    let (resp, force_close) = build(core, peer, req).await;
    to_hyper(core, resp, force_close || n >= core.limits.max_requests_per_connection)
}

/// The longest a request body may take to arrive.
const UPLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

fn method_of(m: &hyper::Method) -> Option<Method> {
    match m.as_str() {
        "GET" => Some(Method::Get),
        "HEAD" => Some(Method::Head),
        "POST" => Some(Method::Post),
        "PUT" => Some(Method::Put),
        "DELETE" => Some(Method::Delete),
        "OPTIONS" => Some(Method::Options),
        "PROPFIND" => Some(Method::Propfind),
        "PROPPATCH" => Some(Method::Proppatch),
        "REPORT" => Some(Method::Report),
        "MKCOL" => Some(Method::Mkcol),
        "MKCALENDAR" => Some(Method::Mkcalendar),
        "COPY" => Some(Method::Copy),
        "MOVE" => Some(Method::Move),
        _ => None,
    }
}

/// The response for one request, and whether the connection must be closed after it.
async fn build(core: &Core, peer: PeerInfo, req: hyper::Request<Incoming>) -> (Response, bool) {
    let (parts, body) = req.into_parts();
    let Some(method) = method_of(&parts.method) else { return (core.error(405, "method_not_allowed"), true) };
    let path = parts.uri.path();
    let query = parts.uri.query();
    let target_len = path.len().saturating_add(query.map_or(0, |q| q.len().saturating_add(1)));
    if path.len() > core.limits.max_path_bytes || target_len > core.limits.max_target_bytes {
        return (core.error(414, "invalid"), true);
    }
    // Routing happens before the body is read: a refused request costs nothing.
    let route_path = match path.strip_suffix('/') {
        Some(rest) if core.limits.allow_trailing_slash && !rest.is_empty() && !rest.ends_with('/') => rest,
        _ => path,
    };
    let (handler, params, upload) = match core.refusal(core.find(method, route_path)) {
        Ok(x) => x,
        Err(resp) => return (resp, true),
    };
    let mut headers = Headers::default();
    for (name, value) in &parts.headers {
        if let Ok(v) = value.to_str() {
            headers.push(name.as_str().to_owned(), v.to_owned());
        }
    }
    let declared = headers.get("content-length").and_then(|v| v.parse::<u64>().ok());
    // A route for uploads: its own limit, a bounded number at once (held until the handler has answered), and a time limit on receiving, so that a slow sender does not keep a place.
    let large = upload.filter(|_| declared.is_none_or(|n| n > core.limits.max_body_bytes as u64));
    let (max, _place) = match &large {
        Some(u) => match u.permits.clone().try_acquire_owned() {
            Ok(p) => (u.max_bytes, Some(p)),
            Err(_) => return (core.error(503, "busy"), true),
        },
        None => (core.limits.max_body_bytes, None),
    };
    if declared.is_some_and(|n| n > max as u64) {
        return (core.error(413, "too_large"), true);
    }
    let body = match tokio::time::timeout(UPLOAD_TIMEOUT, Limited::new(body, max).collect()).await {
        Ok(Ok(c)) => c.to_bytes(),
        Ok(Err(_)) => return (core.error(413, "too_large"), true),
        Err(_) => return (core.error(408, "too_slow"), true),
    };
    let request = Request { method, path: path.to_owned(), query: query.map(str::to_owned), headers, body, peer, params: Params(params.0) };
    (core.run(handler, request).await, false)
}

/// What the connection sends: a whole body, or the chunks of a stream.
type Body = BoxBody<Bytes, Infallible>;

/// The body of a streamed response: what arrives on the channel, until the sender is dropped.
struct ChannelBody(mpsc::Receiver<Bytes>);

impl hyper::body::Body for ChannelBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        self.0.poll_recv(cx).map(|chunk| chunk.map(|b| Ok(Frame::data(b))))
    }
}

fn to_hyper(core: &Core, resp: Response, close: bool) -> hyper::Response<Body> {
    match try_to_hyper(&resp, close) {
        Some(r) => r,
        None => {
            // A handler produced something that is not valid HTTP (a bad header, an impossible status): the
            // client gets a plain 500, never a half-built response.
            tracing::error!("a handler returned an invalid response");
            let fallback = core.error(500, "internal");
            try_to_hyper(&fallback, true).unwrap_or_else(|| hyper::Response::new(Full::new(Bytes::new()).boxed()))
        }
    }
}

fn try_to_hyper(resp: &Response, close: bool) -> Option<hyper::Response<Body>> {
    let mut b = hyper::Response::builder().status(hyper::StatusCode::from_u16(resp.status).ok()?);
    for (name, value) in &resp.headers {
        b = b.header(HeaderName::from_bytes(name.as_bytes()).ok()?, HeaderValue::from_str(value).ok()?);
    }
    // A stream ends its connection when it ends.
    let stream = resp.stream.as_ref().and_then(|s| s.take());
    if close || stream.is_some() {
        b = b.header(hyper::header::CONNECTION, "close");
    }
    match stream {
        Some(rx) => b.body(ChannelBody(rx).boxed()).ok(),
        None => b.body(Full::new(resp.body.clone()).boxed()).ok(),
    }
}
