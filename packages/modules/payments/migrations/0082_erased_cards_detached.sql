-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.cards
  ADD COLUMN detach_token text,
  ADD COLUMN detach_queued_at timestamptz,
  ADD COLUMN detach_next_at timestamptz,
  ADD COLUMN detach_tries integer NOT NULL DEFAULT 0 CHECK (detach_tries >= 0),
  ADD CONSTRAINT cards_detach_queued CHECK ((detach_token IS NULL) = (detach_queued_at IS NULL) AND (detach_token IS NULL) = (detach_next_at IS NULL));
CREATE INDEX cards_to_detach ON payments.cards (detach_next_at) WHERE detach_token IS NOT NULL;

INSERT INTO secrets.plain_columns (relation, column_name, why, bearer) VALUES
  ('payments.cards', 'detach_token', 'The provider''s id for a saved card of an erased Contact, held only until the provider has removed the card; only our own provider key (never stored here) can use it.', true);

CREATE OR REPLACE FUNCTION public.payments_forget_erased_money() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_id uuid;
  v_blanked uuid[];
  v_ids uuid[];
  v_why text := 'Financial records are kept for the business''s books and tax: amounts, numbers and dates stay, under an id that names no one.';
BEGIN
  FOR v_id IN
    UPDATE payments.subscriptions s
       SET status = 'cancelled', cancel_at_period_end = false, retrying = false, card_token = NULL, version = s.version + 1
     WHERE s.sub_account_id = NEW.sub_account_id AND s.account_id = NEW.account_id AND s.contact_id = NEW.contact_id
       AND (s.status <> 'cancelled' OR s.card_token IS NOT NULL)
    RETURNING s.id
  LOOP
    PERFORM engine.cancel_events('payments.subscription-renew:' || v_id::text);
  END LOOP;

  FOR v_id IN
    UPDATE payments.schedules sc
       SET count = cardinality(sc.issued_invoice_ids), payment_method_id = NULL, version = sc.version + 1
     WHERE sc.sub_account_id = NEW.sub_account_id AND sc.account_id = NEW.account_id AND sc.contact_id = NEW.contact_id
       AND (sc.count IS DISTINCT FROM cardinality(sc.issued_invoice_ids) OR sc.payment_method_id IS NOT NULL)
    RETURNING sc.id
  LOOP
    PERFORM engine.cancel_events('payments.invoice-schedule:' || v_id::text);
  END LOOP;

  WITH blanked AS (
    UPDATE payments.cards c
       SET removed_at = coalesce(c.removed_at, now()),
           detach_token = CASE WHEN c.provider_token <> '' THEN c.provider_token ELSE c.detach_token END,
           detach_queued_at = CASE WHEN c.provider_token <> '' THEN now() ELSE c.detach_queued_at END,
           detach_next_at = CASE WHEN c.provider_token <> '' THEN now() ELSE c.detach_next_at END,
           provider_token = '', version = c.version + 1
     WHERE c.sub_account_id = NEW.sub_account_id AND c.account_id = NEW.account_id AND c.contact_id = NEW.contact_id
       AND (c.removed_at IS NULL OR c.provider_token <> '')
    RETURNING c.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_blanked FROM blanked;
  PERFORM public.contact_erasure_blank(NEW.sub_account_id, NEW.account_id, NEW.contact_id, v_blanked);

  UPDATE payments.card_links l
     SET deleted_at = now(), version = l.version + 1
   WHERE l.sub_account_id = NEW.sub_account_id AND l.account_id = NEW.account_id AND l.contact_id = NEW.contact_id AND l.deleted_at IS NULL;

  WITH blanked AS (
    UPDATE payments.checkouts k
       SET email = NULL, phone = NULL, customer = '{}'::jsonb, version = k.version + 1
     WHERE k.sub_account_id = NEW.sub_account_id AND k.account_id = NEW.account_id
       AND (k.email IS NOT NULL OR k.phone IS NOT NULL OR k.customer <> '{}'::jsonb)
       AND (k.contact_id = NEW.contact_id
            OR EXISTS (SELECT 1 FROM payments.orders o
                        WHERE o.sub_account_id = k.sub_account_id AND o.account_id = k.account_id AND o.checkout_id = k.id AND o.contact_id = NEW.contact_id)
            OR EXISTS (SELECT 1 FROM payments.payments p
                        WHERE p.sub_account_id = k.sub_account_id AND p.account_id = k.account_id AND p.checkout_id = k.id AND p.contact_id = NEW.contact_id))
    RETURNING k.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_blanked FROM blanked;
  PERFORM public.contact_erasure_blank(NEW.sub_account_id, NEW.account_id, NEW.contact_id, v_blanked);

  WITH blanked AS (
    UPDATE payments.gift_cards g
       SET email = NULL, version = g.version + 1
     WHERE g.sub_account_id = NEW.sub_account_id AND g.account_id = NEW.account_id AND g.contact_id = NEW.contact_id AND g.email IS NOT NULL
    RETURNING g.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_blanked FROM blanked;
  PERFORM public.contact_erasure_blank(NEW.sub_account_id, NEW.account_id, NEW.contact_id, v_blanked);

  SELECT coalesce(array_agg(i.id ORDER BY i.id), '{}') INTO v_ids FROM payments.invoices i
   WHERE i.sub_account_id = NEW.sub_account_id AND i.account_id = NEW.account_id AND i.contact_id = NEW.contact_id;
  PERFORM public.contact_erasure_keep(NEW.sub_account_id, NEW.account_id, NEW.contact_id, 'payments', 'invoices', v_why, v_ids);
  SELECT coalesce(array_agg(p.id ORDER BY p.id), '{}') INTO v_ids FROM payments.payments p
   WHERE p.sub_account_id = NEW.sub_account_id AND p.account_id = NEW.account_id AND p.contact_id = NEW.contact_id;
  PERFORM public.contact_erasure_keep(NEW.sub_account_id, NEW.account_id, NEW.contact_id, 'payments', 'payments', v_why, v_ids);
  SELECT coalesce(array_agg(r.id ORDER BY r.id), '{}') INTO v_ids FROM payments.refunds r
    JOIN payments.payments p ON p.sub_account_id = r.sub_account_id AND p.account_id = r.account_id AND p.id = r.payment_id
   WHERE r.sub_account_id = NEW.sub_account_id AND r.account_id = NEW.account_id AND p.contact_id = NEW.contact_id;
  PERFORM public.contact_erasure_keep(NEW.sub_account_id, NEW.account_id, NEW.contact_id, 'payments', 'refunds', v_why, v_ids);
  SELECT coalesce(array_agg(o.id ORDER BY o.id), '{}') INTO v_ids FROM payments.orders o
   WHERE o.sub_account_id = NEW.sub_account_id AND o.account_id = NEW.account_id AND o.contact_id = NEW.contact_id;
  PERFORM public.contact_erasure_keep(NEW.sub_account_id, NEW.account_id, NEW.contact_id, 'payments', 'orders', v_why, v_ids);
  RETURN NULL;
END
$$;

CREATE FUNCTION payments.raise_card_detaches_due(p_limit integer) RETURNS integer
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v integer;
BEGIN
  INSERT INTO engine.scheduled_event AS s (sub_account_id, account_id, key, type, data, run_at, tool)
  SELECT d.sub_account_id, d.account_id, 'payments.cards-detach', 'payments.cards-detach', '{}'::jsonb, now(), 'payments.cards.detach-erased'
    FROM (SELECT DISTINCT c.sub_account_id, c.account_id
            FROM (SELECT sub_account_id, account_id FROM payments.cards
                   WHERE detach_token IS NOT NULL AND detach_next_at <= now()
                   ORDER BY detach_next_at LIMIT p_limit) c) d
    JOIN public.sub_accounts sa ON sa.id = d.sub_account_id AND sa.account_id = d.account_id AND sa.deleted_at IS NULL
    JOIN public.accounts a ON a.id = d.account_id AND a.closed_at IS NULL
  ON CONFLICT (sub_account_id, account_id, key) DO UPDATE
    SET type = excluded.type, record_kind = NULL, record_id = NULL, data = excluded.data, tool = excluded.tool, run_at = excluded.run_at,
        event_id = CASE WHEN s.tool IS NOT DISTINCT FROM excluded.tool AND s.type = excluded.type THEN s.event_id END,
        attempts = CASE WHEN s.tool IS NOT DISTINCT FROM excluded.tool AND s.type = excluded.type THEN s.attempts ELSE 0 END
    WHERE s.tool IS DISTINCT FROM excluded.tool OR s.type IS DISTINCT FROM excluded.type OR (s.event_id IS NULL AND s.run_at > excluded.run_at);
  GET DIAGNOSTICS v = ROW_COUNT;
  RETURN v;
END
$$;
REVOKE ALL ON FUNCTION payments.raise_card_detaches_due(integer) FROM PUBLIC;

INSERT INTO engine.platform_tools (tool, key, why, raises) VALUES
  ('payments.cards.detach-erased', 'payments.cards-detach', 'Removes an erased Contact''s saved cards at their payment provider, after the erasure, and clears the token held for it.', 'payments.raise_card_detaches_due');
