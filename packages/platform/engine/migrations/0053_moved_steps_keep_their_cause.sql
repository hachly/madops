-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

-- contract: none the two-argument move_enrollments dropped here is still called by the release before, and that call resolves to the new one through its defaulted third argument

DROP FUNCTION engine.move_enrollments(uuid[], text);

CREATE FUNCTION engine.move_enrollments(p_ids uuid[], p_step text, p_caused_at timestamptz DEFAULT NULL) RETURNS SETOF uuid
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
  IF t.principal_kind IS DISTINCT FROM 'system' THEN
    IF NOT permissions.caller_may_tool('workflows.approvals.decide') THEN
      RAISE EXCEPTION 'only a caller who may decide an approval step, or the platform''s own job, moves an Enrollment' USING ERRCODE = 'insufficient_privilege';
    END IF;
    IF EXISTS (
      SELECT 1 FROM engine.pending p
        JOIN engine.workflow_version v ON v.account_id = p.account_id AND v.id = p.workflow_version_id
        CROSS JOIN LATERAL (SELECT v.definition -> 'steps' -> p.step AS s) here
       WHERE p.account_id = t.account_id AND p.sub_account_id = ANY (t.sub_account_ids)
         AND p.enrollment_id = ANY (p_ids) AND p.send_state = 0
         AND NOT EXISTS (
           SELECT 1 FROM jsonb_array_elements(v.definition -> 'steps') w
            WHERE w ->> 'kind' = 'wait' AND w ? 'until' AND w ->> 'next' = p_step
              AND (here.s ->> 'id' IN (p_step, w ->> 'id') OR here.s ->> 'next' = w ->> 'id'
                   OR EXISTS (SELECT 1 FROM jsonb_array_elements(CASE WHEN jsonb_typeof(here.s -> 'branches') = 'array' THEN here.s -> 'branches' ELSE '[]'::jsonb END) b
                               WHERE b ->> 'next' = w ->> 'id')))
    ) THEN
      RAISE EXCEPTION 'only the platform''s own job moves an Enrollment past a step; a person''s act has it look again now' USING ERRCODE = 'insufficient_privilege';
    END IF;
  END IF;
  RETURN QUERY
  UPDATE engine.pending p
     SET step = s.idx,
         state = CASE WHEN p.state = 3 THEN 3 ELSE 0 END,
         held_from = CASE WHEN p.state = 3 THEN 0 ELSE NULL END,
         run_at = now(), caused_at = p_caused_at, attempts = 0, last_error = NULL, fence = p.fence + 1,
         lease_until = '-infinity', lease_owner = NULL
    FROM engine.workflow_version v
    CROSS JOIN LATERAL (
      SELECT (e.ord - 1)::smallint AS idx
        FROM jsonb_array_elements(v.definition -> 'steps') WITH ORDINALITY AS e(s, ord)
       WHERE e.s ->> 'id' = p_step
       LIMIT 1
    ) s
   WHERE p.account_id = t.account_id AND p.sub_account_id = ANY (t.sub_account_ids)
     AND p.enrollment_id = ANY (p_ids) AND p.send_state = 0
     AND v.account_id = p.account_id AND v.id = p.workflow_version_id
  RETURNING p.enrollment_id;
END
$$;
REVOKE ALL ON FUNCTION engine.move_enrollments(uuid[], text, timestamptz) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION engine.move_enrollments(uuid[], text, timestamptz) TO mados_app;
