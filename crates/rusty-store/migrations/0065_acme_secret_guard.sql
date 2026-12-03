-- The certificate service (role rusty_acme, which faces the internet) may write sealed secrets only to keep the certificates it ordered: owner kind 'hostcert', purpose 'tls-acme'. A table grant cannot say
-- that, so a trigger does: a taken-over service can neither replace a DKIM key or a relay password with its own, nor write over a certificate a person uploaded.
CREATE FUNCTION rs_acme_secret_guard() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
  IF current_user = 'rusty_acme' THEN
    IF NEW.owner_kind <> 'hostcert' OR NEW.purpose <> 'tls-acme' THEN
      RAISE EXCEPTION 'the certificate service writes only its own certificates' USING ERRCODE = 'RS002';
    END IF;
    IF TG_OP = 'UPDATE' AND (OLD.owner_kind <> 'hostcert' OR OLD.purpose <> 'tls-acme') THEN
      RAISE EXCEPTION 'the certificate service writes only its own certificates' USING ERRCODE = 'RS002';
    END IF;
  END IF;
  RETURN NEW;
END
$$;

CREATE TRIGGER sealed_secrets_acme_guard
  BEFORE INSERT OR UPDATE ON sealed_secrets
  FOR EACH ROW EXECUTE FUNCTION rs_acme_secret_guard();

-- Additive: a binary of the previous schema never connects as rusty_acme.
INSERT INTO schema_compat (version, min_binary) VALUES (65, 64);
