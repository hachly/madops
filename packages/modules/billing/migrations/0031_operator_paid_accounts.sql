-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE public.accounts ADD COLUMN operator_trial_days int CHECK (operator_trial_days BETWEEN 0 AND 3650);

CREATE OR REPLACE FUNCTION billing.no_plan_refusal(p_account_id uuid) RETURNS text
  LANGUAGE plpgsql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_paid boolean := EXISTS (SELECT 1 FROM public.accounts a WHERE a.id = p_account_id AND a.operator_trial_days IS NOT NULL);
BEGIN
  IF EXISTS (SELECT 1 FROM billing.plans)
     AND (v_paid OR EXISTS (SELECT 1 FROM public.account_creations c WHERE c.id = p_account_id AND c.made_by = 'signup'))
     AND NOT EXISTS (SELECT 1 FROM billing.accounts b WHERE b.account_id = p_account_id AND b.status IN ('trialing', 'active', 'past_due')
                      AND NOT (v_paid AND billing.plan_is_free(b.plan_id))) THEN
    RETURN 'Start a Plan to add Sub-accounts.';
  END IF;
  RETURN NULL;
END
$$;

CREATE OR REPLACE FUNCTION billing.start_trial(p_account_id uuid, p_plan_id text) RETURNS void
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v billing.plans;
  v_at timestamptz := billing.now();
  v_days int;
BEGIN
  PERFORM billing.require_own(p_account_id);
  SELECT * INTO v FROM billing.plans WHERE id = p_plan_id;
  v_days := CASE WHEN billing.plan_is_free(p_plan_id) THEN 0
                 ELSE coalesce((SELECT a.operator_trial_days FROM public.accounts a WHERE a.id = p_account_id), v.trial_days) END;
  IF v.id IS NULL OR v_days = 0 THEN
    RAISE EXCEPTION 'Plan % has no trial', p_plan_id USING ERRCODE = 'insufficient_privilege';
  END IF;
  UPDATE billing.accounts a
     SET status = 'trialing', plan_id = p_plan_id, started_at = coalesce(started_at, v_at), trial_started_at = v_at,
         trial_ends_at = v_at + make_interval(days => v_days), trial_used = true, anchor = NULL, period_start = NULL, period_end = NULL,
         allowance = coalesce(v.included_sub_accounts, 0), cancel_at = NULL, past_due_since = NULL, suspends_at = NULL
   WHERE account_id = p_account_id AND NOT trial_used
     AND (status IN ('none', 'ended') OR (status = 'active' AND billing.plan_is_free(a.plan_id)));
  IF NOT FOUND THEN
    RAISE EXCEPTION 'a trial is once per Account, with no paid Plan running' USING ERRCODE = 'insufficient_privilege';
  END IF;
END
$$;
