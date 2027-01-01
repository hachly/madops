-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE plan_payments ADD COLUMN payment_account_id uuid;

UPDATE plan_payments p SET payment_account_id = s.payment_account_id
  FROM plan_subscriptions s
 WHERE p.subscription_kind = 'plan' AND s.account_id = p.account_id AND s.id = p.subscription_id AND p.payment_account_id IS NULL;
UPDATE plan_payments p SET payment_account_id = s.payment_account_id
  FROM resale_subscriptions s
 WHERE p.subscription_kind = 'resale' AND s.account_id = p.account_id AND s.id = p.subscription_id AND p.payment_account_id IS NULL;

CREATE INDEX plan_payments_paid_through ON plan_payments (account_id, subscription_id, provider_payment_id, payment_account_id) WHERE kind = 'paid';

CREATE OR REPLACE FUNCTION account_record_subscription_money(p_kind_of text, p_subscription uuid, p_provider text, p_event text, p_kind text, p_payment text, p_refund text, p_amount bigint, p_currency text)
  RETURNS uuid
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_sub uuid;
  v_payment_account uuid;
  v_signed_for text;
  v_id uuid;
BEGIN
  IF t.account_id IS NULL OR t.principal_kind IS DISTINCT FROM 'provider' OR t.principal_id !~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN
    RAISE EXCEPTION 'a subscription''s money is recorded only from the payment provider''s signed event' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF p_kind_of = 'plan' THEN
    SELECT s.sub_account_id, s.payment_account_id INTO v_sub, v_payment_account FROM public.plan_subscriptions s WHERE s.account_id = t.account_id AND s.id = p_subscription;
  ELSIF p_kind_of = 'resale' THEN
    SELECT s.sub_account_id, s.payment_account_id INTO v_sub, v_payment_account FROM public.resale_subscriptions s WHERE s.account_id = t.account_id AND s.id = p_subscription;
  ELSE
    RAISE EXCEPTION 'no subscription kind %', p_kind_of USING ERRCODE = 'invalid_parameter_value';
  END IF;
  IF v_sub IS NULL THEN
    RAISE EXCEPTION 'subscription % is not in this Account', p_subscription USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT c.ref INTO v_signed_for FROM tenancy.provider_connections c
   WHERE c.account_id = t.account_id AND c.id = t.principal_id::uuid AND c.revoked_at IS NULL AND c.provider = p_provider;
  IF v_payment_account IS NOT NULL AND v_signed_for IS DISTINCT FROM v_payment_account::text
     AND NOT (p_kind IN ('refunded', 'dispute-opened', 'dispute-won', 'dispute-lost') AND p_payment IS NOT NULL AND EXISTS (
       SELECT 1 FROM public.plan_payments p
        WHERE p.account_id = t.account_id AND p.subscription_id = p_subscription AND p.kind = 'paid'
          AND p.provider_payment_id = p_payment AND p.payment_account_id::text = v_signed_for)) THEN
    RAISE EXCEPTION 'this event was not signed for the subscription''s Payment account' USING ERRCODE = 'insufficient_privilege';
  END IF;
  INSERT INTO public.plan_payments (sub_account_id, account_id, id, subscription_id, subscription_kind, provider, event_id, kind, provider_payment_id, provider_refund_id, amount_micros, currency, payment_account_id)
  VALUES (v_sub, t.account_id, gen_random_uuid(), p_subscription, p_kind_of, p_provider, p_event, p_kind, p_payment, CASE WHEN p_kind = 'refunded' THEN p_refund END, p_amount, p_currency,
          CASE WHEN v_signed_for ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN v_signed_for::uuid ELSE v_payment_account END)
  ON CONFLICT DO NOTHING
  RETURNING id INTO v_id;
  RETURN v_id;
END
$$;
