-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE plan_signups ADD COLUMN paid_period_end timestamptz;
COMMENT ON COLUMN plan_signups.paid_period_end IS 'When the period (or trial) the sign-up paid for ends, as the provider''s signed event says.';
GRANT UPDATE (paid_period_end) ON plan_signups TO mados_app;

ALTER TABLE resale_subscriptions ADD COLUMN current_period_end timestamptz;
COMMENT ON COLUMN resale_subscriptions.current_period_end IS 'When the period paid for ends, as the provider''s signed events say; NULL until its next payment for one bought before this was kept.';
GRANT UPDATE (current_period_end) ON resale_subscriptions TO mados_app;

ALTER TABLE plan_signups ADD COLUMN later_payments jsonb NOT NULL DEFAULT '[]';
COMMENT ON COLUMN plan_signups.later_payments IS 'The payments of further periods taken before the sign-up was set up (a trial approved after its end), as the provider''s signed events say.';

CREATE OR REPLACE FUNCTION account_accept_signup_payment(p_signup uuid, p_provider text, p_event text, p_payment text, p_amount bigint, p_currency text, p_card jsonb) RETURNS text
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_signup public.plan_signups%ROWTYPE;
BEGIN
  IF t.account_id IS NULL OR t.principal_kind IS DISTINCT FROM 'provider' OR t.principal_id !~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN
    RAISE EXCEPTION 'a sign-up is paid only from the payment provider''s signed event' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT s.* INTO v_signup FROM public.plan_signups s WHERE s.account_id = t.account_id AND s.id = p_signup FOR UPDATE;
  IF NOT FOUND OR NOT EXISTS (
    SELECT 1 FROM tenancy.provider_connections c
     WHERE c.account_id = t.account_id AND c.id = t.principal_id::uuid AND c.revoked_at IS NULL AND c.provider = p_provider AND c.ref = v_signup.payment_account_id::text
  ) THEN
    RAISE EXCEPTION 'this event was not signed for the sign-up''s Payment account' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF v_signup.paid_at IS NOT NULL THEN
    IF v_signup.sub_account_id IS NOT NULL OR p_payment IS NULL OR p_event = v_signup.paid_event_id OR p_payment IS NOT DISTINCT FROM v_signup.paid_payment_id
       OR EXISTS (SELECT 1 FROM jsonb_array_elements(v_signup.later_payments) l WHERE l->>'event' = p_event OR l->>'payment' = p_payment) THEN
      RETURN 'already-paid';
    END IF;
    UPDATE public.plan_signups
       SET later_payments = later_payments || jsonb_build_object('event', p_event, 'payment', p_payment, 'amountMicros', p_amount, 'currency', p_currency), version = version + 1
     WHERE account_id = t.account_id AND id = p_signup;
    RETURN 'paid-again';
  END IF;
  IF v_signup.capacity_refused_at IS NOT NULL THEN RETURN 'return-payment'; END IF;
  PERFORM pg_advisory_xact_lock(hashtextextended('billing.room:' || t.account_id::text, 0));
  IF NOT public.account_has_client_signup_room(t.account_id) THEN
    UPDATE public.plan_signups SET capacity_refused_at = now(), version = version + 1
     WHERE account_id = t.account_id AND id = p_signup;
    RETURN 'capacity-refused';
  END IF;
  UPDATE public.plan_signups
     SET paid_at = now(), paid_provider = p_provider, paid_event_id = p_event, paid_payment_id = p_payment, paid_amount_micros = p_amount, paid_currency = p_currency, version = version + 1
   WHERE account_id = t.account_id AND id = p_signup;
  PERFORM wallet.signup_card_keep(t.account_id, p_signup, p_provider, p_event, v_signup.payment_account_id, p_card);
  RETURN 'paid';
END
$$;

CREATE OR REPLACE FUNCTION public.account_record_signup_payment(p_signup uuid) RETURNS uuid
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_id uuid;
BEGIN
  IF t.account_id IS NULL THEN
    RAISE EXCEPTION 'a payment is recorded only inside a tenant transaction' USING ERRCODE = 'insufficient_privilege';
  END IF;
  WITH signup AS (
    SELECT s.*, x.id AS subscription_id
      FROM public.plan_signups s
      JOIN LATERAL (
        SELECT u.id FROM public.plan_subscriptions u
         WHERE u.account_id = s.account_id AND u.sub_account_id = s.sub_account_id AND u.client_plan_id = s.client_plan_id AND u.status <> 'ended'
         ORDER BY u.created_at DESC LIMIT 1) x ON true
     WHERE s.account_id = t.account_id AND s.id = p_signup AND s.sub_account_id IS NOT NULL AND s.paid_event_id IS NOT NULL
  ), later AS (
    INSERT INTO public.plan_payments (sub_account_id, account_id, id, subscription_id, provider, event_id, kind, provider_payment_id, amount_micros, currency, payment_account_id)
    SELECT s.sub_account_id, s.account_id, gen_random_uuid(), s.subscription_id, s.paid_provider, l->>'event', 'paid', l->>'payment', (l->>'amountMicros')::bigint, l->>'currency', s.payment_account_id
      FROM signup s, jsonb_array_elements(s.later_payments) l
    ON CONFLICT DO NOTHING
  )
  INSERT INTO public.plan_payments (sub_account_id, account_id, id, subscription_id, provider, event_id, kind, provider_payment_id, amount_micros, currency, payment_account_id)
  SELECT s.sub_account_id, s.account_id, gen_random_uuid(), s.subscription_id, s.paid_provider, s.paid_event_id, 'paid', s.paid_payment_id, s.paid_amount_micros, s.paid_currency, s.payment_account_id
    FROM signup s
  ON CONFLICT DO NOTHING
  RETURNING id INTO v_id;
  RETURN v_id;
END
$$;

UPDATE engine.due_tools SET planned_by = planned_by || '{client-plans.subscriptions.move,client-plans.cancel,reselling.cancel}'::text[]
 WHERE tool = 'client-plans.handover.provider-end' AND NOT (planned_by @> '{client-plans.subscriptions.move}'::text[]);

CREATE FUNCTION account_end_at_provider_later(p_subscription jsonb, p_tries bigint, p_minutes bigint) RETURNS void
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
BEGIN
  IF t.account_id IS NULL OR NOT engine.caller_plans('client-plans.handover.provider-end') THEN
    RAISE EXCEPTION 'only a caller who may end a subscription asks its payment provider again' USING ERRCODE = 'insufficient_privilege';
  END IF;
  INSERT INTO engine.scheduled_event (sub_account_id, account_id, key, type, data, run_at, tool)
  VALUES (NULL, t.account_id, 'client-plans.handover-provider-end:' || (p_subscription->>'id') || ':' || (p_subscription->>'paymentAccountId'), 'client-plans.handover-provider-end',
          jsonb_build_object('subscriptions', jsonb_build_array(p_subscription), 'tries', p_tries), now() + make_interval(mins => p_minutes::int), 'client-plans.handover.provider-end')
  ON CONFLICT (sub_account_id, account_id, key) DO UPDATE SET data = excluded.data, run_at = excluded.run_at, event_id = NULL, attempts = 0;
END
$$;
REVOKE ALL ON FUNCTION account_end_at_provider_later(jsonb, bigint, bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION account_end_at_provider_later(jsonb, bigint, bigint) TO mados_app;

CREATE FUNCTION account_subscription_status_on(p_subscription uuid, p_payment_account text) RETURNS text
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_status text;
BEGIN
  IF t.account_id IS NULL OR t.principal_kind IS DISTINCT FROM 'system' THEN
    RAISE EXCEPTION 'only the platform''s timers read a subscription for its whole Account' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT s.status INTO v_status FROM public.plan_subscriptions s
   WHERE s.account_id = t.account_id AND s.id = p_subscription AND s.payment_account_id::text = p_payment_account FOR UPDATE;
  IF NOT FOUND THEN
    SELECT s.status INTO v_status FROM public.resale_subscriptions s
     WHERE s.account_id = t.account_id AND s.id = p_subscription AND coalesce(s.payment_account_id::text, p_payment_account) = p_payment_account FOR UPDATE;
  END IF;
  RETURN v_status;
END
$$;
REVOKE ALL ON FUNCTION account_subscription_status_on(uuid, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION account_subscription_status_on(uuid, text) TO mados_app;

UPDATE plan_subscriptions SET provider_subscription_id = NULL WHERE provider_subscription_id IS NOT NULL AND provider_subscription_account_id IS DISTINCT FROM payment_account_id;
CREATE FUNCTION account_forget_provider_subscription() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  NEW.provider_subscription_id := NULL;
  NEW.provider_subscription_account_id := OLD.payment_account_id;
  RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION account_forget_provider_subscription() FROM PUBLIC;
CREATE TRIGGER account_forget_provider_subscription BEFORE UPDATE OF payment_account_id ON public.plan_subscriptions FOR EACH ROW
  WHEN (OLD.payment_account_id IS DISTINCT FROM NEW.payment_account_id) EXECUTE FUNCTION account_forget_provider_subscription();
