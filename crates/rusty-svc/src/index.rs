//! The reading of the messages that were stored before the search in the headers existed (docs/design-search.md): their subject, sender and recipients are read from the message and kept in `search_text`.
//! It runs where the mailboxes are (the IMAP service), a batch at a time, and rests when nothing is left to read. A message whose body is gone gets an empty text, so that it is not asked for again.

use std::time::Duration;

use async_trait::async_trait;
use rusty_core::Result;
use tokio_util::sync::CancellationToken;

use crate::context::Context;
use crate::service::Service;

/// Messages read in one batch.
const BATCH: i64 = 200;

pub struct IndexService {
    poll: Duration,
}

impl IndexService {
    pub fn new() -> IndexService {
        IndexService { poll: Duration::from_secs(60) }
    }

    pub fn with_poll(mut self, poll: Duration) -> IndexService {
        self.poll = poll;
        self
    }

    /// Read one batch; how many messages it held (0: nothing is left).
    pub async fn run_once(ctx: &Context) -> Result<usize> {
        let batch = ctx.mail.unindexed(BATCH).await?;
        for (account, _mailbox, id) in &batch {
            let mb = ctx.hub.open_for(*account).await?;
            // A store that is down is tried again later: the message stays unread.
            if let Err(e) = mb.index_for_search(*id).await {
                tracing::warn!(error = %e, "a message could not be read for the search");
            }
        }
        Ok(batch.len())
    }
}

impl Default for IndexService {
    fn default() -> IndexService {
        IndexService::new()
    }
}

#[async_trait]
impl Service for IndexService {
    fn name(&self) -> &'static str {
        "search-index"
    }

    async fn run(self: Box<Self>, ctx: Context, shutdown: CancellationToken) -> Result<()> {
        loop {
            match IndexService::run_once(&ctx).await {
                // More may be waiting: the next batch at once.
                Ok(n) if n as i64 == BATCH => continue,
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "the search index could not be filled"),
            }
            tokio::select! {
                () = shutdown.cancelled() => return Ok(()),
                () = tokio::time::sleep(self.poll) => {}
            }
        }
    }
}
