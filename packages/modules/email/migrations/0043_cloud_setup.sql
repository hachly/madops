-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.email_setup(a uuid, s uuid)
  RETURNS TABLE ("sendingDomainVerified" boolean, "googleMailbox" boolean, "mailboxIssues" integer)
  LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT EXISTS (SELECT FROM public.email_domains d WHERE d.account_id = a AND d.sub_account_id = s
                    AND d.deleted_at IS NULL AND d.status = 'verified'),
           bool_or(m.status = 'connected') FILTER (WHERE m.provider = 'gmail'),
           count(*) FILTER (WHERE m.status <> 'connected')::int
      FROM public.email_mailboxes m WHERE m.account_id = a AND m.sub_account_id = s
$$;
REVOKE ALL ON FUNCTION public.email_setup(uuid,uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.email_setup(uuid,uuid) TO mados_app;

CREATE FUNCTION public.cloud_email(ids uuid[], days integer)
  RETURNS TABLE (id uuid, "sendingDomainVerified" boolean, "googleMailbox" boolean, "mailboxIssues" integer, "failedEmails" integer)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT p.id, f."sendingDomainVerified", f."googleMailbox", f."mailboxIssues",
           (SELECT count(*)::int FROM public.email_messages e WHERE e.account_id = p.account_id AND e.sub_account_id = p.id
             AND e.status IN ('failed','bounced') AND e.message_id IS NULL AND NOT e.test
             AND coalesce(e.sent_at, e.created_at) >= now() - make_interval(days => days))
      FROM tenancy.cloud_subs(ids) p CROSS JOIN LATERAL public.email_setup(p.account_id, p.id) f;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_email(uuid[],integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_email(uuid[],integer) TO mados_app;
