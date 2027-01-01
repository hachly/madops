-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE rebilling_settings DROP CONSTRAINT rebilling_settings_item_check;
ALTER TABLE rebilling_settings ADD CONSTRAINT rebilling_settings_item_check
  CHECK (item IN ('texts', 'calls', 'email', 'ai', 'numbers', 'registrations'));

INSERT INTO rebilling_settings (account_id, id, target_kind, target_id, item, rebill, markup_bps, currency)
SELECT account_id, gen_random_uuid(), target_kind, target_id, 'registrations', rebill, markup_bps, currency
  FROM rebilling_settings WHERE item = 'numbers' AND rebill IS NOT NULL
ON CONFLICT (account_id, target_kind, target_id, item) DO NOTHING;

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
  ), held AS (
    SELECT DISTINCT ON (r.item) r.item, r.rebill, r.markup_bps, c.currency, r.target_kind AS source
      FROM rebilling_settings r CROSS JOIN client c
     WHERE r.account_id = p_account_id
       AND r.rebill IS NOT NULL
       AND ((r.target_kind = 'sub-account' AND r.target_id = p_sub_account_id)
         OR (r.target_kind = 'client-plan' AND r.target_id = c.plan_id)
         OR (r.target_kind = 'brand' AND r.target_id = c.brand_id))
     ORDER BY r.item, CASE r.target_kind WHEN 'sub-account' THEN 0 WHEN 'client-plan' THEN 1 ELSE 2 END
  )
  SELECT h.item, h.rebill, h.markup_bps, h.currency, h.source FROM held h
  UNION ALL
  SELECT 'registrations', true, 10000, n.currency, n.source FROM held n
   WHERE n.item = 'numbers' AND n.rebill AND NOT EXISTS (SELECT 1 FROM held WHERE held.item = 'registrations')
$$;
