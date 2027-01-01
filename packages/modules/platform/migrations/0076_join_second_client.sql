-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.platform_invitation_join(p_id uuid, p_secret text)
  RETURNS void
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v public.platform_objects;
  v_user public.users;
  v_plan record;
BEGIN
  IF t.account_id IS NULL OR t.principal_kind IS DISTINCT FROM 'user' OR permissions.caller_user() IS NULL THEN
    RAISE EXCEPTION 'only the invited User accepts this' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT * INTO v_user FROM public.users u WHERE u.account_id = t.account_id AND u.id = permissions.caller_user() AND u.deactivated_at IS NULL FOR UPDATE;
  SELECT o.* INTO v FROM public.platform_objects o JOIN public.sub_accounts s ON s.account_id = o.account_id AND s.id = o.sub_account_id AND s.deleted_at IS NULL
   WHERE o.account_id = t.account_id AND o.id = p_id AND o.kind = 'invitation' AND o.deleted_at IS NULL FOR UPDATE OF o;
  IF NOT FOUND OR coalesce(p_secret, '') = '' OR v.data ->> 'linkHash' IS NULL
     OR encode(sha256(convert_to(p_secret, 'UTF8')), 'hex') IS DISTINCT FROM v.data ->> 'linkHash'
     OR lower(btrim(v.data ->> 'email')) IS DISTINCT FROM v_user.email THEN
    RAISE EXCEPTION 'this invitation link does not work here' USING ERRCODE = 'no_data_found';
  END IF;
  IF v.data ->> 'status' IS DISTINCT FROM 'waiting' THEN
    RAISE EXCEPTION 'this invitation was %', v.data ->> 'status' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  IF (v.data ->> 'expiresAt')::timestamptz <= now() THEN
    RAISE EXCEPTION 'this invitation expired; ask for a new one' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  PERFORM pg_advisory_xact_lock(hashtextextended('plan-room:' || v.sub_account_id::text || ':user', 0));
  PERFORM 1 FROM public.plan_subscriptions s WHERE s.account_id = t.account_id AND s.sub_account_id = v.sub_account_id AND s.status <> 'ended' FOR UPDATE;
  IF v_user.reach = 'all' OR EXISTS (SELECT 1 FROM public.user_reach r WHERE r.account_id = t.account_id AND r.user_id = v_user.id AND r.sub_account_id = v.sub_account_id) THEN
    RAISE EXCEPTION 'you already work here' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  SELECT p.seats, p.users INTO v_plan FROM public.account_plan_seats(t.account_id, v.sub_account_id) p;
  IF v_plan.users >= v_plan.seats AND NOT EXISTS (SELECT 1 FROM public.account_user_roles a WHERE a.account_id = t.account_id AND a.user_id = v_user.id) THEN
    RAISE EXCEPTION 'every seat of this plan is in use; ask whoever invited you to free one' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  UPDATE public.users u SET reach = 'chosen' WHERE u.account_id = t.account_id AND u.id = v_user.id AND u.reach = 'none';
  INSERT INTO public.user_reach (sub_account_id, account_id, user_id) VALUES (v.sub_account_id, t.account_id, v_user.id);
  INSERT INTO public.sub_account_user_roles (sub_account_id, account_id, user_id, built_in, role_id)
  VALUES (v.sub_account_id, t.account_id, v_user.id, v.data -> 'role' ->> 'builtIn', (v.data -> 'role' ->> 'roleId')::uuid) ON CONFLICT (sub_account_id, account_id, user_id) DO UPDATE SET built_in = EXCLUDED.built_in, role_id = EXCLUDED.role_id, assigned_at = now();
  UPDATE public.platform_objects o SET data = o.data || jsonb_build_object('status', 'accepted', 'userId', v_user.id), version = o.version + 1, updated_at = now() WHERE o.account_id = t.account_id AND o.id = p_id;
END
$$;
REVOKE ALL ON FUNCTION public.platform_invitation_join(uuid, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.platform_invitation_join(uuid, text) TO mados_app;

CREATE FUNCTION public.platform_invitations_end() RETURNS trigger
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v jsonb := CASE TG_OP WHEN 'DELETE' THEN to_jsonb(OLD) ELSE to_jsonb(NEW) END;
BEGIN
  UPDATE public.platform_objects o SET data = o.data || '{"status": "cancelled"}', version = o.version + 1, updated_at = now()
    FROM public.users u
   WHERE u.account_id = (v ->> 'account_id')::uuid AND u.id = coalesce(v ->> 'user_id', v ->> 'id')::uuid
     AND o.account_id = u.account_id AND o.kind = 'invitation' AND o.data ->> 'status' = 'waiting' AND lower(btrim(o.data ->> 'email')) = u.email
     AND (TG_TABLE_NAME = 'users' OR o.sub_account_id = (v ->> 'sub_account_id')::uuid);
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION public.platform_invitations_end() FROM PUBLIC;
CREATE TRIGGER user_reach_ends_invitations AFTER INSERT OR DELETE ON public.user_reach
  FOR EACH ROW EXECUTE FUNCTION public.platform_invitations_end();
CREATE TRIGGER users_end_invitations AFTER UPDATE ON public.users
  FOR EACH ROW WHEN ((OLD.deactivated_at IS NULL AND NEW.deactivated_at IS NOT NULL) OR (NEW.reach <> OLD.reach AND (OLD.reach = 'all' OR NEW.reach <> 'chosen')))
  EXECUTE FUNCTION public.platform_invitations_end();
CREATE OR REPLACE TRIGGER platform_invitation_not_held BEFORE UPDATE ON public.platform_objects
  FOR EACH ROW WHEN (NEW.kind = 'invitation' AND NEW.data ->> 'status' = 'accepted' AND OLD.data ->> 'status' <> 'accepted')
  EXECUTE FUNCTION public.platform_invitation_not_held();
UPDATE public.platform_objects o SET data = o.data || '{"status": "cancelled"}', version = o.version + 1, updated_at = now()
  FROM public.users u
 WHERE o.kind = 'invitation' AND o.sub_account_id IS NOT NULL AND o.data ->> 'status' = 'waiting' AND u.account_id = o.account_id AND u.email = lower(btrim(o.data ->> 'email'))
   AND (u.deactivated_at IS NOT NULL OR u.reach <> 'chosen'
     OR EXISTS (SELECT 1 FROM public.account_user_roles a WHERE a.account_id = u.account_id AND a.user_id = u.id)
     OR EXISTS (SELECT 1 FROM public.user_reach r WHERE r.sub_account_id = o.sub_account_id AND r.account_id = u.account_id AND r.user_id = u.id)
     OR EXISTS (SELECT 1 FROM public.sub_account_user_roles r WHERE r.sub_account_id = o.sub_account_id AND r.account_id = u.account_id AND r.user_id = u.id));
