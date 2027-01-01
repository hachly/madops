-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION identity.host_brand(p_host text)
  RETURNS TABLE (account_id uuid, brand_id uuid, kind text, sub_account_id uuid)
  LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET enable_seqscan = off AS $$
#variable_conflict use_column
BEGIN
  RETURN QUERY
    SELECT h.account_id, h.brand_id, h.kind, h.sub_account_id FROM identity.hosts h
     WHERE h.host = p_host AND h.removed_at IS NULL
       AND (h.sub_account_id IS NOT NULL OR (
         NOT EXISTS (
           SELECT 1 FROM public.brand_settings s
            WHERE s.account_id = h.account_id AND s.brand_id = h.brand_id AND s.deleted_at IS NOT NULL
              AND (s.neutral_host = h.host OR EXISTS (
                SELECT 1 FROM public.brand_hosts managed
                 WHERE managed.account_id = h.account_id AND managed.brand_id = h.brand_id AND managed.host = h.host
              ))
         ) AND NOT EXISTS (
           SELECT 1 FROM public.brand_domains d
             JOIN public.brand_plan_access p ON p.account_id = d.account_id AND p.brand_id = d.brand_id
            WHERE d.account_id = h.account_id AND d.brand_id = h.brand_id AND d.host = h.host
              AND NOT p.own_domains AND d.status = 'verified'
         )
       ));
END
$$;
