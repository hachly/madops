-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE records DROP CONSTRAINT records_kind_check;
ALTER TABLE records ADD CONSTRAINT records_kind_check CHECK (
  kind ~ '^(contact|company|opportunity|task|project|ticket|booking|product|prospect|affiliate|custom:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$'
);

ALTER TABLE custom_fields DROP CONSTRAINT custom_fields_kind_check;
ALTER TABLE custom_fields ADD CONSTRAINT custom_fields_kind_check CHECK (
  kind ~ '^(contact|company|opportunity|task|project|ticket|product|prospect|affiliate|custom:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$'
);

INSERT INTO records (sub_account_id, account_id, kind, id, version, created_at, deleted_at)
SELECT a.sub_account_id, a.account_id, 'affiliate', a.id, a.version, a.created_at, a.deleted_at FROM affiliates a
ON CONFLICT DO NOTHING;
INSERT INTO record_state (sub_account_id, account_id, record_id, kind)
SELECT a.sub_account_id, a.account_id, a.id, 'affiliate' FROM affiliates a
ON CONFLICT DO NOTHING;

CREATE FUNCTION affiliates_make_record() RETURNS trigger
  LANGUAGE plpgsql
  AS $$
BEGIN
  INSERT INTO records (sub_account_id, account_id, kind, id, created_at)
  VALUES (NEW.sub_account_id, NEW.account_id, 'affiliate', NEW.id, NEW.created_at)
  ON CONFLICT DO NOTHING;
  RETURN NEW;
END
$$;
CREATE TRIGGER affiliates_make_record BEFORE INSERT ON affiliates FOR EACH ROW EXECUTE FUNCTION affiliates_make_record();

CREATE FUNCTION affiliates_follow_record_trash() RETURNS trigger
  LANGUAGE plpgsql
  AS $$
BEGIN
  UPDATE affiliates SET deleted_at = NEW.deleted_at, updated_at = now()
  WHERE sub_account_id = NEW.sub_account_id AND account_id = NEW.account_id AND id = NEW.id;
  RETURN NULL;
END
$$;
CREATE TRIGGER affiliates_follow_record_trash AFTER UPDATE OF deleted_at ON records
  FOR EACH ROW WHEN (OLD.kind = 'affiliate' AND OLD.deleted_at IS DISTINCT FROM NEW.deleted_at)
  EXECUTE FUNCTION affiliates_follow_record_trash();
