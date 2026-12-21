-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE sites_work (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  project_id uuid NOT NULL,
  page_id uuid NOT NULL,
  owner_id uuid NOT NULL,
  id uuid NOT NULL,
  state jsonb NOT NULL CHECK (jsonb_typeof(state) = 'object'),
  version bigint NOT NULL DEFAULT 1,
  created_at timestamptz NOT NULL,
  PRIMARY KEY (sub_account_id, account_id, id)
);
CREATE INDEX sites_work_current ON sites_work (sub_account_id,account_id,project_id,page_id,owner_id,created_at DESC);
CREATE TABLE sites_work_events (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  work_id uuid NOT NULL,
  seq bigint NOT NULL,
  event jsonb NOT NULL,
  checkpoint jsonb,
  PRIMARY KEY (sub_account_id, account_id, work_id, seq)
);

ALTER TABLE sites_work ENABLE ROW LEVEL SECURITY;
ALTER TABLE sites_work FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON sites_work TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_in_scope ON sites_work TO mados_app
  USING (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()))
  WITH CHECK (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()));
GRANT SELECT, INSERT, UPDATE ON sites_work TO mados_app;
ALTER TABLE sites_work_events ENABLE ROW LEVEL SECURITY;
ALTER TABLE sites_work_events FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON sites_work_events TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_in_scope ON sites_work_events TO mados_app
  USING (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()))
  WITH CHECK (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()));
GRANT SELECT, INSERT ON sites_work_events TO mados_app;
INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.sites_work', 'moves', 'A private draft goes with its Site.'),
  ('public.sites_work_events', 'moves', 'Site edit history goes with the draft.');
INSERT INTO engine.due_tools (tool, why, planned_by, planned_by_kinds) VALUES
  ('sites.work.step', 'Continue a private Site edit from the last recorded tool result.',
   '{sites.work.open,sites.work.step,sites.work.control}', '{}');
