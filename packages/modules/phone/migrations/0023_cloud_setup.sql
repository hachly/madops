-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.phone_setup(a uuid, s uuid)
  RETURNS TABLE ("phoneNumber" boolean)
  LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT EXISTS (SELECT FROM phone.objects n WHERE n.account_id = a AND n.sub_account_id = s AND n.kind = 'number'
                    AND n.deleted_at IS NULL AND n.released_at IS NULL AND n.data->>'status' = 'active' AND n.data->>'channel' IS DISTINCT FROM 'whatsapp')
$$;
REVOKE ALL ON FUNCTION public.phone_setup(uuid,uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.phone_setup(uuid,uuid) TO mados_app;

CREATE FUNCTION public.cloud_phone(ids uuid[])
  RETURNS TABLE (id uuid, "phoneNumber" boolean, "pendingA2p" integer)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT p.id, f."phoneNumber",
           (SELECT count(*)::int FROM phone.objects r WHERE r.account_id = p.account_id AND r.sub_account_id = p.id
             AND r.kind IN ('brand','campaign') AND r.deleted_at IS NULL AND r.data->>'status' IN ('pending','in-review','awaiting-code'))
      FROM tenancy.cloud_subs(ids) p CROSS JOIN LATERAL public.phone_setup(p.account_id, p.id) f;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_phone(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_phone(uuid[]) TO mados_app;
