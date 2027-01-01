-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.cloud_marketing_detail(ids uuid[])
  RETURNS TABLE (id uuid, "googleSocialDoneAt" timestamptz, "googleSocialStartedAt" timestamptz, "metaSocialDoneAt" timestamptz, "metaSocialStartedAt" timestamptz, "googleAdsDoneAt" timestamptz, "googleAdsStartedAt" timestamptz, "metaAdsDoneAt" timestamptz, "metaAdsStartedAt" timestamptz)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT p.id, c.*
      FROM tenancy.cloud_subs(ids) p
      CROSS JOIN LATERAL (
        SELECT min(x.connected_at) FILTER (WHERE x.status = 'connected' AND x.network IN ('google-business','youtube')) AS "googleSocialDoneAt", min(x.connected_at) FILTER (WHERE x.network IN ('google-business','youtube')) AS "googleSocialStartedAt",
               min(x.connected_at) FILTER (WHERE x.status = 'connected' AND x.network IN ('facebook','instagram','threads')) AS "metaSocialDoneAt", min(x.connected_at) FILTER (WHERE x.network IN ('facebook','instagram','threads')) AS "metaSocialStartedAt",
               min(x.connected_at) FILTER (WHERE x.status = 'connected' AND x.network IN ('google-ads')) AS "googleAdsDoneAt", min(x.connected_at) FILTER (WHERE x.network IN ('google-ads')) AS "googleAdsStartedAt",
               min(x.connected_at) FILTER (WHERE x.status = 'connected' AND x.network IN ('meta-ads')) AS "metaAdsDoneAt", min(x.connected_at) FILTER (WHERE x.network IN ('meta-ads')) AS "metaAdsStartedAt"
          FROM (SELECT s.network, s.status, s.connected_at FROM public.social_accounts s WHERE s.account_id = p.account_id AND s.sub_account_id = p.id
                UNION ALL
                SELECT d.network, d.status, d.connected_at FROM public.ad_accounts d WHERE d.account_id = p.account_id AND d.sub_account_id = p.id) x
      ) c;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_marketing_detail(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_marketing_detail(uuid[]) TO mados_app;
