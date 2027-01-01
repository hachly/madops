-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE approvals ADD COLUMN named_sub_accounts uuid[] NOT NULL DEFAULT '{}'::uuid[];

CREATE FUNCTION approvals_named_guard() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
BEGIN
  IF NEW.named_sub_accounts IS DISTINCT FROM OLD.named_sub_accounts THEN
    RAISE EXCEPTION 'approvals: what a request asks for never changes';
  END IF;
  RETURN NEW;
END $$;

CREATE TRIGGER approvals_named_guard BEFORE UPDATE ON approvals FOR EACH ROW EXECUTE FUNCTION approvals_named_guard();

CREATE FUNCTION public.approval_in_reach(p_named uuid[]) RETURNS boolean
  LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT cardinality(p_named) = 0 OR p_named <@ (SELECT tenancy.sub_account_ids())
  $$;
REVOKE ALL ON FUNCTION public.approval_in_reach(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.approval_in_reach(uuid[]) TO mados_app;
