-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION engine.move_enrollment_records(p_ids uuid[], p_record_id uuid) RETURNS SETOF uuid
  LANGUAGE sql
  SECURITY DEFINER
  SET search_path = engine, pg_catalog, pg_temp
  AS $$
  UPDATE engine.pending
     SET record_id = p_record_id
   WHERE account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids())
     AND enrollment_id = ANY (p_ids) AND record_id IS DISTINCT FROM p_record_id
  RETURNING enrollment_id
$$;

REVOKE ALL ON FUNCTION engine.move_enrollment_records(uuid[], uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION engine.move_enrollment_records(uuid[], uuid) TO mados_app;
