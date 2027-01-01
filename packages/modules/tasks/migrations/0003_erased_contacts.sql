-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.tasks_erase(p_sub_account uuid, p_account uuid, p_contact uuid) RETURNS integer
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_theirs uuid[];
  v_ids uuid[];
  v_series uuid[];
  v_id uuid;
  v_gone uuid[] := '{}';
  v_more uuid[];
BEGIN
  SELECT e.contact_id || e.object_ids INTO v_theirs FROM public.contact_erasures e
   WHERE e.sub_account_id = p_sub_account AND e.account_id = p_account AND e.contact_id = p_contact;
  WITH RECURSIVE theirs AS (
    SELECT t.id FROM public.tasks t
     WHERE t.sub_account_id = p_sub_account AND t.account_id = p_account AND t.record_ids && v_theirs AND t.record_ids <@ v_theirs
    UNION
    SELECT t.id FROM theirs p JOIN public.tasks t ON t.sub_account_id = p_sub_account AND t.account_id = p_account AND t.parent_id = p.id
     WHERE t.record_ids <@ v_theirs)
  SELECT coalesce(array_agg(id), '{}') INTO v_ids FROM theirs;
  UPDATE public.tasks t SET title = 'Erased', description = ''
   WHERE t.sub_account_id = p_sub_account AND t.account_id = p_account AND t.id = ANY (v_ids);
  FOREACH v_id IN ARRAY v_ids LOOP
    SELECT erased_ids INTO v_more FROM public.record_erase_shared(p_sub_account, p_account, v_id);
    v_gone := v_gone || v_id || v_more;
  END LOOP;
  WITH blanked AS (
    UPDATE public.task_series s SET title = 'Erased', description = '', active = false, next_at = NULL, deleted_at = coalesce(s.deleted_at, now()), version = s.version + 1
     WHERE s.sub_account_id = p_sub_account AND s.account_id = p_account AND s.record_ids && v_theirs AND s.record_ids <@ v_theirs
     RETURNING s.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_series FROM blanked;
  UPDATE public.tasks t SET record_ids = ARRAY(SELECT r FROM unnest(t.record_ids) WITH ORDINALITY AS x(r, n) WHERE r <> ALL (v_theirs) ORDER BY n)
   WHERE t.sub_account_id = p_sub_account AND t.account_id = p_account AND t.record_ids && v_theirs AND t.id <> ALL (v_ids);
  UPDATE public.task_series s SET record_ids = ARRAY(SELECT r FROM unnest(s.record_ids) WITH ORDINALITY AS x(r, n) WHERE r <> ALL (v_theirs) ORDER BY n), version = s.version + 1
   WHERE s.sub_account_id = p_sub_account AND s.account_id = p_account AND s.record_ids && v_theirs AND s.id <> ALL (v_series);
  v_gone := v_gone || v_series;
  PERFORM public.contact_erasure_blank(p_sub_account, p_account, p_contact, v_gone);
  RETURN cardinality(v_gone);
END
$$;
REVOKE ALL ON FUNCTION public.tasks_erase(uuid, uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.tasks_erase(uuid, uuid, uuid) TO mados_app;

CREATE FUNCTION public.tasks_forget_erased() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
BEGIN
  PERFORM public.tasks_erase(NEW.sub_account_id, NEW.account_id, NEW.contact_id);
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION public.tasks_forget_erased() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.tasks_forget_erased() TO mados_app;

CREATE TRIGGER tasks_forget_erased AFTER INSERT ON public.contact_erasures
  FOR EACH ROW EXECUTE FUNCTION public.tasks_forget_erased();

DO $$
DECLARE
  e record;
BEGIN
  FOR e IN SELECT sub_account_id, account_id, contact_id FROM contact_erasures LOOP
    IF public.tasks_erase(e.sub_account_id, e.account_id, e.contact_id) > 0 THEN
      UPDATE contact_erasures SET completed_at = NULL
       WHERE sub_account_id = e.sub_account_id AND account_id = e.account_id AND contact_id = e.contact_id;
    END IF;
  END LOOP;
END
$$;
