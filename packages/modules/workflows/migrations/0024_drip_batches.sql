-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE workflow_drip_batches (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  workflow_id uuid NOT NULL,
  step_id text NOT NULL,
  release_at timestamptz NOT NULL,
  taken integer NOT NULL CHECK (taken >= 0),
  PRIMARY KEY (sub_account_id, account_id, workflow_id, step_id),
  FOREIGN KEY (sub_account_id, account_id) REFERENCES sub_accounts (id, account_id)
);

ALTER TABLE workflow_drip_batches ENABLE ROW LEVEL SECURITY;
ALTER TABLE workflow_drip_batches FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON workflow_drip_batches TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_in_scope ON workflow_drip_batches TO mados_app
  USING (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()))
  WITH CHECK (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()));
GRANT SELECT, INSERT, UPDATE ON workflow_drip_batches TO mados_app;

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.workflow_drip_batches', 'moves', 'The batches of the Sub-account''s drip steps go with it.')
ON CONFLICT (relation) DO UPDATE SET rule = EXCLUDED.rule, why = EXCLUDED.why;
