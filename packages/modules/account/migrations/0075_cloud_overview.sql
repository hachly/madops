-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.cloud_accounts(wanted uuid, after_id uuid, wanted_kind text, take integer)
  RETURNS TABLE (id uuid, name text, kind text, "createdAt" timestamptz, "closedAt" timestamptz,
                 suspended boolean, "createdBy" text, "ownerEmails" text[], "subAccountCount" integer)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT a.id, a.name, a.kind, a.created_at, a.closed_at, a.suspended_at IS NOT NULL,
           (SELECT c.made_by FROM public.account_creations c WHERE c.id = a.id),
           ARRAY(SELECT u.email FROM public.users u JOIN public.account_user_roles r
                   ON r.account_id = u.account_id AND r.user_id = u.id
                  WHERE u.account_id = a.id AND r.built_in = 'owner' AND u.deactivated_at IS NULL ORDER BY u.email),
           (SELECT count(*)::int FROM public.sub_accounts s WHERE s.account_id = a.id AND s.deleted_at IS NULL AND s.purged_at IS NULL)
      FROM public.accounts a
     WHERE a.purged_at IS NULL AND a.kind <> 'install' AND (wanted IS NULL OR a.id = wanted)
       AND (wanted_kind IS NULL OR a.kind = wanted_kind) AND (after_id IS NULL OR a.id > after_id)
     ORDER BY a.id LIMIT least(100, take);
END
$$;
REVOKE ALL ON FUNCTION public.cloud_accounts(uuid,uuid,text,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_accounts(uuid,uuid,text,integer) TO mados_app;

CREATE FUNCTION public.cloud_sub_accounts(wanted uuid, after_id uuid, take integer)
  RETURNS TABLE (id uuid, "accountId" uuid, "createdAt" timestamptz, "pausedAt" timestamptz)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT s.id, s.account_id, s.created_at, s.paused_at
      FROM public.sub_accounts s JOIN public.accounts a ON a.id = s.account_id
     WHERE s.deleted_at IS NULL AND s.purged_at IS NULL AND a.purged_at IS NULL AND a.kind <> 'install'
       AND (CASE WHEN wanted IS NULL THEN a.closed_at IS NULL AND s.paused_at IS NULL ELSE s.account_id = wanted END)
       AND (after_id IS NULL OR s.id > after_id)
     ORDER BY s.id LIMIT least(100, take);
END
$$;
REVOKE ALL ON FUNCTION public.cloud_sub_accounts(uuid,uuid,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_sub_accounts(uuid,uuid,integer) TO mados_app;
