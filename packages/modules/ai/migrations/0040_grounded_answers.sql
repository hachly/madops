-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE ai_grounded_answers (
  account_id uuid NOT NULL,
  sub_account_id uuid NOT NULL,
  id uuid NOT NULL,
  user_id uuid NOT NULL,
  principal_kind text NOT NULL CHECK (principal_kind = 'in-app-assistant'),
  principal_id text NOT NULL,
  operation_id text NOT NULL,
  answer jsonb NOT NULL,
  PRIMARY KEY (sub_account_id, account_id, id),
  FOREIGN KEY (account_id, sub_account_id, principal_kind, principal_id, operation_id)
    REFERENCES tool_operations (account_id, sub_account_id, principal_kind, principal_id, operation_id) ON DELETE CASCADE
);
CREATE INDEX ai_grounded_answers_operation ON ai_grounded_answers (account_id, sub_account_id, principal_kind, principal_id, operation_id);
ALTER TABLE ai_grounded_answers ENABLE ROW LEVEL SECURITY;
ALTER TABLE ai_grounded_answers FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON ai_grounded_answers TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY assistant_insert ON ai_grounded_answers FOR INSERT TO mados_app WITH CHECK (
  account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids())
  AND principal_kind = current_setting('tenancy.principal_kind', true)
  AND principal_id = current_setting('tenancy.principal_id', true)
  AND user_id::text = current_setting('tenancy.on_behalf_of', true)
);
CREATE POLICY author_read ON ai_grounded_answers FOR SELECT TO mados_app USING (
  account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids())
  AND current_setting('tenancy.principal_kind', true) = 'user'
  AND user_id::text = current_setting('tenancy.principal_id', true)
);
GRANT SELECT, INSERT ON ai_grounded_answers TO mados_app;
