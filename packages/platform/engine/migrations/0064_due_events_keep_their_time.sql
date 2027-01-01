-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE engine.scheduled_event ADD COLUMN due_at timestamptz;

CREATE OR REPLACE FUNCTION engine.schedule_event(p_key text, p_type text, p_record_kind text, p_record uuid, p_data jsonb, p_at timestamptz, p_tool text)
  RETURNS void
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = engine, pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_reserved text;
BEGIN
  IF t.account_id IS NULL OR (t.sub_account_id IS NULL AND p_tool IS NULL) THEN
    RAISE EXCEPTION 'a due event for workflows belongs to a Sub-account' USING ERRCODE = 'insufficient_privilege';
  END IF;
  v_reserved := public.outbox_reserved_refusal(t.principal_kind, ARRAY[p_type]);
  IF v_reserved IS NOT NULL THEN
    RAISE EXCEPTION 'a % event is scheduled only by the principal that owns it, not by this transaction', v_reserved USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF EXISTS (SELECT 1 FROM engine.platform_tools pt WHERE pt.tool = p_tool OR pt.key = p_key) THEN
    RETURN;
  END IF;
  IF p_tool IS NOT NULL AND t.principal_kind IS DISTINCT FROM 'system' THEN
    IF NOT EXISTS (SELECT 1 FROM engine.due_tools d WHERE d.tool = p_tool) THEN
      RAISE EXCEPTION 'only the platform hands a due event to %', p_tool USING ERRCODE = 'insufficient_privilege';
    END IF;
    IF NOT engine.caller_plans(p_tool) THEN
      RAISE EXCEPTION 'only a caller who may plan it hands a due event to %', p_tool USING ERRCODE = 'insufficient_privilege';
    END IF;
  END IF;
  INSERT INTO engine.scheduled_event AS s (sub_account_id, account_id, key, type, record_kind, record_id, data, run_at, tool)
  VALUES (t.sub_account_id, t.account_id, p_key, p_type, p_record_kind, p_record, coalesce(p_data, '{}'), p_at, p_tool)
  ON CONFLICT (sub_account_id, account_id, key) DO UPDATE
    SET type = excluded.type, record_kind = excluded.record_kind, record_id = excluded.record_id, data = excluded.data,
        run_at = excluded.run_at, tool = excluded.tool, event_id = NULL, due_at = NULL, attempts = 0
    WHERE s.tool IS NOT DISTINCT FROM excluded.tool AND s.type IS NOT DISTINCT FROM excluded.type;
  IF NOT FOUND THEN
    RAISE EXCEPTION 'the due event % is kept for another tool or type, which scheduling it again never changes', p_key USING ERRCODE = 'insufficient_privilege';
  END IF;
END
$$;
