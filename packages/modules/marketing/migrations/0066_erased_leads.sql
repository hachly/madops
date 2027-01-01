-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.marketing_find_erased() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_addresses text[] := public.contact_addresses(OLD);
BEGIN
  UPDATE public.ad_leads l SET answers = '{}', reason = 'This person was erased.'
   WHERE l.sub_account_id = NEW.sub_account_id AND l.account_id = NEW.account_id AND l.contact_id IS NULL AND public.contact_answers_hold(l.answers, v_addresses);
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION public.marketing_find_erased() FROM PUBLIC;

CREATE TRIGGER marketing_find_erased AFTER UPDATE OF erased_at ON public.contacts
  FOR EACH ROW WHEN (OLD.erased_at IS NULL AND NEW.erased_at IS NOT NULL) EXECUTE FUNCTION public.marketing_find_erased();
