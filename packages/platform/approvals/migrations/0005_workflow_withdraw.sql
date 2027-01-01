-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.approvals_withdraw(p_id uuid, p_reason text) RETURNS boolean
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_xact xid8 := pg_current_xact_id_if_assigned();
  v_system boolean := t.principal_kind IS NOT DISTINCT FROM 'system';
  v_routines boolean;
  v_workflows boolean;
  v_done boolean;
BEGIN
  IF t.account_id IS NULL OR p_id IS NULL OR coalesce(p_reason, '') = '' THEN
    RAISE EXCEPTION 'a request is withdrawn inside a tenant transaction, by its id, saying why' USING ERRCODE = 'insufficient_privilege';
  END IF;
  v_routines := v_system OR (v_xact IS NOT NULL AND EXISTS (
    SELECT 1 FROM tenancy.call_claims c
     WHERE c.backend = pg_backend_pid() AND c.xact = v_xact AND c.place = tenancy.claim_place(t)
       AND c.tool IN ('routines.run', 'routines.due', 'routines.account.due')
       AND permissions.caller_may_tool(c.tool)));
  v_workflows := v_system OR permissions.caller_runs_tool_of('workflows');
  IF NOT v_routines AND NOT v_workflows THEN
    RAISE EXCEPTION 'a request is withdrawn only by the work that asked it' USING ERRCODE = 'insufficient_privilege';
  END IF;
  PERFORM set_config('mados.approvals_withdraw', 'on', true);
  UPDATE approvals a SET status = 'withdrawn', decided_at = now(), decision_reason = left(p_reason, 1000), version = a.version + 1
   WHERE a.account_id = t.account_id AND a.id = p_id AND a.status = 'waiting'
     AND (a.sub_account_id IS NOT DISTINCT FROM t.sub_account_id OR (t.sub_account_id IS NULL AND a.sub_account_id = ANY (t.sub_account_ids)))
     AND ((v_routines AND a.principal_kind = 'routine') OR (v_workflows AND a.principal_kind IN ('workflow', 'workflow-ai-step')));
  v_done := FOUND;
  PERFORM set_config('mados.approvals_withdraw', 'off', true);
  RETURN v_done;
END $$;
REVOKE ALL ON FUNCTION public.approvals_withdraw(uuid, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.approvals_withdraw(uuid, text) TO mados_app;
