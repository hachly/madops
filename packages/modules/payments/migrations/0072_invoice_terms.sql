-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.invoices
  ADD COLUMN name text CHECK (name IS NULL OR length(name) BETWEEN 1 AND 200),
  ADD COLUMN discount jsonb CHECK (discount IS NULL OR jsonb_typeof(discount) = 'object'),
  ADD COLUMN automatic_tax boolean,
  ADD COLUMN tips jsonb CHECK (tips IS NULL OR jsonb_typeof(tips) = 'object'),
  ADD COLUMN payment_schedule jsonb CHECK (payment_schedule IS NULL OR jsonb_typeof(payment_schedule) = 'array'),
  ADD COLUMN late_fee jsonb CHECK (late_fee IS NULL OR jsonb_typeof(late_fee) = 'object'),
  ADD COLUMN attachments jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(attachments) = 'array'),
  ADD COLUMN reminded_parts jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(reminded_parts) = 'object');
GRANT INSERT (name, discount, automatic_tax, tips, payment_schedule, late_fee, attachments),
      UPDATE (name, discount, automatic_tax, tips, payment_schedule, late_fee, attachments)
  ON payments.invoices TO mados_app;

ALTER TABLE payments.payments
  ADD COLUMN tip_micros bigint NOT NULL DEFAULT 0 CHECK (tip_micros >= 0),
  ADD CONSTRAINT payments_tip_within_amount CHECK (tip_micros <= amount_micros);

CREATE FUNCTION payments.invoice_part_reminded(p_invoice uuid, p_part uuid, p_days int[]) RETURNS int[]
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_days int[];
BEGIN
  IF t.account_id IS NULL OR t.sub_account_id IS NULL OR t.principal_kind IS DISTINCT FROM 'system' THEN
    RAISE EXCEPTION 'an invoice''s reminders are marked by the platform''s reminders run alone' USING ERRCODE = 'insufficient_privilege';
  END IF;
  UPDATE payments.invoices i
     SET reminded_parts = jsonb_set(i.reminded_parts, ARRAY[p_part::text], to_jsonb(ARRAY(
           SELECT DISTINCT d FROM unnest(
             ARRAY(SELECT jsonb_array_elements_text(coalesce(i.reminded_parts -> p_part::text, '[]'::jsonb))::int)
             || ARRAY(
               SELECT x FROM unnest(p_days) x
                WHERE x = ANY (coalesce((SELECT s.reminder_days FROM payments.settings s WHERE s.sub_account_id = i.sub_account_id AND s.account_id = i.account_id), '{}'::int[]))
             )) d ORDER BY d)), true)
   WHERE i.sub_account_id = t.sub_account_id AND i.account_id = t.account_id AND i.id = p_invoice
     AND i.state = 'sent' AND i.deleted_at IS NULL
     AND i.payment_schedule @> jsonb_build_array(jsonb_build_object('id', p_part::text))
  RETURNING ARRAY(SELECT jsonb_array_elements_text(i.reminded_parts -> p_part::text)::int) INTO v_days;
  RETURN v_days;
END
$$;
REVOKE ALL ON FUNCTION payments.invoice_part_reminded(uuid, uuid, int[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION payments.invoice_part_reminded(uuid, uuid, int[]) TO mados_app;
