-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.account_handover_accept(p_id uuid) RETURNS TABLE (handover_version bigint, app_ids uuid[])
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_me uuid := tenancy.account_id();
  v_row public.handovers%ROWTYPE;
  v_apps uuid[];
  v_version bigint;
  v_plans jsonb;
BEGIN
  SELECT * INTO v_row FROM public.handovers WHERE account_id = v_me AND id = p_id FOR UPDATE;
  IF NOT FOUND OR v_row.status <> 'open' OR v_row.to_account_id IS DISTINCT FROM v_me THEN
    RETURN QUERY SELECT NULL::bigint, ARRAY[]::uuid[];
    RETURN;
  END IF;
  SELECT coalesce(array_agg(DISTINCT lower(substr(r.product_key, 5))::uuid), ARRAY[]::uuid[]) INTO v_apps
    FROM public.resale_subscriptions r
   WHERE r.account_id = v_row.from_account_id AND r.sub_account_id = v_row.client_id AND r.status <> 'ended'
     AND r.product_key ~* '^app:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$';
  SELECT coalesce(jsonb_agg(jsonb_build_object(
           'id', s.id,
           'paymentAccountId', s.payment_account_id,
           'references', jsonb_build_array(jsonb_build_object('kind', 'subscription', 'id', s.id))
             || CASE WHEN s.signup_checkout_id IS NULL THEN '[]'::jsonb ELSE jsonb_build_array(jsonb_build_object('kind', 'checkout', 'id', s.signup_checkout_id)) END,
           'providerSubscriptionId', CASE WHEN s.provider_subscription_account_id = s.payment_account_id THEN s.provider_subscription_id END)), '[]'::jsonb)
    INTO v_plans
    FROM public.plan_subscriptions s
   WHERE s.account_id = v_row.from_account_id AND s.sub_account_id = v_row.client_id AND s.status <> 'ended';
  v_version := public.account_handover_status(p_id, 'open', 'accepted');
  IF v_version IS NOT NULL AND jsonb_array_length(v_plans) > 0 THEN
    INSERT INTO engine.scheduled_event (sub_account_id, account_id, key, type, data, run_at, tool)
    VALUES (NULL, v_row.from_account_id, 'client-plans.handover-provider-end:' || p_id, 'client-plans.handover-provider-end',
            jsonb_build_object('handoverId', p_id, 'subscriptions', v_plans), now(), 'client-plans.handover.provider-end')
    ON CONFLICT DO NOTHING;
  END IF;
  RETURN QUERY SELECT v_version, CASE WHEN v_version IS NULL THEN ARRAY[]::uuid[] ELSE v_apps END;
END
$$;

INSERT INTO engine.due_tools (tool, why, planned_by, planned_by_kinds) VALUES
  ('client-plans.handover.provider-end', 'A handover ends the old Account''s Client plan subscriptions at the payment provider, as their own cancel would.',
   '{handovers.accept}', '{}');

CREATE FUNCTION public.account_handed_over_subscription(p_subscription text, p_provider_subscription text, p_checkout text)
  RETURNS TABLE (id uuid, sub_account_id uuid, currency text)
  LANGUAGE plpgsql
  STABLE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
BEGIN
  IF t.account_id IS NULL OR t.principal_kind IS DISTINCT FROM 'provider' THEN
    RETURN;
  END IF;
  RETURN QUERY
    SELECT s.id, s.sub_account_id, s.price->>'currency'
      FROM public.plan_subscriptions s
     WHERE s.account_id = t.account_id AND s.status = 'ended'
       AND NOT EXISTS (SELECT 1 FROM public.sub_accounts a WHERE a.id = s.sub_account_id AND a.account_id = s.account_id)
       AND ((p_subscription IS NOT NULL AND s.id::text = p_subscription)
         OR (p_provider_subscription IS NOT NULL AND s.provider_subscription_id = p_provider_subscription)
         OR (p_checkout IS NOT NULL AND s.signup_checkout_id = p_checkout))
     LIMIT 1;
END
$$;
REVOKE ALL ON FUNCTION public.account_handed_over_subscription(text, text, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.account_handed_over_subscription(text, text, text) TO mados_app;
