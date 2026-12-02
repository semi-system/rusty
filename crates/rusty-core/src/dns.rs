//! The DNS records a domain needs (plan U10), as a pure function with no I/O: the single source of
//! truth for `rustyctl check`, the future web setup page and the generated documentation. The
//! output is structured; a zone-file line formatter and its parser (used by the round-trip tests)
//! are here too. Public keys only: nothing in this module touches private key material.

use std::fmt::Write as _;
use std::net::IpAddr;

use crate::config::valid_hostname;
use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordType {
    Mx,
    A,
    Aaaa,
    Txt,
    Srv,
    Ptr,
}

impl RecordType {
    pub fn as_str(self) -> &'static str {
        match self {
            RecordType::Mx => "MX",
            RecordType::A => "A",
            RecordType::Aaaa => "AAAA",
            RecordType::Txt => "TXT",
            RecordType::Srv => "SRV",
            RecordType::Ptr => "PTR",
        }
    }

    fn parse(s: &str) -> Option<RecordType> {
        Some(match s {
            "MX" => RecordType::Mx,
            "A" => RecordType::A,
            "AAAA" => RecordType::Aaaa,
            "TXT" => RecordType::Txt,
            "SRV" => RecordType::Srv,
            "PTR" => RecordType::Ptr,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Requirement {
    Required,
    Recommended,
    Optional,
}

/// One record to publish. `name` is fully qualified with the trailing dot; `value` is the record
/// data without zone-file quoting (a TXT value is the joined text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsRecord {
    pub name: String,
    pub rtype: RecordType,
    pub value: String,
    pub ttl_hint: u32,
    pub purpose: &'static str,
    pub required: Requirement,
}

/// The kind of a DKIM key: the `k=` tag of its record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DkimKind {
    Rsa,
    Ed25519,
}

impl DkimKind {
    pub fn as_str(self) -> &'static str {
        match self {
            DkimKind::Rsa => "rsa",
            DkimKind::Ed25519 => "ed25519",
        }
    }

    pub fn parse(s: &str) -> Option<DkimKind> {
        match s {
            "rsa" => Some(DkimKind::Rsa),
            "ed25519" => Some(DkimKind::Ed25519),
            _ => None,
        }
    }
}

/// The public half of a DKIM key (`p=` of the TXT record), published at `<selector>._domainkey.<domain>`.
#[derive(Debug, Clone, Copy)]
pub struct DkimPublic<'a> {
    pub selector: &'a str,
    pub kind: DkimKind,
    /// Base64 as published in `p=` (RSA: the SubjectPublicKeyInfo; ed25519: the raw 32-byte key).
    pub public_key_b64: &'a str,
}

/// Most keys one domain publishes (an ed25519 key and an RSA key, with room for a rotation in progress).
pub const MAX_DKIM_KEYS: usize = 4;

/// What the generator needs. `domain` and `mail_host` are A-label names without a trailing dot.
#[derive(Debug, Clone, Copy)]
pub struct DnsInputs<'a> {
    pub domain: &'a str,
    pub mail_host: &'a str,
    /// Addresses mail leaves from (and the mail host resolves to).
    pub outbound_ips: &'a [IpAddr],
    /// The domain's keys, one record each; empty: no key has been generated yet and a placeholder record says how.
    pub dkim: &'a [DkimPublic<'a>],
    /// SPF includes of a relay provider (`amazonses.com`): mail then leaves from the provider's addresses. At most
    /// [`MAX_SPF_INCLUDES`] (each costs one of the ten DNS lookups SPF allows).
    pub spf_includes: &'a [&'a str],
    /// Address for DMARC aggregate reports (optional).
    pub dmarc_rua: Option<&'a str>,
}

/// Most SPF includes the generated record names.
pub const MAX_SPF_INCLUDES: usize = 5;

/// A domain name as it may follow `include:` in an SPF record: labels of letters, digits, `-` and `_` (providers publish
/// `_spf.example.org`), no empty label, no trailing dot, nothing that could end the term or start another.
pub fn valid_spf_domain(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.split('.').all(|l| {
            (1..=63).contains(&l.len())
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                && !l.starts_with('-')
                && !l.ends_with('-')
        })
}

/// Can this address be published as the address mail leaves from? Not the unspecified, loopback, multicast, link-local or
/// broadcast address: nothing outside the host could reach those.
pub fn publishable_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => !(a.is_unspecified() || a.is_loopback() || a.is_multicast() || a.is_broadcast() || a.is_link_local()),
        IpAddr::V6(a) => !(a.is_unspecified() || a.is_loopback() || a.is_multicast() || a.segments().first().is_some_and(|s| s & 0xffc0 == 0xfe80)),
    }
}

const TTL: u32 = 3600;

fn fq(name: &str) -> String {
    format!("{name}.")
}

/// Reverse-DNS name of an address (`in-addr.arpa` / `ip6.arpa`).
pub fn reverse_name(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(a) => {
            let o = a.octets();
            format!("{}.{}.{}.{}.in-addr.arpa.", o[3], o[2], o[1], o[0])
        }
        IpAddr::V6(a) => {
            let mut s = String::new();
            for b in a.octets().iter().rev() {
                let _ = write!(s, "{:x}.{:x}.", b & 0xf, b >> 4);
            }
            s.push_str("ip6.arpa.");
            s
        }
    }
}

fn valid_selector(s: &str) -> bool {
    (1..=63).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
        && !s.starts_with(['-', '.'])
        && !s.ends_with(['-', '.'])
}

fn valid_b64(s: &str) -> bool {
    !s.is_empty() && s.len() <= 1024 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

fn valid_mailbox(s: &str) -> bool {
    s.len() <= 254
        && s.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\' | b';' | b','))
        && s.matches('@').count() == 1
        && !s.starts_with('@')
        && !s.ends_with('@')
}

/// The records for one domain. `Invalid` for a name or key that could not be published.
pub fn records_for_domain(i: &DnsInputs<'_>) -> Result<Vec<DnsRecord>> {
    // Names come in WITHOUT a trailing dot (fq adds it): a dotted input would print `example.com..`.
    if !valid_hostname(i.domain) || !valid_hostname(i.mail_host) || i.domain.ends_with('.') || i.mail_host.ends_with('.') {
        return Err(Error::Invalid("invalid host name".into()));
    }
    if i.dkim.len() > MAX_DKIM_KEYS {
        return Err(Error::Invalid("too many DKIM keys".into()));
    }
    for (n, k) in i.dkim.iter().enumerate() {
        if !valid_selector(k.selector) || !valid_b64(k.public_key_b64) {
            return Err(Error::Invalid("invalid DKIM key".into()));
        }
        // DNS names are case-insensitive: two selectors that differ only in case are one name.
        if i.dkim.iter().take(n).any(|o| o.selector.eq_ignore_ascii_case(k.selector)) {
            return Err(Error::Invalid("two DKIM keys share a selector".into()));
        }
    }
    if i.dmarc_rua.is_some_and(|r| !valid_mailbox(r)) {
        return Err(Error::Invalid("invalid report address".into()));
    }
    if i.spf_includes.len() > MAX_SPF_INCLUDES {
        return Err(Error::Invalid("too many SPF includes".into()));
    }
    for (n, inc) in i.spf_includes.iter().enumerate() {
        if !valid_spf_domain(inc) || i.spf_includes.iter().take(n).any(|o| o.eq_ignore_ascii_case(inc)) {
            return Err(Error::Invalid("invalid SPF include".into()));
        }
    }
    let (domain, host) = (fq(i.domain), fq(i.mail_host));
    let mut out = vec![DnsRecord {
        name: domain.clone(),
        rtype: RecordType::Mx,
        value: format!("10 {host}"),
        ttl_hint: TTL,
        purpose: "Where mail for the domain is delivered",
        required: Requirement::Required,
    }];
    for ip in i.outbound_ips {
        out.push(DnsRecord {
            name: host.clone(),
            rtype: if ip.is_ipv4() { RecordType::A } else { RecordType::Aaaa },
            value: ip.to_string(),
            ttl_hint: TTL,
            purpose: "Address of the mail host",
            required: Requirement::Required,
        });
    }
    let mut spf = String::from("v=spf1 mx");
    for ip in i.outbound_ips {
        match ip {
            IpAddr::V4(a) => {
                let _ = write!(spf, " ip4:{a}");
            }
            IpAddr::V6(a) => {
                let _ = write!(spf, " ip6:{a}");
            }
        }
    }
    for inc in i.spf_includes {
        let _ = write!(spf, " include:{}", inc.to_ascii_lowercase());
    }
    spf.push_str(" -all");
    out.push(DnsRecord {
        name: domain.clone(),
        rtype: RecordType::Txt,
        value: spf,
        ttl_hint: TTL,
        purpose: "SPF: which hosts may send mail for the domain",
        required: Requirement::Required,
    });
    for k in i.dkim {
        out.push(DnsRecord {
            name: format!("{}._domainkey.{domain}", k.selector),
            rtype: RecordType::Txt,
            value: format!("v=DKIM1; k={}; p={}", k.kind.as_str(), k.public_key_b64),
            ttl_hint: TTL,
            purpose: "DKIM public key (receivers verify our signatures with it)",
            required: Requirement::Required,
        });
    }
    if i.dkim.is_empty() {
        out.push(DnsRecord {
            name: format!("<selector>._domainkey.{domain}"),
            rtype: RecordType::Txt,
            value: "run `rustyctl dkim generate` (ed25519) and/or `rustyctl dkim import` (RSA) to create the key and its record".to_owned(),
            ttl_hint: TTL,
            purpose: "DKIM public key (not generated yet)",
            required: Requirement::Recommended,
        });
    }
    let mut dmarc = String::from("v=DMARC1; p=none");
    if let Some(rua) = i.dmarc_rua {
        let _ = write!(dmarc, "; rua=mailto:{rua}");
    }
    out.push(DnsRecord {
        name: format!("_dmarc.{domain}"),
        rtype: RecordType::Txt,
        value: dmarc,
        ttl_hint: TTL,
        purpose: "DMARC policy (start with p=none and tighten later)",
        required: Requirement::Recommended,
    });
    for ip in i.outbound_ips {
        out.push(DnsRecord {
            name: reverse_name(*ip),
            rtype: RecordType::Ptr,
            value: host.clone(),
            ttl_hint: TTL,
            purpose: "Reverse DNS (set by your IP provider; recommended, not needed through a relay)",
            required: Requirement::Recommended,
        });
    }
    for (service, port) in [("_submissions._tcp", 465u16), ("_imaps._tcp", 993)] {
        out.push(DnsRecord {
            name: format!("{service}.{domain}"),
            rtype: RecordType::Srv,
            value: format!("0 1 {port} {host}"),
            ttl_hint: TTL,
            purpose: "Lets mail clients find the server over TLS (RFC 6186)",
            required: Requirement::Optional,
        });
    }
    // Calendars and contacts (RFC 6764, docs/design-caldav-carddav.md): where a CalDAV or CardDAV client finds the service from the address alone (the path is the well-known one, so no TXT record). Optional: only a deployment that runs the DAV service needs them.
    for service in ["_caldavs._tcp", "_carddavs._tcp"] {
        out.push(DnsRecord {
            name: format!("{service}.{domain}"),
            rtype: RecordType::Srv,
            value: format!("0 1 443 {host}"),
            ttl_hint: TTL,
            purpose: "Lets calendar and contact apps find the server (RFC 6764); needs the DAV service",
            required: Requirement::Optional,
        });
    }
    // Thunderbird asks http://autoconfig.<domain>/... first. The name may also be a CNAME to the mail host: the check compares addresses, which a CNAME gives the same.
    for ip in i.outbound_ips {
        out.push(DnsRecord {
            name: format!("autoconfig.{domain}"),
            rtype: if ip.is_ipv4() { RecordType::A } else { RecordType::Aaaa },
            value: ip.to_string(),
            ttl_hint: TTL,
            purpose: "Lets Thunderbird find the account settings by itself (autoconfig, a CNAME to the mail host does as well)",
            required: Requirement::Optional,
        });
    }
    // Outlook asks https://autodiscover.<domain>/... first (a name this installation has no certificate for), then this record, which sends it to the mail host.
    out.push(DnsRecord {
        name: format!("_autodiscover._tcp.{domain}"),
        rtype: RecordType::Srv,
        value: format!("0 1 443 {host}"),
        ttl_hint: TTL,
        purpose: "Lets Outlook find the account settings by itself (Autodiscover)",
        required: Requirement::Optional,
    });
    Ok(out)
}

/// Longest string inside one TXT record (RFC 1035 character-string).
const TXT_CHUNK: usize = 255;

fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// A zone-file line: `name ttl IN TYPE value`. TXT values are quoted and split at 255 bytes.
pub fn zone_line(r: &DnsRecord) -> String {
    let data = if r.rtype == RecordType::Txt {
        let mut parts = Vec::new();
        let mut cur = String::new();
        for c in r.value.chars() {
            if cur.len() + c.len_utf8() > TXT_CHUNK {
                parts.push(quote(&cur));
                cur.clear();
            }
            cur.push(c);
        }
        parts.push(quote(&cur));
        parts.join(" ")
    } else {
        r.value.clone()
    };
    format!("{} {} IN {} {}", r.name, r.ttl_hint, r.rtype.as_str(), data)
}

/// A parsed zone line (the inverse of [`zone_line`], used to prove the output is well-formed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZoneLine {
    pub name: String,
    pub ttl: u32,
    pub rtype: RecordType,
    pub value: String,
}

/// Parse a line produced by [`zone_line`]. TXT strings are unquoted and joined.
pub fn parse_zone_line(line: &str) -> Result<ZoneLine> {
    let bad = || Error::Invalid("not a zone line".into());
    let mut it = line.splitn(5, ' ');
    let name = it.next().ok_or_else(bad)?.to_owned();
    let ttl = it.next().ok_or_else(bad)?.parse::<u32>().map_err(|_| bad())?;
    if it.next() != Some("IN") {
        return Err(bad());
    }
    let rtype = RecordType::parse(it.next().ok_or_else(bad)?).ok_or_else(bad)?;
    let data = it.next().ok_or_else(bad)?;
    let value = if rtype == RecordType::Txt {
        let mut out = String::new();
        let mut chars = data.chars().peekable();
        loop {
            while chars.peek() == Some(&' ') {
                chars.next();
            }
            match chars.next() {
                None => break,
                Some('"') => {}
                Some(_) => return Err(bad()),
            }
            loop {
                match chars.next().ok_or_else(bad)? {
                    '\\' => out.push(chars.next().ok_or_else(bad)?),
                    '"' => break,
                    c => out.push(c),
                }
            }
        }
        out
    } else {
        data.to_owned()
    };
    Ok(ZoneLine { name, ttl, rtype, value })
}

/// What the generated records need to know about this installation (the operator's facts; the same for every domain).
#[derive(Debug, Clone, Copy)]
pub struct MailFacts<'a> {
    /// The mail host name the MX records point at.
    pub mail_host: &'a str,
    /// The addresses mail leaves from.
    pub public_ips: &'a [IpAddr],
    /// The relay provider's SPF `include:` name, when mail leaves through a relay.
    pub spf_include: Option<&'a str>,
}

/// The records of `domain` for `facts` and its stored DKIM keys `(selector, algorithm, public key base64)`, with the warnings an operator should see
/// (`no_public_ips`). A key of an algorithm this generator does not know is left out. Shared by `rustyctl`, the admin web and the `dns.check` job, so the
/// three never disagree about what should be published.
pub fn records_with_facts(domain: &str, facts: &MailFacts<'_>, keys: &[(&str, &str, &str)]) -> Result<(Vec<DnsRecord>, Vec<&'static str>)> {
    let dkim: Vec<DkimPublic<'_>> = keys.iter().filter_map(|(selector, algorithm, b64)| Some(DkimPublic { selector, kind: DkimKind::parse(algorithm)?, public_key_b64: b64 })).collect();
    let includes: Vec<&str> = facts.spf_include.into_iter().collect();
    let inputs = DnsInputs { domain, mail_host: facts.mail_host, outbound_ips: facts.public_ips, dkim: &dkim, spf_includes: &includes, dmarc_rua: None };
    let records = records_for_domain(&inputs)?;
    let mut warnings = Vec::new();
    if facts.public_ips.is_empty() {
        warnings.push("no_public_ips");
    }
    Ok((records, warnings))
}

/// The records of `domain` as [`records_with_facts`] gives them, and besides one `A`/`AAAA` record per public address for each **host name of the domain** `(kind, host)` (docs/design-tenant-hosts.md, section 4): `mail` is
/// the address people type into a mail program and a browser, `admin` the one of the admin web. They are **required**: a host whose records are not there cannot get a certificate. The name is the host itself (it may
/// lie outside the domain, in the zone of whoever the customer uses; then the customer publishes it there).
pub fn records_with_hosts(domain: &str, facts: &MailFacts<'_>, keys: &[(&str, &str, &str)], hosts: &[(&str, &str)]) -> Result<(Vec<DnsRecord>, Vec<&'static str>)> {
    let (mut records, warnings) = records_with_facts(domain, facts, keys)?;
    for (kind, host) in hosts {
        let purpose = match *kind {
            "mail" => "Your mail address: webmail, mail programs and calendar apps (the mail host)",
            "admin" => "Your admin address (the admin host)",
            _ => continue,
        };
        for ip in facts.public_ips {
            records.push(DnsRecord { name: (*host).to_owned(), rtype: if ip.is_ipv4() { RecordType::A } else { RecordType::Aaaa }, value: ip.to_string(), ttl_hint: TTL, purpose, required: Requirement::Required });
        }
    }
    Ok((records, warnings))
}

/// Most characters of the value of a tenant's own TXT record.
pub const MAX_EXTRA_TXT: usize = 2000;

/// A record a tenant adds to a hosted zone (docs/design-authoritative-dns.md, section 3), checked before it is stored: the relative name (`@` is the domain itself, no wildcard), the type, and the value in the
/// form the zone builder reads (`A`/`AAAA` an address, `CNAME` a host name, `MX` `10 host`, `SRV` `0 1 443 host`, `TXT` the text). Returns the name and type in their stored form (lower case, upper case) and the value.
pub fn validate_extra(name: &str, rtype: &str, value: &str) -> Result<(String, String, String)> {
    let bad = |m: &str| Err(Error::Invalid(format!("extra record: {m}")));
    let name = name.trim().to_ascii_lowercase();
    let ok_label = |l: &str| (1..=63).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_') && !l.starts_with('-') && !l.ends_with('-');
    if name != "@" && (name.len() > 200 || !name.split('.').all(ok_label)) {
        return bad("the name is a name inside the domain (letters, digits, - and _), or @; no wildcard");
    }
    let rtype = rtype.trim().to_ascii_uppercase();
    let value = value.trim().to_owned();
    let host_ok = |h: &str| valid_hostname(h.trim_end_matches('.')) && !h.is_empty();
    match rtype.as_str() {
        "A" => match value.parse::<std::net::Ipv4Addr>() {
            Ok(a) if publishable_address(IpAddr::V4(a)) => {}
            _ => return bad("A needs an IPv4 address that can be published"),
        },
        "AAAA" => match value.parse::<std::net::Ipv6Addr>() {
            Ok(a) if publishable_address(IpAddr::V6(a)) => {}
            _ => return bad("AAAA needs an IPv6 address that can be published"),
        },
        "CNAME" => {
            if name == "@" {
                return bad("a CNAME cannot stand at the top of the domain");
            }
            if !host_ok(&value) {
                return bad("CNAME needs a host name");
            }
        }
        "TXT" => {
            if value.is_empty() || value.chars().count() > MAX_EXTRA_TXT || value.chars().any(char::is_control) {
                return bad("TXT needs text of at most 2000 characters, without control characters");
            }
        }
        "MX" => {
            let mut it = value.split(' ');
            let (pref, host) = (it.next().and_then(|p| p.parse::<u16>().ok()), it.next());
            if pref.is_none() || !host.is_some_and(host_ok) || it.next().is_some() {
                return bad("MX needs a preference and a host name: 10 mail.example.org");
            }
        }
        "SRV" => {
            let parts: Vec<&str> = value.split(' ').collect();
            let numbers = parts.iter().take(3).all(|p| p.parse::<u16>().is_ok());
            if parts.len() != 4 || !numbers || !host_ok(parts[3]) {
                return bad("SRV needs priority, weight, port and a host name: 0 1 443 host.example.org");
            }
        }
        _ => return bad("the type is A, AAAA, CNAME, TXT, MX or SRV"),
    }
    Ok((name, rtype, value))
}

#[cfg(test)]
mod extra_tests {
    use super::validate_extra;

    #[test]
    fn a_good_record_is_kept_in_its_stored_form() {
        assert_eq!(validate_extra(" WWW ", "cname", "Host.Example.org.").unwrap(), ("www".into(), "CNAME".into(), "Host.Example.org.".into()));
        assert!(validate_extra("@", "TXT", "v=spf1 -all").is_ok());
        assert!(validate_extra("_acme-challenge.blog", "TXT", "token").is_ok());
        assert!(validate_extra("mail", "MX", "10 mx.example.org").is_ok());
        assert!(validate_extra("_sip._tcp", "SRV", "0 5 5060 sip.example.org").is_ok());
        assert!(validate_extra("v6", "AAAA", "2001:db8::1").is_ok());
    }

    #[test]
    fn what_cannot_be_served_or_could_do_harm_is_refused() {
        for (n, t, v) in [
            ("*", "A", "192.0.2.1"),
            ("*.x", "A", "192.0.2.1"),
            ("a b", "A", "192.0.2.1"),
            ("", "A", "192.0.2.1"),
            ("-x", "A", "192.0.2.1"),
            ("x", "A", "127.0.0.1"),
            ("x", "A", "999.0.0.1"),
            ("x", "A", "2001:db8::1"),
            ("x", "AAAA", "::1"),
            ("@", "CNAME", "other.example.org"),
            ("x", "CNAME", "not a host"),
            ("x", "TXT", ""),
            ("x", "TXT", "line\nbreak"),
            ("x", "MX", "mail.example.org"),
            ("x", "MX", "10 a b"),
            ("x", "SRV", "0 1 443"),
            ("x", "SRV", "0 1 99999 h.example.org"),
            ("x", "NS", "ns.example.org"),
            ("x", "AXFR", "1"),
        ] {
            assert!(validate_extra(n, t, v).is_err(), "{n} {t} {v}");
        }
        assert!(validate_extra("x", "TXT", &"a".repeat(2001)).is_err());
        assert!(validate_extra(&"a".repeat(64), "A", "192.0.2.1").is_err(), "a label over 63");
    }
}
