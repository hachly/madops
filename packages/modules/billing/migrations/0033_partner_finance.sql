-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

-- contract: none. New tables, triggers and nullable columns. Existing billing
-- function signatures and the format of provider charge attempts stay unchanged.

ALTER TABLE partners.referrals
  ADD COLUMN reviewed_signals text[] NOT NULL DEFAULT '{}',
  ADD COLUMN discount_terms jsonb,
  ADD COLUMN discount_started_at timestamptz;
ALTER TABLE partners.ledger
  ADD COLUMN source_revenue bigint,
  ADD COLUMN source_commission bigint,
  ADD COLUMN source_currency text,
  ADD COLUMN fx_rate numeric CHECK (fx_rate > 0);
CREATE INDEX partner_invoice_entries ON partners.ledger(customer_id, invoice_id);

-- A redeemed offer keeps the original terms even if the offer is edited or expires.
CREATE FUNCTION partners.freeze_discount() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF TG_OP = 'UPDATE' AND NEW.discount_code IS NOT DISTINCT FROM OLD.discount_code THEN
    RETURN NEW;
  END IF;
  NEW.discount_started_at := NULL;
  SELECT to_jsonb(d) INTO NEW.discount_terms
    FROM partners.discounts d WHERE d.code = NEW.discount_code;
  RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION partners.freeze_discount() FROM PUBLIC;
CREATE TRIGGER freeze_discount BEFORE INSERT OR UPDATE OF discount_code ON partners.referrals
  FOR EACH ROW EXECUTE FUNCTION partners.freeze_discount();

-- Called by start, proration, scheduled renewal, estimates and trial reminders.
-- Keep credits, tax and usage separate from the subscription discount. For a
-- prepaid year a three-month percentage offer covers 3/12 of that year's price.
CREATE FUNCTION billing.discounted_price(p_account_id uuid, p_plan_id text, p_interval text, p_at timestamptz)
  RETURNS bigint LANGUAGE plpgsql STABLE
  SET search_path = pg_catalog, pg_temp SET timezone = 'UTC' AS $$
DECLARE
  price bigint;
  unit text;
  waiver integer;
  offer jsonb;
  first_at timestamptz;
  covered integer;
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
  covered := periods;
  IF (offer->>'months')::integer > 0 THEN
    SELECT count(*) INTO covered FROM generate_series(0, periods - 1) n
      WHERE p_at + make_interval(months => n) < first_at + make_interval(months => (offer->>'months')::integer);
  END IF;
  IF coalesce((offer->>'bps')::integer, 0) > 0 THEN
    off_micros := billing.share(price, (offer->>'bps')::integer * covered, 10000 * periods, unit);
  ELSIF offer->>'currency' = unit THEN
    off_micros := billing.share(coalesce((offer->>'amount')::bigint, 0), covered, periods, unit);
  ELSE
    RETURN price;
  END IF;
  RETURN greatest(0, price - greatest(0, off_micros));
END
$$;
REVOKE ALL ON FUNCTION billing.discounted_price(uuid,text,text,timestamptz) FROM PUBLIC;

CREATE FUNCTION billing.partner_period_price(p_account_id uuid, p_plan_id text, p_interval text)
  RETURNS bigint LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  charge_at timestamptz;
BEGIN
  IF tenancy.account_id() IS NULL THEN
    PERFORM billing.require_own(p_account_id);
  ELSIF tenancy.account_id() IS DISTINCT FROM p_account_id OR tenancy.sub_account_id() IS NOT NULL
      OR permissions.caller_may_tool('billing.estimate.get') IS NOT TRUE THEN
    RAISE EXCEPTION 'Only the Account may read its billing estimate' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT CASE WHEN a.status = 'trialing' THEN a.trial_ends_at ELSE a.period_end END
    INTO charge_at FROM billing.accounts a WHERE a.account_id = p_account_id AND a.plan_id = p_plan_id;
  IF charge_at IS NULL OR p_interval IS NULL OR p_interval NOT IN ('month','year') THEN
    RAISE EXCEPTION 'Only the current Plan price may be read' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN billing.discounted_price(p_account_id,p_plan_id,p_interval,charge_at);
END
$$;
REVOKE ALL ON FUNCTION billing.partner_period_price(uuid,text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION billing.partner_period_price(uuid,text,text) TO mados_app;

CREATE OR REPLACE FUNCTION billing.period_price(p_account_id uuid, p_plan_id text, p_interval text) RETURNS bigint
  LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
  AS $$ SELECT billing.discounted_price(p_account_id, p_plan_id, p_interval, billing.now()) $$;

CREATE FUNCTION partners.start_discount() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  UPDATE partners.referrals r SET discount_started_at = NEW.period_start
  WHERE r.customer_id = NEW.account_id AND r.discount_terms IS NOT NULL AND r.discount_started_at IS NULL
    AND coalesce(nullif(r.discount_terms->>'plan_id',''), NEW.plan_id) = NEW.plan_id
    AND NOT billing.plan_is_free(NEW.plan_id);
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION partners.start_discount() FROM PUBLIC;
CREATE TRIGGER start_partner_discount AFTER INSERT ON billing.invoices
  FOR EACH ROW WHEN (NEW.kind IN ('start','renewal'))
  EXECUTE FUNCTION partners.start_discount();

-- Provider adjustments may arrive before the invoice settlement commits, or
-- before a flagged referral is approved. Keep them regardless of payout state.
CREATE TABLE billing.partner_adjustments (
  account_id uuid NOT NULL REFERENCES public.accounts(id),
  payment_id text NOT NULL,
  reference text NOT NULL,
  currency text NOT NULL,
  amount_micros bigint NOT NULL CHECK (amount_micros > 0),
  received_at timestamptz NOT NULL DEFAULT billing.now(),
  PRIMARY KEY(account_id, payment_id, reference)
);
ALTER TABLE billing.partner_adjustments ENABLE ROW LEVEL SECURITY;
ALTER TABLE billing.partner_adjustments FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON billing.partner_adjustments TO mados_migrator USING (true) WITH CHECK (true);
INSERT INTO tenancy.purge_keeps(relation,rows,why) VALUES
  ('billing.partner_adjustments', NULL, 'Provider refunds and chargebacks retained with the invoice and partner statements.');

-- Round the cumulative reversal, not each incremental event. A final full
-- refund unwinds every minor unit, even after partial refunds and FX changes.
CREATE FUNCTION partners.reverse_invoice(i billing.invoices) RETURNS void
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  refunded bigint;
  event_ref text;
  e partners.ledger;
  left_revenue bigint;
  left_commission bigint;
  left_source_revenue bigint;
  left_source_commission bigint;
BEGIN
  SELECT least(sum(a.amount_micros),i.total_micros), count(*)::text INTO refunded,event_ref
    FROM billing.partner_adjustments a WHERE a.account_id = i.account_id
       AND a.payment_id = i.payment_id AND a.currency = i.currency;
  IF event_ref = '0' OR i.total_micros <= 0 THEN RETURN; END IF;
  FOR e IN SELECT * FROM partners.ledger WHERE customer_id = i.account_id AND invoice_id = i.id::text
             AND event_key = 'sale:' || i.id::text
  LOOP
    SELECT sum(l.revenue), sum(l.commission), sum(l.source_revenue), sum(l.source_commission)
      INTO left_revenue, left_commission, left_source_revenue, left_source_commission
      FROM partners.ledger l WHERE l.customer_id = i.account_id AND l.invoice_id = i.id::text
        AND l.partner_id = e.partner_id AND l.tier = e.tier;
    left_revenue := e.revenue - left_revenue - billing.share(e.revenue,refunded,i.total_micros,e.currency);
    left_commission := e.commission - left_commission - billing.share(e.commission,refunded,i.total_micros,e.currency);
    left_source_revenue := e.source_revenue - left_source_revenue - billing.share(e.source_revenue,refunded,i.total_micros,i.currency);
    left_source_commission := e.source_commission - left_source_commission - billing.share(e.source_commission,refunded,i.total_micros,i.currency);
    IF left_revenue <> 0 OR left_commission <> 0 OR left_source_revenue <> 0 OR left_source_commission <> 0 THEN
      INSERT INTO partners.ledger (partner_id,customer_id,invoice_id,event_key,tier,currency,revenue,commission,
                                    months,source_currency,source_revenue,source_commission,fx_rate,occurred_at)
      VALUES (e.partner_id,e.customer_id,e.invoice_id,'adjustment:' || i.id::text || ':' || event_ref,e.tier,
              e.currency,left_revenue,left_commission,e.months,i.currency,left_source_revenue,left_source_commission,e.fx_rate,billing.now())
        ON CONFLICT (partner_id,event_key,tier) DO NOTHING;
    END IF;
  END LOOP;
END
$$;
REVOKE ALL ON FUNCTION partners.reverse_invoice(billing.invoices) FROM PUBLIC;

CREATE FUNCTION partners.record_adjustment(p_account_id uuid, p_payment_id text, p_reference text, p_currency text, p_amount bigint)
  RETURNS boolean LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  i billing.invoices;
BEGIN
  PERFORM pg_advisory_xact_lock(hashtextextended('partners:' || p_account_id::text,0));
  INSERT INTO billing.partner_adjustments(account_id,payment_id,reference,currency,amount_micros)
    SELECT p.account_id,p.payment_id,p_reference,p.currency,p_amount FROM billing.payments p
      WHERE p.account_id = p_account_id AND p.payment_id = p_payment_id AND p.currency = p_currency
    ON CONFLICT DO NOTHING;
  IF NOT FOUND THEN RETURN false; END IF;
  SELECT * INTO i FROM billing.invoices WHERE account_id = p_account_id AND status = 'paid' AND payment_id = p_payment_id;
  IF FOUND THEN PERFORM partners.reverse_invoice(i); END IF;
  -- Keep reversals even during a review. Repeated partial refunds of one
  -- charge count once. A new refund on another invoice can prompt fresh review.
  UPDATE partners.referrals r SET risk = 'Three or more refunded subscription payments in 90 days'
    WHERE r.customer_id = p_account_id AND r.partner_id IS NOT NULL AND r.risk IS NULL
      AND NOT EXISTS (SELECT FROM billing.partner_adjustments a WHERE a.account_id = p_account_id
        AND a.payment_id = p_payment_id AND a.reference <> p_reference)
      AND (SELECT count(DISTINCT a.payment_id) FROM billing.partner_adjustments a
            JOIN billing.invoices b ON b.account_id = a.account_id AND b.payment_id = a.payment_id
            WHERE a.account_id = p_account_id AND b.kind IN ('start','renewal','proration','last')
              AND a.received_at >= greatest(r.signed_up_at,billing.now() - interval '90 days')) >= 3;
  RETURN true;
END
$$;
REVOKE ALL ON FUNCTION partners.record_adjustment(uuid,text,text,text,bigint) FROM PUBLIC;

-- A billing match is only a review signal. Never retain the card reference
-- or address in partner tables, or block the customer's subscription payment.
CREATE FUNCTION partners.identity_signal(i billing.invoices, r partners.referrals)
  RETURNS text LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp AS $$
  WITH buyer AS (
    SELECT coalesce(s.card_ref, u.card_ref, a.card_ref) AS token,
           lower(btrim(coalesce(i.billed_to->>'email',a.details->>'email'))) AS email
      FROM billing.accounts a
      LEFT JOIN billing.start_charge_attempts s ON s.account_id = a.account_id AND s.invoice->>'id' = i.id::text
      LEFT JOIN billing.proration_charge_attempts u ON u.account_id = a.account_id AND u.invoice->>'id' = i.id::text
      WHERE a.account_id = i.account_id
  )
  SELECT CASE
    -- Stripe saves cus_…:pm_… . Last four digits alone identify no one.
    WHEN bool_or(b.token ~ '^cus_[[:alnum:]]+:pm_[[:alnum:]]+$'
             AND p.card_ref ~ '^cus_[[:alnum:]]+:pm_[[:alnum:]]+$'
             AND (split_part(b.token,':',1) = split_part(p.card_ref,':',1)
               OR split_part(b.token,':',2) = split_part(p.card_ref,':',2)))
      THEN 'Matching payment provider identity'
    WHEN bool_or(b.email <> '' AND b.email = lower(btrim(p.details->>'email')))
      THEN 'Matching billing email'
  END
  FROM buyer b JOIN billing.accounts p ON p.account_id IN (r.partner_id,r.recruiter_id)
$$;
REVOKE ALL ON FUNCTION partners.identity_signal(billing.invoices,partners.referrals) FROM PUBLIC;

-- A reviewed match stays cleared for this referral. Otherwise replay would
-- immediately re-open the same review on the same paid invoice.
CREATE FUNCTION partners.remember_review() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF NEW.partner_id IS DISTINCT FROM OLD.partner_id OR NEW.recruiter_id IS DISTINCT FROM OLD.recruiter_id THEN
    NEW.reviewed_signals := '{}';
  ELSIF NEW.risk IS NULL AND OLD.risk IN ('Matching payment provider identity','Matching billing email') THEN
    NEW.reviewed_signals := array_append(OLD.reviewed_signals, OLD.risk);
  END IF;
  RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION partners.remember_review() FROM PUBLIC;
CREATE TRIGGER remember_review BEFORE UPDATE OF partner_id,recruiter_id,risk ON partners.referrals
  FOR EACH ROW EXECUTE FUNCTION partners.remember_review();

CREATE FUNCTION partners.earn_invoice(i billing.invoices) RETURNS void
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp SET timezone = 'UTC' AS $$
DECLARE
  r partners.referrals;
  entitlement record;
  config jsonb;
  settlement text;
  fx numeric := 1;
  rate integer;
  earned bigint;
  revenue_micros bigint;
  paid timestamptz;
  spread integer;
  warning text;
BEGIN
  IF i.kind NOT IN ('start','renewal','proration','last') OR i.status <> 'paid'
    OR i.payment_id IS NULL OR i.subtotal_micros <= 0 OR i.total_micros <= 0 THEN RETURN; END IF;
  SELECT p.confirmed_at INTO paid FROM billing.payments p WHERE p.payment_id = i.payment_id
    AND p.account_id = i.account_id AND p.invoice_id = i.id AND p.amount_micros = i.total_micros
    AND p.currency = i.currency;
  IF NOT FOUND THEN RETURN; END IF;
  PERFORM pg_advisory_xact_lock(hashtextextended('partners:' || i.account_id::text,0));
  SELECT * INTO r FROM partners.referrals WHERE customer_id = i.account_id AND risk IS NULL FOR UPDATE;
  IF NOT FOUND OR r.partner_id IS NULL OR r.risk IS NOT NULL OR paid < r.signed_up_at OR r.partner_id = i.account_id THEN RETURN; END IF;
  IF EXISTS (SELECT FROM partners.ledger WHERE customer_id = i.account_id AND invoice_id = i.id::text) THEN RETURN; END IF;

  -- Include only subscription charges and Plan credits. Tax, resale, usage and
  -- unrelated invoice lines do not enter the commission base.
  SELECT least(i.subtotal_micros,coalesce(sum((l->'amount'->>'amountMicros')::bigint),0))
    INTO revenue_micros FROM jsonb_array_elements(i.lines) l
    WHERE l->>'kind' IN ('plan','proration','extra','credit');
  IF revenue_micros <= 0 THEN RETURN; END IF;
  warning := partners.identity_signal(i,r);
  IF warning IS NOT NULL AND NOT warning = ANY(r.reviewed_signals) THEN
    UPDATE partners.referrals SET risk = warning WHERE customer_id = i.account_id;
    RETURN;
  END IF;
  IF r.first_paid_at IS NULL THEN
    UPDATE partners.referrals SET first_paid_at = paid WHERE customer_id = i.account_id;
  END IF;
  SELECT data INTO config FROM partners.settings WHERE id;
  settlement := coalesce(nullif(config->>'currency',''),'USD');
  IF settlement <> i.currency THEN
    IF jsonb_typeof(config->'rates'->i.currency) = 'number'
      AND (config->'rates'->>i.currency)::numeric > 0 THEN
      fx := (config->'rates'->>i.currency)::numeric;
    ELSE
      -- Never invent an exchange rate or combine unrelated currencies.
      settlement := i.currency;
    END IF;
  END IF;
  spread := CASE WHEN i.period_end >= i.period_start + interval '12 months' THEN 12 ELSE 1 END;
  FOR entitlement IN SELECT * FROM (VALUES
    (1, r.partner_id, r.terms, r.bought_out_at, 'directBps'),
    (2, r.recruiter_id, r.recruiter_terms, r.recruiter_bought_out_at, 'secondBps')
  ) AS t(level,recipient,terms,bought_out,rate_name)
  LOOP
    IF entitlement.recipient IS NULL OR entitlement.recipient = i.account_id OR
       (entitlement.level = 2 AND entitlement.recipient = r.partner_id) OR
       (entitlement.bought_out IS NOT NULL AND paid >= entitlement.bought_out) OR
       NOT EXISTS (SELECT FROM partners.partners a WHERE a.account_id = entitlement.recipient
         AND a.status <> 'pending' AND (a.terminated_at IS NULL OR r.signed_up_at < a.terminated_at)) THEN
      CONTINUE;
    END IF;
    IF r.first_paid_at IS NOT NULL AND (
         entitlement.terms->>'duration' = 'first' OR
         (entitlement.terms->>'duration' = 'months' AND
         paid >= r.first_paid_at + make_interval(months => (entitlement.terms->>'months')::integer))
       ) THEN CONTINUE; END IF;
    rate := coalesce((entitlement.terms->>entitlement.rate_name)::integer,0);
    IF rate NOT BETWEEN 1 AND 10000 THEN CONTINUE; END IF;
    earned := billing.share(revenue_micros,rate,10000,i.currency);
    INSERT INTO partners.ledger(partner_id,customer_id,invoice_id,event_key,tier,currency,revenue,commission,
                                occurred_at,months,source_currency,source_revenue,source_commission,fx_rate)
      VALUES(entitlement.recipient,i.account_id,i.id::text,'sale:' || i.id::text,entitlement.level,settlement,
             billing.share(revenue_micros,fx,1,settlement),billing.share(earned,fx,1,settlement),
             paid,spread,i.currency,revenue_micros,earned,fx)
      ON CONFLICT (partner_id,event_key,tier) DO NOTHING;
  END LOOP;
  PERFORM partners.reverse_invoice(i);
END
$$;
REVOKE ALL ON FUNCTION partners.earn_invoice(billing.invoices) FROM PUBLIC;

CREATE FUNCTION partners.invoice_collected() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  PERFORM partners.earn_invoice(NEW);
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION partners.invoice_collected() FROM PUBLIC;
CREATE TRIGGER partner_invoice_collected AFTER UPDATE OF status ON billing.invoices
  FOR EACH ROW WHEN (NEW.status = 'paid' AND OLD.status <> 'paid' AND NEW.payment_id IS NOT NULL)
  EXECUTE FUNCTION partners.invoice_collected();

-- A delayed claim or cleared review must include transactions already received.
CREATE FUNCTION partners.replay_customer() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  i billing.invoices;
BEGIN
  IF TG_OP = 'UPDATE' AND OLD.risk IS NULL AND OLD.partner_id IS NOT DISTINCT FROM NEW.partner_id THEN RETURN NULL; END IF;
  PERFORM pg_advisory_xact_lock(hashtextextended('partners:' || NEW.customer_id::text,0));
  FOR i IN SELECT b.* FROM billing.invoices b JOIN billing.payments p
      ON p.account_id = b.account_id AND p.payment_id = b.payment_id
    WHERE b.account_id = NEW.customer_id AND b.status = 'paid' AND p.confirmed_at >= NEW.signed_up_at
    ORDER BY p.confirmed_at,b.id
  LOOP
    PERFORM partners.earn_invoice(i);
  END LOOP;
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION partners.replay_customer() FROM PUBLIC;
CREATE TRIGGER replay_partner_referral AFTER INSERT OR UPDATE OF risk,partner_id ON partners.referrals
  FOR EACH ROW WHEN (NEW.risk IS NULL) EXECUTE FUNCTION partners.replay_customer();
