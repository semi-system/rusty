//! What the `acme` service decides (docs/design-tenant-hosts.md, section 5), as pure functions of a host's state and the clock, so that every rule has a test and nothing in them waits or calls out.
//!
//! * A host is **pending** (saved, the DNS does not point here yet), **dns_ok** (it does, a certificate is being ordered) or **ready** (there is a certificate).
//! * The DNS gate: a name is ordered only when every address it resolves to is one of ours, so the challenge cannot land anywhere else ([`dns_points_here`]).
//! * A certificate is renewed [`RENEW_BEFORE_SECS`] before its end. A failure waits longer each time ([`backoff_secs`]), never so little that the authority's limit of failed validations is reached.
#![forbid(unsafe_code)]

mod adapter;
pub mod hosts_db;
pub mod responder;
pub mod runner;
pub mod service;

pub use adapter::{Account, Challenges, Issued};

use std::net::IpAddr;

/// Renew a certificate this long before it ends (30 days).
pub const RENEW_BEFORE_SECS: i64 = 30 * 86_400;
/// How often a host whose DNS does not point here yet is looked at again (5 minutes).
pub const DNS_RECHECK_SECS: i64 = 300;
/// After a good order the next one waits at least this long, however short-lived the certificate is: one that lives less than [`RENEW_BEFORE_SECS`] would otherwise be ordered again at every pass.
pub const RENEW_MIN_GAP_SECS: i64 = 12 * 3600;
/// The shortest wait after the first failed order (10 minutes) and the longest (a day).
pub const BACKOFF_MIN_SECS: i64 = 600;
pub const BACKOFF_MAX_SECS: i64 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Pending,
    DnsOk,
    Ready,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Pending => "pending",
            State::DnsOk => "dns_ok",
            State::Ready => "ready",
        }
    }

    pub fn parse(s: &str) -> Option<State> {
        match s {
            "pending" => Some(State::Pending),
            "dns_ok" => Some(State::DnsOk),
            "ready" => Some(State::Ready),
            _ => None,
        }
    }
}

/// What the service knows about one host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Work {
    pub host: String,
    pub state: State,
    /// When the certificate it has now ends (unix seconds); none before the first one.
    pub not_after: Option<i64>,
    /// Failed orders in a row since the last good one.
    pub failures: u32,
    /// The last time the service acted on it (a DNS look or an order).
    pub last_attempt: Option<i64>,
}

/// What an attempt found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The name does not resolve to us (yet): not a failure of the order, only a wait.
    DnsNotHere,
    /// The name resolves to us only: the order may go.
    DnsHere,
    /// A certificate was issued, ending at this time.
    Issued { not_after: i64 },
    /// The order failed (the authority refused, or could not be reached).
    OrderFailed,
}

/// A name points here when it resolves, and **every** address it resolves to is one of ours (a name that also points elsewhere could send the challenge there).
pub fn dns_points_here(resolved: &[IpAddr], ours: &[IpAddr]) -> bool {
    !resolved.is_empty() && !ours.is_empty() && resolved.iter().all(|a| ours.contains(a))
}

/// The wait after `failures` failed orders in a row: 10 minutes, doubling each time, a day at most. No failure waits nothing.
pub fn backoff_secs(failures: u32) -> i64 {
    match failures {
        0 => 0,
        n => BACKOFF_MIN_SECS.saturating_mul(1i64 << (n - 1).min(20)).min(BACKOFF_MAX_SECS),
    }
}

/// Whether the service has something to do for this host at `now`.
pub fn is_due(w: &Work, now: i64) -> bool {
    let waited = |secs: i64| w.last_attempt.is_none_or(|t| now >= t.saturating_add(secs));
    match w.state {
        // A host with a certificate is looked at again only when it is time to renew (and after the wait that failures earned).
        State::Ready => w.not_after.is_none_or(|end| end.saturating_sub(now) <= RENEW_BEFORE_SECS) && waited(if w.failures == 0 { RENEW_MIN_GAP_SECS } else { backoff_secs(w.failures) }),
        // Without one: the DNS is looked at every few minutes; once it is right, an order waits only as long as failures earned.
        State::Pending => waited(DNS_RECHECK_SECS),
        State::DnsOk => waited(backoff_secs(w.failures)),
    }
}

/// What the host is after an attempt.
pub fn apply(w: &Work, outcome: &Outcome, now: i64) -> Work {
    let mut n = w.clone();
    n.last_attempt = Some(now);
    match outcome {
        Outcome::DnsNotHere => {
            // A host that has a certificate keeps it (and its state) while its DNS is wrong; one that has none goes back to waiting for the DNS.
            if w.state != State::Ready {
                n.state = State::Pending;
            }
        }
        Outcome::DnsHere => {
            if w.state != State::Ready {
                n.state = State::DnsOk;
            }
        }
        Outcome::Issued { not_after } => {
            n.state = State::Ready;
            n.not_after = Some(*not_after);
            n.failures = 0;
        }
        Outcome::OrderFailed => n.failures = w.failures.saturating_add(1),
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn work(state: State, not_after: Option<i64>, failures: u32, last: Option<i64>) -> Work {
        Work { host: "mail.one.test".into(), state, not_after, failures, last_attempt: last }
    }

    #[test]
    fn a_name_points_here_only_when_every_address_it_resolves_to_is_ours() {
        let ours = [ip("192.0.2.1"), ip("2001:db8::1")];
        assert!(dns_points_here(&[ip("192.0.2.1")], &ours));
        assert!(dns_points_here(&[ip("192.0.2.1"), ip("2001:db8::1")], &ours));
        assert!(!dns_points_here(&[ip("192.0.2.1"), ip("198.51.100.7")], &ours), "one address elsewhere is enough to refuse");
        assert!(!dns_points_here(&[], &ours), "a name that does not resolve does not point here");
        assert!(!dns_points_here(&[ip("192.0.2.1")], &[]), "with no address of ours known nothing is ordered");
    }

    #[test]
    fn a_failure_waits_ten_minutes_then_twice_as_long_up_to_a_day() {
        let waits: Vec<i64> = (0..=9).map(backoff_secs).collect();
        assert_eq!(waits, [0, 600, 1200, 2400, 4800, 9600, 19_200, 38_400, 76_800, 86_400]);
        assert_eq!(backoff_secs(u32::MAX), 86_400, "no overflow");
        // The authority refuses after five failed validations in an hour: five attempts in a row are never closer together than that allows.
        let mut t = 0;
        let mut attempts = vec![0];
        for f in 1..5 {
            t += backoff_secs(f);
            attempts.push(t);
        }
        assert!(attempts.windows(5).all(|w| w[4] - w[0] > 3600), "{attempts:?}");
    }

    #[test]
    fn a_host_is_due_when_its_dns_wait_or_its_renewal_or_its_failure_wait_is_over() {
        let now = 1_000_000;
        // Never looked at: due, whatever its state.
        assert!(is_due(&work(State::Pending, None, 0, None), now));
        assert!(is_due(&work(State::DnsOk, None, 0, None), now));
        // Pending is looked at every five minutes.
        assert!(!is_due(&work(State::Pending, None, 0, Some(now - 299)), now));
        assert!(is_due(&work(State::Pending, None, 0, Some(now - 300)), now));
        // dns_ok orders again after the wait that its failures earned.
        assert!(is_due(&work(State::DnsOk, None, 0, Some(now - 1)), now), "no failure, no wait");
        assert!(!is_due(&work(State::DnsOk, None, 2, Some(now - 1199)), now));
        assert!(is_due(&work(State::DnsOk, None, 2, Some(now - 1200)), now));
        // Ready is left alone until 30 days before its end, then renewed, and a failed renewal waits.
        assert!(!is_due(&work(State::Ready, Some(now + RENEW_BEFORE_SECS + 1), 0, Some(now - 10_000_000)), now));
        assert!(is_due(&work(State::Ready, Some(now + RENEW_BEFORE_SECS), 0, Some(now - RENEW_MIN_GAP_SECS)), now));
        // A certificate shorter than the renewal window is not ordered again at every pass.
        assert!(!is_due(&work(State::Ready, Some(now + 6 * 86_400), 0, Some(now - 60)), now));
        assert!(is_due(&work(State::Ready, Some(now + 6 * 86_400), 0, Some(now - RENEW_MIN_GAP_SECS)), now));
        assert!(!is_due(&work(State::Ready, Some(now + 86_400), 1, Some(now - 599)), now));
        assert!(is_due(&work(State::Ready, Some(now + 86_400), 1, Some(now - 600)), now));
        assert!(is_due(&work(State::Ready, Some(now - 5), 3, Some(now - 2400)), now), "an expired certificate is renewed as soon as the wait is over");
        assert!(is_due(&work(State::Ready, None, 0, None), now), "a ready host with no end known is looked at");
    }

    #[test]
    fn an_attempt_moves_the_host_and_a_certificate_in_hand_is_never_lost_to_a_dns_or_order_problem() {
        let now = 5_000;
        let pending = work(State::Pending, None, 0, None);
        let here = apply(&pending, &Outcome::DnsHere, now);
        assert_eq!((here.state, here.last_attempt), (State::DnsOk, Some(now)));
        assert_eq!(apply(&here, &Outcome::DnsNotHere, now + 1).state, State::Pending, "the DNS went wrong again before the order: back to waiting");
        let failed = apply(&here, &Outcome::OrderFailed, now + 2);
        assert_eq!((failed.state, failed.failures), (State::DnsOk, 1));
        assert_eq!(apply(&failed, &Outcome::OrderFailed, now + 3).failures, 2);
        let issued = apply(&failed, &Outcome::Issued { not_after: now + 90 * 86_400 }, now + 4);
        assert_eq!((issued.state, issued.not_after, issued.failures), (State::Ready, Some(now + 90 * 86_400), 0));
        // With a certificate: a wrong DNS or a failed renewal changes nothing about what it has.
        let kept = apply(&issued, &Outcome::DnsNotHere, now + 5);
        assert_eq!((kept.state, kept.not_after), (State::Ready, issued.not_after));
        let renewal_failed = apply(&issued, &Outcome::OrderFailed, now + 6);
        assert_eq!((renewal_failed.state, renewal_failed.not_after, renewal_failed.failures), (State::Ready, issued.not_after, 1));
        assert_eq!(apply(&issued, &Outcome::DnsHere, now + 7).state, State::Ready);
        assert_eq!(State::parse("dns_ok"), Some(State::DnsOk));
        assert_eq!(State::parse("sideways"), None);
        assert_eq!(State::Ready.as_str(), "ready");
    }
}
