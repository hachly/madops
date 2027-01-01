-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.subscriptions ADD COLUMN next_try_at timestamptz;
GRANT INSERT (next_try_at), UPDATE (next_try_at) ON payments.subscriptions TO mados_app;

CREATE FUNCTION payments.end_next_try() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp
  AS $$
  BEGIN
    NEW.next_try_at := NULL;
    RETURN NEW;
  END
  $$;
REVOKE ALL ON FUNCTION payments.end_next_try() FROM PUBLIC;
CREATE TRIGGER end_next_try BEFORE UPDATE ON payments.subscriptions
  FOR EACH ROW WHEN (OLD.next_try_at IS NOT NULL AND NEW.next_try_at IS NOT DISTINCT FROM OLD.next_try_at
    AND (NEW.status, NEW.retry_count, NEW.failed_at) IS DISTINCT FROM (OLD.status, OLD.retry_count, OLD.failed_at))
  EXECUTE FUNCTION payments.end_next_try();

INSERT INTO engine.due_tools (tool, why, planned_by, planned_by_kinds)
SELECT 'payments.subscriptions.replan', 'A late renewal looked at before it is charged.', planned_by || '{payments.settings.update}'::text[], planned_by_kinds
  FROM engine.due_tools WHERE tool = 'payments.subscriptions.renew';
