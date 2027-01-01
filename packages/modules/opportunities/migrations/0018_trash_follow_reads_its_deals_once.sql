-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION opportunities_follow_record_trash() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  theirs uuid[];
BEGIN
  IF NEW.deleted_at IS NOT NULL AND OLD.deleted_at IS NULL THEN
    theirs := ARRAY(SELECT o.id FROM public.opportunities o
                     WHERE o.sub_account_id = NEW.sub_account_id AND o.account_id = NEW.account_id
                       AND (o.contact_id = NEW.id OR o.company_id = NEW.id));
    PERFORM 1 FROM public.records r
     WHERE r.sub_account_id = NEW.sub_account_id AND r.account_id = NEW.account_id AND r.id = ANY (theirs)
     ORDER BY r.id FOR NO KEY UPDATE;
    WITH taken AS (
      UPDATE public.opportunities o SET trashed_with = NEW.id
      FROM public.records r
      WHERE o.sub_account_id = NEW.sub_account_id AND o.account_id = NEW.account_id
        AND (o.contact_id = NEW.id OR o.company_id = NEW.id)
        AND r.sub_account_id = o.sub_account_id AND r.account_id = o.account_id AND r.id = o.id AND r.deleted_at IS NULL
      RETURNING o.id
    )
    UPDATE public.records r SET deleted_at = NEW.deleted_at, version = r.version + 1
    FROM taken WHERE r.sub_account_id = NEW.sub_account_id AND r.account_id = NEW.account_id AND r.id = taken.id;
  ELSIF NEW.deleted_at IS NULL AND OLD.deleted_at IS NOT NULL THEN
    theirs := ARRAY(SELECT o.id FROM public.opportunities o
                     WHERE o.sub_account_id = NEW.sub_account_id AND o.account_id = NEW.account_id AND o.trashed_with = NEW.id);
    PERFORM 1 FROM public.records r
     WHERE r.sub_account_id = NEW.sub_account_id AND r.account_id = NEW.account_id AND r.id = ANY (theirs)
     ORDER BY r.id FOR NO KEY UPDATE;
    WITH back AS (
      UPDATE public.opportunities o SET trashed_with = NULL
      WHERE o.sub_account_id = NEW.sub_account_id AND o.account_id = NEW.account_id AND o.trashed_with = NEW.id
      RETURNING o.id
    )
    UPDATE public.records r SET deleted_at = NULL, version = r.version + 1
    FROM back WHERE r.sub_account_id = NEW.sub_account_id AND r.account_id = NEW.account_id AND r.id = back.id;
  END IF;
  RETURN NULL;
END
$$;
