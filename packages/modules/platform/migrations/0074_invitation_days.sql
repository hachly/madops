-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.platform_invitation_put(p_id uuid, p_sub_account_id uuid, p_data jsonb, p_deleted boolean, p_remove boolean)
  RETURNS SETOF public.platform_objects
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v public.platform_objects;
  v_found boolean;
  v_place uuid;
  v_user uuid := permissions.caller_user();
  v_role jsonb;
  v_reach jsonb;
  v_data jsonb := p_data - 'linkHash';
  v_ends timestamptz := now() + interval '7 days';
  v_given timestamptz;
  v_signup boolean := false;
  v_owner boolean := false;
BEGIN
  IF t.account_id IS NULL OR p_id IS NULL THEN
    RAISE EXCEPTION 'an invitation is written inside a tenant transaction, by its id' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF NOT permissions.caller_may('users', 'manage-settings') THEN
    RAISE EXCEPTION 'only a caller whose Role may manage Users invites someone or cancels an invitation' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT * INTO v FROM public.platform_objects o WHERE o.account_id = t.account_id AND o.id = p_id FOR UPDATE;
  v_found := FOUND;
  IF v_found AND v.kind <> 'invitation' THEN
    RAISE EXCEPTION 'object % is not an invitation', p_id USING ERRCODE = 'insufficient_privilege';
  END IF;
  v_place := CASE WHEN v_found THEN v.sub_account_id ELSE p_sub_account_id END;
  IF (v_place = ANY (t.sub_account_ids) OR (v_place IS NULL AND t.sub_account_id IS NULL)) IS NOT TRUE THEN
    RAISE EXCEPTION 'this transaction does not reach the place of invitation %', p_id USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF v_found AND v.data ->> 'status' = 'accepted' THEN
    RAISE EXCEPTION 'this invitation was accepted, so it stays as it is' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  IF coalesce(p_remove, false) THEN
    DELETE FROM public.platform_objects o WHERE o.account_id = t.account_id AND o.id = p_id;
    RETURN;
  END IF;
  IF p_data IS NULL OR jsonb_typeof(p_data) <> 'object' OR coalesce(p_data ->> 'status', '') NOT IN ('waiting', 'cancelled') THEN
    RAISE EXCEPTION 'an invitation is waiting or cancelled; only its person accepts it' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  IF v_found THEN
    IF (v_data - 'status') IS DISTINCT FROM (v.data - 'status' - 'linkHash') THEN
      RAISE EXCEPTION 'only an invitation''s status changes; invite them again for anything else' USING ERRCODE = 'invalid_parameter_value';
    END IF;
    RETURN QUERY
      UPDATE public.platform_objects o
         SET data = v_data || jsonb_strip_nulls(jsonb_build_object('linkHash', o.data -> 'linkHash')),
             deleted_at = CASE WHEN coalesce(p_deleted, false) THEN coalesce(o.deleted_at, now()) END,
             version = o.version + 1, updated_at = now()
       WHERE o.account_id = t.account_id AND o.id = p_id
      RETURNING o.*;
    RETURN;
  END IF;
  v_role := v_data -> 'role';
  IF jsonb_typeof(v_role) <> 'object' OR num_nonnulls(v_role ->> 'builtIn', v_role ->> 'roleId') <> 1 THEN
    RAISE EXCEPTION 'an invitation gives one Role' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  IF v_user IS NULL THEN
    IF t.principal_kind = 'workflow' AND t.principal_id ~* '^client-plan:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
       AND v_place IS NOT NULL AND v_place = t.sub_account_id AND v_role ->> 'builtIn' = 'admin' THEN
      v_signup := EXISTS (
          SELECT 1 FROM public.plan_signups s
           WHERE s.account_id = t.account_id AND s.client_plan_id = substr(t.principal_id, 13)::uuid
             AND s.sub_account_id = v_place AND s.paid_at IS NOT NULL AND s.set_up_at IS NULL
             AND s.email = lower(btrim(coalesce(v_data ->> 'email', ''))))
        AND NOT EXISTS (
          SELECT 1 FROM public.platform_objects o
           WHERE o.account_id = t.account_id AND o.kind = 'invitation' AND o.sub_account_id = v_place);
    END IF;
    IF NOT v_signup AND t.principal_kind IN ('operator', 'visitor') AND t.on_behalf_of IS NULL AND v_place IS NULL
       AND tenancy.created_account() IS NOT DISTINCT FROM t.account_id
       AND v_role = '{"builtIn": "owner"}'::jsonb AND v_data -> 'reach' = '{"all": true}'::jsonb
       AND NOT EXISTS (SELECT 1 FROM public.users u WHERE u.account_id = t.account_id)
       AND NOT EXISTS (SELECT 1 FROM public.platform_objects o WHERE o.account_id = t.account_id AND o.kind = 'invitation') THEN
      v_owner := true;
    END IF;
    IF NOT v_signup AND NOT v_owner THEN
      RAISE EXCEPTION 'only a User, or an agent acting for one, invites someone' USING ERRCODE = 'insufficient_privilege';
    END IF;
  ELSIF NOT permissions.caller_covers(v_role ->> 'builtIn', (v_role ->> 'roleId')::uuid) THEN
    RAISE EXCEPTION 'an invitation never gives a Role wider than its maker''s' USING ERRCODE = 'insufficient_privilege';
  END IF;
  v_reach := v_data -> 'reach';
  IF v_place IS NULL AND jsonb_typeof(v_reach) = 'object' AND NOT v_owner THEN
    IF v_reach ? 'all' AND NOT EXISTS (SELECT 1 FROM public.users u WHERE u.account_id = t.account_id AND u.id = v_user AND u.reach = 'all') THEN
      RAISE EXCEPTION 'only a User who reaches every Sub-account invites someone who does' USING ERRCODE = 'insufficient_privilege';
    END IF;
    IF jsonb_typeof(v_reach -> 'subAccountIds') = 'array' AND EXISTS (
      SELECT 1 FROM jsonb_array_elements_text(v_reach -> 'subAccountIds') s(id)
       WHERE (s.id = ANY (t.sub_account_ids::text[])) IS NOT TRUE
          OR NOT EXISTS (
            SELECT 1 FROM public.users u
             WHERE u.account_id = t.account_id AND u.id = v_user
               AND (u.reach = 'all' OR EXISTS (SELECT 1 FROM public.user_reach r WHERE r.account_id = u.account_id AND r.user_id = u.id AND r.sub_account_id::text = s.id)))
    ) THEN
      RAISE EXCEPTION 'an invitation never reaches a Sub-account its maker does not' USING ERRCODE = 'insufficient_privilege';
    END IF;
  END IF;
  IF coalesce(v_data ->> 'email', '') = '' OR EXISTS (SELECT 1 FROM public.users u WHERE u.account_id = t.account_id AND u.email = lower(btrim(v_data ->> 'email'))) THEN
    RAISE EXCEPTION '% is already a User of this Account', v_data ->> 'email' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  BEGIN
    v_given := (v_data ->> 'expiresAt')::timestamptz;
  EXCEPTION WHEN others THEN
    v_given := NULL;
  END;
  IF v_given IS NOT NULL THEN
    v_ends := least(v_given, CASE WHEN v_user IS NULL THEN v_ends ELSE now() + interval '365 days' END);
  END IF;
  RETURN QUERY
    INSERT INTO public.platform_objects AS o (account_id, id, sub_account_id, kind, user_id, data, deleted_at)
    VALUES (t.account_id, p_id, v_place, 'invitation', NULL,
            v_data || jsonb_build_object('email', lower(btrim(v_data ->> 'email')), 'expiresAt', to_char(v_ends AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))
              || CASE WHEN v_owner AND coalesce(p_data ->> 'linkHash', '') ~ '^[0-9a-f]{64}$' THEN jsonb_build_object('linkHash', p_data ->> 'linkHash') ELSE '{}'::jsonb END,
            CASE WHEN coalesce(p_deleted, false) THEN now() END)
    RETURNING o.*;
END
$$;
