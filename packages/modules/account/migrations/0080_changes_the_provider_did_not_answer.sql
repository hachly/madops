-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE plan_subscriptions ADD COLUMN open_change jsonb;
COMMENT ON COLUMN plan_subscriptions.open_change IS 'The change asked of the payment provider whose answer was lost, until the provider says whether it was made: what was asked, and what it sets here.';

UPDATE engine.due_tools SET planned_by = planned_by || '{client-plans.change,client-plans.price-override.set,client-plans.seats.add}'::text[]
 WHERE tool = 'client-plans.subscriptions.period-end' AND NOT (planned_by @> '{client-plans.change}'::text[]);

CREATE FUNCTION account_keep_open_change(p_subscription uuid, p_change jsonb, p_tries bigint, p_seconds bigint) RETURNS void
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_sub uuid;
BEGIN
  IF t.account_id IS NULL OR NOT engine.caller_plans('client-plans.subscriptions.period-end') THEN
    RAISE EXCEPTION 'only a caller who may change a Client plan keeps its change open' USING ERRCODE = 'insufficient_privilege';
  END IF;
  UPDATE public.plan_subscriptions SET open_change = p_change
   WHERE account_id = t.account_id AND id = p_subscription AND (t.sub_account_id IS NULL OR sub_account_id = t.sub_account_id) RETURNING sub_account_id INTO v_sub;
  IF FOUND AND p_change IS NOT NULL THEN
    INSERT INTO engine.scheduled_event (sub_account_id, account_id, key, type, record_kind, record_id, data, run_at, tool)
    VALUES (v_sub, t.account_id, 'client-plans.change-end:' || p_subscription, 'client-plans.subscription-period-end-due', 'plan-subscription', p_subscription,
            jsonb_build_object('kind', 'change', 'tries', p_tries), now() + make_interval(secs => p_seconds), 'client-plans.subscriptions.period-end')
    ON CONFLICT (sub_account_id, account_id, key) DO UPDATE SET data = excluded.data, run_at = excluded.run_at, event_id = NULL, attempts = 0;
  END IF;
END
$$;
REVOKE ALL ON FUNCTION account_keep_open_change(uuid, jsonb, bigint, bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION account_keep_open_change(uuid, jsonb, bigint, bigint) TO mados_app;

CREATE OR REPLACE FUNCTION account_forget_provider_subscription() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  NEW.provider_subscription_id := NULL;
  NEW.provider_subscription_account_id := OLD.payment_account_id;
  NEW.open_change := NULL;
  RETURN NEW;
END
$$;

INSERT INTO engine.due_tools (tool, why, planned_by) VALUES
  ('reselling.price.send', 'A resold product''s new price that the payment provider did not confirm for a client is sent again until it does.', '{reselling.price.set,reselling.apps.set}');

CREATE FUNCTION account_send_resale_price_later(p_subscription uuid, p_tries bigint, p_minutes bigint) RETURNS void
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
BEGIN
  IF t.account_id IS NULL OR NOT engine.caller_plans('reselling.price.send') THEN
    RAISE EXCEPTION 'only a caller who may price a resold product sends its price again' USING ERRCODE = 'insufficient_privilege';
  END IF;
  INSERT INTO engine.scheduled_event (sub_account_id, account_id, key, type, record_kind, record_id, data, run_at, tool)
  SELECT r.sub_account_id, r.account_id, 'reselling.price-send:' || r.id, 'reselling.price-send-due', 'resale-subscription', r.id,
         jsonb_build_object('tries', p_tries), now() + make_interval(mins => p_minutes::int), 'reselling.price.send'
    FROM public.resale_subscriptions r
   WHERE r.account_id = t.account_id AND r.id = p_subscription AND (t.sub_account_id IS NULL OR r.sub_account_id = t.sub_account_id)
  ON CONFLICT (sub_account_id, account_id, key) DO UPDATE SET data = excluded.data, run_at = excluded.run_at, event_id = NULL, attempts = 0;
END
$$;
REVOKE ALL ON FUNCTION account_send_resale_price_later(uuid, bigint, bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION account_send_resale_price_later(uuid, bigint, bigint) TO mados_app;
