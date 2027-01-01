-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.ai_forget_erased_codes() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
BEGIN
  DELETE FROM public.ai_agent_codes k
   WHERE k.sub_account_id = NEW.sub_account_id AND k.account_id = NEW.account_id AND k.contact_id = NEW.contact_id;
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION public.ai_forget_erased_codes() FROM PUBLIC;

CREATE TRIGGER ai_forget_erased_codes AFTER INSERT ON public.contact_erasures
  FOR EACH ROW EXECUTE FUNCTION public.ai_forget_erased_codes();

DELETE FROM ai_agent_codes k USING contact_erasures e
 WHERE e.sub_account_id = k.sub_account_id AND e.account_id = k.account_id AND e.contact_id = k.contact_id;
