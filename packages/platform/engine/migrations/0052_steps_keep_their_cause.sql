-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

-- contract: none the column is new and nullable; the seven-argument enrol_event dropped here is still called by the release before, and that call resolves to the new one through its defaulted eighth argument; advance keeps its arguments

ALTER TABLE engine.pending ADD COLUMN caused_at timestamptz;

DROP FUNCTION engine.enrol_event(uuid, uuid, uuid, uuid, date, text, jsonb);

CREATE FUNCTION engine.enrol_event(
  p_workflow uuid, p_record uuid, p_enrollment uuid, p_event uuid, p_day date, p_start text, p_outputs jsonb,
  p_caused_at timestamptz DEFAULT NULL
) RETURNS TABLE (enrollment_id uuid, workflow_version_id uuid, version integer)
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = engine, pg_catalog, pg_temp
  AS $$
DECLARE
  v_sub uuid := tenancy.sub_account_id();
  v_account uuid := tenancy.account_id();
  v engine.workflow_version;
  v_by jsonb;
  v_step smallint;
  v_recent integer;
BEGIN
  IF v_account IS NULL OR v_sub IS NULL THEN
    RAISE EXCEPTION 'an Enrollment runs in a Sub-account' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT * INTO v FROM engine.workflow_version w
   WHERE w.account_id = v_account AND w.workflow_id = p_workflow AND w.retired_at IS NULL
     AND (w.sub_account_id = v_sub OR w.sub_account_id IS NULL);
  IF NOT FOUND THEN
    RETURN;
  END IF;
  IF p_event IS NOT NULL AND p_record IS NOT NULL THEN
    SELECT count(*) INTO v_recent FROM (
      SELECT 1 FROM engine.enrollment e
       WHERE e.sub_account_id = v_sub AND e.account_id = v_account AND e.record_id = p_record AND e.workflow_id = p_workflow
         AND e.started_at > now() - interval '10 minutes'
         AND e.day >= ((now() - interval '10 minutes') AT TIME ZONE 'UTC')::date
       LIMIT 50) recent;
    IF v_recent >= 50 THEN
      RAISE WARNING 'enrol_ceiling: workflow % enrolled a Record 50 times in 10 minutes in Sub-account %; the next enrols nothing', p_workflow, v_sub;
      RETURN;
    END IF;
  END IF;
  IF p_event IS NOT NULL THEN
    INSERT INTO engine.enrollment_key (day, sub_account_id, account_id, event_id, workflow_id, enrollment_id)
    VALUES (p_day, v_sub, v_account, p_event, p_workflow, p_enrollment)
    ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN
      RETURN;
    END IF;
  END IF;
  v_step := coalesce((SELECT (s.n - 1)::smallint FROM jsonb_array_elements(v.definition -> 'steps') WITH ORDINALITY AS s(step, n)
                       WHERE p_start IS NOT NULL AND s.step ->> 'id' = p_start), engine.start_step(v.definition));
  v_by := jsonb_strip_nulls(jsonb_build_object('kind', tenancy.principal_kind(), 'id', tenancy.principal_id(),
    'onBehalfOf', nullif(tenancy.on_behalf_of(), '')));
  INSERT INTO engine.pending (sub_account_id, account_id, enrollment_id, workflow_version_id, event_id, record_id, step, state, run_at, outputs, caused_at)
  VALUES (v_sub, v_account, p_enrollment, v.id, p_event, p_record, v_step, 0, now(), p_outputs, p_caused_at);
  INSERT INTO engine.enrollment (day, sub_account_id, account_id, id, workflow_id, workflow_version_id, record_id, event_id, started_by)
  VALUES ((now() AT TIME ZONE 'UTC')::date, v_sub, v_account, p_enrollment, p_workflow, v.id, p_record, p_event,
          CASE WHEN p_event IS NULL THEN v_by ELSE v_by || jsonb_build_object('eventId', p_event) END);
  RETURN QUERY SELECT p_enrollment, v.id, v.version;
END
$$;
REVOKE ALL ON FUNCTION engine.enrol_event(uuid, uuid, uuid, uuid, date, text, jsonb, timestamptz) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION engine.enrol_event(uuid, uuid, uuid, uuid, date, text, jsonb, timestamptz) TO mados_app;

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
           caused_at = CASE WHEN p_next_state = 0 THEN NULL ELSE r.caused_at END,
           vt = CASE WHEN p_next_state = 1 AND NOT v_held THEN p_vt END,
           fence = r.fence + 1, lease_until = '-infinity', lease_owner = NULL, attempts = 0,
           send_state = 0, send_started_at = NULL, last_error = NULL,
           outputs = CASE WHEN p_save IS NULL THEN r.outputs ELSE coalesce(r.outputs, '{}'::jsonb) || p_save END
     WHERE sub_account_id = p_sub AND account_id = p_account AND enrollment_id = p_enrollment;
  END IF;
  RETURN true;
END
$$;
