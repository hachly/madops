-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.platform_invited_user(p_account uuid, p_email text, p_sub_account uuid) RETURNS text
  LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT CASE
      WHEN u.deactivated_at IS NOT NULL AND permissions.caller_reaches_all_of(u.id)
        AND EXISTS (SELECT 1 FROM public.account_user_roles a WHERE a.account_id = u.account_id AND a.user_id = permissions.caller_user()) THEN NULL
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
     ORDER BY u.deactivated_at DESC NULLS FIRST LIMIT 1
  $$;

CREATE OR REPLACE FUNCTION public.platform_refuse_invited_user(p_account uuid, p_email text, p_sub_account uuid) RETURNS void
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v text;
BEGIN
  PERFORM 1 FROM public.users u WHERE u.account_id = p_account AND u.email = p_email AND u.deactivated_at IS NULL FOR SHARE;
  v := public.platform_invited_user(p_account, p_email, p_sub_account);
  IF v = 'here' THEN
    RAISE EXCEPTION '% already works here', p_email USING ERRCODE = 'invalid_parameter_value';
  ELSIF v IS NOT NULL THEN
    RAISE EXCEPTION 'this address can''t be invited here' USING ERRCODE = 'invalid_parameter_value';
  END IF;
END
$$;

CREATE OR REPLACE FUNCTION public.platform_invitation_check(p_id uuid, p_secret text)
  RETURNS SETOF public.platform_objects
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v public.platform_objects;
  v_host text := substring(t.principal_id FROM '^host:(.+):[0-9a-f]{32}$');
  v_email text;
BEGIN
  IF t.account_id IS NULL OR t.principal_kind IS DISTINCT FROM 'visitor' OR v_host IS NULL OR p_id IS NULL THEN
    RAISE EXCEPTION 'an invitation is accepted on its Brand''s sign-in pages' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT * INTO v FROM public.platform_objects o
   WHERE o.account_id = t.account_id AND o.id = p_id AND o.kind = 'invitation' AND o.deleted_at IS NULL;
  IF NOT FOUND OR coalesce(p_secret, '') = '' OR v.data ->> 'linkHash' IS NULL
     OR encode(sha256(convert_to(p_secret, 'UTF8')), 'hex') IS DISTINCT FROM v.data ->> 'linkHash'
     OR NOT EXISTS (
       SELECT 1 FROM identity.hosts h
        WHERE h.host = v_host AND h.account_id = t.account_id AND h.brand_id::text = v.data ->> 'brandId' AND h.kind = 'app' AND h.removed_at IS NULL
     ) THEN
    RAISE EXCEPTION 'this invitation link does not work here' USING ERRCODE = 'no_data_found';
  END IF;
  v_email := lower(btrim(v.data ->> 'email'));
  PERFORM pg_advisory_xact_lock(hashtextextended('sign-in:' || t.account_id::text || '::' || v_email, 0));
  SELECT * INTO v FROM public.platform_objects o
   WHERE o.account_id = t.account_id AND o.id = p_id AND o.kind = 'invitation' AND o.deleted_at IS NULL FOR UPDATE;
  IF NOT FOUND THEN
    RAISE EXCEPTION 'this invitation link does not work here' USING ERRCODE = 'no_data_found';
  END IF;
  IF v.data ->> 'status' IS DISTINCT FROM 'waiting' THEN
    RAISE EXCEPTION 'this invitation was %', v.data ->> 'status' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  IF (v.data ->> 'expiresAt')::timestamptz <= now() THEN
    RAISE EXCEPTION 'this invitation expired; ask for a new one' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  PERFORM 1 FROM public.users u WHERE u.account_id = t.account_id AND u.email = v_email AND u.deactivated_at IS NOT NULL ORDER BY u.id FOR UPDATE;
  IF EXISTS (SELECT 1 FROM public.users u WHERE u.account_id = t.account_id AND u.email = v_email AND u.deactivated_at IS NULL) THEN
    RAISE EXCEPTION '% is already a User here; sign in instead', v_email USING ERRCODE = 'invalid_parameter_value';
  END IF;
  IF EXISTS (SELECT 1 FROM public.users u WHERE u.account_id = t.account_id AND u.email = v_email AND u.deactivated_at >= v.created_at) THEN
    RAISE EXCEPTION 'this invitation was cancelled' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  IF v.sub_account_id IS NOT NULL AND EXISTS (SELECT 1 FROM public.account_plan_seats(t.account_id, v.sub_account_id) p WHERE p.users >= p.seats) THEN
    RAISE EXCEPTION 'every seat of this plan is in use; ask whoever invited you to free one' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  RETURN NEXT v;
END
$$;

CREATE OR REPLACE FUNCTION public.platform_invitation_accept(p_id uuid, p_secret text, p_subject text)
  RETURNS SETOF public.platform_objects
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v public.platform_objects;
  v_host text := substring(t.principal_id FROM '^host:(.+):[0-9a-f]{32}$');
  v_user uuid := gen_random_uuid();
  v_before boolean;
  v_subject text := btrim(p_subject);
  v_email text;
  v_role jsonb;
  v_reach jsonb;
  v_seats integer;
  v_used integer;
BEGIN
  IF t.account_id IS NULL OR t.principal_kind IS DISTINCT FROM 'visitor' OR v_host IS NULL OR p_id IS NULL OR coalesce(v_subject, '') = '' THEN
    RAISE EXCEPTION 'an invitation is accepted on its Brand''s sign-in pages' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT * INTO v FROM public.platform_objects o
   WHERE o.account_id = t.account_id AND o.id = p_id AND o.kind = 'invitation' AND o.deleted_at IS NULL FOR UPDATE;
  IF NOT FOUND OR coalesce(p_secret, '') = '' OR v.data ->> 'linkHash' IS NULL
     OR encode(sha256(convert_to(p_secret, 'UTF8')), 'hex') IS DISTINCT FROM v.data ->> 'linkHash'
     OR NOT EXISTS (
       SELECT 1 FROM identity.hosts h
        WHERE h.host = v_host AND h.account_id = t.account_id AND h.brand_id::text = v.data ->> 'brandId' AND h.kind = 'app' AND h.removed_at IS NULL
     ) THEN
    RAISE EXCEPTION 'this invitation link does not work here' USING ERRCODE = 'no_data_found';
  END IF;
  IF v.data ->> 'status' IS DISTINCT FROM 'waiting' THEN
    RAISE EXCEPTION 'this invitation was %', v.data ->> 'status' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  IF (v.data ->> 'expiresAt')::timestamptz <= now() THEN
    RAISE EXCEPTION 'this invitation expired; ask for a new one' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  v_email := lower(btrim(v.data ->> 'email'));
  PERFORM pg_advisory_xact_lock(hashtextextended('sign-in:' || t.account_id::text || '::' || v_email, 0));
  IF EXISTS (SELECT 1 FROM public.users u WHERE u.account_id = t.account_id AND u.email = v_email AND u.deactivated_at IS NULL) THEN
    RAISE EXCEPTION '% is already a User here; sign in instead', v_email USING ERRCODE = 'invalid_parameter_value';
  END IF;
  IF EXISTS (SELECT 1 FROM public.users u WHERE u.account_id = t.account_id AND u.email = v_email AND u.deactivated_at >= v.created_at) THEN
    RAISE EXCEPTION 'this invitation was cancelled' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  SELECT EXISTS (SELECT 1 FROM public.users u WHERE u.account_id = t.account_id AND u.email = v_email) INTO v_before;
  DELETE FROM identity.subjects s USING public.users u WHERE u.account_id = t.account_id AND u.email = v_email AND s.account_id = u.account_id AND s.user_id = u.id;
  IF EXISTS (SELECT 1 FROM identity.subjects s WHERE s.account_id = t.account_id AND s.subject = v_subject) THEN
    RAISE EXCEPTION 'this sign-in already belongs to a User here; sign in instead' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  IF v.sub_account_id IS NOT NULL THEN
    PERFORM pg_advisory_xact_lock(hashtextextended('plan-room:' || v.sub_account_id::text || ':user', 0));
    PERFORM 1 FROM public.plan_subscriptions s
     WHERE s.account_id = t.account_id AND s.sub_account_id = v.sub_account_id AND s.status <> 'ended' FOR UPDATE;
    SELECT p.seats, p.users INTO v_seats, v_used FROM public.account_plan_seats(t.account_id, v.sub_account_id) p;
    IF v_seats IS NOT NULL AND v_used >= v_seats THEN
      RAISE EXCEPTION 'every seat of this plan is in use; ask whoever invited you to free one' USING ERRCODE = 'invalid_parameter_value';
    END IF;
  END IF;
  v_role := v.data -> 'role';
  v_reach := v.data -> 'reach';
  INSERT INTO public.users (account_id, id, email, name, reach, sessions_ended_at)
  VALUES (t.account_id, v_user, v_email, split_part(v_email, '@', 1),
          CASE WHEN v.sub_account_id IS NULL AND jsonb_typeof(v_reach) = 'object' AND v_reach ? 'all' THEN 'all' ELSE 'chosen' END,
          CASE WHEN v_before THEN now() END);
  INSERT INTO identity.subjects (account_id, subject, user_id) VALUES (t.account_id, v_subject, v_user);
  IF v.sub_account_id IS NOT NULL THEN
    INSERT INTO public.user_reach (sub_account_id, account_id, user_id) VALUES (v.sub_account_id, t.account_id, v_user);
    INSERT INTO public.sub_account_user_roles (sub_account_id, account_id, user_id, built_in, role_id)
    VALUES (v.sub_account_id, t.account_id, v_user, v_role ->> 'builtIn', (v_role ->> 'roleId')::uuid);
  ELSE
    INSERT INTO public.account_user_roles (account_id, user_id, built_in, role_id)
    VALUES (t.account_id, v_user, v_role ->> 'builtIn', (v_role ->> 'roleId')::uuid);
    IF jsonb_typeof(v_reach -> 'subAccountIds') = 'array' THEN
      INSERT INTO public.user_reach (sub_account_id, account_id, user_id)
      SELECT s.id, s.account_id, v_user FROM public.sub_accounts s
       WHERE s.account_id = t.account_id AND s.deleted_at IS NULL AND (v_reach -> 'subAccountIds') ? s.id::text;
    END IF;
  END IF;
  RETURN QUERY
    UPDATE public.platform_objects o
       SET data = o.data || jsonb_build_object('status', 'accepted', 'userId', v_user), version = o.version + 1, updated_at = now()
     WHERE o.account_id = t.account_id AND o.id = p_id
    RETURNING o.*;
END
$$;

CREATE OR REPLACE FUNCTION public.staff_user_remove(p_user uuid, p_removed boolean, OUT removed_at timestamptz, OUT permission_version bigint)
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_at timestamptz;
  v_email text;
  v_name text;
BEGIN
  PERFORM permissions.caller_manages_user(p_user);
  IF NOT permissions.caller_reaches_all_of(p_user) OR (t.sub_account_id IS NULL AND EXISTS (
    SELECT 1 FROM public.sub_account_user_roles r
     WHERE r.account_id = t.account_id AND r.user_id = p_user AND NOT permissions.caller_covers(r.built_in, r.role_id)
  )) THEN
    RAISE EXCEPTION 'you cannot change someone who works in a Sub-account you do not reach, or whose Role there is wider than yours' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT u.deactivated_at, u.email, u.name INTO v_at, v_email, v_name FROM public.users u WHERE u.account_id = t.account_id AND u.id = p_user FOR UPDATE;
  IF NOT coalesce(p_removed, false) AND v_at IS NOT NULL THEN
    IF EXISTS (
      SELECT 1 FROM public.users o WHERE o.account_id = t.account_id AND o.email = v_email AND o.id <> p_user
         AND (o.deactivated_at IS NULL OR EXISTS (SELECT 1 FROM identity.subjects s WHERE s.account_id = o.account_id AND s.user_id = o.id))) THEN
      RAISE EXCEPTION '% came back by a new invitation, so this User cannot be restored', v_name USING ERRCODE = 'insufficient_privilege';
    END IF;
  END IF;
  IF NOT coalesce(p_removed, false) AND v_at IS NOT NULL AND v_at < now() - interval '30 days' THEN
    RAISE EXCEPTION 'User % was removed more than 30 days ago and cannot be restored', p_user USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF coalesce(p_removed, false) AND v_at IS NULL
     AND EXISTS (SELECT 1 FROM public.account_user_roles r WHERE r.account_id = t.account_id AND r.user_id = p_user AND r.built_in = 'owner')
     AND NOT EXISTS (
       SELECT 1 FROM public.account_user_roles r JOIN public.users u ON u.account_id = r.account_id AND u.id = r.user_id
        WHERE r.account_id = t.account_id AND r.built_in = 'owner' AND u.deactivated_at IS NULL AND r.user_id <> p_user) THEN
    RAISE EXCEPTION 'Account % must keep at least one Owner', t.account_id USING ERRCODE = 'check_violation';
  END IF;
  UPDATE public.users u
     SET deactivated_at = CASE WHEN coalesce(p_removed, false)
                               THEN CASE WHEN u.deactivated_at = u.moved_away_at THEN now() ELSE coalesce(u.deactivated_at, now()) END END,
         sessions_ended_at = CASE WHEN coalesce(p_removed, false) AND (u.deactivated_at IS NULL OR u.deactivated_at = u.moved_away_at)
                                  THEN greatest(coalesce(u.sessions_ended_at, '-infinity'), now()) ELSE u.sessions_ended_at END,
         moved_away_at = NULL,
         permission_version = u.permission_version + 1
   WHERE u.account_id = t.account_id AND u.id = p_user
  RETURNING u.deactivated_at, u.permission_version INTO removed_at, permission_version;
END
$$;

CREATE OR REPLACE FUNCTION tenancy.move_accept_rows(p_sub_account_id uuid, p_brand_id uuid, p_action text, p_entry_id uuid)
  RETURNS uuid
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_to uuid := tenancy.account_id();
  v_from uuid;
  v_name text;
  v_old_brand uuid;
  v_brand uuid;
  v_roles boolean := to_regclass('public.account_user_roles') IS NOT NULL AND to_regclass('public.sub_account_user_roles') IS NOT NULL;
  v_subjects boolean := to_regclass('identity.subjects') IS NOT NULL;
  v_people uuid[];
  v_user uuid;
  v_email text;
  v_user_name text;
  v_removed timestamptz;
  v_new uuid;
  v_map jsonb := '{}';
  v_kept uuid[] := '{}';
  v_entries uuid[];
  v_before integer;
  t record;
  k record;
  v_constraint text;
  v_table text;
BEGIN
  IF v_to IS NULL OR tenancy.sub_account_id() IS NOT NULL THEN
    RAISE EXCEPTION 'a Sub-account is accepted at the receiving Account''s scope' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF tenancy.principal_kind() NOT IN ('user', 'connected-assistant', 'in-app-assistant', 'routine') THEN
    RAISE EXCEPTION 'only a User, or an agent acting for one, accepts a Sub-account' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF p_action IS NULL OR btrim(p_action) = '' OR p_entry_id IS NULL THEN
    RAISE EXCEPTION 'a move names its action and its entry id' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  SELECT m.account_id INTO v_from FROM tenancy.sub_account_moves m
    WHERE m.sub_account_id = p_sub_account_id AND m.to_account_id = v_to FOR UPDATE;
  IF NOT FOUND THEN
    RAISE EXCEPTION 'Sub-account % is not offered to this Account', p_sub_account_id USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT s.name, s.brand_id INTO v_name, v_old_brand FROM public.sub_accounts s
    WHERE s.id = p_sub_account_id AND s.account_id = v_from FOR UPDATE;
  IF NOT FOUND THEN
    RAISE EXCEPTION 'Sub-account % is not in the Account that offered it', p_sub_account_id USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT b.id INTO v_brand FROM public.brands b
    WHERE b.account_id = v_to AND (b.id = p_brand_id OR (p_brand_id IS NULL AND b.is_default));
  IF NOT FOUND THEN
    RAISE EXCEPTION 'Brand % is not a Brand of this Account', coalesce(p_brand_id::text, '(default)') USING ERRCODE = 'invalid_parameter_value';
  END IF;

  DELETE FROM tenancy.sub_account_moves WHERE sub_account_id = p_sub_account_id AND account_id = v_from;
  INSERT INTO tenancy.moving (txid, sub_account_id) VALUES (pg_current_xact_id(), p_sub_account_id);
  SET CONSTRAINTS ALL DEFERRED;

  IF v_roles THEN
    SELECT coalesce(array_agg(DISTINCT u), '{}') INTO v_people FROM (
      SELECT user_id AS u FROM public.user_reach WHERE sub_account_id = p_sub_account_id AND account_id = v_from
      UNION SELECT user_id FROM public.sub_account_user_roles WHERE sub_account_id = p_sub_account_id AND account_id = v_from) x;
  ELSE
    SELECT coalesce(array_agg(DISTINCT user_id), '{}') INTO v_people FROM public.user_reach
      WHERE sub_account_id = p_sub_account_id AND account_id = v_from;
  END IF;
  SELECT coalesce(array_agg(u.id ORDER BY u.deactivated_at DESC NULLS FIRST, u.id), '{}') INTO v_people FROM public.users u WHERE u.account_id = v_from AND u.id = ANY (v_people);
  FOREACH v_user IN ARRAY v_people LOOP
    IF v_roles AND EXISTS (SELECT 1 FROM public.account_user_roles WHERE account_id = v_from AND user_id = v_user) THEN
      DELETE FROM public.user_reach WHERE sub_account_id = p_sub_account_id AND account_id = v_from AND user_id = v_user;
      DELETE FROM public.sub_account_user_roles WHERE sub_account_id = p_sub_account_id AND account_id = v_from AND user_id = v_user;
      CONTINUE;
    END IF;
    IF v_roles AND EXISTS (
      SELECT 1 FROM public.sub_account_user_roles a JOIN public.roles r ON r.account_id = a.account_id AND r.id = a.role_id
      WHERE a.sub_account_id = p_sub_account_id AND a.account_id = v_from AND a.user_id = v_user AND r.sub_account_id IS NULL) THEN
      RAISE EXCEPTION 'User % holds a Role of the Account in %; give them a built-in Role or one of %''s own first', v_user, v_name, v_name
        USING ERRCODE = 'foreign_key_violation';
    END IF;
    SELECT u.email, u.name, u.deactivated_at INTO v_email, v_user_name, v_removed FROM public.users u WHERE u.account_id = v_from AND u.id = v_user FOR SHARE;
    SELECT u.id INTO v_new FROM public.users u WHERE u.account_id = v_to AND u.email = v_email AND u.id <> ALL (v_kept)
      ORDER BY u.deactivated_at DESC NULLS FIRST LIMIT 1;
    IF FOUND THEN
      UPDATE public.users u SET deactivated_at = CASE WHEN v_removed IS NULL AND u.deactivated_at = u.moved_away_at THEN NULL ELSE u.deactivated_at END,
        reach = CASE WHEN u.reach = 'none' THEN 'chosen' ELSE u.reach END
        WHERE u.account_id = v_to AND u.id = v_new;
    ELSE
      v_new := CASE WHEN EXISTS (SELECT 1 FROM public.users u WHERE u.account_id = v_to AND u.id = v_user) THEN gen_random_uuid() ELSE v_user END;
      INSERT INTO public.users (account_id, id, email, name, reach, deactivated_at) VALUES (v_to, v_new, v_email, v_user_name, 'chosen', v_removed);
    END IF;
    v_map := v_map || jsonb_build_object(v_user::text, v_new::text);
    v_kept := v_kept || v_new;
    IF v_subjects THEN
      EXECUTE 'INSERT INTO identity.subjects (account_id, subject, user_id)
               SELECT $1, s.subject, $2 FROM identity.subjects s WHERE s.account_id = $3 AND s.user_id = $4
               ON CONFLICT DO NOTHING'
        USING v_to, v_new, v_from, v_user;
    END IF;
  END LOOP;

  FOR t IN
    SELECT c.oid::regclass::text AS tab FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE c.relkind IN ('r', 'p') AND tenancy.move_rule_of(n.nspname, c.relname) = 'dropped'
      AND EXISTS (SELECT 1 FROM pg_attribute a WHERE a.attrelid = c.oid AND a.attname = 'sub_account_id' AND NOT a.attisdropped)
  LOOP
    EXECUTE format('DELETE FROM %s WHERE sub_account_id = $1 AND account_id = $2', t.tab) USING p_sub_account_id, v_from;
  END LOOP;

  FOR k IN
    SELECT c.conrelid::regclass::text AS tab, a.attname::text AS col, a.attnotnull AS required
    FROM pg_constraint c
    JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = c.conkey[2]
    JOIN pg_class r ON r.oid = c.conrelid JOIN pg_namespace n ON n.oid = r.relnamespace
    WHERE c.contype = 'f' AND c.confrelid = 'public.users'::regclass AND cardinality(c.conkey) = 2
      AND tenancy.move_rule_of(n.nspname, r.relname) IS NULL
      AND EXISTS (SELECT 1 FROM pg_attribute s WHERE s.attrelid = c.conrelid AND s.attname = 'sub_account_id' AND NOT s.attisdropped)
      AND (SELECT attname FROM pg_attribute WHERE attrelid = c.conrelid AND attnum = c.conkey[1]) = 'account_id'
  LOOP
    FOR v_user, v_new IN
      SELECT x.was, x.becomes FROM (
        SELECT 1 AS step, p.id AS was, CASE WHEN m.id = ANY (v_people) THEN md5(m.id::text)::uuid ELSE m.id END AS becomes FROM unnest(v_people) p(id), LATERAL (SELECT (v_map ->> p.id::text)::uuid AS id) m WHERE m.id <> p.id
        UNION ALL SELECT 2, md5(m.id::text)::uuid, m.id FROM unnest(v_people) p(id), LATERAL (SELECT (v_map ->> p.id::text)::uuid AS id) m WHERE m.id <> p.id AND m.id = ANY (v_people)) x
      ORDER BY x.step
    LOOP
      EXECUTE format('UPDATE %s SET %I = $4 WHERE sub_account_id = $1 AND account_id = $2 AND %I = $3', k.tab, k.col, k.col) USING p_sub_account_id, v_from, v_user, v_new;
    END LOOP;
    IF k.required THEN
      EXECUTE format('DELETE FROM %s WHERE sub_account_id = $1 AND account_id = $2 AND NOT (%I = ANY ($3))', k.tab, k.col)
        USING p_sub_account_id, v_from, v_kept;
    ELSE
      EXECUTE format('UPDATE %s SET %I = NULL WHERE sub_account_id = $1 AND account_id = $2 AND %I IS NOT NULL AND NOT (%I = ANY ($3))', k.tab, k.col, k.col, k.col)
        USING p_sub_account_id, v_from, v_kept;
    END IF;
  END LOOP;

  SELECT coalesce(array_agg(id), '{}') INTO v_entries FROM public.activity_log
    WHERE account_id = v_from AND sub_account_id = p_sub_account_id;
  LOOP
    v_before := cardinality(v_entries);
    SELECT coalesce(array_agg(e.id), '{}') INTO v_entries FROM public.activity_log e
      WHERE e.account_id = v_from AND e.id = ANY (v_entries)
        AND NOT EXISTS (SELECT 1 FROM public.activity_log o WHERE o.account_id = v_from AND o.undo_of = e.id AND NOT (o.id = ANY (v_entries)))
        AND NOT EXISTS (SELECT 1 FROM public.activity_log o WHERE o.account_id = v_from AND o.id = e.undo_of AND NOT (o.id = ANY (v_entries)));
    EXIT WHEN cardinality(v_entries) = v_before;
  END LOOP;
  UPDATE public.activity_log_lines SET account_id = v_to WHERE account_id = v_from AND entry_id = ANY (v_entries);
  UPDATE public.activity_log SET account_id = v_to WHERE account_id = v_from AND id = ANY (v_entries);
  DELETE FROM public.activity_log_lines WHERE account_id = v_from AND sub_account_id = p_sub_account_id;

  FOR t IN
    SELECT c.oid::regclass::text AS tab
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE c.relkind IN ('r', 'p') AND pg_get_userbyid(c.relowner) = current_user AND n.nspname <> 'drizzle'
      AND EXISTS (SELECT 1 FROM pg_attribute a WHERE a.attrelid = c.oid AND a.attname = 'sub_account_id' AND NOT a.attisdropped)
      AND EXISTS (SELECT 1 FROM pg_attribute a WHERE a.attrelid = c.oid AND a.attname = 'account_id' AND NOT a.attisdropped)
      AND c.oid NOT IN ('public.activity_log'::regclass, 'public.activity_log_lines'::regclass,
                        'tenancy.sub_account_moves'::regclass, 'tenancy.moving'::regclass)
      AND tenancy.move_rule_of(n.nspname, c.relname) IS NULL
    ORDER BY (c.oid = 'public.records'::regclass) DESC, (n.nspname = 'public' AND c.relname = 'roles') DESC, 1
  LOOP
    EXECUTE format('UPDATE %s SET account_id = $3 WHERE sub_account_id = $1 AND account_id = $2', t.tab) USING p_sub_account_id, v_from, v_to;
  END LOOP;

  UPDATE public.sub_accounts SET account_id = v_to, brand_id = v_brand WHERE id = p_sub_account_id AND account_id = v_from;
  FOREACH v_user IN ARRAY v_people LOOP
    UPDATE public.users u SET deactivated_at = now(), moved_away_at = now()
      WHERE u.account_id = v_from AND u.id = v_user AND u.deactivated_at IS NULL AND u.reach <> 'all'
        AND NOT EXISTS (SELECT 1 FROM public.user_reach r WHERE r.account_id = v_from AND r.user_id = v_user)
        AND NOT (v_roles AND EXISTS (SELECT 1 FROM public.account_user_roles r WHERE r.account_id = v_from AND r.user_id = v_user));
  END LOOP;
  BEGIN
    SET CONSTRAINTS ALL IMMEDIATE;
  EXCEPTION WHEN foreign_key_violation THEN
    GET STACKED DIAGNOSTICS v_constraint = CONSTRAINT_NAME, v_table = TABLE_NAME;
    RAISE EXCEPTION 'Sub-account % cannot move yet: a row of % (%) still points into its Account', v_name, v_table, v_constraint
      USING ERRCODE = 'foreign_key_violation';
  END;
  DELETE FROM tenancy.moving WHERE txid = pg_current_xact_id() AND sub_account_id = p_sub_account_id;

  INSERT INTO public.activity_log (account_id, sub_account_id, id, principal_kind, principal_id, action, action_class, reason)
    VALUES (v_from, NULL, p_entry_id, 'system', 'sub-account-move', p_action, 'irreversible',
            format('%s moved to another Account, which accepted it', v_name));
  INSERT INTO public.activity_log_lines (account_id, entry_id, line, sub_account_id, record_kind, record_id, before, after, version_before, version_after)
    VALUES (v_from, p_entry_id, 1, NULL, 'sub-account', p_sub_account_id,
            jsonb_build_object('name', v_name, 'accountId', v_from, 'brandId', v_old_brand),
            jsonb_build_object('name', v_name, 'accountId', v_to), NULL, 1);
  RETURN v_from;
END
$$;

LOCK TABLE public.users IN ACCESS EXCLUSIVE MODE;
CREATE UNIQUE INDEX users_one_active_email ON public.users (account_id, email) WHERE deactivated_at IS NULL;
ALTER TABLE public.users DROP CONSTRAINT users_account_id_email_key;
