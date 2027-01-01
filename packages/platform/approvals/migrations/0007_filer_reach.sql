-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE approvals ADD COLUMN filer_reach uuid[];

CREATE FUNCTION approvals_filer_reach() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
BEGIN
  IF TG_OP = 'INSERT' THEN
    NEW.filer_reach := CASE
      WHEN NEW.sub_account_id IS NULL AND tenancy.account_id() IS NOT DISTINCT FROM NEW.account_id
        THEN ARRAY(SELECT DISTINCT r FROM unnest(tenancy.sub_account_ids()) r ORDER BY r)
    END;
  ELSIF NEW.filer_reach IS DISTINCT FROM OLD.filer_reach THEN
    RAISE EXCEPTION 'approvals: what a request asks for never changes';
  END IF;
  RETURN NEW;
END $$;

CREATE TRIGGER approvals_filer_reach BEFORE INSERT OR UPDATE ON approvals FOR EACH ROW EXECUTE FUNCTION approvals_filer_reach();

CREATE FUNCTION public.approval_in_reach(p_named uuid[], p_filer_reach uuid[]) RETURNS boolean
  LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT p_named <@ (SELECT tenancy.sub_account_ids())
       AND (cardinality(p_named) > 0 OR p_filer_reach IS NULL OR p_filer_reach <@ (SELECT tenancy.sub_account_ids()))
  $$;
REVOKE ALL ON FUNCTION public.approval_in_reach(uuid[], uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.approval_in_reach(uuid[], uuid[]) TO mados_app;
