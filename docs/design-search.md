# Search in the headers

Built. A person searches their mail by a name, an address, a part of a word or the subject, in every folder, with or without accents ("bao cao" finds "Báo cáo", "nguyen" finds "Nguyễn"), from the webmail and from a
mail program over IMAP, without the server opening each message.

## What is kept

`messages.search_text` (migration 0073): the subject and every **name and address** of `From`, `To` and `Cc`, decoded, lower case, with the accents taken off (`rusty_mime::fold`), at most 8 KiB. It is made when the
message is stored (it is part of the `Envelope` that is read for the other columns), copied with a copy, and kept with a move. **The body is not in it**: no text of a mail beyond its headers is kept in the database, and a
backup of the database holds nothing a search needs the mail for.

A GIN index with trigrams (`pg_trgm`) makes a LIKE `'%part%'` quick. The extension is made by `deploy/db/roles.sql` (the operator's login, run by `prepare db`, which `upgrade` runs before the migration); the migration makes
it itself only where its login may (a test database) and fails, naming the extension, where it is missing. An external PostgreSQL must offer `pg_trgm` (it is in the contrib part of PostgreSQL).

## The messages of before

`search_text` is NULL for a message stored before the migration. The IMAP service reads them in the background (`IndexService`, 200 a batch, a minute apart while there are more, one read of the message each) and gives
each its text; a message whose body is gone gets an empty text so that it is not asked for again. Till a message is read, the webmail search does not find it; the IMAP search does (see below).

## The webmail

`GET /api/v1/search?q=<text>&before=<id>`: every word of `q` (the first three) must be in the text; the newest first, 50 a page. The page shows the folder of each hit.

## IMAP SEARCH

`FROM`, `TO`, `CC` and `SUBJECT` keep their meaning (a piece of the decoded header, any case). What changes is the cost: before a search reads any message, the database says **which messages may hold** each such word
(`Mailbox::header_candidates`: those whose `search_text` has it, and those not read yet), and only those are read to decide. The set is a sure superset, so no message that matches is left out, and the rule is only used
where it is safe: a key under `NOT`, a key that says nothing about the headers (flags, dates, the body) and an `OR` with such a branch let every message through. The limits on the work of a search (`search_scan_messages`,
`search_scan_bytes`) count the messages that are still read, so a search for a sender in a large folder no longer fails with `[LIMIT]`; a search in the body costs what it did.

A search with a word of one or two letters cannot use the trigram index and reads the table of the mailbox; it is correct, only slower.

## Not done

* The text of the body, and of the attachments. It would be the next step (a column of its own, maybe per domain), with the price of a larger database and a backup that holds the text of the mail.
* IMAP `SEARCH` still compares with the accents (`SUBJECT báo` does not find `bao`); the webmail does not.
