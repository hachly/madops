-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.email_platform_mail_remove(p_address text)
  RETURNS TABLE (reason text, bounce_kind text, at timestamptz, undetermined integer)
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_install uuid := tenancy.install_account_id();
BEGIN
  IF t.principal_kind IS DISTINCT FROM 'operator' OR t.on_behalf_of IS NOT NULL OR v_install IS NULL
     OR t.account_id IS DISTINCT FROM v_install OR t.sub_account_id IS NOT NULL THEN
    RAISE EXCEPTION 'only an Operator in the install Account removes a platform mail suppression' USING ERRCODE = 'insufficient_privilege';
  END IF;
  DELETE FROM public.email_platform_mail_suppressions s WHERE s.address = p_address
    RETURNING s.reason, s.bounce_kind, s.at INTO reason, bounce_kind, at;
  DELETE FROM public.email_platform_mail_undetermined u WHERE u.address = p_address;
  GET DIAGNOSTICS undetermined = ROW_COUNT;
  IF reason IS NOT NULL OR undetermined > 0 THEN
    RETURN NEXT;
  END IF;
END
$$;
REVOKE ALL ON FUNCTION public.email_platform_mail_remove(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.email_platform_mail_remove(text) TO mados_app;
