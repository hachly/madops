-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE plan_subscriptions
  ADD COLUMN restart_from_id uuid,
  ADD COLUMN restart_origin_id uuid,
  ADD COLUMN restart_pause_id uuid,
  ADD COLUMN restart_checkout_url text,
  ADD CONSTRAINT plan_restart_fields CHECK (num_nonnulls(restart_from_id, restart_origin_id, restart_pause_id, restart_checkout_url) IN (0,4));
CREATE UNIQUE INDEX plan_one_restart_per_predecessor ON plan_subscriptions (account_id, sub_account_id, restart_from_id) WHERE restart_from_id IS NOT NULL;
GRANT INSERT (restart_from_id, restart_origin_id, restart_pause_id, restart_checkout_url) ON plan_subscriptions TO mados_app;

ALTER TABLE client_settings ADD COLUMN plan_pause_subscription_id uuid;
CREATE FUNCTION account_clear_plan_pause() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  NEW.plan_pause_subscription_id := NULL;
  RETURN NEW;
END $$;
CREATE TRIGGER account_clear_plan_pause BEFORE UPDATE ON client_settings FOR EACH ROW
  WHEN (OLD.paused_at IS DISTINCT FROM NEW.paused_at OR OLD.deleted_at IS DISTINCT FROM NEW.deleted_at OR OLD.account_id IS DISTINCT FROM NEW.account_id)
  EXECUTE FUNCTION account_clear_plan_pause();

CREATE FUNCTION account_remember_plan_pause() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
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
  RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION account_remember_plan_pause() FROM PUBLIC;
CREATE TRIGGER account_remember_plan_pause AFTER INSERT ON activity_log_lines FOR EACH ROW
  WHEN (NEW.record_kind = 'client' AND NEW.before IS NOT NULL AND NEW.before ->> 'pausedAt' IS NULL AND NEW.after ->> 'pausedAt' IS NOT NULL
    AND NEW.after ->> 'deletedAt' IS NULL AND NEW.sub_account_id = NEW.record_id)
  EXECUTE FUNCTION account_remember_plan_pause();

WITH historical AS (
  SELECT c.account_id, c.sub_account_id, p.record_id
  FROM client_settings c JOIN LATERAL (
    SELECT l.entry_id, l.before, l.after FROM activity_log_lines l
    WHERE l.account_id = c.account_id AND l.sub_account_id = c.sub_account_id AND l.record_kind = 'client' AND l.record_id = c.sub_account_id
      AND (l.before ->> 'pausedAt' IS DISTINCT FROM l.after ->> 'pausedAt' OR l.before ->> 'deletedAt' IS DISTINCT FROM l.after ->> 'deletedAt')
    ORDER BY l.version_after DESC LIMIT 1
  ) l ON l.before ->> 'pausedAt' IS NULL AND (l.after ->> 'pausedAt')::timestamptz = c.paused_at AND l.after ->> 'deletedAt' IS NULL
  JOIN activity_log a ON a.account_id = c.account_id AND a.id = l.entry_id
  JOIN activity_log_lines p ON p.account_id = c.account_id AND p.entry_id = l.entry_id AND p.sub_account_id = c.sub_account_id
    AND p.record_kind = 'plan-subscription' AND p.before ->> 'status' <> 'ended' AND p.after ->> 'status' = 'ended'
  JOIN plan_subscriptions s ON s.account_id = p.account_id AND s.sub_account_id = p.sub_account_id AND s.id = p.record_id AND s.status = 'ended'
  WHERE c.paused_at IS NOT NULL AND c.deleted_at IS NULL
    AND a.action IN ('client-plans.provider-events.apply','client-plans.subscriptions.period-end','client-plans.cancel','payments.events.receive')
)
UPDATE client_settings c SET plan_pause_subscription_id = h.id FROM (
  SELECT account_id, sub_account_id, min(record_id::text)::uuid AS id FROM historical GROUP BY account_id, sub_account_id HAVING count(*) = 1
) h WHERE h.account_id = c.account_id AND h.sub_account_id = c.sub_account_id;

CREATE FUNCTION account_resume_paid_restart(p_business uuid, p_subscription uuid, p_provider text, p_event text) RETURNS text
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
    WHERE s.account_id = t.account_id AND s.sub_account_id = p_business AND s.id = p_subscription AND s.status = 'awaiting-payment'
      AND s.restart_pause_id = c.plan_pause_subscription_id AND c.paused_at IS NOT NULL AND c.deleted_at IS NULL
      AND b.paused_at IS NOT NULL AND b.deleted_at IS NULL AND b.purged_at IS NULL
      AND pay.kind = 'paid' AND pay.subscription_kind = 'plan' AND pay.payment_account_id = s.payment_account_id
      AND pay.provider = p_provider AND pay.event_id = p_event AND pay.currency = s.price ->> 'currency'
      AND (pay.amount_micros > 0 OR (s.price ->> 'amountMicros')::bigint = 0)
  ) THEN RETURN 'The payment or the current billing pause could not be verified.'; END IF;
  v_room := billing.room_refusal(t.account_id);
  IF v_room IS NOT NULL THEN RETURN v_room; END IF;
  UPDATE public.sub_accounts SET paused_at = NULL WHERE account_id = t.account_id AND id = p_business;
  RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION account_resume_paid_restart(uuid, uuid, text, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION account_resume_paid_restart(uuid, uuid, text, text) TO mados_app;

CREATE FUNCTION account_room_for_restart(p_business uuid) RETURNS boolean LANGUAGE sql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp AS $$
    SELECT EXISTS (SELECT 1 FROM public.client_settings c
      WHERE c.account_id = tenancy.account_id() AND c.sub_account_id = p_business AND p_business = ANY((tenancy.current()).sub_account_ids)
        AND (tenancy.sub_account_id() IS NULL OR tenancy.sub_account_id() = p_business) AND c.deleted_at IS NULL
        AND c.paused_at IS NOT NULL AND c.plan_pause_subscription_id IS NOT NULL)
      AND billing.room_refusal(tenancy.account_id()) IS NULL
$$;
REVOKE ALL ON FUNCTION account_room_for_restart(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION account_room_for_restart(uuid) TO mados_app;
