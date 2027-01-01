-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION engine.move_enrollments_by_hand(p_ids uuid[], p_step text) RETURNS SETOF uuid
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = engine, pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
BEGIN
  IF t.account_id IS NULL THEN
    RAISE EXCEPTION 'an Enrollment is moved inside a tenant transaction' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF NOT permissions.caller_may_tool('workflows.enrollments.move') THEN
    RAISE EXCEPTION 'only a caller who may move an Enrollment moves one by hand' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN QUERY
  WITH moving AS (
    SELECT p.sub_account_id, p.account_id, p.enrollment_id, p.seq, p.workflow_version_id, p.step, p.attempts, p.run_at, s.idx,
           coalesce(v.definition -> 'steps' -> p.step::integer ->> 'kind', 'tool') AS left_kind
      FROM engine.pending p
      JOIN engine.workflow_version v ON v.account_id = p.account_id AND v.id = p.workflow_version_id
      CROSS JOIN LATERAL (
        SELECT (e.ord - 1)::smallint AS idx
          FROM jsonb_array_elements(v.definition -> 'steps') WITH ORDINALITY AS e(s, ord)
         WHERE e.s ->> 'id' = p_step AND e.s ->> 'kind' = 'tool' AND (e.s -> 'input' ->> 'check') IS DISTINCT FROM 'true'
         LIMIT 1
      ) s
     WHERE p.account_id = t.account_id AND p.sub_account_id = ANY (t.sub_account_ids)
       AND p.enrollment_id = ANY (p_ids) AND p.send_state = 0
       AND NOT (p.state = 1 AND p.lease_until > now())
       FOR UPDATE OF p
  ), closed AS (
    INSERT INTO engine.history (day, sub_account_id, account_id, enrollment_id, seq, workflow_version_id, step, kind, outcome,
      attempts, due_at, claimed_at, finished_at, detail)
    SELECT (now() AT TIME ZONE 'UTC')::date, m.sub_account_id, m.account_id, m.enrollment_id, m.seq, m.workflow_version_id, m.step,
           CASE WHEN m.left_kind = 'wait' THEN 3 ELSE 1 END, 7, m.attempts, CASE WHEN m.run_at = 'infinity' THEN now() ELSE m.run_at END, now(), now(),
           jsonb_build_object('reason', 'moved by hand to ' || p_step, 'by', jsonb_build_object('kind', t.principal_kind, 'id', t.principal_id))
      FROM moving m
    RETURNING enrollment_id
  )
  UPDATE engine.pending p
     SET step = m.idx, seq = p.seq + 1,
         state = CASE WHEN p.state = 3 THEN 3 ELSE 0 END,
         held_from = CASE WHEN p.state = 3 THEN 0 ELSE NULL END,
         run_at = now(), attempts = 0, last_error = NULL, fence = p.fence + 1,
         lease_until = '-infinity', lease_owner = NULL
    FROM moving m
   WHERE p.sub_account_id = m.sub_account_id AND p.account_id = m.account_id AND p.enrollment_id = m.enrollment_id
     AND EXISTS (SELECT 1 FROM closed c WHERE c.enrollment_id = m.enrollment_id)
  RETURNING p.enrollment_id;
END
$$;

REVOKE ALL ON FUNCTION engine.move_enrollments_by_hand(uuid[], text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION engine.move_enrollments_by_hand(uuid[], text) TO mados_app;
