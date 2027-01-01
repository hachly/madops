-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION permissions.tools_take(p_tools text[], p_module text, p_action text) RETURNS boolean
  LANGUAGE plpgsql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  RETURN p_tools IS NULL
    OR EXISTS (SELECT 1 FROM public.tool_rights r
                WHERE r.tool = ANY (p_tools) AND r.action = p_action
                  AND r.module = CASE WHEN p_module LIKE 'object-%' THEN 'custom-objects' ELSE p_module END);
END
$$;
REVOKE ALL ON FUNCTION permissions.tools_take(text[], text, text) FROM PUBLIC;

CREATE FUNCTION tenancy.tools_take(p_tools text[], p_module text, p_action text) RETURNS boolean
  LANGUAGE sql STABLE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$ SELECT permissions.tools_take(p_tools, p_module, p_action) $$;
REVOKE ALL ON FUNCTION tenancy.tools_take(text[], text, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION tenancy.tools_take(text[], text, text) TO mados_app;
