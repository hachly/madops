-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE account_creations
  ADD COLUMN ask_found_us boolean NOT NULL DEFAULT false,
  ADD COLUMN found_us text CHECK (found_us IN ('chatgpt', 'other-ai', 'search', 'youtube', 'reddit', 'linkedin', 'x', 'friend', 'other')),
  ADD COLUMN found_us_detail text CHECK (char_length(found_us_detail) BETWEEN 1 AND 200),
  ADD CHECK (found_us_detail IS NULL OR coalesce(found_us IN ('other-ai', 'other'), false));

CREATE OR REPLACE FUNCTION accounts_creation_origin(p_country text, p_method text) RETURNS void
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_made uuid := tenancy.created_account();
  v_from uuid := tenancy.created_from();
BEGIN
  IF v_made IS NULL OR v_from IS NULL THEN
    RAISE EXCEPTION 'only the transaction that created an Account records where it signed up' USING ERRCODE = 'insufficient_privilege';
  END IF;
  UPDATE public.account_creations c SET country = p_country, method = p_method,
         ask_found_us = EXISTS (SELECT 1 FROM public.brands b WHERE b.account_id = v_from AND b.is_default AND b.name = 'madOps')
   WHERE c.account_id = v_from AND c.id = v_made AND c.made_by = 'signup' AND c.answer IS NULL;
END
$$;

CREATE FUNCTION account_asks_found_us() RETURNS boolean
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
BEGIN
  RETURN t.sub_account_id IS NULL AND coalesce(current_setting('tenancy.outer', true), '') = '' AND coalesce(tenancy.caller_is_account_owner(), false)
    AND EXISTS (SELECT 1 FROM public.account_creations c JOIN public.users u ON u.account_id = c.id AND lower(u.email) = c.owner_email
                 WHERE c.id = t.account_id AND c.ask_found_us AND u.id::text = coalesce(t.on_behalf_of, t.principal_id))
    AND NOT EXISTS (SELECT 1 FROM identity.hosts h
                     WHERE h.account_id = t.account_id AND h.host = lower(current_setting('mados.request_host', true))
                       AND NOT EXISTS (SELECT 1 FROM public.brand_settings s WHERE s.account_id = h.account_id AND s.neutral_host = h.host));
END
$$;
REVOKE ALL ON FUNCTION account_asks_found_us() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION account_asks_found_us() TO mados_app;

CREATE FUNCTION account_found_us_set(p_found_us text, p_detail text) RETURNS boolean
  LANGUAGE plpgsql SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  IF NOT public.account_asks_found_us() THEN
    RETURN false;
  END IF;
  UPDATE public.account_creations c SET ask_found_us = false, found_us = p_found_us, found_us_detail = p_detail
   WHERE c.id = tenancy.account_id() AND c.ask_found_us;
  RETURN FOUND;
END
$$;
REVOKE ALL ON FUNCTION account_found_us_set(text, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION account_found_us_set(text, text) TO mados_app;

DROP FUNCTION public.cloud_account_sources(uuid[]);
CREATE FUNCTION public.cloud_account_sources(ids uuid[])
  RETURNS TABLE (id uuid, source text, campaign text, landing text, "foundUs" text, "foundUsDetail" text)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT a.id, c.source, c.campaign, c.landing, c.found_us, c.found_us_detail
      FROM public.accounts a LEFT JOIN public.account_creations c ON c.id = a.id
     WHERE a.id = ANY(ids[1:100]) AND a.kind <> 'install' AND a.purged_at IS NULL;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_account_sources(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_account_sources(uuid[]) TO mados_app;
