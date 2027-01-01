-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.platform_user_names_set(p_user uuid, p_first text, p_last text)
  RETURNS TABLE (o_first text, o_last text, o_name text, o_version bigint)
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_user uuid := permissions.caller_user();
  v_first text := btrim(coalesce(p_first, ''));
  v_last text := btrim(coalesce(p_last, ''));
BEGIN
  IF t.account_id IS NULL OR p_user IS NULL THEN
    RAISE EXCEPTION 'a User''s name is changed inside a tenant transaction, by their id' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF v_user IS DISTINCT FROM p_user AND permissions.caller_may_tool('users.restore') IS NOT TRUE THEN
    RAISE EXCEPTION 'only the User changes their own name, or a Role here that may manage Users' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF t.sub_account_id IS NOT NULL AND v_user IS DISTINCT FROM p_user THEN
    IF NOT EXISTS (
         SELECT 1 FROM public.users u
          WHERE u.account_id = t.account_id AND u.id = p_user
            AND (u.reach = 'all' OR EXISTS (SELECT 1 FROM public.user_reach r WHERE r.account_id = u.account_id AND r.user_id = u.id AND r.sub_account_id = t.sub_account_id))) THEN
      RAISE EXCEPTION 'only a User who works here has their name changed from here' USING ERRCODE = 'insufficient_privilege';
    END IF;
  END IF;
  IF v_first = '' AND v_last = '' THEN
    RAISE EXCEPTION 'a User has a first or a last name' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  IF length(v_first) > 100 OR length(v_last) > 100 THEN
    RAISE EXCEPTION 'a first or last name holds at most 100 characters' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  RETURN QUERY
    UPDATE public.users u SET first_name = v_first, last_name = v_last
     WHERE u.account_id = t.account_id AND u.id = p_user
    RETURNING u.first_name, u.last_name, u.name, u.name_version;
  IF NOT FOUND THEN
    RAISE EXCEPTION 'no such User' USING ERRCODE = 'no_data_found';
  END IF;
END
$$;
