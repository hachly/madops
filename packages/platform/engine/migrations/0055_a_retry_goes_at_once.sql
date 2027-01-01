-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION engine.retry_enrollments(p_ids uuid[]) RETURNS SETOF uuid
  LANGUAGE sql
  SECURITY DEFINER
  SET search_path = engine, pg_catalog, pg_temp
  AS $$
  UPDATE engine.pending
     SET state = 0, run_at = now(), attempts = 0, last_error = NULL, fence = fence + 1
   WHERE account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids())
     AND enrollment_id = ANY (p_ids) AND (state = 2 OR (state = 0 AND run_at > now()))
  RETURNING enrollment_id
$$;
