-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE workflow_pauses (
  account_id uuid NOT NULL,
  sub_account_id uuid,
  workflow_id uuid NOT NULL,
  id uuid NOT NULL,
  paused_at timestamptz NOT NULL,
  paused_by jsonb NOT NULL CHECK (jsonb_typeof(paused_by) = 'object'),
  resumed_at timestamptz,
  resumed_by jsonb CHECK (resumed_by IS NULL OR jsonb_typeof(resumed_by) = 'object'),
  PRIMARY KEY (account_id, id),
  FOREIGN KEY (sub_account_id, account_id) REFERENCES sub_accounts (id, account_id),
  CHECK ((resumed_at IS NULL) = (resumed_by IS NULL))
);
CREATE INDEX workflow_pauses_by_workflow ON workflow_pauses (account_id, workflow_id, paused_at);
CREATE UNIQUE INDEX workflow_pauses_open ON workflow_pauses (account_id, workflow_id) WHERE resumed_at IS NULL;

ALTER TABLE workflow_pauses ENABLE ROW LEVEL SECURITY;
ALTER TABLE workflow_pauses FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON workflow_pauses TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_in_scope ON workflow_pauses TO mados_app
  USING (account_id = tenancy.account_id() AND (
    sub_account_id = ANY (tenancy.sub_account_ids())
    OR (sub_account_id IS NULL AND tenancy.sub_account_id() IS NULL)))
  WITH CHECK (account_id = tenancy.account_id() AND (
    sub_account_id = ANY (tenancy.sub_account_ids())
    OR (sub_account_id IS NULL AND tenancy.sub_account_id() IS NULL)));
GRANT SELECT, INSERT, UPDATE ON workflow_pauses TO mados_app;

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.workflow_pauses', 'moves', 'The pauses of the Sub-account''s own workflows go with them.')
ON CONFLICT (relation) DO UPDATE SET rule = EXCLUDED.rule, why = EXCLUDED.why;
