-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

-- contract: none. Signed partner terms keep their multiple; only plans and new offers change.
UPDATE partners.plans SET terms = jsonb_set(terms, '{buyoutMultiple}', '10')
  WHERE coalesce((terms->>'buyoutMultiple')::int, 0) < 1;

CREATE OR REPLACE FUNCTION partners.terms(v jsonb) RETURNS jsonb
LANGUAGE plpgsql IMMUTABLE SET search_path=pg_catalog,pg_temp AS $$
BEGIN
  IF NOT coalesce(jsonb_typeof(v)='object' AND v->>'duration' IN ('first','months','lifetime')
    AND (v->>'directBps')::int BETWEEN 0 AND 10000 AND (v->>'secondBps')::int BETWEEN 0 AND 10000
    AND (v->>'months')::int BETWEEN 0 AND 1200 AND (v->>'duration'<>'months' OR (v->>'months')::int>0)
    AND (v->>'waiverBps')::int BETWEEN 0 AND 10000 AND (v->>'buyoutMultiple')::int BETWEEN 1 AND 120
    AND (v->>'noticeDays')::int BETWEEN 0 AND 365 AND jsonb_typeof(v->'canRecruit')='boolean',false) THEN
    RAISE EXCEPTION 'Check the commission rates, duration, waiver, buyout multiple and notice period.';
  END IF;
  IF EXISTS(SELECT FROM jsonb_each(v) e WHERE e.key IN ('directBps','secondBps','months','waiverBps','noticeDays','buyoutMultiple')
      AND jsonb_typeof(e.value)<>'number') THEN RAISE EXCEPTION 'Use numeric commission settings.'; END IF;
  RETURN v;
END $$;
