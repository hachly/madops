-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION engine.hold_enrollments(p_ids uuid[]) RETURNS SETOF uuid
  LANGUAGE sql
  SECURITY DEFINER
  SET search_path = engine, pg_catalog, pg_temp
  AS $$
  UPDATE engine.pending
     SET held_from = state, state = 3,
         vt = CASE WHEN state = 1 AND lease_until > now() THEN vt END,
         fence = CASE WHEN state = 1 AND lease_until > now() THEN fence ELSE fence + 1 END,
         lease_until = CASE WHEN state = 1 AND lease_until > now() THEN lease_until ELSE '-infinity' END,
         lease_owner = CASE WHEN state = 1 AND lease_until > now() THEN lease_owner END
   WHERE account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids())
     AND enrollment_id = ANY (p_ids) AND state <> 3
  RETURNING enrollment_id
$$;

CREATE OR REPLACE FUNCTION engine.resume_enrollments(p_ids uuid[]) RETURNS SETOF uuid
  LANGUAGE sql
  SECURITY DEFINER
  SET search_path = engine, pg_catalog, pg_temp
  AS $$
  UPDATE engine.pending
     SET state = CASE WHEN held_from = 2 THEN 2 WHEN held_from = 1 AND lease_until > '-infinity' THEN 1 ELSE 0 END,
         fence = CASE WHEN held_from = 1 AND lease_until > '-infinity' THEN fence ELSE fence + 1 END,
         held_from = NULL
   WHERE account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids())
     AND enrollment_id = ANY (p_ids) AND state = 3
  RETURNING enrollment_id
$$;

CREATE OR REPLACE FUNCTION engine.advance(
  p_sub uuid, p_account uuid, p_enrollment uuid, p_fence bigint, p_version uuid,
  p_kind smallint, p_outcome smallint, p_detail jsonb,
  p_next_step smallint, p_next_state smallint, p_delay_s double precision, p_vt double precision,
  p_claimed_at timestamptz, p_save jsonb
) RETURNS boolean
  LANGUAGE plpgsql
  SET search_path = engine, pg_catalog, pg_temp
  AS $$
DECLARE
  r engine.pending;
  v_held boolean;
BEGIN
  SELECT * INTO r FROM engine.pending
   WHERE sub_account_id = p_sub AND account_id = p_account AND enrollment_id = p_enrollment
     AND fence = p_fence AND (state = 1 OR (state = 3 AND held_from = 1 AND lease_until > '-infinity'))
   FOR UPDATE;
  IF NOT FOUND THEN
    RETURN false;
  END IF;
  IF p_version IS NOT NULL AND r.workflow_version_id <> p_version THEN
    RAISE EXCEPTION 'Enrollment % does not run this workflow version', p_enrollment USING ERRCODE = 'insufficient_privilege';
  END IF;
  v_held := r.state = 3;
  INSERT INTO engine.history (day, sub_account_id, account_id, enrollment_id, seq, workflow_version_id, step, kind, outcome,
    attempts, due_at, claimed_at, finished_at, detail)
  VALUES ((now() AT TIME ZONE 'UTC')::date, r.sub_account_id, r.account_id, r.enrollment_id, r.seq, r.workflow_version_id,
    r.step, p_kind, p_outcome, r.attempts, r.run_at, coalesce(p_claimed_at, now()), now(), p_detail);
  IF p_next_step IS NULL THEN
    DELETE FROM engine.pending WHERE sub_account_id = p_sub AND account_id = p_account AND enrollment_id = p_enrollment;
  ELSE
    UPDATE engine.pending
       SET step = p_next_step, seq = r.seq + 1,
           state = CASE WHEN v_held THEN 3 ELSE p_next_state END,
           held_from = CASE WHEN v_held THEN p_next_state END,
           run_at = CASE WHEN p_next_state = 0 THEN now() + make_interval(secs => coalesce(p_delay_s, 0)) ELSE now() END,
           vt = CASE WHEN p_next_state = 1 AND NOT v_held THEN p_vt END,
           fence = r.fence + 1, lease_until = '-infinity', lease_owner = NULL, attempts = 0,
           send_state = 0, send_started_at = NULL, last_error = NULL,
           outputs = CASE WHEN p_save IS NULL THEN r.outputs ELSE coalesce(r.outputs, '{}'::jsonb) || p_save END
     WHERE sub_account_id = p_sub AND account_id = p_account AND enrollment_id = p_enrollment;
  END IF;
  RETURN true;
END
$$;

CREATE OR REPLACE FUNCTION engine.defer(
  p_sub uuid, p_account uuid, p_enrollment uuid, p_fence bigint,
  p_delay_s double precision, p_unmark boolean, p_stop boolean, p_error jsonb
) RETURNS boolean
  LANGUAGE plpgsql
  SET search_path = engine, pg_catalog, pg_temp
  AS $$
BEGIN
  UPDATE engine.pending
     SET state = CASE WHEN state = 3 THEN 3 WHEN p_stop THEN 2 ELSE 0 END,
         held_from = CASE WHEN state = 3 THEN (CASE WHEN p_stop THEN 2 ELSE 0 END) END,
         run_at = now() + make_interval(secs => greatest(coalesce(p_delay_s, 0), 0)), vt = NULL,
         fence = fence + 1, lease_until = '-infinity', lease_owner = NULL,
         send_state = CASE WHEN p_unmark THEN 0 ELSE send_state END,
         send_started_at = CASE WHEN p_unmark THEN NULL ELSE send_started_at END,
         last_error = coalesce(p_error, last_error)
   WHERE sub_account_id = p_sub AND account_id = p_account AND enrollment_id = p_enrollment
     AND fence = p_fence AND (state = 1 OR (state = 3 AND held_from = 1 AND lease_until > '-infinity'));
  RETURN FOUND;
END
$$;

CREATE OR REPLACE FUNCTION engine.mark_sending(p_sub uuid, p_account uuid, p_enrollment uuid, p_fence bigint, p_version uuid)
  RETURNS boolean
  LANGUAGE plpgsql
  SET search_path = engine, pg_catalog, pg_temp
  AS $$
BEGIN
  UPDATE engine.pending SET send_state = 1, send_started_at = now(), send_quarantine_s = claim_quarantine_s
   WHERE sub_account_id = p_sub AND account_id = p_account AND enrollment_id = p_enrollment
     AND fence = p_fence AND (state = 1 OR (state = 3 AND held_from = 1 AND lease_until > '-infinity'))
     AND (p_version IS NULL OR workflow_version_id = p_version);
  RETURN FOUND;
END
$$;

CREATE OR REPLACE FUNCTION engine.move_enrollments_by_hand(p_ids uuid[], p_step text) RETURNS SETOF uuid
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
       AND NOT ((p.state = 1 OR (p.state = 3 AND p.held_from = 1)) AND p.lease_until > now())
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
