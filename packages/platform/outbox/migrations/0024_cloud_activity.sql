-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.activity_undone(a uuid, entry uuid) RETURNS boolean
  LANGUAGE sql STABLE AS $$
    SELECT EXISTS (SELECT FROM public.activity_log u WHERE u.account_id = a AND u.undo_of = entry
                    AND NOT EXISTS (SELECT FROM public.activity_log r WHERE r.account_id = u.account_id AND r.undo_of = u.id))
$$;

CREATE FUNCTION public.activity_counts(action text, principal text, delegated boolean) RETURNS boolean
  LANGUAGE sql IMMUTABLE AS $$
    SELECT principal <> 'operator' AND (principal <> 'system' OR delegated)
       AND action NOT IN ('clients.create', 'clients.pause', 'clients.resume', 'clients.delete', 'clients.restore', 'clients.bulk',
                          'handovers.offer', 'handovers.request', 'handovers.accept', 'handovers.withdraw', 'phone.months.charge')
       AND action NOT LIKE ALL (ARRAY['billing.%', 'snapshots.%', 'operator-access.%', 'operations.%'])
$$;

CREATE FUNCTION public.activity_subs(a uuid, entry uuid, fallback uuid) RETURNS uuid[]
  LANGUAGE sql STABLE AS $$
    SELECT CASE WHEN count(*) = 0 THEN array_remove(ARRAY[fallback], NULL)
                ELSE array_remove(array_agg(DISTINCT l.sub_account_id), NULL) END
      FROM public.activity_log_lines l WHERE l.account_id = a AND l.entry_id = entry
$$;
REVOKE ALL ON FUNCTION public.activity_undone(uuid,uuid), public.activity_counts(text,text,boolean), public.activity_subs(uuid,uuid,uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.activity_undone(uuid,uuid) TO mados_app;

CREATE FUNCTION public.cloud_activity(ids uuid[], subs boolean, days integer)
  RETURNS TABLE (id uuid, "lastActivityAt" timestamptz, recent integer)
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
      SELECT e.account_id, e.at, CASE WHEN subs THEN unnest_sub.id ELSE e.account_id END AS target
        FROM public.activity_log e
        CROSS JOIN LATERAL unnest(CASE WHEN subs THEN public.activity_subs(e.account_id, e.id, e.sub_account_id)
                                       ELSE ARRAY[e.account_id] END) unnest_sub(id)
       WHERE e.account_id IN (SELECT t.account_id FROM targets t) AND ((e.principal_kind = 'user' AND e.on_behalf_of IS NULL)
              OR (e.principal_kind IN ('connected-assistant','in-app-assistant') AND e.on_behalf_of IS NOT NULL))
         AND public.activity_counts(e.action, e.principal_kind, e.on_behalf_of IS NOT NULL)
    )
    SELECT t.id, max(e.at), count(e.at) FILTER (WHERE e.at >= now() - make_interval(days => days))::int
      FROM targets t LEFT JOIN events e ON e.target = t.id AND e.account_id = t.account_id
     GROUP BY t.id;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_activity(uuid[],boolean,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_activity(uuid[],boolean,integer) TO mados_app;
