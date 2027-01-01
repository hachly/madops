-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE plan_payments
  ADD COLUMN subscription_kind text NOT NULL DEFAULT 'plan' CHECK (subscription_kind IN ('plan', 'resale')),
  ADD COLUMN provider_refund_id text;
ALTER TABLE plan_payments DROP CONSTRAINT plan_payments_kind_check;
ALTER TABLE plan_payments ADD CONSTRAINT plan_payments_kind_check CHECK (kind IN ('paid', 'failed', 'refunded', 'dispute-opened', 'dispute-won', 'dispute-lost'));
CREATE UNIQUE INDEX plan_payments_one_refund ON plan_payments (account_id, provider, provider_refund_id) WHERE kind = 'refunded' AND provider_refund_id IS NOT NULL;
CREATE UNIQUE INDEX plan_payments_one_dispute_stage ON plan_payments (account_id, provider, provider_payment_id, kind) WHERE kind LIKE 'dispute-%' AND provider_payment_id IS NOT NULL;
COMMENT ON COLUMN plan_payments.subscription_kind IS 'Whose money: a Client plan subscription''s (plan_subscriptions) or a resold product''s (resale_subscriptions).';
COMMENT ON COLUMN plan_payments.provider_refund_id IS 'The provider''s own id of a refund, which it is recorded once by whichever of its events report it.';

CREATE FUNCTION account_record_subscription_money(p_kind_of text, p_subscription uuid, p_provider text, p_event text, p_kind text, p_payment text, p_refund text, p_amount bigint, p_currency text)
  RETURNS uuid
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_sub uuid;
  v_payment_account uuid;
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
  IF v_payment_account IS NOT NULL AND NOT EXISTS (
    SELECT 1 FROM tenancy.provider_connections c
     WHERE c.account_id = t.account_id AND c.id = t.principal_id::uuid AND c.revoked_at IS NULL
       AND c.provider = p_provider AND c.ref = v_payment_account::text
  ) THEN
    RAISE EXCEPTION 'this event was not signed for the subscription''s Payment account' USING ERRCODE = 'insufficient_privilege';
  END IF;
  INSERT INTO public.plan_payments (sub_account_id, account_id, id, subscription_id, subscription_kind, provider, event_id, kind, provider_payment_id, provider_refund_id, amount_micros, currency)
  VALUES (v_sub, t.account_id, gen_random_uuid(), p_subscription, p_kind_of, p_provider, p_event, p_kind, p_payment, CASE WHEN p_kind = 'refunded' THEN p_refund END, p_amount, p_currency)
  ON CONFLICT DO NOTHING
  RETURNING id INTO v_id;
  RETURN v_id;
END
$$;
REVOKE ALL ON FUNCTION account_record_subscription_money(text, uuid, text, text, text, text, text, bigint, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION account_record_subscription_money(text, uuid, text, text, text, text, text, bigint, text) TO mados_app;
