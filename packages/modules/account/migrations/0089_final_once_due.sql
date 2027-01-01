-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION account_trash_sub_account(p_sub_account_id uuid, p_trash boolean) RETURNS timestamptz
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_at timestamptz;
BEGIN
  SELECT s.deleted_at INTO v_at FROM public.sub_accounts s
   WHERE s.account_id = t.account_id AND s.id = p_sub_account_id AND s.purged_at IS NULL FOR UPDATE;
  IF NOT FOUND OR p_trash IS NULL OR (p_sub_account_id = ANY (t.sub_account_ids)) IS NOT TRUE THEN
    RAISE EXCEPTION 'no Sub-account % in this transaction''s reach', p_sub_account_id USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF (v_at IS NOT NULL) = p_trash THEN
    RETURN v_at;
  END IF;
  IF t.sub_account_id IS NOT NULL THEN
    RAISE EXCEPTION 'a Sub-account goes to the trash, or comes back, only from its Account''s scope' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF NOT permissions.caller_may('clients', 'delete') THEN
    RAISE EXCEPTION 'the caller''s Role does not allow delete in Clients' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF NOT p_trash AND v_at <= clock_timestamp() - tenancy.trash_time() THEN
    RAISE EXCEPTION 'the Sub-account''s deletion is final: 90 days have passed since it went to the trash' USING ERRCODE = 'insufficient_privilege';
  END IF;
  v_at := CASE WHEN p_trash THEN now() END;
  UPDATE public.sub_accounts SET deleted_at = v_at WHERE account_id = t.account_id AND id = p_sub_account_id;
  UPDATE public.client_settings SET deleted_at = v_at WHERE account_id = t.account_id AND sub_account_id = p_sub_account_id;
  RETURN v_at;
END
$$;

CREATE OR REPLACE FUNCTION account_set_closed(p_closed_at timestamptz) RETURNS void
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_user text;
  v_closed timestamptz;
  v_purged timestamptz;
BEGIN
  IF tenancy.account_id() IS NULL OR tenancy.sub_account_id() IS NOT NULL THEN
    RAISE EXCEPTION 'an Account is closed or reopened at its own Account scope' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT closed_at, purged_at INTO v_closed, v_purged FROM public.accounts WHERE id = tenancy.account_id() FOR UPDATE;
  IF (v_closed IS NULL) = (p_closed_at IS NULL) THEN
    RETURN;
  END IF;
  v_user := CASE
    WHEN tenancy.principal_kind() = 'user' THEN tenancy.principal_id()
    WHEN tenancy.principal_kind() IN ('connected-assistant', 'in-app-assistant', 'routine') THEN nullif(tenancy.on_behalf_of(), '')
  END;
  IF v_user IS NULL OR v_user !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' OR NOT EXISTS (
    SELECT 1 FROM public.account_user_roles r
    WHERE r.account_id = tenancy.account_id() AND r.user_id = v_user::uuid AND r.built_in = 'owner'
  ) THEN
    RAISE EXCEPTION 'only an Owner of the Account closes or reopens it' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF p_closed_at IS NULL AND (v_purged IS NOT NULL OR v_closed <= clock_timestamp() - interval '30 days') THEN
    RAISE EXCEPTION 'the Account''s close is final: it was purged, or 30 days have passed since it closed' USING ERRCODE = 'insufficient_privilege';
  END IF;
  UPDATE public.accounts SET closed_at = CASE WHEN p_closed_at IS NULL THEN NULL ELSE now() END WHERE id = tenancy.account_id();
END
$$;
