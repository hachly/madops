-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

-- contract: none. Keep existing call signatures and pending provider quotes.
CREATE OR REPLACE FUNCTION billing.discounted_price(p_account_id uuid, p_plan_id text, p_interval text, p_at timestamptz)
  RETURNS bigint LANGUAGE plpgsql STABLE
  SET search_path = pg_catalog, pg_temp SET timezone = 'UTC' AS $$
DECLARE
  price bigint;
  unit text;
  waiver integer;
  offer jsonb;
  first_at timestamptz;
  covered integer;
  period_at timestamptz;
  periods integer := billing.interval_months(p_interval);
  off_micros bigint;
BEGIN
  SELECT billing.plan_price(p_account_id, p.id) *
    CASE WHEN p_interval = 'year' THEN coalesce(p.annual_months, 12) ELSE 1 END, p.currency
    INTO price, unit FROM billing.plans p WHERE p.id = p_plan_id;
  IF price IS NULL OR price = 0 THEN RETURN price; END IF;
  SELECT w.bps INTO waiver FROM partners.waivers w
    WHERE w.account_id = p_account_id AND (w.ends_at IS NULL OR w.ends_at > p_at)
      AND (NOT w.partner_only OR EXISTS (SELECT FROM partners.partners a
          WHERE a.account_id = w.account_id AND a.status IN ('active', 'suspended')));
  IF waiver > 0 THEN RETURN greatest(price - billing.share(price, waiver, 10000, unit), 0); END IF;
  SELECT r.discount_terms, coalesce(r.discount_started_at, p_at) INTO offer, first_at
    FROM partners.referrals r WHERE r.customer_id = p_account_id AND r.discount_terms IS NOT NULL;
  IF offer IS NULL OR (nullif(offer->>'plan_id', '') IS NOT NULL AND offer->>'plan_id' <> p_plan_id) THEN
    RETURN price;
  END IF;
  -- Proration compares two prices for the same prepaid period. Re-evaluating
  -- a coupon from the upgrade date would reclaim months already credited.
  SELECT a.period_start INTO period_at FROM billing.accounts a
    WHERE a.account_id = p_account_id AND a.plan_id <> p_plan_id
      AND a.status = 'active' AND NOT billing.plan_is_free(a.plan_id)
      AND a.period_start >= first_at AND a.period_end > p_at;
  covered := periods;
  IF (offer->>'months')::integer > 0 THEN
    SELECT count(*) INTO covered FROM generate_series(0, periods - 1) n
      WHERE coalesce(period_at,p_at) + make_interval(months => n) < first_at + make_interval(months => (offer->>'months')::integer);
  END IF;
  IF coalesce((offer->>'bps')::integer, 0) > 0 THEN
    off_micros := billing.share(price, (offer->>'bps')::integer * covered, 10000 * periods, unit);
  ELSIF offer->>'currency' = unit THEN
    -- The amount is per month. Cap the savings at the price of the covered
    -- months, including any annual reduction, before rounding to a minor unit.
    off_micros := billing.share(least((offer->>'amount')::numeric * covered,
      billing.share(price, covered, periods, unit))::bigint, 1, 1, unit);
  ELSE
    RETURN price;
  END IF;
  RETURN greatest(0, price - greatest(0, off_micros));
END
$$;
REVOKE ALL ON FUNCTION billing.discounted_price(uuid,text,text,timestamptz) FROM PUBLIC;

-- Preserve the quote date when a Plan change awaits its provider's answer
-- and the waiver ends between attempts.
CREATE OR REPLACE FUNCTION billing.period_price(p_account_id uuid, p_plan_id text, p_interval text)
  RETURNS bigint LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp AS $$
  SELECT billing.discounted_price(p_account_id, p_plan_id, p_interval, coalesce((
    SELECT (p.invoice->>'issued_at')::timestamptz
      FROM billing.proration_charge_attempts p JOIN billing.accounts a USING(account_id)
      WHERE p.account_id = p_account_id AND p.invoice->>'plan_id' = p_plan_id
        AND p.invoice->>'from_plan_id' = a.plan_id AND (p.invoice->>'period_start')::timestamptz = a.period_start
        AND a.period_end > billing.now()
  ),billing.now()))
$$;

-- During a rollback a previous worker might submit an undiscounted renewal.
-- Stop before it contacts the provider. Never rewrite a quote, tax or credit.
CREATE FUNCTION partners.check_renewal_price() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  expected_plan text;
  expected bigint;
  quoted bigint;
BEGIN
  IF NOT EXISTS (SELECT FROM partners.waivers WHERE account_id = NEW.account_id)
     AND NOT EXISTS (SELECT FROM partners.referrals WHERE customer_id = NEW.account_id AND discount_terms IS NOT NULL)
  THEN RETURN NEW; END IF;

  SELECT a.plan_id, billing.discounted_price(a.account_id, a.plan_id,
      CASE WHEN a.status = 'trialing' THEN a.billing_interval ELSE coalesce(a.next_interval,a.billing_interval) END,
      CASE WHEN a.status = 'trialing' THEN a.trial_ends_at ELSE a.period_end END)
    INTO expected_plan, expected FROM billing.accounts a JOIN billing.plans p ON p.id = a.plan_id
    WHERE a.account_id = NEW.account_id AND p.price_micros > 0;
  IF NOT FOUND THEN RETURN NEW; END IF;
  SELECT sum((l->'amount'->>'amountMicros')::bigint) INTO quoted
    FROM jsonb_array_elements(NEW.lines) l WHERE l->>'kind' = 'plan';
  IF NEW.plan_id IS DISTINCT FROM expected_plan OR expected IS DISTINCT FROM quoted THEN
    RAISE EXCEPTION 'Renewal Plan amount does not match the subscription price. Retry with the current billing worker.'
      USING ERRCODE = 'check_violation';
  END IF;
  RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION partners.check_renewal_price() FROM PUBLIC;
CREATE TRIGGER check_partner_renewal BEFORE INSERT ON billing.invoices
  FOR EACH ROW WHEN (NEW.kind = 'renewal') EXECUTE FUNCTION partners.check_renewal_price();
