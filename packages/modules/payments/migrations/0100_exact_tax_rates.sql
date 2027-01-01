-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.tax_rates ADD COLUMN rate_ppm int CHECK (rate_ppm BETWEEN 0 AND 1000000);
GRANT INSERT (rate_ppm), UPDATE (rate_ppm) ON payments.tax_rates TO mados_app;

CREATE FUNCTION payments.tax_rate_changed() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog AS $$
BEGIN
  NEW.rate_ppm := NULL;
  RETURN NEW;
END
$$;
CREATE TRIGGER tax_rate_changed BEFORE UPDATE ON payments.tax_rates
  FOR EACH ROW WHEN (NEW.rate_bps IS DISTINCT FROM OLD.rate_bps AND NEW.rate_ppm IS NOT DISTINCT FROM OLD.rate_ppm)
  EXECUTE FUNCTION payments.tax_rate_changed();
