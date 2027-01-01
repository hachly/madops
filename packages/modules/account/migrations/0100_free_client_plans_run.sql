-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.running_client_plan(p_account_id uuid, p_sub_account_id uuid) RETURNS uuid
LANGUAGE sql STABLE SET search_path = public, pg_temp AS $$
  SELECT p.client_plan_id FROM plan_subscriptions p
   WHERE p.account_id = p_account_id AND p.sub_account_id = p_sub_account_id
     AND (p.status <> 'awaiting-payment'
          OR ((p.price->>'amountMicros')::numeric = 0 AND p.override_price IS NULL AND p.coupon IS NULL
              AND EXISTS (SELECT 1 FROM client_plans c WHERE c.account_id = p.account_id AND c.id = p.client_plan_id
                             AND coalesce((c.setup_fee->>'amountMicros')::numeric, 0) = 0)))
     AND (p.status <> 'ended' OR p.cancel_at > now())
   ORDER BY p.created_at DESC LIMIT 1
$$;
