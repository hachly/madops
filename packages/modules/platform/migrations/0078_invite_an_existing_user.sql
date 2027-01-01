-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.platform_invited_user(p_account uuid, p_email text, p_sub_account uuid) RETURNS text
  LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT CASE
      WHEN p_sub_account IS NULL THEN 'user'
      WHEN u.deactivated_at IS NOT NULL THEN 'away'
      WHEN u.reach = 'all' OR EXISTS (SELECT 1 FROM public.user_reach r WHERE r.account_id = u.account_id AND r.user_id = u.id AND r.sub_account_id = p_sub_account) THEN 'here'
      WHEN EXISTS (
        SELECT 1 FROM public.sub_accounts p
          JOIN public.sub_accounts s ON s.account_id = p.account_id AND s.brand_id = p.brand_id AND s.deleted_at IS NULL
          JOIN public.user_reach r ON r.account_id = s.account_id AND r.sub_account_id = s.id AND r.user_id = u.id
         WHERE p.account_id = u.account_id AND p.id = p_sub_account) THEN NULL
      WHEN EXISTS (
        SELECT 1 FROM public.sub_accounts p
          JOIN public.brands b ON b.account_id = p.account_id AND b.id = p.brand_id AND b.is_default
          JOIN public.accounts a ON a.id = b.account_id AND a.kind = 'agency'
          JOIN public.account_user_roles ar ON ar.account_id = a.id AND ar.user_id = u.id
         WHERE p.account_id = u.account_id AND p.id = p_sub_account) THEN NULL
      ELSE 'away' END
      FROM public.users u WHERE u.account_id = p_account AND u.email = p_email
  $$;
REVOKE ALL ON FUNCTION public.platform_invited_user(uuid, text, uuid) FROM PUBLIC;

CREATE FUNCTION public.platform_refuse_invited_user(p_account uuid, p_email text, p_sub_account uuid) RETURNS void
  LANGUAGE plpgsql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v text := public.platform_invited_user(p_account, p_email, p_sub_account);
BEGIN
  IF v = 'here' THEN
    RAISE EXCEPTION '% already works here', p_email USING ERRCODE = 'invalid_parameter_value';
  ELSIF v IS NOT NULL THEN
    RAISE EXCEPTION 'this address can''t be invited here' USING ERRCODE = 'invalid_parameter_value';
  END IF;
END
$$;
REVOKE ALL ON FUNCTION public.platform_refuse_invited_user(uuid, text, uuid) FROM PUBLIC;

CREATE FUNCTION public.platform_invited_user_here(p_email text) RETURNS text
  LANGUAGE plpgsql STABLE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
BEGIN
  IF t.account_id IS NULL OR permissions.caller_may_tool('users.invite') IS NOT TRUE THEN
    RAISE EXCEPTION 'only a caller whose Role may manage Users invites someone' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN public.platform_invited_user(t.account_id, p_email, t.sub_account_id);
END
$$;
REVOKE ALL ON FUNCTION public.platform_invited_user_here(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.platform_invited_user_here(text) TO mados_app;

CREATE OR REPLACE FUNCTION public.platform_one_waiting_invitation()
  RETURNS trigger
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_email text := lower(btrim(coalesce(NEW.data ->> 'email', '')));
BEGIN
  IF TG_OP = 'UPDATE' AND OLD.kind = 'invitation' AND OLD.data ->> 'status' = 'waiting' AND OLD.deleted_at IS NULL THEN
    RETURN NEW;
  END IF;
  IF NEW.deleted_at IS NOT NULL OR v_email = '' THEN
    RETURN NEW;
  END IF;
  PERFORM pg_advisory_xact_lock(hashtextextended('sign-in:' || NEW.account_id::text || '::' || v_email, 0));
  PERFORM public.platform_refuse_invited_user(NEW.account_id, v_email, NEW.sub_account_id);
  IF EXISTS (
    SELECT 1 FROM public.platform_objects o
     WHERE o.account_id = NEW.account_id AND o.kind = 'invitation' AND o.id <> NEW.id AND o.deleted_at IS NULL
       AND o.sub_account_id IS NOT DISTINCT FROM NEW.sub_account_id
       AND o.data ->> 'status' = 'waiting' AND lower(btrim(o.data ->> 'email')) = v_email
       AND (o.data ->> 'expiresAt')::timestamptz > now()
  ) THEN
    RAISE EXCEPTION '% already has an invitation waiting here; cancel it to invite them again', v_email USING ERRCODE = 'invalid_parameter_value';
  END IF;
  RETURN NEW;
END
$$;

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
  v_not text;
  v_data jsonb := p_data - 'linkHash' - 'sentBy';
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
    IF (v_data - 'status') IS DISTINCT FROM (v.data - 'status' - 'linkHash' - 'sentBy') THEN
      RAISE EXCEPTION 'only an invitation''s status changes; invite them again for anything else' USING ERRCODE = 'invalid_parameter_value';
    END IF;
    RETURN QUERY
      UPDATE public.platform_objects o
         SET data = v_data || jsonb_strip_nulls(jsonb_build_object('linkHash', o.data -> 'linkHash', 'sentBy', o.data -> 'sentBy')),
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
  IF v_place IS NOT NULL AND v_place = t.sub_account_id AND v_role ->> 'builtIn' = 'admin' THEN
    v_signup := EXISTS (
        SELECT 1 FROM public.plan_signups s
         WHERE s.account_id = t.account_id AND CASE WHEN v_user IS NULL THEN t.principal_kind = 'workflow' AND lower(t.principal_id) = 'client-plan:' || s.client_plan_id::text ELSE s.approved_at = now() END
           AND s.sub_account_id = v_place AND s.paid_at IS NOT NULL AND s.set_up_at IS NULL
           AND s.email = lower(btrim(coalesce(v_data ->> 'email', ''))))
      AND NOT EXISTS (
        SELECT 1 FROM public.platform_objects o
         WHERE o.account_id = t.account_id AND o.kind = 'invitation' AND o.sub_account_id = v_place);
  END IF;
  IF v_user IS NULL THEN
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
  IF v_user IS NOT NULL AND NOT v_signup THEN
    v_not := permissions.user_may_not_give(t.account_id, v_user, v_place, v_role, v_reach);
    IF v_not IS NOT NULL THEN
      RAISE EXCEPTION '%', v_not USING ERRCODE = 'insufficient_privilege';
    END IF;
    IF v_place IS NULL AND jsonb_typeof(v_reach -> 'subAccountIds') = 'array' AND EXISTS (
      SELECT 1 FROM jsonb_array_elements_text(v_reach -> 'subAccountIds') s(id) WHERE (s.id = ANY (t.sub_account_ids::text[])) IS NOT TRUE) THEN
      RAISE EXCEPTION 'an invitation never reaches a Sub-account its maker does not' USING ERRCODE = 'insufficient_privilege';
    END IF;
  END IF;
  IF coalesce(v_data ->> 'email', '') = '' THEN
    RAISE EXCEPTION 'an invitation needs an email address' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  PERFORM public.platform_refuse_invited_user(t.account_id, lower(btrim(v_data ->> 'email')), v_place);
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
              || jsonb_strip_nulls(jsonb_build_object('sentBy', CASE WHEN NOT v_signup THEN v_user END))
              || CASE WHEN v_owner AND coalesce(p_data ->> 'linkHash', '') ~ '^[0-9a-f]{64}$' THEN jsonb_build_object('linkHash', p_data ->> 'linkHash') ELSE '{}'::jsonb END,
            CASE WHEN coalesce(p_deleted, false) THEN now() END)
    RETURNING o.*;
END
$$;
