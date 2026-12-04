-- What went wrong on the server's side, for the Errors page of the admin web: a copy that could not be kept in Sent (written by the sender), and a store or relay check that failed (written by the
-- triggers below, whoever settles the check). Kept as long as the delivery log. Only short fixed words and names: never a message, an address of a recipient or a password.
CREATE TABLE system_events (
  id        bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  at        bigint NOT NULL CONSTRAINT system_events_at_valid CHECK (at >= 0),
  -- NULL: the platform's own.
  domain_id bigint REFERENCES domains(id) ON DELETE CASCADE,
  source    text COLLATE "C" NOT NULL CONSTRAINT system_events_source_valid CHECK (source IN ('sent-copy', 'storage-check', 'relay-check')),
  detail    text COLLATE "C" NOT NULL CONSTRAINT system_events_detail_valid CHECK (length(detail) <= 512)
);
CREATE INDEX system_events_at ON system_events (at);

-- SECURITY DEFINER: the services that settle a check need no right on the table.
CREATE FUNCTION rs_check_failed() RETURNS trigger
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
  IF NEW.check_status IS NOT NULL AND NEW.check_status NOT IN ('ok', 'unchecked') AND NEW.check_status IS DISTINCT FROM OLD.check_status THEN
    INSERT INTO system_events (at, domain_id, source, detail) VALUES (rs_now(), NEW.domain_id, TG_ARGV[0], NEW.check_status);
  END IF;
  RETURN NULL;
END
$$;
CREATE TRIGGER blob_stores_check_failed AFTER UPDATE OF check_status ON blob_stores FOR EACH ROW EXECUTE FUNCTION rs_check_failed('storage-check');
CREATE TRIGGER domain_relays_check_failed AFTER UPDATE OF check_status ON domain_relays FOR EACH ROW EXECUTE FUNCTION rs_check_failed('relay-check');

-- Additive: a binary of the previous schema never reads the table.
INSERT INTO schema_compat (version, min_binary) VALUES (68, 67);
