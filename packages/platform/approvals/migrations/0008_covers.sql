-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE approvals ADD COLUMN covers jsonb;

CREATE FUNCTION approvals_covers_guard() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
BEGIN
  IF NEW.covers IS DISTINCT FROM OLD.covers THEN
    RAISE EXCEPTION 'approvals: what a request asks for never changes';
  END IF;
  RETURN NEW;
END $$;

CREATE TRIGGER approvals_covers_guard BEFORE UPDATE ON approvals FOR EACH ROW EXECUTE FUNCTION approvals_covers_guard();
