-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.consent_text_opt_outs(p_sub_account_ids uuid[], p_days integer)
  RETURNS TABLE (sub_account_id uuid, opt_outs integer)
  LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
  AS $$
  DECLARE
    t tenancy.tenant := tenancy.current();
    v_ids uuid[];
    v_since timestamptz := pg_catalog.now() - pg_catalog.make_interval(days => LEAST(GREATEST(COALESCE(p_days, 30), 1), 90));
  BEGIN
    IF t.account_id IS NULL OR t.sub_account_id IS NOT NULL
       OR NOT (t.principal_kind = 'system' OR permissions.caller_may_tool('phone.overview.get') OR permissions.caller_may_tool('phone.clients.list') OR permissions.caller_may_tool('phone.clients.export')) THEN
      RETURN;
    END IF;
    v_ids := ARRAY(SELECT x FROM pg_catalog.unnest(p_sub_account_ids) x
                    WHERE tenancy.sub_account_live(t.account_id, x)
                      AND (t.principal_kind = 'system' OR x = ANY (tenancy.sub_account_ids())));
    RETURN QUERY
      SELECT e.recorded_in, (pg_catalog.count(DISTINCT e.destination_hash))::integer
        FROM public.consent_entries e
       WHERE e.account_id = t.account_id AND e.recorded_in = ANY (v_ids)
         AND e.kind IN ('withdrawal', 'carrier-block') AND e.channel = 'sms' AND e.at >= v_since AND e.source <> 'box-left-empty'
         AND (e.source <> 'import' OR COALESCE((SELECT u.standing FROM public.consent_import_undos u
                                                 WHERE u.account_id = e.account_id AND u.entry_id = e.id ORDER BY u.recorded_at DESC LIMIT 1), true))
       GROUP BY e.recorded_in;
  END
  $$;
