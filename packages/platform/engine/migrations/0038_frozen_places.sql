-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION engine.place_frozen(p_account_id uuid, p_sub_account_id uuid) RETURNS text
  LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT CASE
      WHEN NOT tenancy.sub_account_live(p_account_id, p_sub_account_id) THEN 'trash'
      WHEN EXISTS (SELECT 1 FROM public.sub_accounts s
                    WHERE s.account_id = p_account_id AND s.id = p_sub_account_id AND s.paused_at IS NOT NULL) THEN 'paused'
    END
  $$;
REVOKE ALL ON FUNCTION engine.place_frozen(uuid, uuid) FROM PUBLIC;

ALTER TABLE engine.scheduled_event ADD COLUMN missed_at timestamptz;
