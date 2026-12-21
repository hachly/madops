-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION tenancy.require_cloud_operator() RETURNS void
  LANGUAGE plpgsql STABLE SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_install uuid := tenancy.install_account_id();
BEGIN
  IF t.principal_kind IS DISTINCT FROM 'operator' OR t.on_behalf_of IS NOT NULL OR v_install IS NULL
     OR t.account_id IS DISTINCT FROM v_install OR t.sub_account_id IS NOT NULL THEN
    RAISE EXCEPTION 'Cloud overview requires a staff Operator' USING ERRCODE = 'insufficient_privilege';
  END IF;
END
$$;
REVOKE ALL ON FUNCTION tenancy.require_cloud_operator() FROM PUBLIC, mados_app;

CREATE FUNCTION tenancy.cloud_subs(ids uuid[]) RETURNS TABLE (account_id uuid, id uuid)
  LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT s.account_id, s.id FROM public.sub_accounts s JOIN public.accounts a ON a.id = s.account_id
     WHERE s.id = ANY(ids[1:100]) AND s.deleted_at IS NULL AND s.purged_at IS NULL AND a.purged_at IS NULL
       AND a.kind <> 'install'
$$;
REVOKE ALL ON FUNCTION tenancy.cloud_subs(uuid[]) FROM PUBLIC, mados_app;
