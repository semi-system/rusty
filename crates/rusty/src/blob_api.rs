//! The internal blob API (`[blob_api] listen`): the webmail reads and writes the bodies in a domain's own blob store through the IMAP service, which holds the unsealing key; the webmail holds none.
//! `GET /blob/{store}/{hash}` and `POST /blob/{store}` (the body is the blob; the answer its hash). A request without the token is `401`. The platform store is not served (the webmail has it), and nothing is
//! listed or deleted.

use std::sync::Arc;

use rusty_core::{BlobHash, Error, Result};
use rusty_http::{handler, Method, Request, Response, Router};
use rusty_store::repo::{StoreId, PLATFORM_STORE};
use rusty_store::{BlobRouter, QueueRepo};

/// The token of `file`: 32 to 200 letters and digits.
pub(crate) fn token(file: &std::path::Path) -> Result<String> {
    let bytes = rusty_svc::SecretSource::read(&rusty_svc::FileSecretSource::new(), file)?;
    let text = String::from_utf8(bytes).map_err(|_| Error::Invalid("blob_api.token_file is not text".into()))?;
    let text = text.trim().to_owned();
    if !(32..=200).contains(&text.len()) || !text.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(Error::Invalid("blob_api.token_file must hold 32 to 200 letters and digits".into()));
    }
    Ok(text)
}

/// Whether the request carries `Bearer <token>`; every byte is compared whatever differs.
fn authorised(req: &Request, token: &str) -> bool {
    let given = req.headers.get("authorization").and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
    given.len() == token.len() && given.bytes().zip(token.bytes()).fold(0u8, |d, (a, b)| d | (a ^ b)) == 0
}

fn failed(e: &Error) -> Response {
    match e {
        Error::NotFound(_) => Response::error(404, "not_found"),
        Error::Quota(_) => Response::error(413, "too_large"),
        _ => {
            tracing::warn!(service = "blob-api", error = %e, "the store of a domain failed");
            Response::error(503, "busy")
        }
    }
}

fn store_of(req: &Request) -> Option<StoreId> {
    req.param("store").and_then(|s| s.parse::<i64>().ok()).map(StoreId).filter(|s| s.0 > 0 && *s != PLATFORM_STORE)
}

struct Api {
    stores: Arc<dyn BlobRouter>,
    token: String,
    /// Where a failure is noted for the Errors page of the admin web.
    events: Option<Arc<dyn QueueRepo>>,
}

impl Api {
    async fn answer_failure(&self, e: &Error) -> Response {
        if let (Some(events), false) = (&self.events, matches!(e, Error::NotFound(_) | Error::Quota(_))) {
            if let Err(e) = events.note_system_event(None, "blob-api", &e.to_string()).await {
                tracing::warn!(error = %e, "the failure could not be noted");
            }
        }
        failed(e)
    }
}

async fn get(api: &Api, req: Request) -> Response {
    if !authorised(&req, &api.token) {
        return Response::error(401, "unauthorized");
    }
    let (Some(store), Some(hash)) = (store_of(&req), req.param("hash").and_then(|h| BlobHash::parse(h).ok())) else { return Response::error(404, "not_found") };
    let got = match api.stores.store(store).await {
        Ok(s) => s.get(&hash).await,
        Err(e) => Err(e),
    };
    match got {
        Ok(bytes) => Response::new(200).with_header("content-type", "application/octet-stream").with_body(bytes),
        Err(e) => api.answer_failure(&e).await,
    }
}

async fn put(api: &Api, req: Request) -> Response {
    if !authorised(&req, &api.token) {
        return Response::error(401, "unauthorized");
    }
    let Some(store) = store_of(&req) else { return Response::error(404, "not_found") };
    let put = match api.stores.store(store).await {
        Ok(s) => s.put(req.body.clone()).await,
        Err(e) => Err(e),
    };
    match put {
        Ok(hash) => Response::new(200).with_header("content-type", "text/plain").with_body(hash.as_str().as_bytes().to_vec()),
        Err(e) => api.answer_failure(&e).await,
    }
}

/// How many bodies are taken at once.
const PUTS_AT_ONCE: usize = 4;

pub(crate) fn routes(stores: Arc<dyn BlobRouter>, token: String, max_bytes: usize, events: Option<Arc<dyn QueueRepo>>) -> Router {
    let api = Arc::new(Api { stores, token, events });
    let a = api.clone();
    let b = api;
    Router::new()
        .route(
            Method::Get,
            "/blob/{store}/{hash}",
            handler(move |r: Request| {
                let a = a.clone();
                async move { get(&a, r).await }
            }),
        )
        .route_upload(
            Method::Post,
            "/blob/{store}",
            handler(move |r: Request| {
                let b = b.clone();
                async move { put(&b, r).await }
            }),
            max_bytes,
            PUTS_AT_ONCE,
        )
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use async_trait::async_trait;
    use bytes::Bytes;
    use rusty_store::{BlobStore, FsBlobStore, StoreOpener};
    use rusty_svc::{BoundListener, DirectTcp, ListenerSpec};
    use tokio_util::sync::CancellationToken;

    use super::*;

    /// Store 2 is a directory; no other store is there.
    struct Two(Arc<dyn BlobStore>);

    #[async_trait]
    impl BlobRouter for Two {
        async fn store(&self, id: StoreId) -> Result<Arc<dyn BlobStore>> {
            if id == StoreId(2) {
                Ok(self.0.clone())
            } else {
                Err(Error::NotFound("blob store".into()))
            }
        }
    }

    fn token_file(dir: &std::path::Path, name: &str, text: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        path
    }

    fn row(id: i64) -> rusty_store::repo::BlobStoreRow {
        rusty_store::repo::BlobStoreRow { id: StoreId(id), domain: None, kind: "s3".into(), config: "{}".into(), check_status: "ok".into(), checked_at: None, capacity_bytes: None, used_bytes: None, promised_bytes: None, unlimited_accounts: None, capacity_status: "unset".into() }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_webmail_writes_and_reads_a_domains_store_through_the_api_and_only_with_the_token() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("store");
        FsBlobStore::init(&root).await.unwrap();
        let stores: Arc<dyn BlobRouter> = Arc::new(Two(Arc::new(FsBlobStore::open(&root).await.unwrap())));
        let secret = "a1".repeat(24);
        let file = token_file(tmp.path(), "token", &secret);
        let handler = Arc::new(rusty_http::HttpHandler::new(routes(stores, token(&file).unwrap(), 4 << 20, None), rusty_http::HttpConfig::default()));
        let bound = BoundListener::bind(ListenerSpec { name: "blob-api", addr: "127.0.0.1:0".parse().unwrap(), max_connections: 8, max_per_ip: 8 }).await.unwrap();
        let address = bound.local_addr().to_string();
        let stop = CancellationToken::new();
        let events: Arc<dyn rusty_svc::ServiceEvents> = Arc::new(rusty_svc::TracingEvents);
        let serving = tokio::spawn(bound.serve(Arc::new(DirectTcp), handler, events, stop.clone(), std::time::Duration::from_secs(1)));

        let client = rusty_webmail::remote_blobs::RemoteStores::new(&address, &file, 4 << 20).unwrap();
        let store = client.open(&row(2)).await.unwrap();
        // Larger than the limit of an ordinary request.
        let body = Bytes::from(vec![7u8; 1 << 20]);
        let hash = store.put(body.clone()).await.expect("written");
        assert_eq!(store.get(&hash).await.expect("read"), body);
        assert!(matches!(store.get(&BlobHash::of(b"never written")).await, Err(Error::NotFound(_))));
        // A store that is not there, and the platform's own, are not served.
        for other in [1, 3] {
            assert!(client.open(&row(other)).await.unwrap().get(&hash).await.is_err(), "store {other}");
        }
        // Another token reads and writes nothing.
        let wrong = token_file(tmp.path(), "wrong", &"b2".repeat(24));
        let stranger = rusty_webmail::remote_blobs::RemoteStores::new(&address, &wrong, 4 << 20).unwrap().open(&row(2)).await.unwrap();
        assert!(stranger.get(&hash).await.is_err() && stranger.put(Bytes::from_static(b"x")).await.is_err());
        // The upkeep of a store is not reachable from there.
        assert!(store.list_shard(0).await.is_err() && store.delete_if_older(&hash, std::time::SystemTime::now()).await.is_err());
        stop.cancel();
        let _ = serving.await;
    }
}
