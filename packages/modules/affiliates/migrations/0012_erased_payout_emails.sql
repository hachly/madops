-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.affiliates_forget_erased() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_ids uuid[];
BEGIN
  WITH blanked AS (
    UPDATE public.affiliates a SET payout_email = NULL, updated_at = now()
     WHERE a.sub_account_id = NEW.sub_account_id AND a.account_id = NEW.account_id AND a.contact_id = NEW.contact_id
     RETURNING a.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_ids FROM blanked;
  PERFORM public.contact_erased_lines(NEW.sub_account_id, NEW.account_id, v_ids);
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION public.affiliates_forget_erased() FROM PUBLIC;

CREATE TRIGGER affiliates_forget_erased AFTER INSERT ON public.contact_erasures
  FOR EACH ROW EXECUTE FUNCTION public.affiliates_forget_erased();

SELECT public.contact_erased_lines(a.sub_account_id, a.account_id, array_agg(a.id)) FROM affiliates a JOIN contact_erasures e USING (sub_account_id, account_id, contact_id) GROUP BY a.sub_account_id, a.account_id;
UPDATE affiliates a SET payout_email = NULL, updated_at = now() FROM contact_erasures e
 WHERE e.sub_account_id = a.sub_account_id AND e.account_id = a.account_id AND e.contact_id = a.contact_id;
