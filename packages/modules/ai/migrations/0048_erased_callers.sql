-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.ai_forget_erased_codes() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
BEGIN
  DELETE FROM public.ai_agent_codes k
   WHERE k.sub_account_id = NEW.sub_account_id AND k.account_id = NEW.account_id AND k.contact_id = NEW.contact_id;
  UPDATE public.ai_voice_calls c SET caller = '', version = c.version + 1
   WHERE c.sub_account_id = NEW.sub_account_id AND c.account_id = NEW.account_id AND c.contact_id = NEW.contact_id AND c.caller <> '';
  RETURN NULL;
END
$$;

UPDATE tenancy.erase_rules SET rule = 'cleared', why = 'AI empties the caller''s number; the words go when the call ends.' WHERE relation = 'public.ai_voice_calls' AND col = 'contact_id';

UPDATE ai_voice_calls c SET caller = '', version = c.version + 1 FROM contact_erasures e
 WHERE e.sub_account_id = c.sub_account_id AND e.account_id = c.account_id AND e.contact_id = c.contact_id AND c.caller <> '';
