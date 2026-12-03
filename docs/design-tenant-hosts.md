# Host names per domain: one mail host and one admin host, entered when a domain is made

Status: **design v2, decided by the owner** (2026-12-02; the setup in the web UI, section 8a, added the same day), replacing the first version (2026-11-25). Built in the steps of section 9; nothing of it is built yet except where a step says so.

## 1. The decision

* The **host names are not in the environment any more**. `MAIL_HOST`, `WEBMAIL_HOST` and `ADMIN_HOST` of `swarm.env` go away. Every domain has **two names that are entered when the domain is made**:
  * its **mail host** (say `mail.capturer.io.vn`): **one name for everything people use**: the webmail, IMAP, POP3, SMTP submission, ManageSieve, CalDAV and CardDAV, the auto-setup (autoconfig, Autodiscover, the Apple profile). Not split in two (`mx.` and `mail.`): the name a person types into a mail program is the name of the webmail.
  * its **admin host** (say `admin.capturer.io.vn`): the admin web of that domain.
* All the names point at the one platform (the edge's addresses). The platform serves any number of domains, each under its own names, from one set of services.
* **Every service chooses its TLS certificate by the name the client asked for (SNI)**, on **every port**, the STARTTLS ones (25, 143, 587, 110, 4190) included: a mail program that is given `mail.capturer.io.vn` gets a certificate for exactly that name, whatever the port.
* **Setup is done in the web UI, all of it** (section 8a): `init` asks **no name and no setting about the platform**. `swarm.env` keeps the infrastructure only: the nodes, the database, the object store, the filters, the edge kind and the allow-list for the setup and the platform's admin (`ADMIN_ALLOW`). The **first domain and its two names**, the first administrator and the contact address for the certificate authority are entered on the **setup page** of the admin web and stored in the database like any other domain and setting.

## 2. The model

Migration `0060_domain_hosts.sql`:

```
domain_hosts (
  host       text PRIMARY KEY,           -- lower case DNS name, at least two labels: a name is ONE domain's in ONE role
  domain_id  bigint NOT NULL REFERENCES domains ON DELETE CASCADE,
  kind       text NOT NULL,              -- mail | admin
  state      text NOT NULL DEFAULT 'pending',   -- pending | dns_ok | ready
  created_at bigint NOT NULL, updated_at bigint NOT NULL,
  UNIQUE (domain_id, kind)               -- one mail host and one admin host per domain
)
```

A host is a row of its own (built in step 1a, `HostsRepo`): a changed name starts again as `pending`, an unchanged one keeps its state; the table refuses what is not a host name.

and `domains.platform boolean NOT NULL DEFAULT false` with a unique partial index: **exactly one domain is the platform's** (the first one `init` makes). Its admin host is the platform's admin web (section 7); its mail host is the server's identity (the EHLO name, the name of the PTR record).

* A name is valid by `valid_host`, at most 253 characters, lower case, unique across all domains (the unique indexes), and **never one of another domain's names**. The names that the DNS needs (the name servers of the hosted zones, `DNS_NAME_SERVERS`) stay in the environment: they are the platform's, not a domain's.
* The states are set by the certificate service (section 5): `pending` (the DNS does not point here yet), `dns_ok` (it does; the certificate is being ordered), `ready` (there is a certificate).
* **Upgrading** an installation made before this: `upgrade` reads the old `MAIL_HOST`, `WEBMAIL_HOST` and `ADMIN_HOST` **once**, makes the platform domain's row from them if no domain has one (the mail host is the old `WEBMAIL_HOST` if it had one, else `MAIL_HOST`), and then the variables are ignored (and the tool says so).

## 3. Entering the names

* The admin web: the form that makes a domain gets two fields, **Mail host** and **Admin host**, pre-filled with `mail.<domain>` and `admin.<domain>`. `PUT /api/v1/domains/{domain}/hosts` changes them later (a change is a new certificate order; the old names stop working at once). Platform administrators only, at first.
* `rustyctl domain add example.org --mail-host mail.example.org --admin-host admin.example.org` (the two flags default the same way).
* Under the fields the page shows **the records to publish** and their check (section 4).

## 4. DNS

For each domain, besides MX, SPF, DKIM and DMARC (which now name **the domain's mail host**, not a platform name): the mail host and the admin host, each an `A`/`AAAA` at the edge's addresses or a `CNAME` to another name that is. The DNS check engine gets them as records the page lists, `Required` for a host that is set. The optional records (`autoconfig.<domain>`, `_autodiscover._tcp`, the SRV records for IMAP, submission over TLS and CalDAV/CardDAV) point at the domain's **mail host**. A host whose DNS does not check `Ok` stays `pending`: **no certificate is ordered for it**, which keeps failed orders out of the authority's limits.

## 5. Certificates

* A new service role, **`acme`** (one task, Swarm service `acme`, its own database role `rusty_acme`): every minute it reads the hosts that are `pending` or `ready` and are due, checks the DNS, orders a certificate by **HTTP-01** (port 80 is already open and routed to the edge; the edge sends `/.well-known/acme-challenge/` of any host to this service), renews at 30 days from the end, and **stores the certificate and its key sealed with the platform's sealing key in the object store** (`certs/<host>.json`), and sets the state. One certificate per name (not per domain).
* **The services read them.** Every mail service and the webmail, admin and DAV services load the certificates of all the hosts from the object store (a refresh every 60 seconds; a changed one is used by the next connection) into a **certificate resolver by SNI** (`rustls::server::ResolvesServerCert`) with the platform domain's mail host as the fallback for a client that sends no name. The sealing key is held by the services already (`[unsealing]`); a service that does not hold it cannot read a private key.
* **A certificate a person uploads (built).** A domain's administrators may put their own certificate on a host (`PUT .../hosts/{kind}/certificate`, `DELETE` to take it away), for a name the platform would otherwise order for. It is checked before anything is stored (a PEM chain; its first certificate covers the name, a wildcard covering one label; inside its validity period; the key matches), sealed with the platform's sealing key **to the host name** and kept in `sealed_secrets` (owner kind `hostcert`, owner id the id of the name), and the host is `ready` with `cert_source = uploaded` and its end shown. The services read these rows with the ones in the object store (`DbCertSource` and `S3CertSource` in one `CombinedCertSource`): an uploaded certificate **takes the place of** one ordered for the same host. **Nothing renews it**: the `acme` service leaves an `uploaded` host alone, and the admin web shows when it ends. Removing it sets the host back to `pending`, and the name going (the host removed or changed, the domain deleted) takes the sealed row with it (trigger, migration 0063).
* **The edge** (HAProxy) ends TLS for 443, 465, 993 and 995 with the same certificates: `rusty-swarm certs sync` (the timer exists) writes them to the edge's volume as a `crt-list` and sends the master process `SIGUSR2` (a seamless reload) when the set changed. With Prost the same set goes to its listeners (Prost reads `s3://` itself: the open question of section 10). The edge's ACME of today (`acme letsencrypt domains ...` in `haproxy.cfg`) is removed: one authority for certificates, the `acme` service.

## 6. The services and the names

* The configuration loses `hostname` as the name of the server: **each connection says who it is by the name the client asked for** (the greeting of SMTP and IMAP, the EHLO of outgoing mail uses the mail host of the **sending domain**, PTR permitting).
* The webmail's `public_origin` becomes **the set of the mail hosts** read from the database (a cache of 60 seconds): the Origin check (`guard_mutation`) accepts the name the request came in on if it is one of them, and the session cookie is `__Host-` (a session opened on one host is valid on that host alone). People sign in with their full address on any host (the host does not decide the account).
* The admin web's `public_origin` is the set of the admin hosts in the same way.
* The auto-setup answers (autoconfig, Autodiscover, the Apple profile, the DAV well-known redirects) name **the mail host of the domain of the address** asked about.
* DAV and ManageSieve are on the mail host with the same certificate.

## 7. The admin web on a domain's admin host

The same service answers on every admin host. **A session opened on a domain's admin host is limited to that domain's administrators** (the grants of `domain_admin_grants`); only the **platform domain's** admin host signs in the platform administrators and shows the platform pages (all domains, the monitor, the protocols); there, `ADMIN_ALLOW` applies as today. A domain's admin host is **open to the internet** behind the sign-in, the throttle and the second factor (the platform's allow-list does not suit customers). A platform page asked for on another host is a `403`.

## 8. The edge's rules

The edge no longer has a name in its configuration: a request for a host in the list goes to the webmail (the mail host, but `/dav/`, `/.well-known/caldav|carddav`, `/autodiscover/`, `/mail/config*` and `/.well-known/autoconfig/` go to their services as today) or to the admin web (the admin host); an unknown host is `421`. The list is the files of section 5 (`mail-hosts.lst`, `admin-hosts.lst`).

## 8a. Setup in the web UI

Nothing about the platform's names is asked on the command line. A new installation starts with **no domain, no host name and no administrator**, and the person who installs it finishes in a browser:

1. **The setup page keeps its token** (`docs/design-admin-web.md` 14.3): the admin service prints one random token to its standard output once; `rusty-swarm init` shows it at the end (it reads the line from the service's log) so nobody has to look for it. The page is guarded exactly as before: 5 wrong tokens per address and 20 in all per hour, gone for good once an administrator exists.
2. **The page asks for everything in one form**: the token; the e-mail and password of the first platform administrator; the **first domain** (say `hainth.edu.vn`) with its **mail host** and **admin host** (pre-filled `mail.<domain>` and `admin.<domain>`; this domain is the platform's, section 2); the **contact address** for the certificate authority (it was `CONTACT` in the environment); and the DNS check of the two names, shown on the page so the person sees what to publish.
3. **Reaching it before any name exists.** There is no host name to ask a certificate for yet, so **until the first domain is saved the edge answers every host name with a self-signed fallback certificate** (a browser warns once; the page says so) and serves only the setup page, **only from the networks of `ADMIN_ALLOW`** (the allow-list stays in the environment for exactly this reason: it is the one thing that says who may open the setup). The token is the second lock.
4. **Saving it** makes the first administrator and the first domain with its two names in one transaction, and the setup page is gone. The `acme` service (section 5) orders the two certificates as soon as the DNS points here; until the certificates are ready the platform's admin host is reachable through the fallback certificate from the allow-listed networks, so the person can watch the states change on the domain's page.
5. **Everything else** that was typed at the command line becomes a page of the admin web as well (the platform settings page): the contact address, and the settings that exist already (the protocols, the plans, the relays, the blob stores) stay where they are. The environment keeps what a container needs to start: the database and the object store.

The risks to know: the fallback certificate is not a trust anchor (a person who can intercept the connection of the setup could read the token; the allow-list and the short window limit that), and the setup page can be reached by name only after the DNS was changed, never by a name this platform does not know.

## 9. Steps (each a pull request with tests; the installation keeps working after each one)

1. **Model and entry**: migration 0060, `DomainHostsRepo` and the grants and matrix test, the admin API and the form, `rustyctl domain add --mail-host/--admin-host`, the DNS records of section 4 and their check. The environment variables still work (the platform domain's row is made from them on upgrade).
2. **The certificate store and the resolver**: the sealed certificates in the object store; the SNI resolver in the services (`rusty-svc`), with the fallback; the services read the host list. *2a built (PR #253): `SniCertResolver` and the `CertSource` seam, tested with a real handshake. 2b built: the sealed object-store source (`rusty-s3/src/host_certs.rs`: `put_host_cert`, `S3CertSource`, one `certs/<host>.sealed` per host bound to its name), `CertRefreshService`, `LayeredCertResolver` and `TlsProvider::with_host_certs` (the services behave as before until a host has a certificate). 2c built for the services that run from the all-in-one binary (`rusty`, every role): `host_certs` in `daemon.rs` puts the layered resolver in front and starts `CertRefreshService` when `[blob_s3]` and `[unsealing]` are set; the admin web, the webmail and the DAV service are not wired: they run behind the edge, which ends TLS, so they hold no certificate of their own (should one end TLS itself, `TlsProvider::with_host_certs` is the one call).*
3. **The `acme` service**: DNS gate, HTTP-01, renewal, states; the edge routes `/.well-known/acme-challenge/` to it. *3a built: the decisions as pure functions (`rusty-acme`: the DNS gate, when a host is due, the wait after a failure, what an outcome does to a host). 3b: the order from the authority (HTTP-01) and the service loop; it needs an ACME client, a new dependency to be chosen.* *3b-3 built: the running service (`rusty-acme/src/runner.rs`: HTTP-01 listener routes, system resolver, the loop), tested from the host table to a sealed certificate against Pebble; certificates it orders are kept sealed in `sealed_secrets` like uploaded ones (not yet in the object store). Left: the process role, its database role, the edge route.* *3c built: the process (`crates/rusty-acmed`, binary `rusty-acme`, configuration `[acme]`), its database role `rusty_acme` and heartbeat (migrations 0065, 0066). It holds the **public** sealing key only: its certificates are sealed under their own purpose (`tls-acme`), it cannot read any stored ciphertext or write another secret, and an uploaded certificate is never overwritten. The account with the authority is a file of its own (`acme.account_file`, 0600). *3d built: the image `rusty-acme` and the Swarm service (`ACME_HOSTS=1`, off by default; its account in the volume `acmedata` on the Manager), and the HAProxy route of the challenges of hosts other than the platform's own. Prost does not route them yet.* *4a built: `rustyctl certs export` and, with `ACME_HOSTS=1` and `TLS_MODE=acme`, the edge loads those certificates on 443, 465, 993 and 995; `certs sync` (hourly then) fills the directory by a one-shot job and reloads HAProxy. Not yet run on a real swarm with a public authority. The STARTTLS listeners (25, 587, 143) are the services' own and present these certificates already: each mail service reads them from the database with `[unsealing]`, which Swarm gives it (tested per service). *5a built: the webmail accepts the Origin of every domain's mail host, and the edge routes those names to it (`certs sync` writes the list). On those names the auto-setup and `/dav/` go to their services, and the answers name the domain's mail host. A domain's admin host reaches the admin web through the edge from the `ADMIN_ALLOW` networks only: opening it to the internet (section 7) waits for a second factor in the admin web. Left: Prost.
4. **The edge**: the `crt-list`, the host lists, the seamless reload, `certs sync`; the edge's own ACME removed; the same for Prost.
5. **The names in the answers**: the origins of the webmail and the admin web, the greeting and EHLO names, the auto-setup per domain; the admin web's scoping on a domain's admin host.
6. **Setup in the web UI and the end of the environment names**: the setup page of section 8a; `init` stops asking for names and for the contact address; `swarm.env` loses `MAIL_HOST`, `WEBMAIL_HOST`, `ADMIN_HOST` and `CONTACT` (`upgrade` makes the platform domain's row and the setting from them once and says the variables are ignored); the wizard, the validation, the scenarios and the runbook follow.

## 10. Open

* **Prost**: it reads its certificates from `s3://` itself, but not a list that changes; the owner's Prost needs a reload or an API for a changing host list. HAProxy first; Prost when that is known.
* **A domain's own admin host open to the internet** (section 7) is the owner's decision (taken 2026-12-02 by choosing "the admin too, per domain"); the second factor is **required** on a domain's admin host unless the platform administrator turns that off for the domain.
