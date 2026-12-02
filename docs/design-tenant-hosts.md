# Host names per domain: one mail host and one admin host, entered when a domain is made

Status: **design v2, decided by the owner** (2026-12-02), replacing the first version (2026-11-25). Built in the steps of section 9; nothing of it is built yet except where a step says so.

## 1. The decision

* The **host names are not in the environment any more**. `MAIL_HOST`, `WEBMAIL_HOST` and `ADMIN_HOST` of `swarm.env` go away. Every domain has **two names that are entered when the domain is made**:
  * its **mail host** (say `mail.capturer.io.vn`): **one name for everything people use**: the webmail, IMAP, POP3, SMTP submission, ManageSieve, CalDAV and CardDAV, the auto-setup (autoconfig, Autodiscover, the Apple profile). Not split in two (`mx.` and `mail.`): the name a person types into a mail program is the name of the webmail.
  * its **admin host** (say `admin.capturer.io.vn`): the admin web of that domain.
* All the names point at the one platform (the edge's addresses). The platform serves any number of domains, each under its own names, from one set of services.
* **Every service chooses its TLS certificate by the name the client asked for (SNI)**, on **every port**, the STARTTLS ones (25, 143, 587, 110, 4190) included: a mail program that is given `mail.capturer.io.vn` gets a certificate for exactly that name, whatever the port.
* `init` asks for the **first domain and its two names** and stores them in the database like any other domain. `swarm.env` keeps the infrastructure only: the nodes, the database, the object store, the filters, the edge kind and the allow-list for the platform's admin (`ADMIN_ALLOW`).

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

## 9. Steps (each a pull request with tests; the installation keeps working after each one)

1. **Model and entry**: migration 0060, `DomainHostsRepo` and the grants and matrix test, the admin API and the form, `rustyctl domain add --mail-host/--admin-host`, the DNS records of section 4 and their check. The environment variables still work (the platform domain's row is made from them on upgrade).
2. **The certificate store and the resolver**: the sealed certificates in the object store; the SNI resolver in the services (`rusty-svc`), with the fallback; the services read the host list.
3. **The `acme` service**: DNS gate, HTTP-01, renewal, states; the edge routes `/.well-known/acme-challenge/` to it.
4. **The edge**: the `crt-list`, the host lists, the seamless reload, `certs sync`; the edge's own ACME removed; the same for Prost.
5. **The names in the answers**: the origins of the webmail and the admin web, the greeting and EHLO names, the auto-setup per domain; the admin web's scoping on a domain's admin host.
6. **The end of the environment names**: `init` asks the first domain and its two names; `swarm.env` loses `MAIL_HOST`, `WEBMAIL_HOST` and `ADMIN_HOST` (`upgrade` makes the platform domain's row and says the variables are ignored); the wizard, the validation, the scenarios and the runbook follow.

## 10. Open

* **Prost**: it reads its certificates from `s3://` itself, but not a list that changes; the owner's Prost needs a reload or an API for a changing host list. HAProxy first; Prost when that is known.
* **A domain's own admin host open to the internet** (section 7) is the owner's decision (taken 2026-12-02 by choosing "the admin too, per domain"); the second factor is **required** on a domain's admin host unless the platform administrator turns that off for the domain.
