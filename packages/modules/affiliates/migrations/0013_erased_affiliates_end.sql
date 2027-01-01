-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.affiliates_forget_erased() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_ids uuid[];
BEGIN
  WITH blanked AS (
    UPDATE public.affiliates a SET status = CASE WHEN a.status = 'active' THEN 'paused' ELSE a.status END, payout_email = NULL, updated_at = now()
     WHERE a.sub_account_id = NEW.sub_account_id AND a.account_id = NEW.account_id AND a.contact_id = NEW.contact_id
     RETURNING a.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_ids FROM blanked;
  PERFORM public.contact_erased_lines(NEW.sub_account_id, NEW.account_id, v_ids);
  RETURN NULL;
END
$$;

UPDATE affiliates a SET status = 'paused', updated_at = now() FROM contact_erasures e
 WHERE e.sub_account_id = a.sub_account_id AND e.account_id = a.account_id AND e.contact_id = a.contact_id AND a.status = 'active';
UPDATE tenancy.erase_rules SET why = 'Affiliates pauses the enrolment for good and empties the payout email; what it earned stays in the books, and its coupon code stays taken.' WHERE relation = 'public.affiliates' AND col = 'contact_id';
