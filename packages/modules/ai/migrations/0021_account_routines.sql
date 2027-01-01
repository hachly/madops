-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE ai_routine_runs DROP CONSTRAINT ai_routine_runs_sub_account_id_account_id_routine_id_fkey;

ALTER TABLE ai_routines DROP CONSTRAINT ai_routines_pkey;
ALTER TABLE ai_routines ADD PRIMARY KEY (account_id, id);
ALTER TABLE ai_routines ALTER COLUMN sub_account_id DROP NOT NULL;
ALTER TABLE ai_routines ADD CONSTRAINT ai_routines_in_place UNIQUE NULLS NOT DISTINCT (sub_account_id, account_id, id);
CREATE INDEX ai_routines_at_account ON ai_routines (account_id, sponsor_id) WHERE sub_account_id IS NULL;

ALTER TABLE ai_routine_runs DROP CONSTRAINT ai_routine_runs_pkey;
ALTER TABLE ai_routine_runs ADD PRIMARY KEY (account_id, id);
ALTER TABLE ai_routine_runs ALTER COLUMN sub_account_id DROP NOT NULL;
ALTER TABLE ai_routine_runs ADD FOREIGN KEY (sub_account_id, account_id, routine_id) REFERENCES ai_routines (sub_account_id, account_id, id);
ALTER TABLE ai_routine_runs ADD FOREIGN KEY (account_id, routine_id) REFERENCES ai_routines (account_id, id);
CREATE INDEX ai_routine_runs_at_account ON ai_routine_runs (account_id, routine_id, started_at) WHERE sub_account_id IS NULL;

DO $$
DECLARE
  t text;
BEGIN
  FOREACH t IN ARRAY ARRAY['ai_routines', 'ai_routine_runs'] LOOP
    EXECUTE format('DROP POLICY app_in_scope ON %I', t);
    EXECUTE format(
      'CREATE POLICY app_in_scope ON %I TO mados_app
         USING (account_id = tenancy.account_id() AND (sub_account_id = ANY (tenancy.sub_account_ids()) OR (sub_account_id IS NULL AND tenancy.sub_account_id() IS NULL)))
         WITH CHECK (account_id = tenancy.account_id() AND (sub_account_id = ANY (tenancy.sub_account_ids()) OR (sub_account_id IS NULL AND tenancy.sub_account_id() IS NULL)))',
      t);
  END LOOP;
END
$$;

INSERT INTO engine.due_tools (tool, why, planned_by) VALUES
  ('routines.account.due', 'An Account Routine''s next scheduled run at its time, or the next look of a run of its that waits for a person.', '{routines.create,routines.update,routines.resume,routines.takeover,routines.run}');
