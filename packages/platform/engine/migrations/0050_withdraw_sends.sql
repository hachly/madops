-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION engine.withdraw_sends(p_module text, p_ids uuid[]) RETURNS SETOF uuid
  LANGUAGE sql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
  UPDATE engine.dispatch d
     SET fence = d.fence + 1, lease_until = '-infinity', lease_owner = NULL
   WHERE d.account_id = tenancy.account_id() AND d.sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[])
     AND d.module = p_module AND d.id = ANY (p_ids) AND d.state = 0 AND d.send_state = 0
  RETURNING d.id
$$;

REVOKE ALL ON FUNCTION engine.withdraw_sends(text, uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION engine.withdraw_sends(text, uuid[]) TO mados_app;
