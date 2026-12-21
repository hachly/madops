-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE sites_page_reviews (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  project_id uuid NOT NULL,
  page_id uuid NOT NULL,
  id uuid NOT NULL,
  revision bigint NOT NULL,
  token_sha256 text NOT NULL,
  snapshot jsonb,
  PRIMARY KEY (sub_account_id,account_id,id),
  UNIQUE (sub_account_id,account_id,token_sha256)
);
CREATE UNIQUE INDEX sites_page_reviews_current ON sites_page_reviews
  (sub_account_id,account_id,project_id,page_id) WHERE snapshot IS NOT NULL;
ALTER TABLE sites_page_reviews ENABLE ROW LEVEL SECURITY;
ALTER TABLE sites_page_reviews FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON sites_page_reviews TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_in_scope ON sites_page_reviews TO mados_app
  USING (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()))
  WITH CHECK (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()));
GRANT SELECT, INSERT, UPDATE ON sites_page_reviews TO mados_app;
INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.sites_page_reviews', 'moves', 'A shared page preview goes with its Site.');
INSERT INTO secrets.plain_columns (relation, column_name, why) VALUES
  ('public.sites_page_reviews', 'token_sha256', 'The SHA-256 of a page review link''s token, compared with the hash of the token a reviewer brings; the token itself is never stored.');
