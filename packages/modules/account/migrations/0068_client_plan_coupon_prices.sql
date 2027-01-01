-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE public.plan_subscriptions ADD COLUMN coupon_prices jsonb;

CREATE FUNCTION public.account_coupon_prices(p_price jsonb, p_coupon jsonb) RETURNS jsonb
  LANGUAGE sql IMMUTABLE STRICT SET search_path = pg_catalog, pg_temp AS $$
    SELECT jsonb_build_object('base', p_price, 'discounted', jsonb_build_object('currency', p_price->>'currency', 'amountMicros',
      CASE WHEN p_coupon->>'percentOff' IS NOT NULL THEN round((p_price->>'amountMicros')::numeric * (100 - (p_coupon->>'percentOff')::numeric) / 100)
           WHEN p_coupon->'amountOff'->>'currency' = p_price->>'currency' THEN greatest(0, (p_price->>'amountMicros')::numeric - (p_coupon->'amountOff'->>'amountMicros')::numeric)
           ELSE (p_price->>'amountMicros')::numeric END))
  $$;
REVOKE ALL ON FUNCTION public.account_coupon_prices(jsonb, jsonb) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.account_coupon_prices(jsonb, jsonb) TO mados_app;

WITH quoted AS (
  SELECT s.account_id, s.id, public.account_coupon_prices(q.checkout_terms->'price', c.offer) AS prices
    FROM public.plan_subscriptions s
    JOIN public.plan_signups q ON q.account_id = s.account_id AND q.checkout_id = s.signup_checkout_id
      AND q.client_plan_id = s.client_plan_id AND q.sub_account_id = s.sub_account_id AND q.coupon_code = s.coupon->>'code'
    CROSS JOIN LATERAL jsonb_array_elements(q.checkout_terms->'coupons') c(offer)
    WHERE c.offer->>'code' = q.coupon_code
      AND NOT EXISTS (SELECT 1 FROM public.activity_log_lines l WHERE l.account_id = s.account_id AND l.sub_account_id = s.sub_account_id
        AND l.record_kind = 'plan-subscription' AND l.record_id = s.id AND l.before IS NOT NULL
        AND l.before->>'clientPlanId' IS DISTINCT FROM l.after->>'clientPlanId')
)
UPDATE public.plan_subscriptions s SET coupon_prices = q.prices FROM quoted q WHERE s.account_id = q.account_id AND s.id = q.id;

WITH assigned AS (
  SELECT s.account_id, s.id, s.client_plan_id, s.coupon->>'code' AS code, l.after->'price' AS sold, s.status, a.at
  FROM public.plan_subscriptions s
  JOIN public.activity_log_lines l ON l.account_id = s.account_id AND l.sub_account_id = s.sub_account_id AND l.record_kind = 'plan-subscription'
    AND l.record_id = s.id AND l.version_after = 1 AND l.before IS NULL AND l.after->>'clientPlanId' = s.client_plan_id::text
    AND l.after->'coupon'->>'code' = s.coupon->>'code'
  JOIN public.activity_log a ON a.account_id = l.account_id AND a.id = l.entry_id AND a.action = 'client-plans.assign'
  WHERE s.coupon IS NOT NULL AND s.signup_checkout_id IS NULL AND s.coupon_prices IS NULL
    AND NOT EXISTS (SELECT 1 FROM public.activity_log_lines x WHERE x.account_id = s.account_id AND x.sub_account_id = s.sub_account_id
      AND x.record_kind = 'plan-subscription' AND x.record_id = s.id AND x.before IS NOT NULL
      AND x.before->>'clientPlanId' IS DISTINCT FROM x.after->>'clientPlanId')
), history AS (
  SELECT l.account_id, l.record_id, l.version_after, l.after, a.at
    FROM public.activity_log_lines l JOIN public.activity_log a ON a.account_id = l.account_id AND a.id = l.entry_id
    WHERE l.record_kind = 'client-plan' AND l.sub_account_id IS NULL
      AND EXISTS (SELECT 1 FROM assigned s WHERE s.account_id = l.account_id AND s.client_plan_id = l.record_id)
), complete AS (
  SELECT h.account_id, h.record_id FROM history h
    JOIN public.client_plans p ON p.account_id = h.account_id AND p.id = h.record_id
    GROUP BY h.account_id, h.record_id, p.version
    HAVING min(h.version_after) = 1 AND count(DISTINCT h.version_after) = p.version AND max(h.version_after) = p.version
), possible AS (
  SELECT DISTINCT s.account_id, s.id, public.account_coupon_prices(h.after->'price', c.offer) ||
      CASE WHEN s.status = 'awaiting-payment' THEN jsonb_build_object('offer', c.offer) ELSE '{}'::jsonb END AS prices
    FROM assigned s JOIN complete p ON p.account_id = s.account_id AND p.record_id = s.client_plan_id
    JOIN history h ON h.account_id = p.account_id AND h.record_id = p.record_id AND h.at <= s.at
    CROSS JOIN LATERAL jsonb_array_elements(h.after->'coupons') c(offer)
    WHERE c.offer->>'code' = s.code AND public.account_coupon_prices(h.after->'price', c.offer)->'discounted' = s.sold
), certain AS (
  SELECT account_id, id, (jsonb_agg(prices)->0) AS prices FROM possible GROUP BY account_id, id HAVING count(*) = 1
)
UPDATE public.plan_subscriptions s SET coupon_prices = c.prices FROM certain c WHERE s.account_id = c.account_id AND s.id = c.id;

UPDATE public.plan_subscriptions SET price = CASE WHEN coupon->>'monthsLeft' = '0' THEN coupon_prices->'base' ELSE coupon_prices->'discounted' END
 WHERE coupon_prices IS NOT NULL;

INSERT INTO public.outbox_events (event_id, account_id, sub_account_id, kind, record_kind, record_id, event_type, schema_version, data)
SELECT gen_random_uuid(), s.account_id, NULL, 'business', 'plan-subscription', s.id, 'client-plans.provider-not-changed', 1,
       jsonb_build_object('subscriptionId', s.id, 'attention', jsonb_build_object(
         'key', 'client-plans:coupon-price:' || s.id, 'kind', 'client-plans',
         'title', 'Check the renewal price for ' || c.name || '''s expired coupon',
         'detail', 'The original price could not be verified. Check this subscription at the payment provider and set its renewal price explicitly.',
         'about', jsonb_build_object('kind', 'plan-subscription', 'id', s.id),
         'fix', jsonb_build_object('label', 'Review the renewal price', 'tool', NULL, 'input', NULL, 'url', '/agency/clients/' || s.sub_account_id || '?tab=plan'),
         'right', jsonb_build_object('module', 'client-plans', 'action', 'edit')))
FROM public.plan_subscriptions s JOIN public.sub_accounts c ON c.account_id = s.account_id AND c.id = s.sub_account_id
WHERE s.coupon->>'monthsLeft' = '0' AND s.coupon_prices IS NULL AND s.override_price IS NULL
  AND s.status IN ('trialing', 'active', 'past-due', 'cancelling');

CREATE FUNCTION public.account_keep_coupon_prices() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  v_current boolean := coalesce(NEW.coupon ? 'prices', false);
  v_incoming jsonb := nullif(NEW.coupon->'prices', 'null'::jsonb);
BEGIN
  IF NEW.coupon IS NULL THEN
    NEW.coupon_prices := NULL;
    RETURN NEW;
  END IF;
  IF TG_OP = 'UPDATE' THEN
    IF NOT v_current AND (OLD.override_price IS DISTINCT FROM NEW.override_price OR OLD.seats IS DISTINCT FROM NEW.seats OR
        OLD.seats_at_renewal IS DISTINCT FROM NEW.seats_at_renewal OR OLD.client_plan_id IS DISTINCT FROM NEW.client_plan_id OR
        OLD.payment_account_id IS DISTINCT FROM NEW.payment_account_id) THEN
      RAISE EXCEPTION 'This coupon change needs a worker that can apply its original price. Retry the change.' USING ERRCODE = '40001';
    END IF;
    IF OLD.client_plan_id = NEW.client_plan_id AND OLD.coupon->>'code' = NEW.coupon->>'code' THEN
      v_incoming := coalesce(OLD.coupon_prices, v_incoming);
    END IF;
  ELSIF NOT v_current AND NOT EXISTS (SELECT 1 FROM public.plan_subscriptions s WHERE s.account_id = NEW.account_id AND s.id = NEW.id) THEN
    IF NEW.signup_checkout_id IS NULL THEN
      RAISE EXCEPTION 'This coupon assignment needs a current worker to keep its original price. Retry the assignment.' USING ERRCODE = '40001';
    END IF;
    SELECT public.account_coupon_prices(q.checkout_terms->'price', c.offer) INTO v_incoming
      FROM public.plan_signups q CROSS JOIN LATERAL jsonb_array_elements(q.checkout_terms->'coupons') c(offer)
      WHERE q.account_id = NEW.account_id AND q.sub_account_id = NEW.sub_account_id AND q.client_plan_id = NEW.client_plan_id
        AND q.checkout_id = NEW.signup_checkout_id AND c.offer->>'code' = NEW.coupon->>'code';
  END IF;
  NEW.coupon_prices := v_incoming;
  NEW.coupon := NEW.coupon - 'prices';
  IF v_incoming IS NOT NULL THEN
    NEW.price := CASE WHEN NEW.coupon->>'monthsLeft' = '0' THEN v_incoming->'base' ELSE v_incoming->'discounted' END;
  END IF;
  RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION public.account_keep_coupon_prices() FROM PUBLIC;
CREATE TRIGGER account_keep_coupon_prices BEFORE INSERT OR UPDATE OF coupon ON public.plan_subscriptions
  FOR EACH ROW EXECUTE FUNCTION public.account_keep_coupon_prices();
