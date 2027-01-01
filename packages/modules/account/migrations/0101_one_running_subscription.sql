-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.running_client_subscription(p_account_id uuid, p_sub_account_id uuid) RETURNS uuid
LANGUAGE sql STABLE SET search_path = public, pg_temp AS $$
  SELECT p.id FROM plan_subscriptions p
   WHERE p.account_id = p_account_id AND p.sub_account_id = p_sub_account_id
     AND (p.status <> 'awaiting-payment'
          OR ((p.price->>'amountMicros')::numeric = 0 AND p.override_price IS NULL AND p.coupon IS NULL
              AND EXISTS (SELECT 1 FROM client_plans c WHERE c.account_id = p.account_id AND c.id = p.client_plan_id
                             AND coalesce((c.setup_fee->>'amountMicros')::numeric, 0) = 0)))
     AND (p.status <> 'ended' OR p.cancel_at > now())
   ORDER BY p.created_at DESC LIMIT 1
$$;
REVOKE ALL ON FUNCTION public.running_client_subscription(uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.running_client_subscription(uuid, uuid) TO mados_app, mados_migrator;

CREATE OR REPLACE FUNCTION public.running_client_plan(p_account_id uuid, p_sub_account_id uuid) RETURNS uuid
LANGUAGE sql STABLE SET search_path = public, pg_temp AS $$
  SELECT p.client_plan_id FROM plan_subscriptions p
   WHERE p.account_id = p_account_id AND p.sub_account_id = p_sub_account_id
     AND p.id = public.running_client_subscription(p_account_id, p_sub_account_id)
$$;

CREATE OR REPLACE FUNCTION public.account_plan_seats(p_account uuid, p_sub_account uuid)
  RETURNS TABLE (seats integer, users integer, waiting integer)
  LANGUAGE plpgsql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  RETURN QUERY
    SELECT coalesce(
             (SELECT c.users_limit FROM public.client_settings c WHERE c.account_id = p_account AND c.sub_account_id = p_sub_account),
             (SELECT CASE WHEN p.per_seat AND s.status <> 'ended' THEN NULL ELSE s.seats END
                FROM public.plan_subscriptions s
                JOIN public.client_plans p ON p.account_id = s.account_id AND p.id = s.client_plan_id
               WHERE s.account_id = p_account AND s.sub_account_id = p_sub_account
                 AND s.id = public.running_client_subscription(p_account, p_sub_account))),
           (SELECT pg_catalog.count(DISTINCT u.id)::integer FROM public.users u
             WHERE u.account_id = p_account AND u.deactivated_at IS NULL
               AND EXISTS (SELECT 1 FROM public.user_reach r WHERE r.account_id = u.account_id AND r.user_id = u.id AND r.sub_account_id = p_sub_account)
               AND NOT EXISTS (SELECT 1 FROM public.account_user_roles a WHERE a.account_id = u.account_id AND a.user_id = u.id AND a.built_in IN ('owner', 'admin'))),
           (SELECT pg_catalog.count(*)::integer FROM public.platform_objects o
             WHERE o.account_id = p_account AND o.sub_account_id = p_sub_account AND o.kind = 'invitation' AND o.deleted_at IS NULL
               AND o.data ->> 'status' = 'waiting' AND (o.data ->> 'expiresAt')::timestamptz > pg_catalog.now());
END
$$;
