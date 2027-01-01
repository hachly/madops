-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE opportunity_exports ADD COLUMN opportunity_ids uuid[] NOT NULL DEFAULT '{}';

CREATE FUNCTION public.opportunities_erase(p_sub_account uuid, p_account uuid, p_contact uuid) RETURNS void
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_ids uuid[];
  v_id uuid;
  v_gone uuid[] := '{}';
  v_more uuid[];
  v_keys text[];
BEGIN
  WITH blanked AS (
    UPDATE public.opportunities o SET name = 'Erased', source = NULL, updated_at = now()
     WHERE o.sub_account_id = p_sub_account AND o.account_id = p_account AND o.contact_id = p_contact
     RETURNING o.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_ids FROM blanked;
  FOREACH v_id IN ARRAY v_ids LOOP
    SELECT erased_ids INTO v_more FROM public.record_erase_shared(p_sub_account, p_account, v_id);
    v_gone := v_gone || v_id || v_more;
  END LOOP;
  WITH gone AS (
    UPDATE public.owned_files f SET name = 'erased', deleted_at = coalesce(f.deleted_at, now()), version = f.version + 1
     WHERE f.sub_account_id = p_sub_account AND f.account_id = p_account AND f.id IN (
       SELECT e.file_id FROM public.opportunity_exports e
        WHERE e.sub_account_id = p_sub_account AND e.account_id = p_account AND e.opportunity_ids && v_ids AND e.file_id IS NOT NULL)
     RETURNING f.id, f.storage_key)
  SELECT v_gone || coalesce(array_agg(id), '{}'), coalesce(array_agg(storage_key), '{}') INTO v_gone, v_keys FROM gone;
  UPDATE public.record_file_blobs SET content = '\x'::bytea
   WHERE sub_account_id = p_sub_account AND account_id = p_account AND storage_key = ANY (v_keys);
  PERFORM public.contact_erasure_blank(p_sub_account, p_account, p_contact, v_gone);
END
$$;
REVOKE ALL ON FUNCTION public.opportunities_erase(uuid, uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.opportunities_erase(uuid, uuid, uuid) TO mados_app;

CREATE FUNCTION public.opportunities_forget_erased() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
BEGIN
  PERFORM public.opportunities_erase(NEW.sub_account_id, NEW.account_id, NEW.contact_id);
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION public.opportunities_forget_erased() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.opportunities_forget_erased() TO mados_app;

CREATE TRIGGER opportunities_forget_erased AFTER INSERT ON public.contact_erasures
  FOR EACH ROW EXECUTE FUNCTION public.opportunities_forget_erased();

SELECT public.opportunities_erase(sub_account_id, account_id, contact_id) FROM contact_erasures;
UPDATE contact_erasures e SET completed_at = NULL
 WHERE EXISTS (SELECT 1 FROM opportunities o WHERE o.sub_account_id = e.sub_account_id AND o.account_id = e.account_id AND o.contact_id = e.contact_id);
