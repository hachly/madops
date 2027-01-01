-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE consent_import_undos (
  account_id uuid NOT NULL,
  id uuid NOT NULL DEFAULT gen_random_uuid(),
  entry_id uuid NOT NULL,
  sending_business_id uuid NOT NULL,
  sub_account_id uuid NOT NULL GENERATED ALWAYS AS (sending_business_id) STORED,
  standing boolean NOT NULL,
  recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
  recorded_by_kind text NOT NULL,
  recorded_by_id text NOT NULL,
  PRIMARY KEY (account_id, id),
  FOREIGN KEY (account_id, entry_id) REFERENCES consent_entries (account_id, id),
  CONSTRAINT consent_import_undos_sub_account_key UNIQUE (sub_account_id, account_id, id)
);
CREATE INDEX consent_import_undos_by_entry ON consent_import_undos (account_id, entry_id, recorded_at);
CREATE INDEX consent_entries_import_copies ON consent_entries (account_id, copy_of) WHERE source = 'import' AND copy_of IS NOT NULL;

ALTER TABLE consent_import_undos ENABLE ROW LEVEL SECURITY;
ALTER TABLE consent_import_undos FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON consent_import_undos TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_read ON consent_import_undos FOR SELECT TO mados_app
  USING (account_id = tenancy.account_id() AND (sending_business_id = ANY (tenancy.sub_account_ids())
    OR EXISTS (SELECT 1 FROM sending_business_uses u WHERE u.account_id = consent_import_undos.account_id AND u.sending_business_id = consent_import_undos.sending_business_id)));
CREATE POLICY app_append ON consent_import_undos FOR INSERT TO mados_app
  WITH CHECK (account_id = tenancy.account_id() AND (sending_business_id = ANY (tenancy.sub_account_ids())
    OR EXISTS (SELECT 1 FROM sending_business_uses u WHERE u.account_id = consent_import_undos.account_id AND u.sending_business_id = consent_import_undos.sending_business_id)));
GRANT SELECT, INSERT ON consent_import_undos TO mados_app;

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.consent_import_undos', 'moves', 'Which opt-outs of that Sending business''s ledger an undone import took back.');
INSERT INTO tenancy.purge_keeps (relation, rows, why) VALUES
  ('public.consent_import_undos', NULL, 'Which opt-outs in the ledger were taken back with their import.');

CREATE OR REPLACE FUNCTION public.consent_text_opt_outs(p_sub_account_ids uuid[], p_days integer)
  RETURNS TABLE (sub_account_id uuid, opt_outs integer)
  LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
  AS $$
  DECLARE
    t tenancy.tenant := tenancy.current();
    v_ids uuid[];
    v_since timestamptz := pg_catalog.now() - pg_catalog.make_interval(days => LEAST(GREATEST(COALESCE(p_days, 30), 1), 90));
  BEGIN
    IF t.account_id IS NULL OR t.sub_account_id IS NOT NULL
       OR NOT (t.principal_kind = 'system' OR permissions.caller_may_tool('phone.overview.get') OR permissions.caller_may_tool('phone.clients.list') OR permissions.caller_may_tool('phone.clients.export')) THEN
      RETURN;
    END IF;
    v_ids := ARRAY(SELECT x FROM pg_catalog.unnest(p_sub_account_ids) x
                    WHERE tenancy.sub_account_live(t.account_id, x)
                      AND (t.principal_kind = 'system' OR x = ANY (tenancy.sub_account_ids())));
    RETURN QUERY
      SELECT e.recorded_in, (pg_catalog.count(DISTINCT e.destination_hash))::integer
        FROM public.consent_entries e
       WHERE e.account_id = t.account_id AND e.recorded_in = ANY (v_ids)
         AND e.kind IN ('withdrawal', 'carrier-block') AND e.channel = 'sms' AND e.at >= v_since
         AND (e.source <> 'import' OR COALESCE((SELECT u.standing FROM public.consent_import_undos u
                                                 WHERE u.account_id = e.account_id AND u.entry_id = e.id ORDER BY u.recorded_at DESC LIMIT 1), true))
       GROUP BY e.recorded_in;
  END
  $$;
