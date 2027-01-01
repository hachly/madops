-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.marketing_forget_erased_ads() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
BEGIN
  UPDATE public.ad_leads l SET answers = '{}'
   WHERE l.sub_account_id = NEW.sub_account_id AND l.account_id = NEW.account_id AND l.contact_id = NEW.contact_id AND l.answers <> '{}';
  UPDATE public.ad_conversions c SET click_id = NULL, version = c.version + 1
   WHERE c.sub_account_id = NEW.sub_account_id AND c.account_id = NEW.account_id AND c.contact_id = NEW.contact_id AND c.click_id IS NOT NULL;
  UPDATE public.ad_click_contacts k SET click_id = NULL, click_kind = NULL
   WHERE k.sub_account_id = NEW.sub_account_id AND k.account_id = NEW.account_id AND k.contact_id = NEW.contact_id AND k.click_id IS NOT NULL;
  UPDATE public.review_requests q SET words = NULL, version = q.version + 1
   WHERE q.sub_account_id = NEW.sub_account_id AND q.account_id = NEW.account_id AND q.contact_id = NEW.contact_id AND q.words IS NOT NULL;
  PERFORM public.contact_erased_lines(NEW.sub_account_id, NEW.account_id, ARRAY(
    SELECT q.id FROM public.review_requests q WHERE q.sub_account_id = NEW.sub_account_id AND q.account_id = NEW.account_id AND q.contact_id = NEW.contact_id));
  UPDATE public.review_feedback f SET body = '', status = 'failed', version = f.version + 1
   WHERE f.sub_account_id = NEW.sub_account_id AND f.account_id = NEW.account_id AND f.contact_id = NEW.contact_id AND f.status = 'waiting';
  RETURN NULL;
END
$$;

SELECT public.contact_erased_lines(q.sub_account_id, q.account_id, array_agg(q.id)) FROM review_requests q
  JOIN contact_erasures e USING (sub_account_id, account_id, contact_id) GROUP BY q.sub_account_id, q.account_id;
UPDATE review_requests q SET words = NULL, version = q.version + 1 FROM contact_erasures e
 WHERE e.sub_account_id = q.sub_account_id AND e.account_id = q.account_id AND e.contact_id = q.contact_id AND q.words IS NOT NULL;
UPDATE review_feedback f SET body = '', status = 'failed', version = f.version + 1 FROM contact_erasures e
 WHERE e.sub_account_id = f.sub_account_id AND e.account_id = f.account_id AND e.contact_id = f.contact_id AND f.status = 'waiting';

UPDATE tenancy.erase_rules SET rule = 'cleared', why = 'Marketing empties the words the person was asked with.' WHERE relation = 'public.review_requests' AND col = 'contact_id';
UPDATE tenancy.erase_rules SET rule = 'cleared', why = 'Marketing empties the private feedback; the rating stays.' WHERE relation = 'public.review_feedback' AND col = 'contact_id';
