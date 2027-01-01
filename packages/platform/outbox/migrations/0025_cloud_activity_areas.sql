-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.cloud_activity_areas(ids uuid[], subs boolean, days integer)
  RETURNS TABLE (id uuid, areas jsonb)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    WITH targets AS (
      SELECT s.id, s.account_id FROM tenancy.cloud_subs(ids) s WHERE subs
      UNION ALL
      SELECT a.id, a.id FROM public.accounts a WHERE NOT subs AND a.id = ANY(ids[1:100]) AND a.kind <> 'install' AND a.purged_at IS NULL
    ), events AS (
      SELECT place.id AS target, e.account_id, split_part(e.action, '.', 1) AS area, count(*)::int AS n, max(e.at) AS last
        FROM public.activity_log e
        CROSS JOIN LATERAL unnest(CASE WHEN subs THEN public.activity_subs(e.account_id, e.id, e.sub_account_id)
                                       ELSE ARRAY[e.account_id] END) place(id)
       WHERE e.account_id IN (SELECT t.account_id FROM targets t) AND e.at >= now() - make_interval(days => days)
         AND ((e.principal_kind = 'user' AND e.on_behalf_of IS NULL)
              OR (e.principal_kind IN ('connected-assistant','in-app-assistant') AND e.on_behalf_of IS NOT NULL))
         AND public.activity_counts(e.action, e.principal_kind, e.on_behalf_of IS NOT NULL)
       GROUP BY 1, 2, 3
    )
    SELECT t.id, coalesce(jsonb_agg(jsonb_build_object('area', e.area, 'count', e.n, 'lastAt', tenancy.iso_ms(e.last)) ORDER BY e.n DESC, e.area)
                          FILTER (WHERE e.area IS NOT NULL), '[]')
      FROM targets t LEFT JOIN events e ON e.target = t.id AND e.account_id = t.account_id
     GROUP BY t.id;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_activity_areas(uuid[],boolean,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_activity_areas(uuid[],boolean,integer) TO mados_app;
