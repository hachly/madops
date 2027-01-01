-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE workflow_scheduled_pauses (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  id uuid NOT NULL,
  name text NOT NULL DEFAULT '' CHECK (char_length(name) <= 200),
  starts_at timestamptz NOT NULL,
  ends_at timestamptz NOT NULL,
  yearly boolean NOT NULL DEFAULT false,
  time_zone text NOT NULL DEFAULT 'UTC',
  workflow_ids uuid[] NOT NULL CHECK (cardinality(workflow_ids) > 0),
  paused_ids uuid[] NOT NULL DEFAULT '{}',
  version bigint NOT NULL DEFAULT 1 CHECK (version > 0),
  created_at timestamptz NOT NULL DEFAULT now(),
  deleted_at timestamptz,
  PRIMARY KEY (sub_account_id, account_id, id),
  FOREIGN KEY (sub_account_id, account_id) REFERENCES sub_accounts (id, account_id),
  CHECK (ends_at > starts_at)
);

ALTER TABLE workflow_scheduled_pauses ENABLE ROW LEVEL SECURITY;
ALTER TABLE workflow_scheduled_pauses FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON workflow_scheduled_pauses TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_in_scope ON workflow_scheduled_pauses TO mados_app
  USING (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()))
  WITH CHECK (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()));
GRANT SELECT, INSERT, UPDATE ON workflow_scheduled_pauses TO mados_app;

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.workflow_scheduled_pauses', 'moves', 'The Sub-account''s scheduled pauses of its own workflows go with it.')
ON CONFLICT (relation) DO UPDATE SET rule = EXCLUDED.rule, why = EXCLUDED.why;

INSERT INTO engine.due_tools (tool, why, planned_by) VALUES
  ('workflows.scheduled-pauses.run', 'A scheduled pause of workflows starts and ends at its time.', '{workflows.scheduled-pauses.update}');
