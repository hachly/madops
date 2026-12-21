-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.marketing_setup(a uuid, s uuid)
  RETURNS TABLE ("googleSocial" boolean, "metaSocial" boolean, "googleAds" boolean, "metaAds" boolean, "marketingIssues" integer)
  LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT bool_or(healthy) FILTER (WHERE network IN ('google-business','youtube')),
           bool_or(healthy) FILTER (WHERE network IN ('facebook','instagram','threads')),
           bool_or(healthy) FILTER (WHERE network = 'google-ads'),
           bool_or(healthy) FILTER (WHERE network = 'meta-ads'),
           count(*) FILTER (WHERE NOT healthy)::int
      FROM (SELECT x.network, x.status = 'connected' AS healthy FROM public.social_accounts x WHERE x.account_id = a AND x.sub_account_id = s
            UNION ALL
            SELECT x.network, x.status = 'connected' FROM public.ad_accounts x WHERE x.account_id = a AND x.sub_account_id = s) connections
$$;
REVOKE ALL ON FUNCTION public.marketing_setup(uuid,uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.marketing_setup(uuid,uuid) TO mados_app;

CREATE FUNCTION public.cloud_marketing(ids uuid[])
  RETURNS TABLE (id uuid, "googleSocial" boolean, "metaSocial" boolean, "googleAds" boolean, "metaAds" boolean, "marketingIssues" integer)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT p.id, f."googleSocial", f."metaSocial", f."googleAds", f."metaAds", f."marketingIssues"
      FROM tenancy.cloud_subs(ids) p CROSS JOIN LATERAL public.marketing_setup(p.account_id, p.id) f;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_marketing(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_marketing(uuid[]) TO mados_app;
