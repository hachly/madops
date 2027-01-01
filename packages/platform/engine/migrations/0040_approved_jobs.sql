-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE engine.jobs ADD COLUMN approval_id uuid;

CREATE FUNCTION engine.job_approved(p_job uuid, p_approval uuid) RETURNS boolean
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_started_by text;
BEGIN
  IF t.account_id IS NULL OR t.sub_account_id IS NOT NULL OR t.principal_kind IS NULL OR p_job IS NULL OR p_approval IS NULL THEN
    RAISE EXCEPTION 'a job''s approval is kept at Account scope, for a job and an approval' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT j.started_by INTO v_started_by FROM engine.jobs j
   WHERE j.account_id = t.account_id AND j.id = p_job AND j.approval_id IS NULL
     AND j.principal_kind = t.principal_kind AND j.principal_id = t.principal_id AND j.on_behalf_of IS NOT DISTINCT FROM t.on_behalf_of
   FOR UPDATE;
  IF NOT FOUND OR NOT permissions.caller_may_tool(v_started_by) THEN
    RETURN false;
  END IF;
  IF NOT EXISTS (
    SELECT 1 FROM public.approvals a
     WHERE a.account_id = t.account_id AND a.id = p_approval AND a.status = 'used' AND a.sub_account_id IS NULL
       AND a.principal_kind = t.principal_kind AND a.principal_id = t.principal_id AND a.on_behalf_of::text IS NOT DISTINCT FROM t.on_behalf_of
       AND a.tool = v_started_by
  ) THEN
    RETURN false;
  END IF;
  UPDATE engine.jobs j SET approval_id = p_approval WHERE j.account_id = t.account_id AND j.id = p_job;
  RETURN true;
END
$$;
REVOKE ALL ON FUNCTION engine.job_approved(uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION engine.job_approved(uuid, uuid) TO mados_app;
