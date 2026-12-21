-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION wallet.account_balances(a uuid)
  RETURNS TABLE (main numeric, av numeric, res numeric, owed numeric, short numeric, paused boolean)
  LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp AS $$
    SELECT coalesce(sum(b.available) FILTER (WHERE b.kind = 'account'), 0),
           coalesce(sum(b.available) FILTER (WHERE b.kind = 'slice'), 0),
           coalesce(sum(b.reserved) FILTER (WHERE b.kind = 'slice'), 0),
           coalesce(sum(o.owed), 0),
           coalesce(sum(greatest(0, coalesce(o.owed, 0) - b.available)) FILTER (WHERE b.kind = 'slice'), 0),
           coalesce(bool_or(b.paused), false)
      FROM wallet.balance_row b
      LEFT JOIN LATERAL (SELECT sum(d.slice_amount) AS owed FROM wallet.deferred_charge d
                          WHERE b.kind = 'slice' AND d.account_id = b.account_id AND d.sub_account_id = b.sub_account_id AND d.applied_at IS NULL) o ON true
     WHERE b.account_id = a AND b.kind IN ('account', 'slice')
$$;

CREATE FUNCTION wallet.spent_since(a uuid, ids uuid[], since timestamptz) RETURNS numeric
  LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp AS $$
    SELECT coalesce(sum(CASE WHEN l.kind = 'credit' THEN -l.amount ELSE l.amount END), 0)
      FROM wallet.line l WHERE l.account_id = a AND l.kind IN ('settle','charge','credit') AND l.ledger = 'USD'
       AND l.sub_account_id = ANY(ids) AND l.applied_at >= since
$$;
REVOKE ALL ON FUNCTION wallet.account_balances(uuid), wallet.spent_since(uuid,uuid[],timestamptz) FROM PUBLIC, mados_app;

CREATE FUNCTION public.cloud_wallet(ids uuid[])
  RETURNS TABLE (id uuid, balance bigint, spent bigint)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT a.id, (b.main + b.av + b.res - b.owed)::bigint,
           wallet.spent_since(a.id, ARRAY(
             SELECT s.id FROM public.sub_accounts s WHERE s.account_id = a.id AND s.deleted_at IS NULL
             UNION
             SELECT w.sub_account_id FROM wallet.balance_row w WHERE w.account_id = a.id AND w.kind IN ('slice','sub_wallet')
           ), date_trunc('month', now(), 'UTC'))::bigint
      FROM public.accounts a CROSS JOIN LATERAL wallet.account_balances(a.id) b
     WHERE a.id = ANY(ids[1:100]) AND a.kind <> 'install' AND a.purged_at IS NULL;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_wallet(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_wallet(uuid[]) TO mados_app;
