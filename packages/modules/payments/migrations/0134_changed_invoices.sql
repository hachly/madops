-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.invoices ADD COLUMN changed_at timestamptz;
COMMENT ON COLUMN payments.invoices.changed_at IS 'When a sent invoice was last changed or closed.';
ALTER TABLE payments.invoices ADD COLUMN changed_version bigint;
COMMENT ON COLUMN payments.invoices.changed_version IS 'The version that last change made; a payer must name this one or a later one as shown to them.';
GRANT UPDATE (changed_at, changed_version) ON payments.invoices TO mados_app;

UPDATE engine.due_tools SET planned_by = array_append(planned_by, 'payments.invoices.revise')
  WHERE tool = 'payments.invoices.reminders.run' AND NOT 'payments.invoices.revise' = ANY (planned_by);

CREATE FUNCTION payments.invoice_moved_reminds_again() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  IF NEW.payment_schedule IS NULL THEN
    IF NEW.due_on <> OLD.due_on THEN
      NEW.reminded_days := '{}';
    END IF;
    RETURN NEW;
  END IF;
  NEW.reminded_parts := coalesce((
    SELECT jsonb_object_agg(r.key, r.value) FROM jsonb_each(NEW.reminded_parts) r
     WHERE NOT EXISTS (
       SELECT 1 FROM jsonb_array_elements(NEW.payment_schedule) n
         JOIN jsonb_array_elements(coalesce(OLD.payment_schedule, '[]'::jsonb)) o ON o ->> 'id' = n ->> 'id'
        WHERE n ->> 'id' = r.key AND n ->> 'dueOn' <> o ->> 'dueOn')), '{}'::jsonb);
  RETURN NEW;
END
$$;
CREATE TRIGGER invoice_moved_reminds_again BEFORE UPDATE OF due_on, payment_schedule ON payments.invoices
  FOR EACH ROW EXECUTE FUNCTION payments.invoice_moved_reminds_again();
