-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE public.tool_rights ADD COLUMN also text;

CREATE OR REPLACE FUNCTION permissions.caller_may_tool(p_tool text) RETURNS boolean
  LANGUAGE plpgsql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_module text;
  v_action text;
  v_also text;
BEGIN
  SELECT r.module, r.action, r.also INTO v_module, v_action, v_also FROM public.tool_rights r WHERE r.tool = p_tool AND r.own;
  RETURN FOUND AND (permissions.caller_may(v_module, v_action) OR (v_also IS NOT NULL AND permissions.caller_role_may(v_also, v_action)));
END
$$;
REVOKE ALL ON FUNCTION permissions.caller_may_tool(text) FROM PUBLIC;

CREATE OR REPLACE FUNCTION tenancy.claim_included(p_tool text) RETURNS boolean
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_module text;
  v_action text;
  v_also text;
BEGIN
  IF t.account_id IS NULL OR t.principal_id IS NULL OR current_setting('transaction_read_only') = 'on' THEN
    RETURN false;
  END IF;
  SELECT r.module, r.action, r.also INTO v_module, v_action, v_also FROM public.tool_rights r WHERE r.tool = p_tool AND r.own;
  IF NOT FOUND
     OR NOT (permissions.caller_role_may(v_module, v_action) OR (v_also IS NOT NULL AND permissions.caller_role_may(v_also, v_action)))
     OR NOT permissions.caller_grant_names(p_tool) THEN
    RETURN false;
  END IF;
  DELETE FROM tenancy.included_claims c WHERE c.backend = pg_backend_pid() AND c.xact <> pg_current_xact_id();
  INSERT INTO tenancy.included_claims (backend, xact, place, tool)
  VALUES (pg_backend_pid(), pg_current_xact_id(), tenancy.claim_place(t), p_tool)
  ON CONFLICT DO NOTHING;
  RETURN true;
END
$$;
REVOKE ALL ON FUNCTION tenancy.claim_included(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION tenancy.claim_included(text) TO mados_app;
