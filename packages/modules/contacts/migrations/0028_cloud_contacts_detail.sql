-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.cloud_contacts_detail(ids uuid[])
  RETURNS TABLE (id uuid, "contactsImportedDoneAt" timestamptz, "contactsImportedStartedAt" timestamptz)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT p.id, i.done, i.started
      FROM tenancy.cloud_subs(ids) p
      CROSS JOIN LATERAL (
        SELECT min(x.created_at) FILTER (WHERE x.status = 'finished' AND NOT public.activity_undone(x.account_id, x.entry_id)) AS done,
               min(x.created_at) FILTER (WHERE x.status IN ('queued','running')) AS started
          FROM public.contact_imports x WHERE x.account_id = p.account_id AND x.sub_account_id = p.id
      ) i;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_contacts_detail(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_contacts_detail(uuid[]) TO mados_app;
