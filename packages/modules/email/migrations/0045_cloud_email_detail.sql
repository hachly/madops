-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.cloud_email_detail(ids uuid[], days integer)
  RETURNS TABLE (id uuid, "sendingDomainVerifiedDoneAt" timestamptz, "sendingDomainVerifiedStartedAt" timestamptz, "googleMailboxDoneAt" timestamptz, "googleMailboxStartedAt" timestamptz, "emailFailures" jsonb)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT p.id, d.done, d.started, m.done, m.started, coalesce(f.rows, '[]')
      FROM tenancy.cloud_subs(ids) p
      CROSS JOIN LATERAL (
        SELECT min(coalesce(x.verified_at, x.created_at)) FILTER (WHERE x.status = 'verified') AS done, min(x.created_at) AS started
          FROM public.email_domains x WHERE x.account_id = p.account_id AND x.sub_account_id = p.id AND x.deleted_at IS NULL
      ) d
      CROSS JOIN LATERAL (
        SELECT min(coalesce(x.first_connected_at, x.connected_at)) FILTER (WHERE x.status = 'connected') AS done, min(coalesce(x.first_connected_at, x.connected_at)) AS started
          FROM public.email_mailboxes x WHERE x.account_id = p.account_id AND x.sub_account_id = p.id AND x.provider = 'gmail'
      ) m
      LEFT JOIN LATERAL (
        SELECT jsonb_agg(jsonb_build_object('status', g.status, 'reason', g.reason, 'count', g.n, 'lastAt', tenancy.iso_ms(g.last)) ORDER BY g.last DESC) AS rows
          FROM (SELECT e.status AS status, CASE
                         WHEN e.status = 'blocked' THEN coalesce(e.block_reason, 'other')
                         WHEN e.status = 'bounced' THEN CASE WHEN e.bounce->>'kind' ~ '^[a-z][a-z-]{0,40}$' THEN e.bounce->>'kind' ELSE 'other' END
                         WHEN e.status_detail LIKE 'Not sent: the email names no one%' THEN 'no-recipient'
                         WHEN e.status_detail LIKE '%is not a verified sender address now%' THEN 'sender-not-verified'
                         WHEN e.status_detail LIKE 'Not sent: the mailbox it goes through needs to reconnect%' THEN 'mailbox-disconnected'
                         WHEN e.status_detail LIKE 'The received file is no longer available%' THEN 'file-missing'
                         WHEN e.status_detail LIKE 'Not sent: the Contact was erased%' THEN 'contact-erased'
                         ELSE 'other' END AS reason, count(*)::int AS n, max(coalesce(e.sent_at, e.created_at)) AS last
                  FROM public.email_messages e WHERE e.account_id = p.account_id AND e.sub_account_id = p.id
                   AND e.status IN ('failed','bounced','blocked') AND e.message_id IS NULL AND NOT e.test
                   AND coalesce(e.sent_at, e.created_at) >= now() - make_interval(days => days)
                 GROUP BY 1, 2) g
      ) f ON true;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_email_detail(uuid[],integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_email_detail(uuid[],integer) TO mados_app;
