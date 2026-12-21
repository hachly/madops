-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.workflows_setup(a uuid, s uuid)
  RETURNS TABLE ("workflowPublished" boolean, "pausedWorkflows" integer)
  LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT count(*) > 0, count(*) FILTER (WHERE w.status = 'paused')::int
      FROM public.workflows w WHERE w.account_id = a AND w.sub_account_id = s AND w.deleted_at IS NULL
       AND w.live_version IS NOT NULL AND w.status IN ('published','paused')
$$;
REVOKE ALL ON FUNCTION public.workflows_setup(uuid,uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.workflows_setup(uuid,uuid) TO mados_app;

CREATE FUNCTION public.cloud_workflows(ids uuid[])
  RETURNS TABLE (id uuid, "workflowPublished" boolean, "pausedWorkflows" integer)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT p.id, f."workflowPublished", f."pausedWorkflows"
      FROM tenancy.cloud_subs(ids) p CROSS JOIN LATERAL public.workflows_setup(p.account_id, p.id) f;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_workflows(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_workflows(uuid[]) TO mados_app;
