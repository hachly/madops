-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE workflow_enrollments ADD COLUMN contact_id uuid;
COMMENT ON COLUMN workflow_enrollments.contact_id IS 'The Contact that the run''s Opportunity, Ticket or other Record had when the run began. Null for a run about a Contact itself.';
INSERT INTO tenancy.merge_rules (relation, col, rule, why) VALUES
  ('public.workflow_enrollments', 'contact_id', 'moves', 'As the Opportunity, Ticket or affiliate the run is about does.');
INSERT INTO tenancy.erase_rules (relation, col, rule, why) VALUES
  ('public.workflow_enrollments', 'contact_id', 'module', 'workflows.enrollments.erase.follow ends them and empties their log, while the Record is still the Contact''s.');

CREATE OR REPLACE FUNCTION public.workflows_erased_run_lines(p_contact uuid) RETURNS integer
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
     AND (CASE WHEN jsonb_typeof(l.before -> 'log') = 'array' THEN l.before -> 'log' IS DISTINCT FROM public.workflows_scrubbed_log(l.before -> 'log') ELSE false END
       OR CASE WHEN jsonb_typeof(l.after -> 'log') = 'array' THEN l.after -> 'log' IS DISTINCT FROM public.workflows_scrubbed_log(l.after -> 'log') ELSE false END)
     AND l.record_id IN (
       SELECT e.id FROM public.workflow_enrollments e
        WHERE e.sub_account_id = t.sub_account_id AND e.account_id = t.account_id AND (e.record_id = p_contact OR e.contact_id = p_contact)
          AND e.record_id = ANY (ARRAY(SELECT p_contact
            UNION ALL SELECT o.id FROM public.opportunities o WHERE o.sub_account_id = t.sub_account_id AND o.account_id = t.account_id AND o.contact_id = p_contact
            UNION ALL SELECT k.id FROM public.tickets k WHERE k.sub_account_id = t.sub_account_id AND k.account_id = t.account_id AND k.contact_id = p_contact
            UNION ALL SELECT f.id FROM public.affiliates f WHERE f.sub_account_id = t.sub_account_id AND f.account_id = t.account_id AND f.contact_id = p_contact)));
  GET DIAGNOSTICS v_lines = ROW_COUNT;
  RETURN v_lines;
END
$$;
REVOKE ALL ON FUNCTION public.workflows_erased_run_lines(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.workflows_erased_run_lines(uuid) TO mados_app;
