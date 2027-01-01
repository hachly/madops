-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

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
    SELECT u.id INTO v_new FROM public.users u WHERE u.account_id = v_to AND u.email = v_email AND u.id <> ALL (v_kept) AND (v_removed IS NULL OR u.deactivated_at IS NOT NULL)
      ORDER BY u.deactivated_at DESC NULLS FIRST LIMIT 1;
    IF FOUND THEN
      UPDATE public.users u SET deactivated_at = CASE WHEN v_removed IS NULL AND u.deactivated_at = u.moved_away_at THEN NULL ELSE u.deactivated_at END,
        moved_away_at = CASE WHEN v_removed IS NULL THEN u.moved_away_at END,
        reach = CASE WHEN u.reach = 'none' THEN 'chosen' ELSE u.reach END
        WHERE u.account_id = v_to AND u.id = v_new;
    ELSE
      v_new := CASE WHEN EXISTS (SELECT 1 FROM public.users u WHERE u.account_id = v_to AND u.id = v_user) THEN gen_random_uuid() ELSE v_user END;
      INSERT INTO public.users (account_id, id, email, name, reach, deactivated_at) VALUES (v_to, v_new, v_email, v_user_name, 'chosen', v_removed);
    END IF;
    v_map := v_map || jsonb_build_object(v_user::text, v_new::text);
    v_kept := v_kept || v_new;
    IF v_subjects AND (v_removed IS NULL OR NOT EXISTS (SELECT 1 FROM public.users u WHERE u.account_id = v_to AND u.email = v_email AND u.deactivated_at IS NULL)) THEN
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
