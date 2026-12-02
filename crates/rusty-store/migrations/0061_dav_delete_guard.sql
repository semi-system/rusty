-- A delete of a calendar or contact object made for a PERSON by the webmail (docs/design-caldav-carddav.md) is allowed by the database only when the transaction says WHO the person is
-- (`SET LOCAL rusty.actor = <account id>`, set by DavRepo::delete_as) and that person is the OWNER of the collection and their account is active. The webmail's role has the privilege to delete;
-- this is the constraint on it: a statement that does not name the owner, or names another account, or names an account that is disabled, is refused by the database whatever the code that sent it did.
-- The tombstone a delete leaves (it tells a phone that the object is gone) is guarded the same way, so that nobody can make one for what they did not delete.
-- Other roles (the DAV service, which has checked the password of the person itself, the admin web, the migrator) are not asked: the guard is for the role that acts on a person's behalf by a session.
CREATE FUNCTION rs_dav_actor_guard() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
  actor text := current_setting('rusty.actor', true);
  coll bigint;
  owner bigint;
BEGIN
  IF current_user = 'rusty_webmail' THEN
    coll := CASE TG_OP WHEN 'DELETE' THEN OLD.collection_id ELSE NEW.collection_id END;
    SELECT c.account_id INTO owner FROM dav_collections c WHERE c.id = coll;
    IF actor IS NULL OR actor !~ '^[0-9]{1,18}$' OR owner IS NULL OR actor::bigint <> owner
       OR NOT EXISTS (SELECT 1 FROM accounts a WHERE a.id = owner AND a.status = 'active') THEN
      RAISE EXCEPTION 'a delete is the owner''s to make' USING ERRCODE = 'RS002';
    END IF;
  END IF;
  IF TG_OP = 'DELETE' THEN
    RETURN OLD;
  END IF;
  RETURN NEW;
END;
$$;

CREATE TRIGGER dav_objects_delete_guard BEFORE DELETE ON dav_objects FOR EACH ROW EXECUTE FUNCTION rs_dav_actor_guard();
CREATE TRIGGER dav_tombstones_guard BEFORE INSERT OR UPDATE ON dav_tombstones FOR EACH ROW EXECUTE FUNCTION rs_dav_actor_guard();
-- Additive: a binary of the previous schema never reads what this adds, and what it adds changes nothing for the roles that were not asked before.
INSERT INTO schema_compat (version, min_binary) VALUES (61, 60);
