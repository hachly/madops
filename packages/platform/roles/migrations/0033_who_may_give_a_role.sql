-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION permissions.user_role_at(p_account uuid, p_user uuid, p_sub_account uuid, OUT o_built text, OUT o_role uuid)
  LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT x.built_in, x.role_id FROM (
      SELECT 1 AS n, r.built_in, r.role_id FROM public.sub_account_user_roles r
       WHERE r.sub_account_id = p_sub_account AND r.account_id = p_account AND r.user_id = p_user
      UNION ALL
      SELECT 2, r.built_in, r.role_id FROM public.account_user_roles r WHERE r.account_id = p_account AND r.user_id = p_user) x
     WHERE EXISTS (SELECT 1 FROM public.users u WHERE u.account_id = p_account AND u.id = p_user AND u.deactivated_at IS NULL)
     ORDER BY x.n LIMIT 1
  $$;
REVOKE ALL ON FUNCTION permissions.user_role_at(uuid, uuid, uuid) FROM PUBLIC;

CREATE FUNCTION permissions.user_shows(p_account uuid, p_user uuid, p_sub_account uuid, p_only_assigned boolean, p_hidden text[]) RETURNS boolean
  LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT coalesce((
      SELECT m.o_built IS NOT NULL OR EXISTS (
        SELECT 1 FROM public.roles x
         WHERE x.account_id = p_account AND x.id = m.o_role AND x.deleted_at IS NULL
           AND (NOT x.only_assigned OR coalesce(p_only_assigned, false)) AND coalesce(x.hidden_fields, '{}') <@ coalesce(p_hidden, '{}'))
        FROM permissions.user_role_at(p_account, p_user, p_sub_account) m), false)
  $$;
REVOKE ALL ON FUNCTION permissions.user_shows(uuid, uuid, uuid, boolean, text[]) FROM PUBLIC;

CREATE FUNCTION permissions.user_covers(p_account uuid, p_user uuid, p_sub_account uuid, p_built_in text, p_role uuid) RETURNS boolean
  LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT coalesce((
      SELECT CASE
        WHEN p_built_in = 'owner' THEN m.o_built = 'owner'
        WHEN p_built_in = 'admin' THEN m.o_built IN ('owner', 'admin')
        WHEN p_built_in = 'user' THEN m.o_built IN ('owner', 'admin', 'user')
        WHEN p_built_in IS NULL AND p_role IS NOT NULL THEN EXISTS (
          SELECT 1 FROM public.roles x
           WHERE x.account_id = p_account AND x.id = p_role
             AND permissions.user_shows(p_account, p_user, p_sub_account, x.only_assigned, x.hidden_fields)
             AND NOT EXISTS (
               SELECT 1 FROM unnest(x.rights) r
                WHERE NOT permissions.role_allows(m.o_built, m.o_role, p_account, split_part(r, ':', 1), split_part(r, ':', 2))))
      END FROM permissions.user_role_at(p_account, p_user, p_sub_account) m), false)
  $$;
REVOKE ALL ON FUNCTION permissions.user_covers(uuid, uuid, uuid, text, uuid) FROM PUBLIC;

CREATE OR REPLACE FUNCTION permissions.caller_shows(p_only_assigned boolean, p_hidden text[]) RETURNS boolean
  LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$ SELECT permissions.user_shows(t.account_id, permissions.caller_user(), t.sub_account_id, p_only_assigned, p_hidden) FROM tenancy.current() t $$;

CREATE OR REPLACE FUNCTION permissions.caller_covers(p_built_in text, p_role uuid) RETURNS boolean
  LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$ SELECT permissions.user_covers(t.account_id, permissions.caller_user(), t.sub_account_id, p_built_in, p_role) FROM tenancy.current() t $$;

CREATE FUNCTION permissions.user_may_not_give(p_account uuid, p_user uuid, p_sub_account uuid, p_role jsonb, p_reach jsonb) RETURNS text
  LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT CASE
      WHEN NOT coalesce((SELECT permissions.role_allows(m.o_built, m.o_role, p_account, 'users', 'manage-settings') FROM permissions.user_role_at(p_account, p_user, p_sub_account) m), false)
        THEN 'only a User whose Role may manage Users invites someone'
      WHEN NOT permissions.user_covers(p_account, p_user, p_sub_account, p_role ->> 'builtIn', (p_role ->> 'roleId')::uuid)
        THEN 'an invitation never gives a Role wider than its maker''s'
      WHEN EXISTS (SELECT 1 FROM public.users u WHERE u.account_id = p_account AND u.id = p_user AND u.reach = 'all') THEN NULL
      WHEN p_sub_account IS NULL AND p_reach ? 'all' THEN 'only a User who reaches every Sub-account invites someone who does'
      WHEN EXISTS (
        SELECT 1 FROM public.sub_accounts s
         WHERE s.account_id = p_account AND s.deleted_at IS NULL
           AND CASE WHEN p_sub_account IS NULL THEN jsonb_typeof(p_reach -> 'subAccountIds') = 'array' AND p_reach -> 'subAccountIds' ? s.id::text ELSE s.id = p_sub_account END
           AND NOT EXISTS (SELECT 1 FROM public.user_reach r WHERE r.sub_account_id = s.id AND r.account_id = p_account AND r.user_id = p_user))
        THEN 'an invitation never reaches a Sub-account its maker does not'
    END
  $$;
REVOKE ALL ON FUNCTION permissions.user_may_not_give(uuid, uuid, uuid, jsonb, jsonb) FROM PUBLIC;
