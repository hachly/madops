-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.cloud_workflows_detail(ids uuid[])
  RETURNS TABLE (id uuid, "workflowPublishedDoneAt" timestamptz, "workflowPublishedStartedAt" timestamptz)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT p.id, w.done, w.started
      FROM tenancy.cloud_subs(ids) p
      CROSS JOIN LATERAL (
        SELECT min(coalesce(v.at, x.created_at)) FILTER (WHERE x.live_version IS NOT NULL AND x.status IN ('published','paused')) AS done, min(x.created_at) AS started
          FROM public.workflows x
          LEFT JOIN LATERAL (SELECT min(y.published_at) AS at FROM public.workflow_versions y WHERE y.account_id = x.account_id AND y.workflow_id = x.id) v ON true
         WHERE x.account_id = p.account_id AND x.sub_account_id = p.id AND x.deleted_at IS NULL
      ) w;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_workflows_detail(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_workflows_detail(uuid[]) TO mados_app;
