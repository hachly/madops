-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.orders ADD COLUMN delivery jsonb CHECK (jsonb_typeof(delivery) = 'object');

CREATE FUNCTION public.payments_forget_erased_deliveries() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_blanked uuid[];
BEGIN
  WITH blanked AS (
    UPDATE payments.orders o
       SET delivery = '{}'::jsonb, version = o.version + 1
     WHERE o.sub_account_id = NEW.sub_account_id AND o.account_id = NEW.account_id AND o.contact_id = NEW.contact_id AND o.delivery IS DISTINCT FROM '{}'::jsonb
    RETURNING o.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_blanked FROM blanked;
  PERFORM public.contact_erasure_blank(NEW.sub_account_id, NEW.account_id, NEW.contact_id, v_blanked);
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION public.payments_forget_erased_deliveries() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.payments_forget_erased_deliveries() TO mados_app;

CREATE TRIGGER payments_forget_erased_deliveries AFTER INSERT ON public.contact_erasures
  FOR EACH ROW EXECUTE FUNCTION public.payments_forget_erased_deliveries();
