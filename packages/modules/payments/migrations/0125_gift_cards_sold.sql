-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.gift_cards
  ADD COLUMN order_id uuid,
  ADD COLUMN line_id uuid,
  ADD COLUMN unit int CHECK (unit > 0),
  ADD COLUMN send_at timestamptz,
  ADD COLUMN sent_at timestamptz,
  ADD COLUMN refunds jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(refunds) = 'array');

CREATE UNIQUE INDEX gift_cards_sold ON payments.gift_cards (sub_account_id, account_id, order_id, line_id, unit) WHERE order_id IS NOT NULL;

CREATE FUNCTION public.payments_forget_erased_gifts() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_blanked uuid[];
BEGIN
  WITH blanked AS (
    UPDATE payments.checkouts k
       SET customer = jsonb_set(k.customer, '{gifts}', (
             SELECT coalesce(jsonb_agg(t.gift ORDER BY t.at) FILTER (WHERE NOT t.gift->>'lineId' = ANY (theirs.lines)), '[]')
               FROM jsonb_array_elements(k.customer->'gifts') WITH ORDINALITY t(gift, at))), version = k.version + 1
      FROM (SELECT o.checkout_id, array_agg(g.line_id::text) AS lines
              FROM payments.gift_cards g
              JOIN payments.orders o ON o.sub_account_id = g.sub_account_id AND o.account_id = g.account_id AND o.id = g.order_id
             WHERE g.sub_account_id = NEW.sub_account_id AND g.account_id = NEW.account_id AND g.contact_id = NEW.contact_id
             GROUP BY o.checkout_id) theirs
     WHERE k.sub_account_id = NEW.sub_account_id AND k.account_id = NEW.account_id AND k.id = theirs.checkout_id AND k.customer ? 'gifts'
    RETURNING k.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_blanked FROM blanked;
  PERFORM public.contact_erasure_blank(NEW.sub_account_id, NEW.account_id, NEW.contact_id, v_blanked);
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION public.payments_forget_erased_gifts() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.payments_forget_erased_gifts() TO mados_app;

CREATE TRIGGER payments_forget_erased_gifts AFTER INSERT ON public.contact_erasures
  FOR EACH ROW EXECUTE FUNCTION public.payments_forget_erased_gifts();

INSERT INTO engine.due_tools (tool, why, planned_by, planned_by_kinds) VALUES
  ('payments.gift-cards.deliver', 'A gift card an order bought is emailed to whoever it is for, at once or in the morning of the day the buyer chose.',
   '{payments.checkouts.complete,payments.checkout-pages.checked,payments.upsells.accept,payments.orders.mark-paid,payments.events.receive}', '{provider,visitor,member}');
