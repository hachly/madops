-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE workflow_turns (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  workflow_id uuid NOT NULL,
  step_id text NOT NULL,
  taken uuid[] NOT NULL DEFAULT '{}',
  PRIMARY KEY (sub_account_id, account_id, workflow_id, step_id),
  FOREIGN KEY (sub_account_id, account_id) REFERENCES sub_accounts (id, account_id)
);

ALTER TABLE workflow_turns ENABLE ROW LEVEL SECURITY;
ALTER TABLE workflow_turns FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON workflow_turns TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_in_scope ON workflow_turns TO mados_app
  USING (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()))
  WITH CHECK (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()));
GRANT SELECT, INSERT, UPDATE ON workflow_turns TO mados_app;

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.workflow_turns', 'moves', 'Whose turn it is in the Sub-account''s workflow steps goes with it.')
ON CONFLICT (relation) DO UPDATE SET rule = EXCLUDED.rule, why = EXCLUDED.why;
