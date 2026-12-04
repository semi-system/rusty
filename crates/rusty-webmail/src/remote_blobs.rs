//! A domain's own blob store as the webmail reaches it: through the internal blob API of the IMAP service (`[blob_api] address`), which holds the key the webmail does not have. Only reading and writing a
//! body; listing, deleting and upkeep belong to the services that own the store.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;
use rusty_core::{BlobHash, Error, Result};
use rusty_store::repo::{BlobStoreRow, StoreId};
use rusty_store::{BlobEntry, BlobStore, GcLock, HealReport, StoreOpener};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// The longest one request may take.
const PATIENCE: Duration = Duration::from_secs(60);
const MAX_HEAD: usize = 16 * 1024;

#[derive(Clone)]
pub struct RemoteStores {
    address: String,
    token: Arc<str>,
    /// The largest body accepted back.
    max_bytes: usize,
}

impl RemoteStores {
    pub fn new(address: &str, token_file: &Path, max_bytes: usize) -> Result<RemoteStores> {
        let bytes = rusty_svc::SecretSource::read(&rusty_svc::FileSecretSource::new(), token_file)?;
        let token = String::from_utf8(bytes).map_err(|_| Error::Invalid("blob_api.token_file is not text".into()))?;
        let token = token.trim();
        if !(32..=200).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(Error::Invalid("blob_api.token_file must hold 32 to 200 letters and digits".into()));
        }
        Ok(RemoteStores { address: address.to_owned(), token: token.into(), max_bytes })
    }

    /// One request over a connection of its own: the status and the body.
    async fn call(&self, method: &str, path: &str, body: &[u8]) -> Result<(u16, Bytes)> {
        let unreachable = || Error::storage("the blob API cannot be reached");
        let exchange = async {
            let mut tcp = TcpStream::connect(&self.address).await.map_err(|_| unreachable())?;
            let head = format!("{method} {path} HTTP/1.1\r\nhost: blob\r\nauthorization: Bearer {}\r\ncontent-type: application/octet-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", self.token, body.len());
            tcp.write_all(head.as_bytes()).await.map_err(|_| unreachable())?;
            // The server may answer (a refusal) before it has taken the whole body: what it says is read either way.
            let _ = tcp.write_all(body).await;
            let mut out = Vec::new();
            let limit = (self.max_bytes + MAX_HEAD) as u64;
            tcp.take(limit + 1).read_to_end(&mut out).await.map_err(|_| unreachable())?;
            if out.len() as u64 > limit {
                return Err(Error::storage("the blob API answered with too much"));
            }
            let end = out.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(unreachable)?;
            let head = std::str::from_utf8(&out[..end]).map_err(|_| unreachable())?;
            let status = head.split_whitespace().nth(1).and_then(|s| s.parse::<u16>().ok()).ok_or_else(unreachable)?;
            let length = head.lines().find_map(|l| l.split_once(':').filter(|(n, _)| n.eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.trim().parse::<usize>().ok()));
            let body = Bytes::from(out).slice(end + 4..);
            // A connection that broke half way is not a whole body.
            if length.is_some_and(|n| n != body.len()) {
                return Err(unreachable());
            }
            Ok((status, body))
        };
        tokio::time::timeout(PATIENCE, exchange).await.map_err(|_| unreachable())?
    }
}

struct RemoteStore {
    stores: RemoteStores,
    id: StoreId,
}

fn refused(status: u16) -> Error {
    match status {
        404 => Error::NotFound("blob".into()),
        413 => Error::Quota("blob".into()),
        _ => Error::storage("the blob API refused"),
    }
}

fn not_here() -> Error {
    Error::storage("the webmail only reads and writes the bodies of a domain's store")
}

#[async_trait]
impl BlobStore for RemoteStore {
    async fn put(&self, bytes: Bytes) -> Result<BlobHash> {
        let (status, body) = self.stores.call("POST", &format!("/blob/{}", self.id.0), &bytes).await?;
        if status != 200 {
            return Err(refused(status));
        }
        BlobHash::parse(std::str::from_utf8(&body).map_err(|_| refused(502))?)
    }

    async fn get(&self, h: &BlobHash) -> Result<Bytes> {
        let (status, body) = self.stores.call("GET", &format!("/blob/{}/{}", self.id.0, h.as_str()), &[]).await?;
        if status != 200 {
            return Err(refused(status));
        }
        Ok(body)
    }

    async fn list_shard(&self, _shard: u8) -> Result<Vec<BlobEntry>> {
        Err(not_here())
    }
    async fn delete_if_older(&self, _h: &BlobHash, _cutoff: SystemTime) -> Result<bool> {
        Err(not_here())
    }
    async fn sweep_temp_before(&self, _cutoff: SystemTime) -> Result<u64> {
        Err(not_here())
    }
    async fn heal_quarantine(&self, _cutoff: SystemTime) -> Result<HealReport> {
        Err(not_here())
    }
    async fn try_lock_gc(&self) -> Result<GcLock> {
        Err(not_here())
    }
}

#[async_trait]
impl StoreOpener for RemoteStores {
    async fn open(&self, row: &BlobStoreRow) -> Result<Arc<dyn BlobStore>> {
        Ok(Arc::new(RemoteStore { stores: self.clone(), id: row.id }))
    }
}
