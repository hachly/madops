-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.cloud_phone_detail(ids uuid[])
  RETURNS TABLE (id uuid, "phoneNumberDoneAt" timestamptz, "phoneNumberStartedAt" timestamptz)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT p.id, n.done, n.started
      FROM tenancy.cloud_subs(ids) p
      CROSS JOIN LATERAL (
        SELECT min(x.created_at) FILTER (WHERE x.kind = 'number' AND x.released_at IS NULL AND x.data->>'status' = 'active' AND x.data->>'channel' IS DISTINCT FROM 'whatsapp') AS done,
               min(x.created_at) FILTER (WHERE x.kind = 'port' AND x.data->>'direction' IS DISTINCT FROM 'out' AND x.data->>'status' IN ('submitted','in-progress')) AS started
          FROM phone.objects x WHERE x.account_id = p.account_id AND x.sub_account_id = p.id AND x.kind IN ('number','port') AND x.deleted_at IS NULL
      ) n;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_phone_detail(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_phone_detail(uuid[]) TO mados_app;
