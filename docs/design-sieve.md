# Sieve filters

Status: **steps 1 to 4 built** (2026-11-24): `crates/rusty-sieve` (the parser and the interpreter, no I/O) and the delivery: scripts in the database (migration 0057, `SieveRepo`), the active one run by the inbound service on port 25 (`fileinto` to a folder made on the way, `keep`, `discard`, `redirect` as an outbound job, `vacation` through the vacation book with its days, `reject` refused at the door when there is one recipient). With an active script the mail rules of the account are not applied. The webmail has an editor (Settings, Filters; `GET/PUT /api/v1/sieve/{name}`, activate, deactivate, delete; the parser checks a script before it is kept and answers with the line). ManageSieve (step 3, the crate `rusty-managesieve`) is a listener of the IMAP service on port 4190 (`[imap] listen_4190`, STARTTLS, passed through by the edge like 143 and 110): `AUTHENTICATE PLAIN` with the own password or an app password through the same check and throttle as IMAP (the plan must allow IMAP), `LISTSCRIPTS`, `GETSCRIPT`, `PUTSCRIPT`, `CHECKSCRIPT`, `HAVESPACE`, `SETACTIVE`, `DELETESCRIPT`, `RENAMESCRIPT`, `NOOP`, `STARTTLS`, `LOGOUT`; the parser of `rusty-sieve` checks every script before it is kept (the answer names the line); it has no switch of its own in the Protocols page: it follows the IMAP permission of the account. The IMAP role has the grants on `sieve_scripts`.

## What it is for

A person writes rules for their incoming mail in Sieve (RFC 5228): file the list mail into a folder, throw away what a header says is spam, forward some of it, answer with an automatic reply. The mail rules of the admin web
(`design-mail-rules.md`: one forward address, one automatic reply) stay as they are for people who want nothing more; Sieve is for the rest. A person has one active script.

## The engine (built)

* `parse(text) -> Script`: the language of RFC 5228 with the extensions `fileinto`, `reject`, `envelope` and `vacation` (RFC 5230); a script that requires another extension is refused by name. Tests: `true`, `false`, `not`, `allof`,
  `anyof`, `exists`, `size`, `header`, `address`, `envelope`; match types `:is`, `:contains`, `:matches`; address parts `:all`, `:localpart`, `:domain`; comparators `i;ascii-casemap` (default) and `i;octet`. Commands: `if`/`elsif`/`else`,
  `stop`, `keep`, `discard`, `redirect`, `fileinto`, `reject`, `vacation`. Errors carry the line.
* `run(&Script, &Message) -> Outcome`: the actions, in the order of the script, and whether the implicit keep stands. No clock, no database, no network: the same message gives the same answer.
* Limits, all fixed: a script of at most 64 KiB, 1000 commands, blocks nested 16 deep, lists of 100; at run time at most 10 redirects, 20 folders and one automatic reply per message, and the same target twice counts once. `*`/`?` matching is
  iterative (no backtracking explosion). A property test feeds arbitrary text to the parser and runs whatever it accepts.
* Header values are compared as a person sees them: unfolded, with the encoded words (`=?utf-8?...?=`, RFC 2047) decoded (UTF-8, US-ASCII and the Latin charsets; a word that is not well formed stays as written).

## What is next

1. **Storage**: a table `sieve_scripts (account_id, name, body, active)`, at most 10 scripts of 64 KiB per account, one active (a partial unique index); a repository and the grants (the webmail and the ManageSieve service write, the delivering services read).
2. **Delivery**: in the inbound service next to `apply_rules`, run the active script on the message after it was stored for the account; `fileinto` finds the folder by name (made if missing, never a system folder by a path that escapes it), `redirect` is an outbound
   job like the forward of the mail rules (loop guard `X-Rusty-Forwarded`), `vacation` goes through `vacation_replies` (one reply per sender and the number of days), `reject` refuses the message at the door when it has one recipient (else it is kept: no bounce is sent), a `redirect` that cannot happen keeps the message, spam and virus copies are not passed on, `discard`
   drops the copy. A script that cannot run is logged and the message is kept: a filter never loses mail.
3. **ManageSieve** (RFC 5804) on port 4190: `AUTHENTICATE PLAIN` (account or app password, over TLS), `PUTSCRIPT`/`CHECKSCRIPT` (the parser is the checker), `LISTSCRIPTS`, `GETSCRIPT`, `SETACTIVE`, `DELETESCRIPT`, `HAVESPACE`; a service of its own like the
   others, or a listener of the IMAP service (decided with the owner: one binary fewer).
4. **Webmail**: a script editor in Settings that uses the same `CHECKSCRIPT`.
