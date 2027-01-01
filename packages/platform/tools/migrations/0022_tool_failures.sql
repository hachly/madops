-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE tool_failures (
  account_id uuid NOT NULL REFERENCES accounts (id),
  sub_account_id uuid,
  principal_kind text NOT NULL CHECK (principal_kind <> ''),
  tool text NOT NULL CHECK (tool <> ''),
  code text NOT NULL CHECK (code ~ '^[a-z][a-z_]*$'),
  day date NOT NULL DEFAULT current_date,
  count integer NOT NULL DEFAULT 1 CHECK (count > 0),
  last_at timestamptz NOT NULL DEFAULT now(),
  CONSTRAINT tool_failures_key UNIQUE NULLS NOT DISTINCT (account_id, sub_account_id, principal_kind, tool, code, day),
  FOREIGN KEY (sub_account_id, account_id) REFERENCES sub_accounts (id, account_id)
);
CREATE INDEX tool_failures_expiry ON tool_failures (day);

ALTER TABLE tool_failures ENABLE ROW LEVEL SECURITY;
ALTER TABLE tool_failures FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON tool_failures TO mados_migrator USING (true) WITH CHECK (true);
REVOKE ALL ON tool_failures FROM PUBLIC;
INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.tool_failures', 'moves', 'Counts of the Sub-account''s failed actions go with it.');
INSERT INTO secrets.plain_columns (relation, column_name, why, bearer) VALUES
  ('public.tool_failures', 'code', 'The error code a failed action answered with, a fixed word from the code.', false);

CREATE FUNCTION public.cloud_action_failures(ids uuid[], subs boolean, days integer)
  RETURNS TABLE (id uuid, "failedActions" jsonb)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    WITH targets AS (
      SELECT s.id, s.account_id FROM tenancy.cloud_subs(ids) s WHERE subs
      UNION ALL
      SELECT a.id, a.id FROM public.accounts a WHERE NOT subs AND a.id = ANY(ids[1:100]) AND a.kind <> 'install' AND a.purged_at IS NULL
    )
    SELECT t.id, coalesce(f.rows, '[]')
      FROM targets t LEFT JOIN LATERAL (
        SELECT jsonb_agg(jsonb_build_object('action', g.tool, 'by', g.principal_kind, 'reason', g.code, 'count', g.n, 'lastAt', tenancy.iso_ms(g.last)) ORDER BY g.last DESC) AS rows
          FROM (SELECT x.tool, x.principal_kind, x.code, sum(x.count)::int AS n, max(x.last_at) AS last FROM public.tool_failures x
                 WHERE x.account_id = t.account_id AND (NOT subs OR x.sub_account_id = t.id) AND x.last_at >= now() - make_interval(days => days)
                 GROUP BY 1, 2, 3 ORDER BY 5 DESC LIMIT 100) g
      ) f ON true;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_action_failures(uuid[],boolean,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_action_failures(uuid[],boolean,integer) TO mados_app;
