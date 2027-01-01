-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.message_owns_its_file() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  UPDATE public.record_files SET owner_kind = 'message', owner_id = NEW.message_id
   WHERE sub_account_id = NEW.sub_account_id AND account_id = NEW.account_id AND id = NEW.file_id AND owner_kind IS NULL;
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION public.message_owns_its_file() FROM PUBLIC;
CREATE TRIGGER message_owns_its_file AFTER INSERT OR UPDATE OF message_id, file_id ON message_attachments
  FOR EACH ROW WHEN (NEW.message_id IS NOT NULL AND NEW.file_id IS NOT NULL) EXECUTE FUNCTION public.message_owns_its_file();

UPDATE record_files f SET owner_kind = 'message', owner_id = a.message_id
  FROM message_attachments a
 WHERE a.sub_account_id = f.sub_account_id AND a.account_id = f.account_id AND a.file_id = f.id AND a.message_id IS NOT NULL;
