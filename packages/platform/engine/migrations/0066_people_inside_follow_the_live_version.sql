-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION engine.renew_enrollments(p_workflow uuid, p_moves jsonb) RETURNS SETOF uuid
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = engine, pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_live uuid;
  v_steps jsonb;
BEGIN
  IF t.account_id IS NULL THEN
    RAISE EXCEPTION 'an Enrollment follows its workflow inside a tenant transaction' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF NOT (t.principal_kind = 'system' AND t.principal_id = 'triggers') AND NOT permissions.caller_may_tool('workflows.publish') THEN
    RAISE EXCEPTION 'only a caller who may publish Workflows takes the Enrollments inside along' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT v.id, v.definition -> 'steps' INTO v_live, v_steps FROM engine.workflow_version v
   WHERE v.account_id = t.account_id AND v.workflow_id = p_workflow AND v.retired_at IS NULL
     AND (v.sub_account_id IS NULL OR v.sub_account_id = ANY (t.sub_account_ids))
   ORDER BY v.version DESC LIMIT 1;
  RETURN QUERY
  WITH steps AS (
    SELECT s.step ->> 'id' AS id, (s.n - 1)::smallint AS idx FROM jsonb_array_elements(v_steps) WITH ORDINALITY AS s(step, n)
  ), taken AS (
    SELECT p.sub_account_id, p.account_id, p.enrollment_id, steps.idx, CASE WHEN p.state <> 2 AND p.run_at < 'infinity' THEN now() + m.after * interval '1 millisecond' END AS due
      FROM jsonb_to_recordset(p_moves) AS m(id uuid, seq integer, step text, after bigint)
      JOIN engine.pending p ON p.enrollment_id = m.id AND p.seq = m.seq
      JOIN engine.workflow_version w ON w.account_id = p.account_id AND w.id = p.workflow_version_id AND w.workflow_id = p_workflow
      JOIN steps ON steps.id = m.step
     WHERE p.account_id = t.account_id AND p.sub_account_id = ANY (t.sub_account_ids) AND p.workflow_version_id <> v_live AND p.send_state = 0
       AND NOT ((p.state = 1 OR (p.state = 3 AND p.held_from = 1)) AND p.lease_until > now())
       FOR UPDATE OF p SKIP LOCKED
  ), moved AS (
    UPDATE engine.pending p
       SET workflow_version_id = v_live, step = taken.idx, fence = p.fence + 1, lease_until = '-infinity', lease_owner = NULL,
           state = CASE WHEN taken.due IS NULL OR p.state = 3 THEN p.state ELSE 0 END,
           held_from = CASE WHEN taken.due IS NULL OR p.state <> 3 THEN p.held_from ELSE 0 END,
           run_at = coalesce(taken.due, p.run_at)
      FROM taken
     WHERE p.sub_account_id = taken.sub_account_id AND p.account_id = taken.account_id AND p.enrollment_id = taken.enrollment_id
    RETURNING p.sub_account_id, p.account_id, p.enrollment_id
  ), told AS (
    UPDATE engine.enrollment e SET workflow_version_id = v_live FROM moved m
     WHERE e.sub_account_id = m.sub_account_id AND e.account_id = m.account_id AND e.id = m.enrollment_id
  )
  SELECT m.enrollment_id FROM moved m;
END
$$;
REVOKE ALL ON FUNCTION engine.renew_enrollments(uuid, jsonb) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION engine.renew_enrollments(uuid, jsonb) TO mados_app;
