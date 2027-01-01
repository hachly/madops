-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.platform_own_provider_report(p_id uuid, p_status text, p_problem text)
  RETURNS SETOF public.platform_objects
  LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF tenancy.principal_kind() IS DISTINCT FROM 'system' THEN
    RAISE EXCEPTION 'only a scheduled provider check reports health here' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN QUERY UPDATE public.platform_objects o
     SET data = o.data || jsonb_build_object('status', p_status, 'problem', p_problem, 'checkedAt', to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')),
         version = o.version + 1, updated_at = now()
   WHERE o.account_id = tenancy.account_id() AND o.sub_account_id IS NOT DISTINCT FROM tenancy.sub_account_id()
     AND o.id = p_id AND o.kind = 'own-provider' AND o.deleted_at IS NULL
     AND o.data->>'status' IN ('healthy', 'failing') AND o.data->>'secretId' IS NOT NULL
     AND ((p_status = 'healthy' AND p_problem IS DISTINCT FROM '') OR (p_status = 'failing' AND length(p_problem) > 0))
  RETURNING o.*;
END
$$;
