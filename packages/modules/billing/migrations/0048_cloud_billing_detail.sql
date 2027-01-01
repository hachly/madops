-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.cloud_billing_detail(ids uuid[])
  RETURNS TABLE (id uuid, "cancelAt" timestamptz, "pastDueSince" timestamptz, "suspendsAt" timestamptz, "lastFailedPaymentAt" timestamptz, "failedPayments" jsonb, "billingChanges" jsonb)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT a.id, b.cancel_at, b.past_due_since, b.suspends_at, f.last, coalesce(f.rows, '[]'), coalesce(c.rows, '[]')
      FROM public.accounts a LEFT JOIN billing.accounts b ON b.account_id = a.id
      LEFT JOIN LATERAL (
        SELECT max(x.at) AS last, jsonb_agg(jsonb_build_object('at', tenancy.iso_ms(x.at), 'reason', x.reason) ORDER BY x.at DESC) AS rows
          FROM (SELECT (t.attempt->>'at')::timestamptz AS at,
                       CASE WHEN t.attempt->>'reason' LIKE 'There is no card on file%' THEN 'no-card'
                            WHEN t.attempt->>'reason' LIKE 'Your bank asks you to confirm%' THEN 'bank-check'
                            WHEN t.attempt->>'reason' ILIKE '%insufficient funds%' THEN 'insufficient-funds'
                            WHEN t.attempt->>'reason' ILIKE '%expired%' THEN 'card-expired'
                            ELSE 'declined' END AS reason
                  FROM billing.invoices i CROSS JOIN LATERAL jsonb_array_elements(i.attempts) t(attempt)
                 WHERE i.account_id = a.id AND t.attempt->>'outcome' = 'declined' ORDER BY 1 DESC LIMIT 20) x
      ) f ON true
      LEFT JOIN LATERAL (
        SELECT jsonb_agg(jsonb_build_object('at', tenancy.iso_ms(x.at), 'field', x.field, 'from', x.was, 'to', x.now) ORDER BY x.at DESC, x.field) AS rows
          FROM (SELECT e.at, k.field, l.before->>k.key AS was, l.after->>k.key AS now
                  FROM public.activity_log_lines l JOIN public.activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
                  CROSS JOIN (VALUES ('plan','planId'),('status','status'),('interval','interval'),('cancelAt','cancelAt')) k(field, key)
                 WHERE l.account_id = a.id AND l.sub_account_id IS NULL AND l.record_kind = 'billing-subscription'
                   AND l.before->>k.key IS DISTINCT FROM l.after->>k.key ORDER BY e.at DESC LIMIT 50) x
      ) c ON true
     WHERE a.id = ANY(ids[1:100]) AND a.kind <> 'install' AND a.purged_at IS NULL;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_billing_detail(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_billing_detail(uuid[]) TO mados_app;
