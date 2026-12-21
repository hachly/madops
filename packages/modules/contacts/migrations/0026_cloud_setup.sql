-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.contacts_setup(a uuid, s uuid)
  RETURNS TABLE ("contactsImported" boolean)
  LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT EXISTS (SELECT FROM public.contact_imports i WHERE i.account_id = a AND i.sub_account_id = s
                    AND i.status = 'finished' AND NOT public.activity_undone(i.account_id, i.entry_id))
$$;
REVOKE ALL ON FUNCTION public.contacts_setup(uuid,uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.contacts_setup(uuid,uuid) TO mados_app;

CREATE FUNCTION public.cloud_contacts(ids uuid[])
  RETURNS TABLE (id uuid, "contactsImported" boolean)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT p.id, f."contactsImported"
      FROM tenancy.cloud_subs(ids) p CROSS JOIN LATERAL public.contacts_setup(p.account_id, p.id) f;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_contacts(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_contacts(uuid[]) TO mados_app;
