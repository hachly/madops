-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE workflows ADD COLUMN draft_by jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(draft_by) = 'array');
COMMENT ON COLUMN workflows.draft_by IS 'Who changed the draft in this editing session and when, the latest first.';

CREATE TABLE workflow_draft_points (
  account_id uuid NOT NULL,
  sub_account_id uuid,
  workflow_id uuid NOT NULL,
  id uuid NOT NULL,
  definition jsonb NOT NULL CHECK (jsonb_typeof(definition) = 'object'),
  edited_at timestamptz NOT NULL,
  edited_by_kind text NOT NULL,
  edited_by_id text NOT NULL,
  on_behalf_of uuid,
  kept_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (account_id, id),
  FOREIGN KEY (account_id, workflow_id) REFERENCES workflows (account_id, id) DEFERRABLE INITIALLY IMMEDIATE
);
COMMENT ON TABLE workflow_draft_points IS 'Drafts as they were before somebody else or a later editing session changed them. Never published, never run; kept 30 days.';
CREATE INDEX workflow_draft_points_by_workflow ON workflow_draft_points (account_id, workflow_id, kept_at DESC);
CREATE INDEX workflow_draft_points_by_age ON workflow_draft_points (account_id, sub_account_id, kept_at);

ALTER TABLE workflow_draft_points ENABLE ROW LEVEL SECURITY;
ALTER TABLE workflow_draft_points FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON workflow_draft_points TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_in_scope ON workflow_draft_points TO mados_app
  USING (account_id = tenancy.account_id() AND (
    sub_account_id = ANY (tenancy.sub_account_ids())
    OR (sub_account_id IS NULL AND tenancy.sub_account_id() IS NULL)))
  WITH CHECK (account_id = tenancy.account_id() AND (
    sub_account_id = ANY (tenancy.sub_account_ids())
    OR (sub_account_id IS NULL AND tenancy.sub_account_id() IS NULL)));
GRANT SELECT, INSERT ON workflow_draft_points TO mados_app;

CREATE FUNCTION public.workflow_draft_points_purge() RETURNS integer
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  n integer;
BEGIN
  IF tenancy.principal_kind() IS DISTINCT FROM 'system' OR tenancy.account_id() IS NULL OR tenancy.sub_account_id() IS NULL THEN
    RAISE EXCEPTION 'only the platform''s retention run removes saved drafts' USING ERRCODE = 'insufficient_privilege';
  END IF;
  DELETE FROM public.workflow_draft_points p
   WHERE (p.account_id, p.id) IN (
     SELECT x.account_id, x.id FROM public.workflow_draft_points x
      WHERE x.account_id = tenancy.account_id() AND (x.sub_account_id = tenancy.sub_account_id() OR x.sub_account_id IS NULL)
        AND x.kept_at <= now() - interval '30 days'
      FOR UPDATE SKIP LOCKED);
  GET DIAGNOSTICS n = ROW_COUNT;
  RETURN n;
END
$$;
REVOKE ALL ON FUNCTION public.workflow_draft_points_purge() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.workflow_draft_points_purge() TO mados_app;

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.workflow_draft_points', 'moves', 'The saved points of the Sub-account''s own workflows go with them.')
ON CONFLICT (relation) DO UPDATE SET rule = EXCLUDED.rule, why = EXCLUDED.why;
