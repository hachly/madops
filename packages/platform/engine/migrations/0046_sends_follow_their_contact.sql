-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION engine.move_send_contacts(p_module text, p_ids uuid[], p_contact uuid) RETURNS SETOF uuid
  LANGUAGE sql
  SECURITY DEFINER
  SET search_path = engine, pg_catalog, pg_temp
  AS $$
  UPDATE engine.dispatch
     SET contact_id = p_contact
   WHERE account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids())
     AND module = p_module AND id = ANY (p_ids) AND contact_id IS DISTINCT FROM p_contact
  RETURNING id
$$;

REVOKE ALL ON FUNCTION engine.move_send_contacts(text, uuid[], uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION engine.move_send_contacts(text, uuid[], uuid) TO mados_app;
