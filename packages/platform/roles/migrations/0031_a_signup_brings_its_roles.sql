-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.staff_role_put(p_id uuid, p_name text, p_rights text[], p_only_assigned boolean, p_hidden_fields text[], p_deleted boolean)
  RETURNS SETOF public.roles
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v public.roles;
  v_found boolean;
  v_rights text[];
  v_action text;
  v_signup boolean := coalesce(t.principal_kind = 'system' AND t.principal_id LIKE 'client-plan-signup:%' AND t.sub_account_id IS NOT NULL, false);
BEGIN
  IF p_id IS NULL THEN
    RAISE EXCEPTION 'a Role needs its id' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  SELECT * INTO v FROM public.roles x WHERE x.account_id = t.account_id AND x.id = p_id FOR UPDATE;
  v_found := FOUND;
  v_action := CASE WHEN NOT v_found THEN 'create' WHEN coalesce(p_deleted, false) THEN 'delete' ELSE 'edit' END;
  IF t.account_id IS NULL OR (permissions.caller_user() IS NULL AND NOT (v_signup AND v_action = 'create'))
     OR NOT (permissions.caller_may('roles', v_action) OR permissions.caller_may('roles', 'manage-settings')) THEN
    RAISE EXCEPTION 'only a User whose Role may % Roles does this', v_action USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF v_found AND NOT permissions.caller_in_place(v.sub_account_id) THEN
    RAISE EXCEPTION 'Role % belongs to a place this transaction does not act in', p_id USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF NOT v_found AND coalesce(p_deleted, false) THEN
    RAISE EXCEPTION 'Role % does not exist', p_id USING ERRCODE = 'no_data_found';
  END IF;
  IF v_found AND (
       EXISTS (SELECT 1 FROM unnest(coalesce(v.rights, '{}')) r WHERE NOT permissions.caller_may(split_part(r, ':', 1), split_part(r, ':', 2)))
       OR NOT permissions.caller_shows(coalesce(v.only_assigned, false), coalesce(v.hidden_fields, '{}'))
     ) THEN
    RAISE EXCEPTION 'a User never changes or deletes a Role that allows or shows more than they may' USING ERRCODE = 'insufficient_privilege';
  END IF;
  v_rights := coalesce(p_rights, v.rights, '{}');
  IF NOT coalesce(p_deleted, false) AND EXISTS (
    SELECT 1 FROM unnest(v_rights) r WHERE NOT permissions.caller_may(split_part(r, ':', 1), split_part(r, ':', 2))
  ) THEN
    RAISE EXCEPTION 'a Role never allows more than the User who sets it may do' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF NOT coalesce(p_deleted, false) AND NOT v_signup
     AND NOT permissions.caller_shows(coalesce(p_only_assigned, v.only_assigned, false), coalesce(p_hidden_fields, v.hidden_fields, '{}')) THEN
    RAISE EXCEPTION 'a Role never shows more Records or fields than the User who sets it sees' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF v_found THEN
    RETURN QUERY
      UPDATE public.roles x
         SET name = coalesce(p_name, x.name),
             rights = v_rights,
             only_assigned = coalesce(p_only_assigned, x.only_assigned),
             hidden_fields = coalesce(p_hidden_fields, x.hidden_fields),
             deleted_at = CASE WHEN coalesce(p_deleted, false) THEN coalesce(x.deleted_at, now()) END
       WHERE x.account_id = t.account_id AND x.id = p_id
      RETURNING x.*;
  ELSE
    RETURN QUERY
      INSERT INTO public.roles AS x (account_id, id, sub_account_id, name, rights, only_assigned, hidden_fields)
      VALUES (t.account_id, p_id, t.sub_account_id, p_name, v_rights, coalesce(p_only_assigned, false), coalesce(p_hidden_fields, '{}'))
      RETURNING x.*;
  END IF;
END
$$;
