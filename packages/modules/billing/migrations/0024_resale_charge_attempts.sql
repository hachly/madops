-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE billing.resale_charge_attempts (
  account_id uuid NOT NULL REFERENCES public.accounts (id),
  invoice jsonb NOT NULL,
  provider text NOT NULL,
  charge_key text NOT NULL,
  card_ref text NOT NULL,
  card jsonb,
  asked_at timestamptz NOT NULL,
  PRIMARY KEY (account_id, charge_key)
);
ALTER TABLE billing.resale_charge_attempts ENABLE ROW LEVEL SECURITY;
ALTER TABLE billing.resale_charge_attempts FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON billing.resale_charge_attempts TO mados_migrator USING (true) WITH CHECK (true);
INSERT INTO secrets.plain_columns (relation, column_name, why) VALUES
  ('billing.resale_charge_attempts', 'card_ref', 'The saved card reference for an unresolved agency wholesale charge.');
INSERT INTO tenancy.purge_keeps (relation, rows, why) VALUES
  ('billing.resale_charge_attempts', NULL, 'Retain an unresolved wholesale payment and its original invoice until settlement.');

CREATE OR REPLACE FUNCTION billing.issue_resale(p_account_id uuid, p_provider text, p_event_id text, p_sub_account_id uuid, p_description text, p_amount bigint, p_currency text, p_months int, p_can_recover boolean)
  RETURNS SETOF billing.invoices
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  SET timezone = 'UTC'
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  r billing.accounts;
  quoted billing.invoices;
  v_key text := 'resale:' || p_provider || ':' || p_event_id;
  v_at timestamptz := billing.now();
BEGIN
  IF t.principal_kind IS DISTINCT FROM 'provider' THEN
    RAISE EXCEPTION 'a resale charge comes only from the payment provider''s signed event' USING ERRCODE = 'insufficient_privilege';
  END IF;
  PERFORM billing.require_own(p_account_id);
  IF p_amount <= 0 OR p_months NOT IN (1, 12) OR btrim(p_event_id) = '' OR NOT EXISTS (SELECT 1 FROM public.sub_accounts s WHERE s.id = p_sub_account_id AND s.account_id = p_account_id) THEN
    RAISE EXCEPTION 'a resale charge is a positive price for one of the Account''s Sub-accounts' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT * INTO r FROM billing.accounts WHERE account_id = p_account_id FOR UPDATE;
  IF r.account_id IS NULL THEN
    RAISE EXCEPTION 'the Account has no billing row' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF EXISTS (SELECT 1 FROM billing.invoices WHERE account_id = p_account_id AND period_key = v_key) THEN
    RETURN;
  END IF;
  IF p_can_recover IS DISTINCT FROM true THEN
    RAISE EXCEPTION 'A new wholesale payment needs a worker that can recover its original charge. Retry the settlement.'
      USING ERRCODE = '40001';
  END IF;
  SELECT i.* INTO quoted FROM billing.resale_charge_attempts a,
    LATERAL jsonb_populate_record(NULL::billing.invoices, a.invoice) i
    WHERE a.account_id = p_account_id AND a.charge_key = 'billing:' || v_key;
  IF FOUND THEN
    RETURN QUERY
      INSERT INTO billing.invoices (account_id, id, number, kind, period_key, status, period_start, period_end, issued_at, lines, currency, subtotal_micros, tax_micros, total_micros, billed_to)
      VALUES (p_account_id, quoted.id, billing.next_invoice_number(p_account_id), 'resale', v_key, 'open', quoted.period_start, quoted.period_end, quoted.issued_at,
              quoted.lines, quoted.currency, 0, quoted.tax_micros, 0, quoted.billed_to)
      RETURNING *;
    RETURN;
  END IF;
  RETURN QUERY
    INSERT INTO billing.invoices (account_id, id, number, kind, period_key, status, period_start, period_end, issued_at, lines, currency, subtotal_micros, tax_micros, total_micros, billed_to)
    SELECT p_account_id, gen_random_uuid(), billing.next_invoice_number(p_account_id), 'resale', v_key, 'open',
           v_at, v_at + make_interval(months => p_months), v_at,
           jsonb_build_array(jsonb_build_object('kind', 'resale', 'description', p_description,
             'amount', jsonb_build_object('amountMicros', p_amount, 'currency', p_currency), 'subAccountId', p_sub_account_id, 'usage', NULL)),
           p_currency, 0, billing.share(p_amount, billing.tax_bps(p_account_id, r.details), 10000, p_currency), 0, r.details
    RETURNING *;
END
$$;

REVOKE ALL ON FUNCTION billing.issue_resale(uuid, text, text, uuid, text, bigint, text, int, boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION billing.issue_resale(uuid, text, text, uuid, text, bigint, text, int, boolean) TO mados_app;

CREATE OR REPLACE FUNCTION billing.issue_resale(p_account_id uuid, p_provider text, p_event_id text, p_sub_account_id uuid, p_description text, p_amount bigint, p_currency text, p_months int)
  RETURNS SETOF billing.invoices LANGUAGE sql VOLATILE SECURITY INVOKER SET search_path = pg_catalog, pg_temp AS $$
    SELECT * FROM billing.issue_resale(p_account_id, p_provider, p_event_id, p_sub_account_id, p_description, p_amount, p_currency, p_months, false)
$$;

CREATE FUNCTION billing.finish_resale_charge() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  DELETE FROM billing.resale_charge_attempts WHERE account_id = NEW.account_id AND charge_key = 'billing:' || NEW.period_key;
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION billing.finish_resale_charge() FROM PUBLIC;
CREATE TRIGGER finish_resale_charge AFTER UPDATE OF status ON billing.invoices
  FOR EACH ROW WHEN (NEW.kind = 'resale' AND NEW.status = 'paid')
  EXECUTE FUNCTION billing.finish_resale_charge();
