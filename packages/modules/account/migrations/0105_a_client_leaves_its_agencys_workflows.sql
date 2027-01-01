-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.account_sub_account_leaves() RETURNS trigger
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_sub uuid := NEW.sub_account_id;
  v_from uuid;
  v_name text;
  v_account text;
BEGIN
  SELECT s.account_id, s.name, a.name INTO v_from, v_name, v_account
    FROM public.sub_accounts s JOIN public.accounts a ON a.id = s.account_id WHERE s.id = v_sub;
  IF EXISTS (SELECT 1 FROM public.sending_business_uses u
              WHERE u.account_id = v_from AND v_sub IN (u.sub_account_id, u.sending_business_id) AND u.sub_account_id <> u.sending_business_id) THEN
    RAISE EXCEPTION '% can''t move yet: it shares its Sending business with another Sub-account of %. Ask % to have support end that, then accept again. Nothing moved.', v_name, v_account, v_account
      USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF EXISTS (SELECT 1 FROM public.sub_account_user_roles p JOIN public.roles r ON r.account_id = p.account_id AND r.id = p.role_id AND r.sub_account_id IS NULL
              WHERE p.sub_account_id = v_sub AND p.account_id = v_from
                AND NOT EXISTS (SELECT 1 FROM public.account_user_roles o WHERE o.account_id = v_from AND o.user_id = p.user_id)) THEN
    RAISE EXCEPTION '% can''t move yet: someone in it has a Role that belongs to %. Ask % to give them another Role, then accept again. Nothing moved.', v_name, v_account, v_account
      USING ERRCODE = 'insufficient_privilege';
  END IF;

  PERFORM 1 FROM public.records r WHERE r.sub_account_id = v_sub AND r.account_id = v_from
    AND r.id IN (SELECT e.record_id FROM public.workflow_enrollments e WHERE e.sub_account_id = v_sub AND e.account_id = v_from AND e.status = 'active') ORDER BY r.id FOR UPDATE;
  PERFORM 1 FROM public.workflow_enrollments e WHERE e.sub_account_id = v_sub AND e.account_id = v_from AND e.status = 'active' ORDER BY e.id FOR UPDATE;
  PERFORM 1 FROM engine.pending p WHERE p.sub_account_id = v_sub AND p.account_id = v_from ORDER BY p.enrollment_id FOR UPDATE;

  DELETE FROM engine.scheduled_event stray
   WHERE stray.sub_account_id = v_sub AND stray.account_id <> v_from
     AND EXISTS (SELECT 1 FROM engine.scheduled_event kept
                  WHERE kept.sub_account_id = v_sub AND kept.key = stray.key AND (kept.account_id = v_from OR kept.account_id < stray.account_id));
  UPDATE engine.scheduled_event SET account_id = v_from WHERE sub_account_id = v_sub AND account_id <> v_from;
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION public.account_sub_account_leaves() FROM PUBLIC;
CREATE TRIGGER account_sub_account_leaves AFTER INSERT ON tenancy.moving FOR EACH ROW EXECUTE FUNCTION public.account_sub_account_leaves();

CREATE FUNCTION public.account_sub_account_left() RETURNS trigger
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_runs uuid[];
BEGIN
  DELETE FROM engine.pending p USING engine.workflow_version v
   WHERE p.sub_account_id = NEW.id AND v.account_id = OLD.account_id AND v.id = p.workflow_version_id AND v.sub_account_id IS NULL;
  DELETE FROM public.workflow_approval_requests x USING public.workflows w
   WHERE x.sub_account_id = NEW.id AND w.account_id = OLD.account_id AND w.id = x.workflow_id AND w.sub_account_id IS NULL;
  DELETE FROM public.workflow_test_runs x USING public.workflows w
   WHERE x.sub_account_id = NEW.id AND w.account_id = OLD.account_id AND w.id = x.workflow_id AND w.sub_account_id IS NULL;
  DELETE FROM public.workflow_drip_batches x USING public.workflows w
   WHERE x.sub_account_id = NEW.id AND w.account_id = OLD.account_id AND w.id = x.workflow_id AND w.sub_account_id IS NULL;
  WITH gone AS (
    DELETE FROM public.workflow_enrollments x USING public.workflows w
     WHERE x.sub_account_id = NEW.id AND w.account_id = OLD.account_id AND w.id = x.workflow_id AND w.sub_account_id IS NULL
    RETURNING x.id)
  SELECT array_agg(id) INTO v_runs FROM gone;
  UPDATE public.activity_log_lines l
     SET before = CASE WHEN jsonb_typeof(l.before -> 'log') = 'array' THEN jsonb_set(l.before, '{log}', public.workflows_scrubbed_log(l.before -> 'log')) ELSE l.before END,
         after = CASE WHEN jsonb_typeof(l.after -> 'log') = 'array' THEN jsonb_set(l.after, '{log}', public.workflows_scrubbed_log(l.after -> 'log')) ELSE l.after END
   WHERE l.account_id = NEW.account_id AND l.sub_account_id = NEW.id AND l.record_kind = 'workflow-enrollment' AND l.record_id = ANY (v_runs);
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION public.account_sub_account_left() FROM PUBLIC;
CREATE TRIGGER account_sub_account_left AFTER UPDATE OF account_id ON public.sub_accounts
  FOR EACH ROW WHEN (OLD.account_id IS DISTINCT FROM NEW.account_id) EXECUTE FUNCTION public.account_sub_account_left();
