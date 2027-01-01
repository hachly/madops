-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.contact_erased_lines(p_sub_account uuid, p_account uuid, p_ids uuid[]) RETURNS void
  LANGUAGE sql
  SET search_path = pg_catalog, pg_temp
  AS $$
  UPDATE public.activity_log_lines SET
         before = CASE WHEN before IS NULL THEN NULL ELSE '{"erased": true}'::jsonb END,
         after = CASE WHEN after IS NULL THEN NULL ELSE '{"erased": true}'::jsonb END
   WHERE account_id = p_account AND sub_account_id = p_sub_account AND record_id = ANY (p_ids)
$$;
REVOKE ALL ON FUNCTION public.contact_erased_lines(uuid, uuid, uuid[]) FROM PUBLIC;
COMMENT ON FUNCTION public.contact_erased_lines(uuid, uuid, uuid[]) IS 'Empties the Activity log lines of what an erasure emptied and somebody else''s Records may hang on: contact_erasure_blank would have the Tasks and files linked only to it erased too.';
