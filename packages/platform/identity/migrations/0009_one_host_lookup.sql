-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

DROP FUNCTION identity.host_place(text);

DROP FUNCTION identity.host_brand(text);
CREATE FUNCTION identity.host_brand(p_host text)
  RETURNS TABLE (account_id uuid, brand_id uuid, kind text, sub_account_id uuid)
  LANGUAGE sql STABLE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT h.account_id, h.brand_id, h.kind, h.sub_account_id FROM identity.hosts h
    WHERE h.host = p_host AND h.removed_at IS NULL
  $$;
REVOKE ALL ON FUNCTION identity.host_brand(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION identity.host_brand(text) TO mados_app;
