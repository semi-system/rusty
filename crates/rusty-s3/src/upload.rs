//! A stream written to one object: [`StreamUpload`] takes the bytes as they come (the mbox of an account is read message by message and may be gigabytes), keeps at most one part in memory,
//! sends a part when it is full and puts them together at the end. A stream that never fills a part is one plain put. The size and the SHA-256 of what was written are returned, for the
//! manifest of a backup to say.

use bytes::Bytes;
use sha2::{Digest, Sha256};

use crate::client::S3Client;
use crate::error::S3Fail;

/// The size of a part: S3 takes at least 5 MiB for every part but the last.
pub const PART_SIZE: usize = 8 * 1024 * 1024;
/// The most parts of one upload S3 takes.
const MAX_PARTS: u32 = 10_000;

pub struct StreamUpload<'a> {
    client: &'a S3Client,
    key: String,
    part_size: usize,
    buf: Vec<u8>,
    upload: Option<String>,
    parts: Vec<(u32, String)>,
    total: u64,
    sha: Sha256,
}

impl<'a> StreamUpload<'a> {
    pub fn new(client: &'a S3Client, key: &str) -> StreamUpload<'a> {
        StreamUpload::with_part_size(client, key, PART_SIZE)
    }

    /// A part size of its own (tests; a server that takes small parts).
    pub fn with_part_size(client: &'a S3Client, key: &str, part_size: usize) -> StreamUpload<'a> {
        StreamUpload { client, key: key.to_owned(), part_size: part_size.max(1), buf: Vec::new(), upload: None, parts: Vec::new(), total: 0, sha: Sha256::new() }
    }

    /// Append bytes. A full part is sent; a failure gives the upload up (what was sent is removed) and is returned.
    pub async fn write(&mut self, data: &[u8]) -> Result<(), S3Fail> {
        self.sha.update(data);
        self.total += data.len() as u64;
        self.buf.extend_from_slice(data);
        while self.buf.len() >= self.part_size {
            let rest = self.buf.split_off(self.part_size);
            let part = std::mem::replace(&mut self.buf, rest);
            if let Err(e) = self.send(part).await {
                self.abort().await;
                return Err(e);
            }
        }
        Ok(())
    }

    async fn send(&mut self, part: Vec<u8>) -> Result<(), S3Fail> {
        let number = u32::try_from(self.parts.len() + 1).unwrap_or(u32::MAX);
        if number > MAX_PARTS {
            return Err(S3Fail::TooLarge);
        }
        let id = match &self.upload {
            Some(id) => id.clone(),
            None => {
                let id = self.client.begin_multipart(&self.key).await?;
                self.upload = Some(id.clone());
                id
            }
        };
        let tag = self.client.part(&self.key, &id, number, Bytes::from(part)).await?;
        self.parts.push((number, tag));
        Ok(())
    }

    /// End the object: the bytes written, and their SHA-256 in hex.
    pub async fn finish(mut self) -> Result<(u64, String), S3Fail> {
        let tail = std::mem::take(&mut self.buf);
        let result = if self.upload.is_none() {
            self.client.put(&self.key, Bytes::from(tail)).await
        } else {
            let sent = if tail.is_empty() { Ok(()) } else { self.send(tail).await };
            match (sent, self.upload.clone()) {
                (Ok(()), Some(id)) => self.client.complete(&self.key, &id, &self.parts).await,
                (Err(e), _) => Err(e),
                (Ok(()), None) => Err(S3Fail::Protocol),
            }
        };
        match result {
            Ok(()) => {
                let sha = self.sha.clone().finalize();
                Ok((self.total, sha.iter().map(|b| format!("{b:02x}")).collect()))
            }
            Err(e) => {
                self.abort().await;
                Err(e)
            }
        }
    }

    /// Give the upload up: the parts already sent are removed. Never fails (a part left behind is removed by the bucket's own lifecycle rule for incomplete uploads).
    pub async fn abort(&mut self) {
        if let Some(id) = self.upload.take() {
            let _ = self.client.abort_multipart(&self.key, &id).await;
        }
    }
}
