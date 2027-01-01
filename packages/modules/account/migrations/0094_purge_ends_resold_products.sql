-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION account_end_sold_before_purge() RETURNS uuid[]
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_subs uuid[];
BEGIN
  IF t.account_id IS NULL OR t.sub_account_id IS NOT NULL OR t.principal_kind IS DISTINCT FROM 'system' THEN
    RAISE EXCEPTION 'only the platform''s own jobs end what a purge would forget, at the Account''s scope' USING ERRCODE = 'insufficient_privilege';
  END IF;
  WITH places AS (
    SELECT s.id, s.name, b.payment_account_id
      FROM public.sub_accounts s
      JOIN public.accounts a ON a.id = s.account_id
      LEFT JOIN public.brand_settings b ON b.account_id = s.account_id AND b.brand_id = s.brand_id
     WHERE s.account_id = t.account_id AND s.purged_at IS NULL AND (s.deleted_at <= now() - tenancy.trash_time() OR a.closed_at <= now() - interval '30 days')
  ), resold AS (
    UPDATE public.resale_subscriptions r SET status = 'ended', cancel_at = now(), version = r.version + 1
      FROM places p WHERE r.account_id = t.account_id AND r.sub_account_id = p.id AND r.status NOT IN ('cancelling', 'ended')
    RETURNING r.id, p.id AS sub_account_id, p.name, r.checkout_id, r.provider_subscription_id, coalesce(r.payment_account_id, p.payment_account_id) AS payment_account_id
  ), plans AS (
    UPDATE public.plan_subscriptions r SET status = 'ended', cancel_at = now(), version = r.version + 1
      FROM places p WHERE r.account_id = t.account_id AND r.sub_account_id = p.id AND r.status NOT IN ('cancelling', 'ended')
    RETURNING r.id, p.id AS sub_account_id, p.name, r.signup_checkout_id AS checkout_id,
              CASE WHEN r.provider_subscription_account_id = r.payment_account_id THEN r.provider_subscription_id END AS provider_subscription_id, r.payment_account_id
  ), gone AS (
    SELECT 'resale-subscription' AS kind, r.* FROM resold r UNION ALL SELECT 'plan-subscription', p.* FROM plans p
  ), asked AS (
    INSERT INTO engine.scheduled_event (sub_account_id, account_id, key, type, data, run_at, tool)
    SELECT NULL, t.account_id, 'client-plans.handover-provider-end:' || g.id || ':' || g.payment_account_id, 'client-plans.handover-provider-end',
           jsonb_build_object('tries', 0, 'subscriptions', jsonb_build_array(jsonb_build_object(
             'kind', g.kind,
             'id', g.id,
             'client', g.name,
             'paymentAccountId', g.payment_account_id,
             'references', jsonb_build_array(jsonb_build_object('kind', 'subscription', 'id', g.id))
               || CASE WHEN g.checkout_id IS NULL THEN '[]'::jsonb ELSE jsonb_build_array(jsonb_build_object('kind', 'checkout', 'id', g.checkout_id)) END,
             'providerSubscriptionId', g.provider_subscription_id,
             'atPeriodEnd', false))),
           now(), 'client-plans.handover.provider-end'
      FROM gone g WHERE g.payment_account_id IS NOT NULL
    ON CONFLICT (sub_account_id, account_id, key) DO UPDATE SET data = excluded.data, run_at = excluded.run_at, event_id = NULL, attempts = 0
  )
  SELECT array_agg(DISTINCT sub_account_id) INTO v_subs FROM gone;
  RETURN coalesce(v_subs, '{}'::uuid[]);
END
$$;
REVOKE ALL ON FUNCTION account_end_sold_before_purge() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION account_end_sold_before_purge() TO mados_app;
