-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION accounts_for_operator()
  RETURNS TABLE (id uuid, name text, kind text, created_at timestamptz, closed_at timestamptz, host text)
  LANGUAGE plpgsql
  STABLE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_install uuid := tenancy.install_account_id();
BEGIN
  IF t.principal_kind IS DISTINCT FROM 'operator' OR t.on_behalf_of IS NOT NULL OR v_install IS NULL
     OR t.account_id IS DISTINCT FROM v_install OR t.sub_account_id IS NOT NULL THEN
    RAISE EXCEPTION 'only an Operator of our staff realm lists the Accounts' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN QUERY
    SELECT a.id, a.name, a.kind, a.created_at, a.closed_at,
           (SELECT s.neutral_host FROM public.brand_settings s JOIN public.brands b ON b.account_id = s.account_id AND b.id = s.brand_id
             WHERE s.account_id = a.id AND s.deleted_at IS NULL ORDER BY b.is_default DESC, b.created_at, b.id LIMIT 1)
      FROM public.accounts a
     WHERE a.purged_at IS NULL
     ORDER BY a.created_at, a.id;
END
$$;
REVOKE ALL ON FUNCTION accounts_for_operator() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION accounts_for_operator() TO mados_app;
