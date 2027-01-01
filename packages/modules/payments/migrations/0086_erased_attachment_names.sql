-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION payments.attachments_named(p_row jsonb) RETURNS boolean
  LANGUAGE sql IMMUTABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT jsonb_typeof(p_row -> 'attachments') = 'array'
       AND EXISTS (SELECT 1 FROM jsonb_array_elements(p_row -> 'attachments') a
                    WHERE jsonb_typeof(a) = 'object' AND a ? 'name' AND a ->> 'name' IS DISTINCT FROM 'erased')
  $$;

CREATE FUNCTION payments.attachments_unnamed(p_row jsonb) RETURNS jsonb
  LANGUAGE sql IMMUTABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT CASE WHEN payments.attachments_named(p_row)
      THEN jsonb_set(p_row, '{attachments}', (
             SELECT coalesce(jsonb_agg(CASE WHEN jsonb_typeof(a) = 'object' AND a ? 'name' THEN a || '{"name": "erased"}'::jsonb ELSE a END ORDER BY n), '[]'::jsonb)
               FROM jsonb_array_elements(p_row -> 'attachments') WITH ORDINALITY AS e(a, n)))
      ELSE p_row END
  $$;
REVOKE ALL ON FUNCTION payments.attachments_named(jsonb) FROM PUBLIC;
REVOKE ALL ON FUNCTION payments.attachments_unnamed(jsonb) FROM PUBLIC;

CREATE OR REPLACE FUNCTION public.payments_forget_erased_money() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_id uuid;
  v_blanked uuid[];
  v_ids uuid[];
  v_keys text[];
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

  WITH gone AS (
    UPDATE public.owned_files o SET name = 'erased', deleted_at = coalesce(o.deleted_at, now()), version = o.version + 1
     WHERE o.sub_account_id = NEW.sub_account_id AND o.account_id = NEW.account_id AND o.owner_kind = 'payment-invoice'
       AND (o.deleted_at IS NULL OR o.name <> 'erased')
       AND o.owner_id IN (SELECT i.id FROM payments.invoices i
                           WHERE i.sub_account_id = NEW.sub_account_id AND i.account_id = NEW.account_id AND i.contact_id = NEW.contact_id)
    RETURNING o.storage_key)
  SELECT coalesce(array_agg(storage_key), '{}') INTO v_keys FROM gone;
  IF cardinality(v_keys) > 0 THEN
    UPDATE public.record_file_blobs SET content = '\x'::bytea
     WHERE sub_account_id = NEW.sub_account_id AND account_id = NEW.account_id AND storage_key = ANY (v_keys);
  END IF;
  UPDATE payments.invoices i
     SET attachments = '[]'::jsonb, version = i.version + 1
   WHERE i.sub_account_id = NEW.sub_account_id AND i.account_id = NEW.account_id AND i.contact_id = NEW.contact_id
     AND i.attachments IS NOT NULL AND i.attachments <> '[]'::jsonb;
  UPDATE public.activity_log_lines l
     SET before = payments.attachments_unnamed(l.before), after = payments.attachments_unnamed(l.after)
   WHERE l.account_id = NEW.account_id AND l.sub_account_id = NEW.sub_account_id AND l.record_kind = 'invoice'
     AND l.record_id IN (SELECT i.id FROM payments.invoices i
                          WHERE i.sub_account_id = NEW.sub_account_id AND i.account_id = NEW.account_id AND i.contact_id = NEW.contact_id)
     AND (payments.attachments_named(l.before) OR payments.attachments_named(l.after));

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

UPDATE public.activity_log_lines l
   SET before = payments.attachments_unnamed(l.before), after = payments.attachments_unnamed(l.after)
  FROM payments.invoices i
  JOIN public.contact_erasures e ON e.sub_account_id = i.sub_account_id AND e.account_id = i.account_id AND e.contact_id = i.contact_id
 WHERE l.account_id = i.account_id AND l.sub_account_id = i.sub_account_id AND l.record_kind = 'invoice' AND l.record_id = i.id
   AND (payments.attachments_named(l.before) OR payments.attachments_named(l.after));
