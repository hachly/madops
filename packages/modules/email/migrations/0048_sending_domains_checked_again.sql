-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

UPDATE engine.platform_tools
   SET why = 'Checks sending domains again: one waiting for DNS every ten minutes for a week, then daily; a failing one hourly; a verified one daily; one a restore held at once.'
 WHERE tool = 'email-domains.recheck';

UPDATE public.email_domains
   SET rechecked_at = now() + interval '3 hours' + random() * CASE status WHEN 'verified' THEN interval '1 day' ELSE interval '1 hour' END
 WHERE held_since IS NULL AND deleted_at IS NULL;

CREATE OR REPLACE FUNCTION public.email_raise_domain_rechecks(p_limit integer) RETURNS integer
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v integer;
BEGIN
  UPDATE public.email_domains d SET held_since = now(), rechecked_at = NULL
    FROM (SELECT e.sub_account_id, e.account_id, e.id FROM public.email_domains e
           WHERE held_since IS NULL AND deleted_at IS NULL AND (rechecked_at IS NULL OR rechecked_at < now())
             AND EXISTS (SELECT FROM public.sub_accounts sa JOIN public.accounts a ON a.id = sa.account_id AND a.closed_at IS NULL
                          WHERE sa.id = e.sub_account_id AND sa.account_id = e.account_id AND sa.deleted_at IS NULL AND sa.paused_at IS NULL)
             AND coalesce(checked_at, created_at) < now() - CASE
                   WHEN status = 'failing' THEN interval '1 hour'
                   WHEN status = 'pending' AND created_at > now() - interval '7 days' THEN interval '10 minutes'
                   ELSE interval '1 day' END
           ORDER BY coalesce(checked_at, created_at) LIMIT p_limit FOR UPDATE SKIP LOCKED) due
   WHERE d.sub_account_id = due.sub_account_id AND d.account_id = due.account_id AND d.id = due.id;

  INSERT INTO engine.scheduled_event AS s (sub_account_id, account_id, key, type, data, run_at, tool)
  SELECT d.sub_account_id, d.account_id, 'email-domains-recheck', 'email-domains-recheck', '{}'::jsonb, now(), 'email-domains.recheck'
    FROM (SELECT DISTINCT h.sub_account_id, h.account_id
            FROM (SELECT sub_account_id, account_id FROM public.email_domains
                   WHERE held_since IS NOT NULL AND deleted_at IS NULL AND (rechecked_at IS NULL OR rechecked_at < now() - interval '1 hour')
                   ORDER BY rechecked_at NULLS FIRST LIMIT p_limit) h) d
    JOIN public.sub_accounts sa ON sa.id = d.sub_account_id AND sa.account_id = d.account_id AND sa.deleted_at IS NULL AND sa.paused_at IS NULL
    JOIN public.accounts a ON a.id = d.account_id AND a.closed_at IS NULL
  ON CONFLICT (sub_account_id, account_id, key) DO UPDATE
    SET type = excluded.type, record_kind = NULL, record_id = NULL, data = excluded.data, tool = excluded.tool, run_at = excluded.run_at,
        event_id = CASE WHEN s.tool IS NOT DISTINCT FROM excluded.tool AND s.type = excluded.type THEN s.event_id END,
        attempts = CASE WHEN s.tool IS NOT DISTINCT FROM excluded.tool AND s.type = excluded.type THEN s.attempts ELSE 0 END
    WHERE s.tool IS DISTINCT FROM excluded.tool OR s.type IS DISTINCT FROM excluded.type OR (s.event_id IS NULL AND s.run_at > excluded.run_at);
  GET DIAGNOSTICS v = ROW_COUNT;
  RETURN v;
END
$$;
