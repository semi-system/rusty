//! The sender of the webmail (docs/design-webmail.md, sending). The webmail service queues what a person composes (a blob and a row of the outbox); this service, which already is the submission service,
//! takes the row and sends the message through the very same steps as an authenticated SMTP submission, then keeps a copy in the Sent folder. The service parses nothing of the message but the headers the
//! submission path checks, and it answers the person with a fixed word, never a text from a server.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use rusty_core::{BlobHash, Flags, Result};
use rusty_directory::Resolved;
use rusty_svc::{Context, Service};
use tokio_util::sync::CancellationToken;

use crate::inbound::{system_folder, InboundHandler, SubmitRefusal};
use crate::message::rfc5322_date;
use crate::session::Identity;

/// A message still `sending` this long after it was asked for was left by a sender that stopped.
const STUCK_AFTER_SECS: i64 = 900;

pub struct WebmailSendService {
    handler: Arc<InboundHandler>,
    poll: Duration,
}

impl WebmailSendService {
    pub fn new(handler: Arc<InboundHandler>) -> WebmailSendService {
        WebmailSendService { handler, poll: Duration::from_secs(2) }
    }

    pub fn with_poll(mut self, poll: Duration) -> WebmailSendService {
        self.poll = poll;
        self
    }

    /// Send the oldest queued message, if any; whether there was one.
    pub async fn run_once(handler: &InboundHandler, ctx: &Context) -> Result<bool> {
        let Some(item) = ctx.outbox.claim().await? else { return Ok(false) };
        let outcome = Self::send(handler, ctx, &item).await;
        match outcome {
            Ok(()) => ctx.outbox.finish(item.id, "sent", None).await?,
            // A passing failure is tried again (the submission steps deliver each copy once however often they run).
            Err(word) if word == SubmitRefusal::Busy.word() && ctx.outbox.retry(item.id).await? => {}
            Err(word) => {
                Self::give_back(ctx, &item).await;
                ctx.outbox.finish(item.id, "failed", Some(word)).await?;
            }
        }
        Ok(true)
    }

    /// A message that will not be sent goes back to the person: into Drafts, with a word about it in the Inbox. The outbox blob is not kept for ever.
    async fn give_back(ctx: &Context, item: &rusty_store::OutboxItem) {
        let back = async {
            let bytes: Bytes = ctx.blobs.get(&BlobHash::parse(&item.blob_hash)?).await?;
            let mb = ctx.hub.open_for(item.account).await?;
            mb.append(system_folder("drafts"), bytes, Flags::DRAFT | Flags::SEEN).await?;
            let limits = rusty_store::MailboxLimits { quota_bytes: None, ..mb.limits() };
            mb.with_limits(limits).append(system_folder("inbox"), Bytes::from(not_sent_notice(item)), Flags::default()).await?;
            Ok::<_, rusty_core::Error>(())
        };
        if let Err(e) = back.await {
            tracing::warn!(error = %e, "a message that was not sent could not be put back into Drafts");
        }
    }

    async fn send(handler: &InboundHandler, ctx: &Context, item: &rusty_store::OutboxItem) -> std::result::Result<(), &'static str> {
        // The address it is sent from must be the account's own, whatever the row says.
        match ctx.directory.resolve(&item.sender).await {
            Ok(Resolved::Account(id)) if id == item.account => {}
            Ok(_) | Err(rusty_core::Error::NotFound(_) | rusty_core::Error::Invalid(_)) => return Err(SubmitRefusal::NotYours.word()),
            Err(_) => return Err(SubmitRefusal::Busy.word()),
        }
        // A message may wait in the outbox for months: an account closed in the meantime sends nothing.
        match ctx.directory.account_status(item.account).await {
            Ok(Some(rusty_directory::AccountStatus::Active)) => {}
            Ok(_) => return Err(SubmitRefusal::NotYours.word()),
            Err(_) => return Err(SubmitRefusal::Busy.word()),
        }
        let hash = BlobHash::parse(&item.blob_hash).map_err(|_| "failed")?;
        let bytes: Bytes = ctx.blobs.get(&hash).await.map_err(|_| "failed")?;
        let identity = Identity { account: item.account, address: item.sender.clone() };
        handler.submit_for(identity, &item.recipients, bytes.to_vec()).await.map_err(SubmitRefusal::word)?;
        // The copy for the Sent folder: a failure here must not make a sent message look unsent.
        match ctx.hub.open_for(item.account).await {
            Ok(mb) => {
                if let Err(e) = mb.append(system_folder("sent"), bytes, Flags::SEEN).await {
                    tracing::warn!(error = %e, "the copy of a sent message could not be kept");
                    // For the Errors page of the admin web.
                    let domain = match item.sender.rsplit_once('@') {
                        Some((_, d)) => ctx.directory.find_domain(d).await.ok().flatten().map(|d| d.id),
                        None => None,
                    };
                    if let Err(e) = ctx.queue.note_system_event(domain, "sent-copy", &format!("{}: {e}", item.sender)).await {
                        tracing::warn!(error = %e, "the failure could not be noted");
                    }
                    // The person is told, by a short message in their Inbox: it is small enough to be stored where a large one was refused.
                    if let Err(e) = mb.append(system_folder("inbox"), Bytes::from(no_copy_notice(item)), Flags::default()).await {
                        tracing::warn!(error = %e, "nor could the person be told that no copy was kept");
                    }
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "the mailbox of a sent message could not be opened");
                if let Err(e) = ctx.queue.note_system_event(None, "sent-copy", &format!("{}: {e}", item.sender)).await {
                    tracing::warn!(error = %e, "the failure could not be noted");
                }
            }
        }
        Ok(())
    }
}

/// A message from the server to the person about one of theirs. What they wrote (subject, recipients) is in the body only, without control characters.
fn notice(item: &rusty_store::OutboxItem, kind: &str, title: &str, body: &str) -> String {
    let clean = |s: &str| s.chars().filter(|c| !c.is_control()).collect::<String>();
    let domain = item.sender.rsplit_once('@').map_or("localhost", |(_, d)| d);
    format!(
        "From: Mail system <postmaster@{domain}>\r\nTo: {to}\r\nSubject: {title}\r\nDate: {date}\r\nMessage-ID: <{kind}-{id}@{domain}>\r\nAuto-Submitted: auto-generated\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{body}\r\n\r\nSubject: {subject}\r\nTo: {recipients}\r\n",
        to = clean(&item.sender),
        date = rfc5322_date(item.created_at),
        id = item.id,
        subject = clean(&item.subject),
        recipients = clean(&item.recipients.join(", ")),
    )
}

fn no_copy_notice(item: &rusty_store::OutboxItem) -> String {
    notice(item, "no-copy", "Sent, but no copy was kept in Sent", "Your message was accepted for sending, but its copy could not be stored, so you will not find it in the Sent folder.\r\nDo not send it again for that reason. Please tell your administrator: the mail storage refused the copy.")
}

fn not_sent_notice(item: &rusty_store::OutboxItem) -> String {
    notice(item, "not-sent", "Your message was not sent", "This message could not be sent. It is in your Drafts folder.\r\nCheck the recipients (Bcc must be entered again) and send it again, or tell your administrator.")
}

#[async_trait]
impl Service for WebmailSendService {
    fn name(&self) -> &'static str {
        "webmail-send"
    }

    async fn run(self: Box<Self>, ctx: Context, shutdown: CancellationToken) -> Result<()> {
        let mut last_sweep = tokio::time::Instant::now();
        loop {
            if shutdown.is_cancelled() {
                return Ok(());
            }
            match WebmailSendService::run_once(&self.handler, &ctx).await {
                Ok(true) => continue,
                Ok(false) => {}
                Err(e) => tracing::warn!(error = %e, "a message of the webmail outbox could not be sent"),
            }
            if last_sweep.elapsed() > Duration::from_secs(300) {
                last_sweep = tokio::time::Instant::now();
                if let Err(e) = ctx.outbox.fail_stuck(STUCK_AFTER_SECS).await {
                    tracing::warn!(error = %e, "stuck messages of the outbox could not be swept");
                }
            }
            tokio::select! {
                () = shutdown.cancelled() => return Ok(()),
                () = tokio::time::sleep(self.poll) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notice_of_a_missing_copy_names_the_message_and_cannot_be_made_to_add_headers() {
        let item = rusty_store::OutboxItem {
            id: 7,
            account: rusty_core::AccountId(1),
            sender: "alice@example.net".into(),
            blob_hash: String::new(),
            size: 1,
            recipients: vec!["bob@example.net".into()],
            subject: "báo cáo\r\nBcc: eve@example.net".into(),
            state: "sending".into(),
            error: None,
            created_at: 0,
            finished_at: None,
            send_after: None,
        };
        let notice = no_copy_notice(&item);
        let (head, body) = notice.split_once("\r\n\r\n").unwrap();
        assert!(head.contains("From: Mail system <postmaster@example.net>") && head.contains("To: alice@example.net") && !head.contains("eve@"), "{head}");
        assert!(body.contains("Subject: báo cáoBcc: eve@example.net\r\n") && body.contains("To: bob@example.net"), "{body}");
    }
}
