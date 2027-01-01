-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE account_signup_steps (
  account_id uuid NOT NULL REFERENCES accounts (id),
  id uuid NOT NULL DEFAULT gen_random_uuid(),
  email_key text NOT NULL CHECK (email_key ~ '^[0-9a-f]{64}$'),
  email text CHECK (email = lower(btrim(email))),
  method text NOT NULL CHECK (method IN ('email', 'google', 'microsoft', 'apple')),
  step text NOT NULL CHECK (step IN ('code', 'plan', 'card', 'name')),
  started_at timestamptz NOT NULL DEFAULT now(),
  last_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (account_id, id),
  UNIQUE (account_id, email_key)
);
ALTER TABLE account_signup_steps ENABLE ROW LEVEL SECURITY;
ALTER TABLE account_signup_steps FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON account_signup_steps TO mados_migrator USING (true) WITH CHECK (true);
REVOKE ALL ON account_signup_steps FROM PUBLIC;

CREATE FUNCTION accounts_signup_finished(p_email_key text) RETURNS void
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  IF tenancy.created_account() IS NULL OR tenancy.created_from() IS NULL THEN
    RAISE EXCEPTION 'only the transaction that created an Account finishes its sign-up' USING ERRCODE = 'insufficient_privilege';
  END IF;
  DELETE FROM public.account_signup_steps s WHERE s.account_id = tenancy.created_from() AND s.email_key = p_email_key;
END
$$;
REVOKE ALL ON FUNCTION accounts_signup_finished(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION accounts_signup_finished(text) TO mados_app;

CREATE TABLE account_internal (
  account_id uuid PRIMARY KEY REFERENCES accounts (id),
  marked_by text NOT NULL CHECK (marked_by <> ''),
  marked_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE account_internal ENABLE ROW LEVEL SECURITY;
ALTER TABLE account_internal FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON account_internal TO mados_migrator USING (true) WITH CHECK (true);
REVOKE ALL ON account_internal FROM PUBLIC;

CREATE FUNCTION cloud_account_internal_set(p_account uuid, p_internal boolean) RETURNS boolean
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_changed integer;
BEGIN
  PERFORM tenancy.require_cloud_operator();
  IF t.principal_kind IS DISTINCT FROM 'operator' THEN
    RAISE EXCEPTION 'only a staff Operator marks an Account as ours' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM public.accounts a WHERE a.id = p_account AND a.kind <> 'install' AND a.purged_at IS NULL) THEN
    RAISE EXCEPTION 'no such Account' USING ERRCODE = 'no_data_found';
  END IF;
  IF p_internal THEN
    INSERT INTO public.account_internal (account_id, marked_by) VALUES (p_account, t.principal_id) ON CONFLICT DO NOTHING;
  ELSE
    DELETE FROM public.account_internal i WHERE i.account_id = p_account;
  END IF;
  GET DIAGNOSTICS v_changed = ROW_COUNT;
  RETURN v_changed = 1;
END
$$;
REVOKE ALL ON FUNCTION cloud_account_internal_set(uuid, boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION cloud_account_internal_set(uuid, boolean) TO mados_app;

CREATE FUNCTION public.cloud_internal_accounts()
  RETURNS TABLE (id uuid)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT i.account_id FROM public.account_internal i;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_internal_accounts() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_internal_accounts() TO mados_app;

CREATE FUNCTION public.cloud_account_people(ids uuid[])
  RETURNS TABLE (id uuid, country text, "signupMethod" text, owners jsonb, "teamSize" integer, "lastSignInAt" timestamptz, team jsonb)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT a.id, c.country, c.method, coalesce(p.owners, '[]'), coalesce(p.size, 0), p.last, coalesce(p.team, '[]')
      FROM public.accounts a LEFT JOIN public.account_creations c ON c.id = a.id
      LEFT JOIN LATERAL (
        SELECT count(*)::int AS size, max(m.signed_in_at) AS last,
               jsonb_agg(jsonb_build_object('name', m.name, 'email', m.email) ORDER BY m.email) FILTER (WHERE m.role = 'owner') AS owners,
               jsonb_agg(jsonb_build_object('userId', m.id, 'role', m.role, 'lastSignInAt', tenancy.iso_ms(m.signed_in_at))
                         ORDER BY m.signed_in_at DESC NULLS LAST, m.id) FILTER (WHERE m.place <= 200) AS team
          FROM (SELECT u.id, u.name, u.email, u.signed_in_at,
                       CASE WHEN r.user_id IS NULL THEN 'sub-account' ELSE coalesce(r.built_in, 'custom') END AS role,
                       row_number() OVER (ORDER BY u.signed_in_at DESC NULLS LAST, u.id) AS place
                  FROM public.users u LEFT JOIN public.account_user_roles r ON r.account_id = u.account_id AND r.user_id = u.id
                 WHERE u.account_id = a.id AND u.deactivated_at IS NULL) m
      ) p ON true
     WHERE a.id = ANY(ids[1:100]) AND a.kind <> 'install' AND a.purged_at IS NULL;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_account_people(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_account_people(uuid[]) TO mados_app;

CREATE FUNCTION public.cloud_subs_of(accounts uuid[], after_id uuid, take integer)
  RETURNS TABLE (id uuid, "accountId" uuid)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT s.id, s.account_id FROM public.sub_accounts s JOIN public.accounts a ON a.id = s.account_id
     WHERE s.account_id = ANY(accounts[1:100]) AND s.deleted_at IS NULL AND s.purged_at IS NULL AND a.purged_at IS NULL AND a.kind <> 'install'
       AND (after_id IS NULL OR s.id > after_id)
     ORDER BY s.id LIMIT least(100, take);
END
$$;
REVOKE ALL ON FUNCTION public.cloud_subs_of(uuid[],uuid,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_subs_of(uuid[],uuid,integer) TO mados_app;

CREATE FUNCTION public.cloud_signups(after_id uuid, since timestamptz, take integer)
  RETURNS TABLE (id uuid, "stoppedAt" text, email text, "signupMethod" text, "startedAt" timestamptz, "lastAt" timestamptz)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT s.id, s.step, s.email, s.method, s.started_at, s.last_at FROM public.account_signup_steps s
     WHERE s.last_at >= greatest(now() - interval '30 days', since) AND (after_id IS NULL OR s.id > after_id)
       AND NOT EXISTS (SELECT 1 FROM public.users u WHERE lower(u.email) = s.email)
     ORDER BY s.id LIMIT least(101, take);
END
$$;
REVOKE ALL ON FUNCTION public.cloud_signups(uuid,timestamptz,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_signups(uuid,timestamptz,integer) TO mados_app;
