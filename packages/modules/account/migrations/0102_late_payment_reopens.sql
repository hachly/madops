-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION account_remember_plan_pause() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  UPDATE public.client_settings c SET plan_pause_subscription_id = s.id
    FROM public.activity_log_lines p JOIN public.plan_subscriptions s
      ON s.account_id = p.account_id AND s.sub_account_id = p.sub_account_id AND s.id = p.record_id
    JOIN public.activity_log a ON a.account_id = p.account_id AND a.id = p.entry_id
   WHERE c.account_id = NEW.account_id AND c.sub_account_id = NEW.record_id AND c.deleted_at IS NULL
     AND c.paused_at = (NEW.after ->> 'pausedAt')::timestamptz AND c.version = NEW.version_after
     AND p.account_id = c.account_id AND p.sub_account_id = c.sub_account_id AND p.entry_id = NEW.entry_id
     AND p.record_kind = 'plan-subscription' AND p.before ->> 'status' <> 'ended' AND p.after ->> 'status' = 'ended' AND s.status = 'ended'
     AND a.action IN ('client-plans.provider-events.apply','client-plans.subscriptions.period-end','client-plans.cancel','client-plans.restart','payments.events.receive');
  IF NOT FOUND THEN
    UPDATE public.client_settings c SET plan_pause_subscription_id = s.id
      FROM public.plan_subscriptions s
     WHERE c.account_id = NEW.account_id AND c.sub_account_id = NEW.record_id AND c.deleted_at IS NULL
       AND c.paused_at = (NEW.after ->> 'pausedAt')::timestamptz AND c.version = NEW.version_after
       AND s.account_id = c.account_id AND s.sub_account_id = c.sub_account_id AND s.status = 'past-due';
  END IF;
  RETURN NULL;
END $$;

CREATE OR REPLACE FUNCTION account_resume_paid_restart(p_business uuid, p_subscription uuid, p_provider text, p_event text) RETURNS text
  LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_room text;
BEGIN
  IF t.principal_kind IS DISTINCT FROM 'provider' OR (p_business = ANY(t.sub_account_ids)) IS NOT TRUE OR NOT EXISTS (
    SELECT 1 FROM public.plan_subscriptions s
    JOIN public.client_settings c ON c.account_id = s.account_id AND c.sub_account_id = s.sub_account_id
    JOIN public.sub_accounts b ON b.account_id = c.account_id AND b.id = c.sub_account_id
    JOIN public.plan_payments pay ON pay.account_id = s.account_id AND pay.subscription_id = s.id AND pay.sub_account_id = s.sub_account_id
    JOIN tenancy.provider_connections pc ON pc.account_id = s.account_id AND pc.id::text = t.principal_id
      AND pc.provider = p_provider AND pc.ref = s.payment_account_id::text AND pc.revoked_at IS NULL
    WHERE s.account_id = t.account_id AND s.sub_account_id = p_business AND s.id = p_subscription
      AND ((s.status = 'awaiting-payment' AND s.restart_pause_id = c.plan_pause_subscription_id)
        OR (s.status = 'past-due' AND s.id = c.plan_pause_subscription_id))
      AND c.paused_at IS NOT NULL AND c.deleted_at IS NULL
      AND b.paused_at IS NOT NULL AND b.deleted_at IS NULL AND b.purged_at IS NULL
      AND pay.kind = 'paid' AND pay.subscription_kind = 'plan' AND pay.payment_account_id = s.payment_account_id
      AND pay.provider = p_provider AND pay.event_id = p_event AND pay.currency = s.price ->> 'currency'
      AND (pay.amount_micros > 0 OR (s.price ->> 'amountMicros')::bigint = 0)
  ) THEN RETURN 'The payment or the current billing pause could not be verified.'; END IF;
  v_room := billing.room_refusal(t.account_id);
  IF v_room IS NOT NULL THEN RETURN v_room; END IF;
  UPDATE public.plan_subscriptions SET restart_activation_event = p_event
    WHERE account_id = t.account_id AND sub_account_id = p_business AND id = p_subscription;
  UPDATE public.sub_accounts SET paused_at = NULL WHERE account_id = t.account_id AND id = p_business;
  RETURN NULL;
END $$;
