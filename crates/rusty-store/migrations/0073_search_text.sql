-- Search in the headers (docs/design-search.md): the subject and every name and address of From, To and Cc of a message, lower case and without accents, for a search in "a part of a word" (what IMAP SEARCH
-- means) that finds "bao cao" in "Báo cáo". NULL: not read yet (a message from before this version; the IMAP service fills them in the background). The indexes follow in 0074 and 0075, built without
-- blocking the deliveries.
-- The extension is made by deploy/db/roles.sql (the operator's login); it is made here only where the login may (a test database), and its absence is told.
DO $ext$
BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'pg_trgm') THEN
    CREATE EXTENSION pg_trgm;
  END IF;
END
$ext$;
-- The length (at most 8192 bytes) is kept by the code that writes it: a constraint on a column of a table this big is checked against every row.
ALTER TABLE messages ADD COLUMN search_text text COLLATE "C";
-- Additive: a binary of the previous schema never reads the column.
INSERT INTO schema_compat (version, min_binary) VALUES (73, 72);
