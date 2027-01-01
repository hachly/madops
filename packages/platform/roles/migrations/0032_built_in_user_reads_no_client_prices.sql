-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION permissions.role_allows(p_built_in text, p_role uuid, p_account uuid, p_module text, p_action text) RETURNS boolean
  LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT CASE
      WHEN p_built_in IN ('owner', 'admin') THEN true
      WHEN p_built_in = 'user' THEN p_action <> 'manage-settings' AND p_module <> ALL (ARRAY['roles', 'users', 'keys', 'apps', 'operator-access', 'billing', 'client-plans', 'rebilling', 'reselling'])
        AND p_module || ':' || p_action <> ALL (ARRAY['clients:create', 'clients:edit', 'clients:delete'])
      WHEN p_role IS NULL THEN false
      ELSE EXISTS (SELECT 1 FROM public.roles x WHERE x.account_id = p_account AND x.id = p_role AND x.deleted_at IS NULL AND p_module || ':' || p_action = ANY (x.rights))
    END
  $$;
REVOKE ALL ON FUNCTION permissions.role_allows(text, uuid, uuid, text, text) FROM PUBLIC;
