-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.running_client_plan(p_account_id uuid, p_sub_account_id uuid) RETURNS uuid
LANGUAGE sql STABLE SET search_path = public, pg_temp AS $$
  SELECT p.client_plan_id FROM plan_subscriptions p
   WHERE p.account_id = p_account_id AND p.sub_account_id = p_sub_account_id
     AND p.status <> 'awaiting-payment' AND (p.status <> 'ended' OR p.cancel_at > now())
   ORDER BY p.created_at DESC LIMIT 1
$$;
REVOKE ALL ON FUNCTION public.running_client_plan(uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.running_client_plan(uuid, uuid) TO mados_app, mados_migrator;

CREATE OR REPLACE FUNCTION public.rebilling_terms(p_account_id uuid, p_sub_account_id uuid)
RETURNS TABLE (item text, rebill boolean, markup_bps integer, currency text, source text)
LANGUAGE sql STABLE SET search_path = public, pg_temp AS $$
  WITH client AS (
    SELECT s.brand_id,
           public.running_client_plan(s.account_id, s.id) AS plan_id,
           coalesce(
             (SELECT o.currency FROM rebilling_settings o
               WHERE o.account_id = s.account_id AND o.target_kind = 'sub-account' AND o.target_id = s.id AND o.currency IS NOT NULL
               ORDER BY o.item LIMIT 1),
             (SELECT cs.currency FROM client_settings cs WHERE cs.account_id = s.account_id AND cs.sub_account_id = s.id),
             'USD') AS currency
      FROM sub_accounts s JOIN tenancy.account_plan_features f ON f.account_id = s.account_id AND f.rebilling
     WHERE s.account_id = p_account_id AND s.id = p_sub_account_id
  )
  SELECT DISTINCT ON (r.item) r.item, r.rebill, r.markup_bps, c.currency, r.target_kind
    FROM rebilling_settings r CROSS JOIN client c
   WHERE r.account_id = p_account_id
     AND r.rebill IS NOT NULL
     AND ((r.target_kind = 'sub-account' AND r.target_id = p_sub_account_id)
       OR (r.target_kind = 'client-plan' AND r.target_id = c.plan_id)
       OR (r.target_kind = 'brand' AND r.target_id = c.brand_id))
   ORDER BY r.item, CASE r.target_kind WHEN 'sub-account' THEN 0 WHEN 'client-plan' THEN 1 ELSE 2 END
$$;

UPDATE engine.due_tools SET planned_by = planned_by || '{client-plans.assign}' WHERE tool = 'client-plans.handover.provider-end';
