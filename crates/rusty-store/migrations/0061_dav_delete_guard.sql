-- The delete of an object of a calendar or an address book, handled by the database (docs/design-caldav-carddav.md, "The delete guard"):
--
-- 1. THE GUARD. A delete made for a PERSON by the webmail is allowed only when the transaction says WHO the person is (`SET LOCAL rusty.actor = <account id>`, set by DavRepo::delete_as) and that person is the OWNER of the
--    collection and their account is active. The webmail's role has the privilege to delete; this is the constraint on it: a statement that names nobody, or another account, or an account that is disabled, is refused by the
--    database whatever the code that sent it did. The other roles (the DAV service, which has checked the password of the person itself, the admin web, the migrator) are not asked.
-- 2. THE EFFECT. Whatever deletes an object, the database itself (an AFTER trigger, run with the rights of the table's owner) raises the change count of its collection and leaves the TOMBSTONE that tells a phone the
--    object is gone, so that no path (the DAV service, the webmail, a later one) can delete without the sync seeing it, and no role needs the right to write tombstones: the webmail cannot make a tombstone for what it did not
--    delete. A delete that is the cascade of a collection, an account or a domain leaves none (the collection is going too).
CREATE FUNCTION rs_dav_actor_guard() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
  actor text := current_setting('rusty.actor', true);
  owner bigint;
BEGIN
  IF current_user = 'rusty_webmail' THEN
    SELECT c.account_id INTO owner FROM dav_collections c WHERE c.id = OLD.collection_id;
    IF actor IS NULL OR actor !~ '^[0-9]{1,18}$' OR owner IS NULL OR actor::bigint <> owner
       OR NOT EXISTS (SELECT 1 FROM accounts a WHERE a.id = owner AND a.status = 'active') THEN
      RAISE EXCEPTION 'a delete is the owner''s to make' USING ERRCODE = 'RS002';
    END IF;
  END IF;
  RETURN OLD;
END;
$$;

CREATE FUNCTION rs_dav_after_delete() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
  rev bigint;
BEGIN
  UPDATE dav_collections SET revision = revision + 1, updated_at = rs_now() WHERE id = OLD.collection_id RETURNING revision INTO rev;
  IF rev IS NULL THEN
    RETURN NULL;   -- the collection is already gone: this delete is part of its cascade
  END IF;
  INSERT INTO dav_tombstones (collection_id, name, revision, deleted_at) VALUES (OLD.collection_id, OLD.name, rev, rs_now())
    ON CONFLICT (collection_id, name) DO UPDATE SET revision = EXCLUDED.revision, deleted_at = EXCLUDED.deleted_at;
  RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION rs_dav_after_delete() FROM PUBLIC;

CREATE TRIGGER dav_objects_delete_guard BEFORE DELETE ON dav_objects FOR EACH ROW EXECUTE FUNCTION rs_dav_actor_guard();
CREATE TRIGGER dav_objects_after_delete AFTER DELETE ON dav_objects FOR EACH ROW EXECUTE FUNCTION rs_dav_after_delete();
-- Additive: a binary of the previous schema never reads what this adds; one that still writes the tombstone itself would find it already written (the statement is an upsert).
INSERT INTO schema_compat (version, min_binary) VALUES (61, 60);
