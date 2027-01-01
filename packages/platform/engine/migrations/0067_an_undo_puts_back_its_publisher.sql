-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION engine.put_back_version(p_workflow uuid, p_id uuid, p_version integer, p_type text) RETURNS integer
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = engine, pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_past engine.workflow_version;
BEGIN
  IF t.account_id IS NULL OR NOT permissions.caller_may_tool('workflows.publish') THEN
    RAISE EXCEPTION 'only a caller who may publish Workflows puts a version back' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT * INTO v_past FROM engine.workflow_version w
   WHERE w.account_id = t.account_id AND w.sub_account_id IS NOT DISTINCT FROM t.sub_account_id AND w.workflow_id = p_workflow AND w.version = p_version;
  IF NOT FOUND OR v_past.grant_revoked_at IS NOT NULL THEN
    RAISE EXCEPTION 'only a version whose publisher''s access stands is put back' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN engine.publish(t.sub_account_id, t.account_id, p_workflow, p_id, jsonb_set(v_past.definition, '{builder,type}', to_jsonb(p_type), false), v_past.trigger_event, v_past.publisher_role, v_past.publisher_user_id);
END
$$;
REVOKE ALL ON FUNCTION engine.put_back_version(uuid, uuid, integer, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION engine.put_back_version(uuid, uuid, integer, text) TO mados_app;
