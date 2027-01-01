-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.subscriptions ADD COLUMN terms jsonb CHECK (jsonb_typeof(terms) = 'object');
GRANT INSERT (terms), UPDATE (terms) ON payments.subscriptions TO mados_app;

CREATE OR REPLACE FUNCTION payments.last_payment_ends_plan() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  IF EXISTS (SELECT 1 FROM payments.prices p
              WHERE p.sub_account_id = NEW.sub_account_id AND p.account_id = NEW.account_id AND p.id = NEW.price_id
                AND CASE WHEN NEW.terms ->> 'priceId' = p.id::text THEN (NEW.terms ->> 'payments')::integer ELSE p.payments END
                    <= NEW.renewals + (NEW.starts_at IS NULL)::int) THEN
    NEW.status := 'cancelled';
  END IF;
  RETURN NEW;
END
$$;
