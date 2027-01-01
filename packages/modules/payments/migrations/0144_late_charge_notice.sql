-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.subscriptions ADD COLUMN notice_message_id uuid;
GRANT INSERT (notice_message_id), UPDATE (notice_message_id) ON payments.subscriptions TO mados_app;

CREATE FUNCTION payments.end_notice() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp
  AS $$
  BEGIN
    NEW.notice_message_id := NULL;
    RETURN NEW;
  END
  $$;
REVOKE ALL ON FUNCTION payments.end_notice() FROM PUBLIC;
CREATE TRIGGER end_notice BEFORE UPDATE ON payments.subscriptions
  FOR EACH ROW WHEN (OLD.notice_message_id IS NOT NULL AND NEW.notice_message_id IS NOT DISTINCT FROM OLD.notice_message_id
    AND (NEW.renewals, NEW.retry_count, NEW.failed_at) IS DISTINCT FROM (OLD.renewals, OLD.retry_count, OLD.failed_at))
  EXECUTE FUNCTION payments.end_notice();
