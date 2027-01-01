-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.prices ADD COLUMN payments integer CHECK (payments >= 2);

ALTER TABLE payments.checkouts ADD COLUMN source jsonb CHECK (jsonb_typeof(source) = 'object');

CREATE FUNCTION payments.last_payment_ends_plan() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  IF EXISTS (SELECT 1 FROM payments.prices p
              WHERE p.sub_account_id = NEW.sub_account_id AND p.account_id = NEW.account_id AND p.id = NEW.price_id
                AND p.payments <= NEW.renewals + (NEW.starts_at IS NULL)::int) THEN
    NEW.status := 'cancelled';
  END IF;
  RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION payments.last_payment_ends_plan() FROM PUBLIC;
CREATE TRIGGER last_payment_ends_plan BEFORE UPDATE OF renewals ON payments.subscriptions
  FOR EACH ROW WHEN (NEW.renewals > OLD.renewals AND NEW.status <> 'cancelled') EXECUTE FUNCTION payments.last_payment_ends_plan();
