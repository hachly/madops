-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE sites_page_comments (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  id uuid NOT NULL,
  project_id uuid NOT NULL,
  page_id uuid NOT NULL,
  thread jsonb NOT NULL CHECK (jsonb_typeof(thread) = 'object'),
  version bigint NOT NULL DEFAULT 1 CHECK (version > 0),
  created_at timestamptz NOT NULL,
  PRIMARY KEY (sub_account_id, account_id, id)
);
CREATE INDEX sites_page_comments_by_page ON sites_page_comments (sub_account_id, account_id, project_id, page_id, created_at);
ALTER TABLE sites_page_comments ENABLE ROW LEVEL SECURITY;
ALTER TABLE sites_page_comments FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON sites_page_comments TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_in_scope ON sites_page_comments TO mados_app
  USING (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()))
  WITH CHECK (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()));
GRANT SELECT, INSERT, UPDATE ON sites_page_comments TO mados_app;
INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.sites_page_comments', 'moves', 'Page comments go with the Site.');
