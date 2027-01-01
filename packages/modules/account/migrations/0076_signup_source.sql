-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE account_creations
  ADD COLUMN source text CHECK (char_length(source) BETWEEN 1 AND 100),
  ADD COLUMN campaign text CHECK (char_length(campaign) BETWEEN 1 AND 100),
  ADD COLUMN landing text CHECK (char_length(landing) BETWEEN 1 AND 200);

CREATE FUNCTION accounts_creation_source(p_source text, p_campaign text, p_landing text) RETURNS void
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_made uuid := tenancy.created_account();
  v_from uuid := tenancy.created_from();
BEGIN
  IF v_made IS NULL OR v_from IS NULL THEN
    RAISE EXCEPTION 'only the transaction that created an Account records its source' USING ERRCODE = 'insufficient_privilege';
  END IF;
  UPDATE public.account_creations c SET source = p_source, campaign = p_campaign, landing = p_landing
   WHERE c.account_id = v_from AND c.id = v_made AND c.made_by = 'signup' AND c.answer IS NULL;
END
$$;
REVOKE ALL ON FUNCTION accounts_creation_source(text, text, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION accounts_creation_source(text, text, text) TO mados_app;

CREATE FUNCTION public.cloud_account_sources(ids uuid[])
  RETURNS TABLE (id uuid, source text, campaign text, landing text)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT a.id, c.source, c.campaign, c.landing
      FROM public.accounts a LEFT JOIN public.account_creations c ON c.id = a.id
     WHERE a.id = ANY(ids[1:100]) AND a.kind <> 'install' AND a.purged_at IS NULL;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_account_sources(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_account_sources(uuid[]) TO mados_app;
