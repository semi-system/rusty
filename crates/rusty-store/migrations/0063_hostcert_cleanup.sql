-- The certificates people upload for a host name are kept sealed in `sealed_secrets` (owner kind 'hostcert', the owner id being the first eight bytes of the SHA-256 of the host name, as a
-- non-negative number: `rusty_svc::host_id`). When the host name goes (the domain is deleted, the host is removed) or is changed to another name, its certificate goes with it, so a name nobody
-- holds any more is never served with a certificate that was put there for it.
CREATE FUNCTION rs_hostcert_cleanup() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
  gone text;
BEGIN
  IF TG_OP = 'DELETE' THEN
    gone := OLD.host;
  ELSIF OLD.host IS DISTINCT FROM NEW.host THEN
    gone := OLD.host;
  END IF;
  IF gone IS NOT NULL THEN
    DELETE FROM sealed_secrets
     WHERE owner_kind = 'hostcert'
       AND owner_id = (('x' || substr(encode(sha256(convert_to(gone, 'UTF8')), 'hex'), 1, 16))::bit(64)::bigint & 9223372036854775807);
  END IF;
  RETURN NULL;
END
$$;

CREATE TRIGGER domain_hosts_hostcert_cleanup
  AFTER DELETE OR UPDATE OF host ON domain_hosts
  FOR EACH ROW EXECUTE FUNCTION rs_hostcert_cleanup();

-- Where the certificate of a host comes from, and when it ends: none (yet), uploaded by a person (the acme service leaves it alone and nothing renews it), or acme (ordered and renewed by the service).
ALTER TABLE domain_hosts
  ADD COLUMN cert_source text COLLATE "C" NOT NULL DEFAULT 'none' CONSTRAINT domain_hosts_cert_source_valid CHECK (cert_source IN ('none', 'uploaded', 'acme')),
  ADD COLUMN cert_not_after bigint;

-- Additive: a binary of the previous schema never reads the trigger or the new columns.
INSERT INTO schema_compat (version, min_binary) VALUES (63, 62);
