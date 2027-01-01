-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE INDEX sub_accounts_ids_in_account ON public.sub_accounts (account_id, id);

CREATE OR REPLACE FUNCTION tenancy.sub_account_ids() RETURNS uuid[]
  LANGUAGE plpgsql STABLE PARALLEL SAFE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v text[] := tenancy.verified();
BEGIN
  IF v IS NULL OR v[3] = '' THEN
    RETURN '{}'::uuid[];
  END IF;
  IF v[3] = '*' THEN
    RETURN ARRAY(SELECT s.id FROM public.sub_accounts s WHERE s.account_id = v[1]::uuid ORDER BY s.id);
  END IF;
  RETURN v[3]::uuid[];
END
$$;
REVOKE ALL ON FUNCTION tenancy.sub_account_ids() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION tenancy.sub_account_ids() TO mados_app;

CREATE OR REPLACE FUNCTION tenancy.current() RETURNS tenancy.tenant
  LANGUAGE plpgsql STABLE PARALLEL SAFE
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v text[] := tenancy.verified();
BEGIN
  RETURN ROW(nullif(v[1], '')::uuid, nullif(v[2], '')::uuid,
             CASE WHEN v[3] = '*' THEN tenancy.sub_account_ids() ELSE coalesce(nullif(v[3], '')::uuid[], '{}'::uuid[]) END,
             nullif(v[4], ''), nullif(v[5], ''), nullif(v[6], ''))::tenancy.tenant;
END
$$;

CREATE FUNCTION tenancy.whole_account() RETURNS boolean
  LANGUAGE sql STABLE PARALLEL SAFE
  SET search_path = pg_catalog, pg_temp
  AS $$ SELECT coalesce((tenancy.verified())[3] = '*', false) $$;

ALTER POLICY app_in_scope_select ON public.sub_accounts
  USING (account_id = (SELECT tenancy.account_id()) AND ((SELECT tenancy.whole_account()) OR id = ANY ((SELECT tenancy.sub_account_ids())::uuid[])));
ALTER POLICY app_in_scope_update ON public.sub_accounts
  USING (account_id = (SELECT tenancy.account_id()) AND ((SELECT tenancy.whole_account()) OR id = ANY ((SELECT tenancy.sub_account_ids())::uuid[])));
ALTER POLICY app_in_scope_delete ON public.sub_accounts
  USING (account_id = (SELECT tenancy.account_id()) AND ((SELECT tenancy.whole_account()) OR id = ANY ((SELECT tenancy.sub_account_ids())::uuid[])));

CREATE OR REPLACE FUNCTION tenancy.enter(
  p_account_id uuid,
  p_sub_account_id uuid,
  p_principal_kind text,
  p_principal_id text,
  p_on_behalf_of text
) RETURNS uuid[]
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_user_text text;
  v_user_id uuid;
  v_reach text;
  v_scope uuid[];
  v_app_whole boolean;
  v_app_subs uuid[];
  v_app_revoked boolean;
  v_whole boolean := false;
BEGIN
  IF coalesce(current_setting('tenancy.account_id', true), '') <> ''
     OR coalesce(current_setting('tenancy.seal', true), '') <> '' THEN
    RAISE EXCEPTION 'this transaction already has a tenant' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF p_account_id IS NULL THEN
    RAISE EXCEPTION 'a tenant context needs an Account' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF p_principal_kind IS NULL OR p_principal_kind NOT IN (
    'user', 'connected-assistant', 'in-app-assistant', 'live-ai-agent', 'routine', 'workflow-ai-step',
    'workflow', 'app', 'operator', 'import', 'member', 'visitor', 'system', 'provider'
  ) THEN
    RAISE EXCEPTION 'unknown principal kind %', p_principal_kind USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF coalesce(p_principal_id, '') = '' THEN
    RAISE EXCEPTION 'a principal needs an id' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF p_principal_kind = 'operator' AND p_on_behalf_of IS NOT NULL THEN
    RAISE EXCEPTION 'an Operator acts for no User' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM public.accounts WHERE id = p_account_id) THEN
    RAISE EXCEPTION 'Account % does not exist', p_account_id USING ERRCODE = 'insufficient_privilege';
  END IF;

  IF p_principal_kind = 'provider' THEN
    IF p_on_behalf_of IS NOT NULL THEN
      RAISE EXCEPTION 'a provider acts for no User' USING ERRCODE = 'insufficient_privilege';
    END IF;
    IF p_principal_id !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' OR NOT EXISTS (
      SELECT 1 FROM tenancy.provider_connections c
      WHERE c.account_id = p_account_id AND c.id = p_principal_id::uuid AND c.revoked_at IS NULL
        AND c.sub_account_id IS NOT DISTINCT FROM p_sub_account_id
    ) THEN
      RAISE EXCEPTION 'provider connection % is not live at this scope', p_principal_id
        USING ERRCODE = 'insufficient_privilege';
    END IF;
    IF p_sub_account_id IS NOT NULL THEN
      v_scope := ARRAY[p_sub_account_id];
    ELSE
      SELECT coalesce(array_agg(id ORDER BY id), '{}') INTO v_scope
        FROM public.sub_accounts WHERE account_id = p_account_id;
      v_whole := true;
    END IF;
  ELSE
    v_user_text := CASE WHEN p_principal_kind = 'user' THEN p_principal_id ELSE p_on_behalf_of END;
    IF v_user_text IS NOT NULL THEN
      IF v_user_text !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN
        RAISE EXCEPTION 'User id % is not a UUID', v_user_text USING ERRCODE = 'insufficient_privilege';
      END IF;
      v_user_id := v_user_text::uuid;
      SELECT reach INTO v_reach FROM public.users
        WHERE account_id = p_account_id AND id = v_user_id AND deactivated_at IS NULL;
      IF NOT FOUND THEN
        RAISE EXCEPTION 'User % is not an active User of this Account', v_user_id
          USING ERRCODE = 'insufficient_privilege';
      END IF;
    END IF;

    IF p_sub_account_id IS NOT NULL THEN
      IF NOT EXISTS (SELECT 1 FROM public.sub_accounts WHERE id = p_sub_account_id AND account_id = p_account_id) THEN
        RAISE EXCEPTION 'Sub-account % is not in this Account', p_sub_account_id
          USING ERRCODE = 'insufficient_privilege';
      END IF;
      IF v_user_id IS NOT NULL AND NOT (
        v_reach = 'all'
        OR (v_reach = 'chosen' AND EXISTS (
          SELECT 1 FROM public.user_reach
          WHERE sub_account_id = p_sub_account_id AND account_id = p_account_id AND user_id = v_user_id
        ))
      ) THEN
        RAISE EXCEPTION 'Sub-account % is outside the reach of User %', p_sub_account_id, v_user_id
          USING ERRCODE = 'insufficient_privilege';
      END IF;
      IF p_principal_kind = 'operator' AND NOT EXISTS (
        SELECT 1 FROM tenancy.operator_access o
        WHERE o.account_id = p_account_id AND o.operator_id = p_principal_id
          AND o.revoked_at IS NULL AND o.expires_at > now() AND p_sub_account_id = ANY (o.sub_account_ids)
      ) THEN
        RAISE EXCEPTION 'no live approval of this customer names Sub-account % for this Operator', p_sub_account_id
          USING ERRCODE = 'insufficient_privilege';
      END IF;
      IF p_principal_kind = 'app' THEN
        SELECT a.whole_account, a.sub_account_ids, a.revoked_at IS NOT NULL INTO v_app_whole, v_app_subs, v_app_revoked
          FROM tenancy.app_access a WHERE a.account_id = p_account_id AND a.app_id = tenancy.app_id_of(p_principal_id);
        IF NOT FOUND THEN
          RAISE EXCEPTION 'App % has no reach in this Account', p_principal_id USING ERRCODE = 'insufficient_privilege';
        END IF;
        IF v_app_revoked THEN
          RAISE EXCEPTION 'App % is revoked in this Account', p_principal_id USING ERRCODE = 'insufficient_privilege';
        END IF;
        IF (v_app_whole OR p_sub_account_id = ANY (v_app_subs)) IS NOT TRUE THEN
          RAISE EXCEPTION 'Sub-account % is outside the reach of App %', p_sub_account_id, p_principal_id
            USING ERRCODE = 'insufficient_privilege';
        END IF;
      END IF;
      v_scope := ARRAY[p_sub_account_id];
    ELSE
      IF v_user_id IS NULL THEN
        IF (p_principal_kind = 'visitor' AND p_principal_id LIKE 'host:%' OR p_principal_kind = 'system' AND p_principal_id IN ('due-events', 'account-unsubscribe'))
           AND p_on_behalf_of IS NULL THEN
          v_scope := '{}';
        ELSIF p_principal_kind = 'app' THEN
          IF NOT EXISTS (
            SELECT 1 FROM tenancy.app_access a
            WHERE a.account_id = p_account_id AND a.app_id = tenancy.app_id_of(p_principal_id)
              AND a.whole_account AND a.revoked_at IS NULL
          ) THEN
            RAISE EXCEPTION 'Account scope needs an App whose key or install covers the whole Account' USING ERRCODE = 'insufficient_privilege';
          END IF;
          SELECT coalesce(array_agg(id ORDER BY id), '{}') INTO v_scope
            FROM public.sub_accounts WHERE account_id = p_account_id;
          v_whole := true;
        ELSIF p_principal_kind = 'workflow' AND p_principal_id ~* '^client-plan:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN
          SELECT coalesce(array_agg(DISTINCT s.sub_account_id ORDER BY s.sub_account_id), '{}') INTO v_scope
            FROM public.plan_subscriptions s
           WHERE s.account_id = p_account_id AND s.client_plan_id = substr(p_principal_id, 13)::uuid AND s.status <> 'ended';
        ELSIF p_principal_kind = 'operator' THEN
          SELECT coalesce(array_agg(s.id ORDER BY s.id), '{}') INTO v_scope FROM public.sub_accounts s
            WHERE s.account_id = p_account_id AND EXISTS (
              SELECT 1 FROM tenancy.operator_access o
              WHERE o.account_id = p_account_id AND o.operator_id = p_principal_id
                AND o.revoked_at IS NULL AND o.expires_at > now() AND s.id = ANY (o.sub_account_ids)
            );
        ELSE
          RAISE EXCEPTION 'Account scope needs a User whose reach it covers' USING ERRCODE = 'insufficient_privilege';
        END IF;
      ELSIF v_reach = 'all' THEN
        SELECT coalesce(array_agg(id ORDER BY id), '{}') INTO v_scope
          FROM public.sub_accounts WHERE account_id = p_account_id;
        v_whole := true;
      ELSIF v_reach = 'chosen' THEN
        SELECT coalesce(array_agg(sub_account_id ORDER BY sub_account_id), '{}') INTO v_scope
          FROM public.user_reach WHERE account_id = p_account_id AND user_id = v_user_id;
      ELSE
        v_scope := '{}';
      END IF;
    END IF;
  END IF;

  PERFORM set_config('tenancy.account_id', p_account_id::text, true);
  PERFORM set_config('tenancy.sub_account_id', coalesce(p_sub_account_id::text, ''), true);
  PERFORM set_config('tenancy.sub_account_ids', CASE WHEN v_whole THEN '*' ELSE v_scope::text END, true);
  PERFORM set_config('tenancy.principal_kind', p_principal_kind, true);
  PERFORM set_config('tenancy.principal_id', p_principal_id, true);
  PERFORM set_config('tenancy.on_behalf_of', coalesce(p_on_behalf_of, ''), true);
  PERFORM set_config('tenancy.seal', tenancy.seal(tenancy.settings()), true);
  RETURN v_scope;
END
$$;

CREATE OR REPLACE FUNCTION tenancy.reach_created_sub_account() RETURNS trigger
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v text[] := tenancy.verified();
  v_ids uuid[];
BEGIN
  IF v IS NULL OR v[2] <> '' OR coalesce(current_setting('tenancy.outer', true), '') <> '' OR NEW.account_id::text IS DISTINCT FROM v[1] THEN
    RETURN NULL;
  END IF;
  IF v[3] = '*' THEN
    RETURN NULL;
  END IF;
  v_ids := coalesce(nullif(v[3], '')::uuid[], '{}'::uuid[]);
  IF NEW.id = ANY (v_ids) THEN
    RETURN NULL;
  END IF;
  PERFORM set_config('tenancy.sub_account_ids', (v_ids || NEW.id)::text, true);
  PERFORM set_config('tenancy.seal', tenancy.seal(tenancy.settings()), true);
  RETURN NULL;
END
$$;

CREATE OR REPLACE FUNCTION tenancy.reach_moved_sub_account() RETURNS trigger
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v text[] := tenancy.verified();
  v_ids uuid[];
BEGIN
  IF v IS NULL OR v[2] <> '' OR coalesce(current_setting('tenancy.outer', true), '') <> ''
     OR NEW.account_id::text IS DISTINCT FROM v[1] OR OLD.account_id IS NOT DISTINCT FROM NEW.account_id THEN
    RETURN NULL;
  END IF;
  IF v[3] = '*' THEN
    RETURN NULL;
  END IF;
  v_ids := coalesce(nullif(v[3], '')::uuid[], '{}'::uuid[]);
  IF NEW.id = ANY (v_ids) THEN
    RETURN NULL;
  END IF;
  PERFORM set_config('tenancy.sub_account_ids', (v_ids || NEW.id)::text, true);
  PERFORM set_config('tenancy.seal', tenancy.seal(tenancy.settings()), true);
  RETURN NULL;
END
$$;
