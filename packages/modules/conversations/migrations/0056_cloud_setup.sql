-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.conversations_setup(a uuid, s uuid)
  RETURNS TABLE (channel boolean, "metaMessaging" boolean, "channelIssues" integer)
  LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT count(*) FILTER (WHERE c.status = 'healthy') > 0,
           bool_or(c.status = 'healthy') FILTER (WHERE c.channel IN ('facebook','instagram','whatsapp')),
           count(*) FILTER (WHERE c.status <> 'healthy')::int
      FROM public.channel_accounts c WHERE c.account_id = a AND c.sub_account_id = s AND c.deleted_at IS NULL
$$;
REVOKE ALL ON FUNCTION public.conversations_setup(uuid,uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.conversations_setup(uuid,uuid) TO mados_app;

CREATE FUNCTION public.cloud_conversations(ids uuid[], days integer)
  RETURNS TABLE (id uuid, channel boolean, "metaMessaging" boolean, "channelIssues" integer, "failedMessages" integer)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT p.id, f.channel, f."metaMessaging", f."channelIssues",
           (SELECT count(*)::int FROM public.messages m WHERE m.account_id = p.account_id AND m.sub_account_id = p.id
             AND m.direction = 'outbound' AND m.status IN ('failed','undelivered') AND m.deleted_at IS NULL
             AND m.at >= now() - make_interval(days => days))
      FROM tenancy.cloud_subs(ids) p CROSS JOIN LATERAL public.conversations_setup(p.account_id, p.id) f;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_conversations(uuid[],integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_conversations(uuid[],integer) TO mados_app;
