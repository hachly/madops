-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION account_follow_business_name() RETURNS trigger
  LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  UPDATE public.accounts a SET name = NEW.name WHERE a.id = NEW.account_id AND a.kind = 'single-business' AND a.name = OLD.name;
  UPDATE public.brands b SET name = NEW.name FROM public.accounts a
   WHERE b.account_id = NEW.account_id AND b.id = NEW.brand_id AND b.name = OLD.name AND a.id = b.account_id AND a.kind = 'single-business';
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION account_follow_business_name() FROM PUBLIC;
CREATE TRIGGER account_follow_business_name AFTER UPDATE OF name ON public.sub_accounts
  FOR EACH ROW WHEN (OLD.name IS DISTINCT FROM NEW.name) EXECUTE FUNCTION account_follow_business_name();
