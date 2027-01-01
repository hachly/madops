-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.cloud_conversations_detail(ids uuid[], days integer)
  RETURNS TABLE (id uuid, "channelDoneAt" timestamptz, "channelStartedAt" timestamptz, "metaMessagingDoneAt" timestamptz, "metaMessagingStartedAt" timestamptz, "conversationsFailures" jsonb)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT p.id, c.done, c.started, c.meta_done, c.meta_started, coalesce(f.rows, '[]')
      FROM tenancy.cloud_subs(ids) p
      CROSS JOIN LATERAL (
        SELECT min(x.connected_at) FILTER (WHERE x.status = 'healthy') AS done, min(x.connected_at) AS started,
               min(x.connected_at) FILTER (WHERE x.status = 'healthy' AND x.channel IN ('facebook','instagram','whatsapp')) AS meta_done,
               min(x.connected_at) FILTER (WHERE x.channel IN ('facebook','instagram','whatsapp')) AS meta_started
          FROM public.channel_accounts x WHERE x.account_id = p.account_id AND x.sub_account_id = p.id AND x.deleted_at IS NULL
      ) c
      LEFT JOIN LATERAL (
        SELECT jsonb_agg(jsonb_build_object('channel', g.channel, 'status', g.status, 'reason', g.reason, 'count', g.n, 'lastAt', tenancy.iso_ms(g.last)) ORDER BY g.last DESC) AS rows
          FROM (SELECT CASE WHEN m.channel LIKE 'provider:%' THEN 'other' ELSE m.channel END AS channel, m.status, coalesce(m.status_reason, 'other') AS reason,
                       count(*)::int AS n, max(m.at) AS last
                  FROM public.messages m WHERE m.account_id = p.account_id AND m.sub_account_id = p.id AND m.direction = 'outbound'
                   AND m.status IN ('failed','undelivered','blocked') AND m.deleted_at IS NULL AND m.at >= now() - make_interval(days => days)
                 GROUP BY 1, 2, 3) g
      ) f ON true;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_conversations_detail(uuid[],integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_conversations_detail(uuid[],integer) TO mados_app;
