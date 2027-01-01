-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION engine.restored_work_resume(p_ids uuid[]) RETURNS integer
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  w engine.restored_work%ROWTYPE;
  v_n integer := 0;
BEGIN
  IF t.account_id IS NULL OR NOT permissions.caller_may_tool('restored-work.resume') THEN
    RAISE EXCEPTION 'restored work is resumed by someone who may resume it' USING ERRCODE = 'insufficient_privilege';
  END IF;
  FOR w IN
    SELECT * FROM engine.restored_work r
     WHERE r.account_id = t.account_id AND r.sub_account_id = ANY (t.sub_account_ids) AND (p_ids IS NULL OR r.id = ANY (p_ids))
     FOR UPDATE
  LOOP
    CASE w.kind
      WHEN 'send' THEN
        PERFORM engine.restored_insert('engine.dispatch', w.row
          || jsonb_build_object('state', 0, 'run_at', now(), 'fence', 0, 'lease_until', '-infinity', 'lease_owner', NULL, 'attempts', 0,
                                'send_state', 0, 'send_started_at', NULL, 'claim_quarantine_s', NULL, 'send_quarantine_s', NULL,
                                'last_error', NULL, 'outcome', NULL, 'reservation_id', NULL));
      WHEN 'step' THEN
        PERFORM engine.restored_insert('engine.pending', w.row
          || jsonb_build_object('state', 0, 'run_at', now(), 'vt', NULL, 'fence', 0, 'lease_until', '-infinity', 'lease_owner', NULL,
                                'attempts', 0, 'send_state', 0, 'send_started_at', NULL, 'last_error', NULL));
      WHEN 'due' THEN
        IF w.row ? 'event' THEN
          IF NOT EXISTS (SELECT 1 FROM public.outbox_events o WHERE o.event_id = (w.row->>'event')::uuid) THEN
            RAISE EXCEPTION '"%" can''t be resumed any more, because events are kept for 7 days only. Drop it', w.what USING ERRCODE = 'invalid_parameter_value';
          END IF;
          INSERT INTO engine.event_retry (event_id, tries, first_failed_at, run_at, told) VALUES ((w.row->>'event')::uuid, 0, now(), now(), (w.row->>'told')::boolean) ON CONFLICT DO NOTHING;
        ELSIF w.row ? 'held' THEN
          PERFORM engine.restored_insert('engine.held_event', (w.row->'held') || jsonb_build_object('run_at', now(), 'tries', 0, 'first_failed_at', NULL));
        ELSE
          PERFORM engine.restored_insert('engine.scheduled_event', w.row
            || jsonb_build_object('run_at', greatest(now(), (w.row->>'run_at')::timestamptz), 'event_id', NULL, 'attempts', 0));
        END IF;
      WHEN 'job' THEN
        PERFORM engine.restored_insert('engine.jobs', (w.row->'job') || jsonb_build_object('status', 'running', 'claimed_until', NULL, 'updated_at', now()));
        PERFORM engine.restored_insert('engine.job_items', i) FROM jsonb_array_elements(w.row->'items') i;
    END CASE;
    DELETE FROM engine.restored_work r WHERE r.sub_account_id = w.sub_account_id AND r.account_id = w.account_id AND r.id = w.id;
    v_n := v_n + 1;
  END LOOP;
  RETURN v_n;
END
$$;
