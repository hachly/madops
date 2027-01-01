-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE platform_grant_spends
  ADD COLUMN approved_ceiling_micros bigint,
  ADD COLUMN wallet_open_micros bigint,
  ADD COLUMN wallet_scope_id uuid,
  ADD COLUMN wallet_final_micros bigint,
  ADD CONSTRAINT grant_approved_ceiling CHECK (approved_ceiling_micros IS NULL OR
    (kind = 'raise' AND for_approval IS NOT NULL AND approved_ceiling_micros >= amount_micros)),
  ADD CONSTRAINT grant_approved_wallet CHECK (
    (wallet_open_micros IS NULL AND wallet_scope_id IS NULL AND wallet_final_micros IS NULL)
    OR (wallet_open_micros IS NOT NULL AND wallet_open_micros >= 0 AND wallet_scope_id IS NOT NULL
        AND (wallet_final_micros IS NULL OR wallet_final_micros >= 0) AND kind = 'spend'
        AND for_approval IS NOT NULL AND key LIKE 'reservation:%'));

CREATE OR REPLACE FUNCTION public.platform_grant_spend_raise(p_grant text, p_approval uuid) RETURNS void
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_kind text;
  v_principal text;
  v_amount bigint;
  v_currency text;
  v_tool text;
BEGIN
  IF t.account_id IS NULL OR t.principal_kind IS NULL OR p_grant IS NULL OR btrim(p_grant) = '' OR p_approval IS NULL THEN
    RAISE EXCEPTION 'a Grant''s cap is raised inside a tenant transaction, for a Grant and an approval' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT a.principal_kind, a.principal_id, a.amount_micros, a.currency, a.tool INTO v_kind, v_principal, v_amount, v_currency, v_tool
    FROM public.approvals a WHERE a.account_id = t.account_id AND a.id = p_approval AND a.status = 'used';
  IF NOT FOUND OR v_amount IS NULL OR v_amount = 0 THEN
    RETURN;
  END IF;
  IF v_kind IS DISTINCT FROM t.principal_kind OR v_principal IS DISTINCT FROM t.principal_id THEN
    RAISE EXCEPTION 'only the principal that used an approval raises a cap with it' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF t.principal_kind IN ('connected-assistant', 'in-app-assistant', 'routine', 'workflow-ai-step') AND p_grant IS DISTINCT FROM t.principal_id THEN
    RAISE EXCEPTION 'an agent raises only its own Grant''s cap' USING ERRCODE = 'insufficient_privilege';
  END IF;
  INSERT INTO public.platform_grant_spends AS s (account_id, grant_id, key, kind, amount_micros, currency, tool, for_approval, approved_ceiling_micros)
  VALUES (t.account_id, p_grant, 'approval:' || p_approval::text, 'raise', v_amount, v_currency, v_tool, p_approval, v_amount)
  ON CONFLICT DO NOTHING;
END
$$;
REVOKE ALL ON FUNCTION public.platform_grant_spend_raise(text, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.platform_grant_spend_raise(text, uuid) TO mados_app;
