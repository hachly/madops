-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION workflows_paused_among(p_ids uuid[])
  RETURNS SETOF uuid
  LANGUAGE sql
  STABLE
  SECURITY DEFINER
  SET search_path = public, pg_catalog, pg_temp
  AS $$
  SELECT w.id
    FROM workflows w
   WHERE w.account_id = tenancy.account_id() AND w.id = ANY (p_ids)
     AND (w.sub_account_id IS NULL OR w.sub_account_id = ANY (tenancy.sub_account_ids()))
     AND w.status = 'paused'
$$;
REVOKE ALL ON FUNCTION workflows_paused_among(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION workflows_paused_among(uuid[]) TO mados_app;
