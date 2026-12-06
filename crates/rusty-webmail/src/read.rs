//! The read path of the webmail (docs/design-webmail.md section 4): the folders of the signed-in account with their counts, a page of the messages of a folder (newest first, by cursor), and one message with its
//! headers, its plain text and the list of its attachments; the original as a download.
//!
//! Every route opens **the mailbox of the account behind the session** (the hub opens it by account id) and asks it for the message: an id is the id inside that mailbox, so a message of another account is
//! not reachable by any spelling of an id. Paging is by cursor, never by page number, and every list has a limit.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use std::sync::Arc;

use rusty_core::{Error, FolderId, MessageId};
use rusty_http::{handler, Method, Request, Response, Router};
use rusty_store::{Mailbox, MessageSummary};
use serde::Serialize;

use crate::api::{error, WebmailApp};
use crate::mail;

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 100;
/// A window of uids read at once while paging backwards, and the most windows one request reads.
const WINDOW: u32 = 500;
const MAX_WINDOWS: usize = 40;

fn json<T: Serialize>(v: &T) -> Response {
    Response::json(200, v).with_header("cache-control", "no-store")
}

/// Backend errors as the fixed codes of the API; the text never leaves the process.
fn fail(e: &Error) -> Response {
    match e {
        Error::NotFound(_) => error(404, "not_found"),
        Error::Invalid(_) => error(400, "invalid"),
        _ => error(503, "busy"),
    }
}

/// The mailbox of the signed-in account, and its address.
async fn mailbox(app: &WebmailApp, req: &Request) -> Result<Mailbox, Response> {
    let session = app.require(req, false).await?;
    app.hub.open_for(session.account_id()).await.map_err(|e| fail(&e))
}

#[derive(Serialize)]
struct FolderJson {
    id: i64,
    name: String,
    role: String,
    parent: Option<i64>,
    messages: u32,
    unseen: u32,
}

#[derive(Serialize)]
struct FoldersJson {
    items: Vec<FolderJson>,
}

async fn folders(app: &WebmailApp, req: Request) -> Response {
    let mb = match mailbox(app, &req).await {
        Ok(m) => m,
        Err(r) => return r,
    };
    let list = match mb.list_folders().await {
        Ok(l) => l,
        Err(e) => return fail(&e),
    };
    let mut items = Vec::with_capacity(list.len());
    for f in list {
        let counts = match mb.folder_counts(f.id).await {
            Ok(c) => c,
            Err(e) => return fail(&e),
        };
        items.push(FolderJson { id: f.id.0, name: f.name, role: f.role, parent: f.parent.map(|p| p.0), messages: counts.messages, unseen: counts.unseen });
    }
    json(&FoldersJson { items })
}

#[derive(Serialize)]
struct FlagsJson {
    seen: bool,
    flagged: bool,
    answered: bool,
    draft: bool,
}

fn flags(f: rusty_core::Flags) -> FlagsJson {
    FlagsJson { seen: f.contains(rusty_core::Flags::SEEN), flagged: f.contains(rusty_core::Flags::FLAGGED), answered: f.contains(rusty_core::Flags::ANSWERED), draft: f.contains(rusty_core::Flags::DRAFT) }
}

#[derive(Serialize)]
struct ItemJson {
    id: i64,
    uid: u32,
    subject: String,
    from: String,
    /// When it arrived, unix seconds.
    date: i64,
    size: i64,
    flags: FlagsJson,
}

#[derive(Serialize)]
struct PageJson {
    items: Vec<ItemJson>,
    /// The `before` of the next page (the uid of the oldest message returned), or `null` at the end.
    next: Option<u32>,
}

fn item(m: MessageSummary) -> ItemJson {
    ItemJson { id: m.id.0, uid: m.uid, subject: mail::decode_words(&m.subject), from: mail::decode_words(&m.from_addr), date: m.internal_date, size: m.size, flags: flags(m.flags) }
}

/// The query string as (name, value) pairs; a name or value that is not plain is not understood.
fn query(req: &Request) -> Vec<(String, String)> {
    req.query.as_deref().unwrap_or_default().split('&').filter(|p| !p.is_empty()).map(|p| p.split_once('=').map_or((p.to_owned(), String::new()), |(k, v)| (k.to_owned(), v.to_owned()))).collect()
}

/// The longest search text.
const MAX_SEARCH: usize = 100;

/// `%XX` and `+` of a query value, as text.
fn percent(v: &str) -> Option<String> {
    let mut out = Vec::with_capacity(v.len());
    let mut it = v.bytes();
    while let Some(b) = it.next() {
        match b {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = [it.next()?, it.next()?];
                out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
            }
            b => out.push(b),
        }
    }
    String::from_utf8(out).ok()
}

#[derive(Serialize)]
struct HitJson {
    #[serde(flatten)]
    item: ItemJson,
    folder: i64,
}

#[derive(Serialize)]
struct HitsJson {
    items: Vec<HitJson>,
    /// The `before` of the next page (the id of the oldest message returned), or `null` at the end.
    next: Option<i64>,
}

/// `GET /api/v1/search?q=<text>&before=<id>`: the messages of every folder whose subject, sender or recipients (names and addresses) hold every word of `q` (the first three), whatever the case and the
/// accents; newest first, [`DEFAULT_LIMIT`] at a time. A message stored before the search existed is found once the IMAP service has read it.
async fn search(app: &WebmailApp, req: Request) -> Response {
    let mb = match mailbox(app, &req).await {
        Ok(m) => m,
        Err(r) => return r,
    };
    let (mut text, mut before) = (None, None);
    for (k, v) in query(&req) {
        match (k.as_str(), v.parse::<i64>()) {
            ("q", _) => match percent(&v).map(|t| t.trim().to_owned()).filter(|t| !t.is_empty() && t.chars().count() <= MAX_SEARCH) {
                Some(t) => text = Some(t),
                None => return error(400, "invalid"),
            },
            ("before", Ok(n)) if n >= 1 => before = Some(n),
            _ => return error(400, "invalid"),
        }
    }
    let Some(text) = text else { return error(400, "invalid") };
    let limit = u32::try_from(DEFAULT_LIMIT).unwrap_or(50);
    let mut hits = match mb.search_headers(&text, None, before, limit + 1).await {
        Ok(h) => h,
        Err(e) => return fail(&e),
    };
    let more = hits.len() > DEFAULT_LIMIT;
    hits.truncate(DEFAULT_LIMIT);
    let next = more.then(|| hits.last().map(|h| h.summary.id.0)).flatten();
    json(&HitsJson { items: hits.into_iter().map(|h| HitJson { folder: h.folder.0, item: item(h.summary) }).collect(), next })
}

/// `GET /api/v1/folders/{f}/messages?before=<uid>&limit=<n>&q=<text>`: the newest messages first; with `q`, those whose subject or sender holds it, whatever the case.
async fn messages(app: &WebmailApp, req: Request) -> Response {
    let mb = match mailbox(app, &req).await {
        Ok(m) => m,
        Err(r) => return r,
    };
    let Some(folder) = req.param("f").and_then(|f| f.parse::<i64>().ok()).filter(|n| *n > 0) else { return error(404, "not_found") };
    let (mut before, mut limit, mut search) = (None, DEFAULT_LIMIT, None);
    for (k, v) in query(&req) {
        if k == "q" {
            match percent(&v).map(|t| t.trim().to_lowercase()).filter(|t| t.chars().count() <= MAX_SEARCH) {
                Some(t) => search = Some(t).filter(|t| !t.is_empty()),
                None => return error(400, "invalid"),
            }
            continue;
        }
        match (k.as_str(), v.parse::<u32>()) {
            ("before", Ok(n)) if n >= 1 => before = Some(n),
            ("limit", Ok(n)) if (1..=MAX_LIMIT as u32).contains(&n) => limit = n as usize,
            _ => return error(400, "invalid"),
        }
    }
    let folders = match mb.list_folders().await {
        Ok(l) => l,
        Err(e) => return fail(&e),
    };
    let Some(info) = folders.iter().find(|f| f.id.0 == folder) else { return error(404, "not_found") };
    let id = FolderId(folder);
    // Backwards from the cursor, a window of uids at a time.
    let mut hi = before.unwrap_or(info.uid_next);
    let mut out: Vec<ItemJson> = Vec::with_capacity(limit);
    let mut more = false;
    for _ in 0..MAX_WINDOWS {
        if hi <= 1 {
            break;
        }
        let lo = hi.saturating_sub(WINDOW + 1);
        let page = match mb.list_folder(id, lo, WINDOW).await {
            Ok(p) => p,
            Err(e) => return fail(&e),
        };
        for m in page.into_iter().rev().filter(|m| m.uid < hi) {
            if out.len() == limit {
                more = true;
                break;
            }
            let found = item(m);
            if search.as_ref().is_none_or(|t| found.subject.to_lowercase().contains(t.as_str()) || found.from.to_lowercase().contains(t.as_str())) {
                out.push(found);
            }
        }
        if more {
            break;
        }
        hi = lo + 1;
    }
    // A page that stopped at its bound of work (a search, a folder with wide gaps) goes on from where it got to.
    let next = if more { out.last().map(|i| i.uid) } else if hi > 1 { Some(hi) } else { None };
    json(&PageJson { items: out, next })
}

#[derive(Serialize)]
struct AttachmentJson {
    name: Option<String>,
    content_type: String,
    size: usize,
}

#[derive(Serialize)]
struct MessageJson {
    id: i64,
    folder: i64,
    date: i64,
    size: i64,
    flags: FlagsJson,
    from: String,
    to: String,
    cc: String,
    /// Only a draft has one.
    bcc: String,
    subject: String,
    message_id: String,
    /// Where an answer goes when it is not the sender, and (of a draft) what it answers.
    reply_to: String,
    in_reply_to: String,
    /// The plain text of the message; empty when it has none.
    text: String,
    text_truncated: bool,
    /// The message has a body only as HTML, which this reader does not show yet: the original can be downloaded.
    html_only: bool,
    /// The message has an HTML part: `/api/v1/messages/{m}/html` serves it for a sandboxed frame.
    has_html: bool,
    attachments: Vec<AttachmentJson>,
}

fn message_id(req: &Request) -> Option<MessageId> {
    req.param("m").and_then(|m| m.parse::<i64>().ok()).filter(|n| *n > 0).map(MessageId)
}

/// `GET /api/v1/messages/{m}`.
async fn message(app: &WebmailApp, req: Request) -> Response {
    let mb = match mailbox(app, &req).await {
        Ok(m) => m,
        Err(r) => return r,
    };
    let Some(id) = message_id(&req) else { return error(404, "not_found") };
    let detail = match mb.get_message(id).await {
        Ok(d) if !d.deleted => d,
        Ok(_) => return error(404, "not_found"),
        Err(e) => return fail(&e),
    };
    let raw = match mb.get_raw(id).await {
        Ok(r) => r,
        Err(e) => return fail(&e),
    };
    let v = mail::view(&raw);
    json(&MessageJson {
        id: id.0,
        folder: detail.folder.0,
        date: detail.summary.internal_date,
        size: detail.summary.size,
        flags: flags(detail.summary.flags),
        from: v.headers.from,
        to: v.headers.to,
        cc: v.headers.cc,
        bcc: v.headers.bcc,
        subject: v.headers.subject,
        message_id: v.headers.message_id,
        reply_to: v.headers.reply_to,
        in_reply_to: v.headers.in_reply_to,
        text: v.text,
        text_truncated: v.text_truncated,
        html_only: v.html_only,
        has_html: v.html.is_some(),
        attachments: v.attachments.into_iter().map(|a| AttachmentJson { name: a.name, content_type: a.content_type, size: a.size }).collect(),
    })
}

/// `GET /api/v1/messages/{m}/raw`: the message as it arrived, always as a download and never as a page of this origin.
async fn raw(app: &WebmailApp, req: Request) -> Response {
    let mb = match mailbox(app, &req).await {
        Ok(m) => m,
        Err(r) => return r,
    };
    let Some(id) = message_id(&req) else { return error(404, "not_found") };
    match mb.get_raw(id).await {
        Ok(bytes) => Response::new(200)
            .with_header("content-type", "application/octet-stream")
            .with_header("content-disposition", format!("attachment; filename=\"message-{}.eml\"", id.0))
            .with_header("x-content-type-options", "nosniff")
            .with_header("content-security-policy", "sandbox; default-src 'none'")
            .with_header("cache-control", "no-store")
            .with_body(bytes),
        Err(e) => fail(&e),
    }
}

/// What the browser is told about the HTML of a message, which is hostile content: no script (the sandbox has no `allow-scripts`), nothing loaded from anywhere (so no tracking pixel, no remote
/// style, no font), inline styles and `data:` images only, no form, no base, and it may be framed by this origin alone. Links open in a new window that is not sandboxed and sends no referrer.
const HTML_CSP: &str = "sandbox allow-popups allow-popups-to-escape-sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:; form-action 'none'; base-uri 'none'; frame-ancestors 'self'";

/// `GET /api/v1/messages/{m}/html`: the HTML part, for the sandboxed frame of the reader and for nothing else.
async fn html(app: &WebmailApp, req: Request) -> Response {
    let mb = match mailbox(app, &req).await {
        Ok(m) => m,
        Err(r) => return r,
    };
    let Some(id) = message_id(&req) else { return error(404, "not_found") };
    let raw = match mb.get_raw(id).await {
        Ok(r) => r,
        Err(e) => return fail(&e),
    };
    let view = mail::view(&raw);
    let Some(body) = view.html else { return error(404, "not_found") };
    let body = with_pictures(&raw, body, &view.attachments);
    let page = format!("<!doctype html><meta charset=\"utf-8\"><meta name=\"referrer\" content=\"no-referrer\"><base target=\"_blank\">{body}");
    Response::new(200)
        .with_header("content-type", "text/html; charset=utf-8")
        .with_header("content-security-policy", HTML_CSP)
        .with_header("x-content-type-options", "nosniff")
        .with_header("referrer-policy", "no-referrer")
        .with_header("cache-control", "no-store")
        .with_body(page.into_bytes())
}

/// A file name for `Content-Disposition`: a plain ASCII fallback and the real name percent-encoded (RFC 6266), never a character that could end the header value.
fn disposition(name: &str, fallback: &str) -> String {
    let plain: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') { c } else { '_' }).take(100).collect();
    let plain = if plain.trim_matches(|c| c == '.' || c == ' ' || c == '_').is_empty() { fallback.to_owned() } else { plain };
    let mut encoded = String::new();
    for b in name.bytes().take(300) {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_') {
            encoded.push(char::from(b));
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    format!("attachment; filename=\"{plain}\"; filename*=UTF-8''{encoded}")
}

/// `GET /api/v1/messages/{m}/attachments/{n}`: one attachment, always as a download of unknown type (what the sender says it is decides nothing), never a page of this origin.
async fn attachment(app: &WebmailApp, req: Request) -> Response {
    let mb = match mailbox(app, &req).await {
        Ok(m) => m,
        Err(r) => return r,
    };
    let Some(id) = message_id(&req) else { return error(404, "not_found") };
    let Some(n) = req.param("n").and_then(|n| n.parse::<usize>().ok()) else { return error(404, "not_found") };
    let raw = match mb.get_raw(id).await {
        Ok(r) => r,
        Err(e) => return fail(&e),
    };
    let Some((a, bytes)) = mail::attachment(&raw, n) else { return error(404, "not_found") };
    Response::new(200)
        .with_header("content-type", "application/octet-stream")
        .with_header("content-disposition", disposition(a.name.as_deref().unwrap_or(""), &format!("attachment-{n}")))
        .with_header("x-content-type-options", "nosniff")
        .with_header("content-security-policy", "sandbox; default-src 'none'")
        .with_header("cache-control", "no-store")
        .with_body(bytes)
}

pub fn routes(app: Arc<WebmailApp>, router: Router) -> Router {
    macro_rules! route {
        ($router:expr, $path:expr, $f:ident) => {{
            let a = app.clone();
            $router.route(Method::Get, $path, handler(move |r: Request| {
                let a = a.clone();
                async move { $f(&a, r).await }
            }))
        }};
    }
    let router = route!(router, "/api/v1/folders", folders);
    let router = route!(router, "/api/v1/search", search);
    let router = route!(router, "/api/v1/folders/{f}/messages", messages);
    let router = route!(router, "/api/v1/messages/{m}", message);
    let router = route!(router, "/api/v1/messages/{m}/raw", raw);
    let router = route!(router, "/api/v1/messages/{m}/html", html);
    route!(router, "/api/v1/messages/{m}/attachments/{n}", attachment)
}

/// The most bytes of pictures put into the HTML of one message.
const MAX_INLINE_BYTES: usize = 5 * 1024 * 1024;

/// The HTML with the pictures of the message itself in it (`cid:` made `data:`, which the frame's policy allows), each marked with its place among the attachments. Only the usual picture types; nothing
/// is ever fetched.
fn with_pictures(raw: &[u8], mut html: String, attachments: &[mail::Attachment]) -> String {
    let mut left = MAX_INLINE_BYTES;
    for (n, a) in attachments.iter().enumerate() {
        let Some(id) = a.content_id.as_deref() else { continue };
        let named = format!("src=\"cid:{id}\"");
        if !matches!(a.content_type.as_str(), "image/png" | "image/jpeg" | "image/gif" | "image/webp") || !html.contains(&named) {
            continue;
        }
        let Some((_, bytes)) = mail::attachment(raw, n) else { continue };
        // Every place that names the picture gets a copy of it, so every one is paid for.
        let cost = bytes.len().saturating_mul(html.matches(&named).count());
        if cost > left {
            continue;
        }
        left -= cost;
        html = html.replace(&named, &format!("data-part=\"{n}\" src=\"data:{};base64,{}\"", a.content_type, STANDARD.encode(bytes)));
    }
    html
}

#[cfg(test)]
mod picture_tests {
    use super::*;

    #[test]
    fn only_a_picture_of_the_message_named_by_its_html_is_put_in() {
        let raw = b"Content-Type: multipart/related; boundary=b\r\n\r\n--b\r\nContent-Type: text/html\r\n\r\n<img src=\"cid:x\"><img src=\"cid:y\">\r\n--b\r\nContent-Type: image/png\r\nContent-ID: <x>\r\nContent-Transfer-Encoding: base64\r\n\r\nQUJD\r\n--b\r\nContent-Type: image/svg+xml\r\nContent-ID: <y>\r\n\r\n<svg/>\r\n--b--\r\n";
        let v = mail::view(raw);
        let out = with_pictures(raw, v.html.clone().unwrap(), &v.attachments);
        assert!(out.contains("data-part=\"0\" src=\"data:image/png;base64,QUJD\""), "{out}");
        assert!(out.contains("src=\"cid:y\""), "a drawing that can carry script stays out: {out}");
    }

    #[test]
    fn a_picture_named_over_and_over_is_paid_for_every_time() {
        let raw = b"Content-Type: multipart/related; boundary=b

--b
Content-Type: text/html

h
--b
Content-Type: image/png
Content-ID: <x>
Content-Transfer-Encoding: base64

QUJD
--b--
";
        let v = mail::view(raw);
        let html = "<img src=\"cid:x\">".repeat(MAX_INLINE_BYTES / 3 + 1);
        assert_eq!(with_pictures(raw, html.clone(), &v.attachments), html);
    }
}
