-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.workflows_scrubbed_log(p_log jsonb) RETURNS jsonb
  LANGUAGE sql IMMUTABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT coalesce(jsonb_agg(
             CASE WHEN jsonb_typeof(e.value) = 'object'
                  THEN e.value || '{"input": null, "output": null, "reason": null}'::jsonb
                       || CASE WHEN e.value ? 'printed' THEN '{"printed": []}'::jsonb ELSE '{}'::jsonb END
                  ELSE e.value END
             ORDER BY e.n), '[]'::jsonb)
      FROM jsonb_array_elements(p_log) WITH ORDINALITY AS e(value, n)
  $$;
REVOKE ALL ON FUNCTION public.workflows_scrubbed_log(jsonb) FROM PUBLIC;

CREATE FUNCTION public.workflows_erased_run_lines(p_contact uuid) RETURNS integer
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_lines integer;
BEGIN
  IF t.principal_kind IS DISTINCT FROM 'system' OR t.account_id IS NULL OR t.sub_account_id IS NULL THEN
    RAISE EXCEPTION 'only the platform''s erasure jobs scrub an erased Contact''s run lines' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF p_contact IS NULL OR NOT public.contact_erasure_recorded(t.sub_account_id, t.account_id, p_contact) THEN
    RETURN 0;
  END IF;
  UPDATE public.activity_log_lines l
     SET before = CASE WHEN jsonb_typeof(l.before -> 'log') = 'array' THEN jsonb_set(l.before, '{log}', public.workflows_scrubbed_log(l.before -> 'log')) ELSE l.before END,
         after = CASE WHEN jsonb_typeof(l.after -> 'log') = 'array' THEN jsonb_set(l.after, '{log}', public.workflows_scrubbed_log(l.after -> 'log')) ELSE l.after END
   WHERE l.account_id = t.account_id AND l.sub_account_id = t.sub_account_id AND l.record_kind = 'workflow-enrollment'
     AND (jsonb_typeof(l.before -> 'log') = 'array' OR jsonb_typeof(l.after -> 'log') = 'array')
     AND l.record_id IN (
       SELECT e.id FROM public.workflow_enrollments e
        WHERE e.sub_account_id = t.sub_account_id AND e.account_id = t.account_id AND e.record_id = p_contact);
  GET DIAGNOSTICS v_lines = ROW_COUNT;
  RETURN v_lines;
END
$$;
REVOKE ALL ON FUNCTION public.workflows_erased_run_lines(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.workflows_erased_run_lines(uuid) TO mados_app;
