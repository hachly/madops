-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.cloud_billing(ids uuid[])
  RETURNS TABLE (id uuid, "planId" text, "planName" text, "billingStatus" text, "trialEndsAt" timestamptz)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT a.id, b.plan_id, p.name, coalesce(b.status,'none'), CASE WHEN b.status = 'trialing' THEN b.trial_ends_at END
      FROM public.accounts a LEFT JOIN billing.accounts b ON b.account_id = a.id LEFT JOIN billing.plans p ON p.id = b.plan_id
     WHERE a.id = ANY(ids[1:100]) AND a.kind <> 'install' AND a.purged_at IS NULL;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_billing(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_billing(uuid[]) TO mados_app;

CREATE FUNCTION public.cloud_partners(starts timestamptz, ends timestamptz, wanted uuid, after_id uuid, take integer)
  RETURNS TABLE (id uuid, name text, status text, clicks integer, signups integer, indirect integer,
                 currency text, net bigint, held bigint, paid bigint)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    WITH page AS (
      SELECT a.id, a.name, p.status FROM partners.partners p JOIN public.accounts a ON a.id = p.account_id
       WHERE a.purged_at IS NULL AND a.kind <> 'install' AND (wanted IS NULL OR p.account_id = wanted)
         AND (after_id IS NULL OR p.account_id > after_id)
       ORDER BY p.account_id LIMIT least(101, take)
    )
    SELECT p.id, p.name, p.status, v.clicks, r.signups, r.indirect, totals.currency, totals.net, totals.held, totals.paid
      FROM page p
      CROSS JOIN LATERAL (
        SELECT count(*)::int AS clicks FROM partners.visits v
         WHERE v.partner_id = p.id AND v.kind = 'click' AND v.at >= starts AND v.at < ends
      ) v
      CROSS JOIN LATERAL (
        SELECT count(*) FILTER (WHERE r.partner_id = p.id)::int AS signups,
               count(*) FILTER (WHERE r.recruiter_id = p.id)::int AS indirect
          FROM partners.referrals r WHERE (r.partner_id = p.id OR r.recruiter_id = p.id)
           AND r.signed_up_at >= starts AND r.signed_up_at < ends
      ) r
      LEFT JOIN LATERAL (
        SELECT l.currency, coalesce(sum(l.commission) FILTER (WHERE review.state IS DISTINCT FROM 'rejected'),0)::bigint AS net,
               coalesce(sum(l.commission) FILTER (WHERE review.state = 'held'),0)::bigint AS held,
               coalesce(sum(l.commission) FILTER (WHERE l.payout_id IS NOT NULL),0)::bigint AS paid
          FROM partners.ledger l JOIN partners.referrals ref ON ref.customer_id = l.customer_id
          CROSS JOIN LATERAL (SELECT partners.review_state(l,ref.risk) AS state) review
         WHERE l.partner_id = p.id AND l.occurred_at >= starts AND l.occurred_at < ends
         GROUP BY l.currency
      ) totals ON true
     ORDER BY p.id, totals.currency;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_partners(timestamptz,timestamptz,uuid,uuid,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_partners(timestamptz,timestamptz,uuid,uuid,integer) TO mados_app;
