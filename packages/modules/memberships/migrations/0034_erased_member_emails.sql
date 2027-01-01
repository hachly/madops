-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.memberships_forget_erased() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_ids uuid[];
  v_certificates uuid[];
BEGIN
  WITH blanked AS (
    UPDATE public.membership_visits v SET reason = NULL
     WHERE v.sub_account_id = NEW.sub_account_id AND v.account_id = NEW.account_id AND v.reason IS NOT NULL
       AND (v.contact_id = NEW.contact_id OR v.grant_id IN (
         SELECT g.id FROM public.membership_visits g
          WHERE g.sub_account_id = NEW.sub_account_id AND g.account_id = NEW.account_id AND g.contact_id = NEW.contact_id))
     RETURNING v.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_ids FROM blanked;
  WITH blanked AS (
    UPDATE public.membership_certificates c SET holder_name = 'Erased', fields = '{}', version = c.version + 1
     WHERE c.sub_account_id = NEW.sub_account_id AND c.account_id = NEW.account_id AND c.contact_id = NEW.contact_id
     RETURNING c.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_certificates FROM blanked;
  v_certificates := v_certificates || ARRAY(
    SELECT l.record_id FROM public.activity_log_lines l
     WHERE l.account_id = NEW.account_id AND l.sub_account_id = NEW.sub_account_id AND l.record_kind = 'membership-certificate'
       AND NEW.contact_id::text IN (l.before ->> 'contactId', l.after ->> 'contactId'));
  UPDATE public.membership_members m SET invited_email = NULL, sign_in_email = NULL, version = m.version + 1
   WHERE m.sub_account_id = NEW.sub_account_id AND m.account_id = NEW.account_id AND m.contact_id = NEW.contact_id
     AND (m.invited_email IS NOT NULL OR m.sign_in_email IS NOT NULL);
  PERFORM public.contact_erasure_blank(NEW.sub_account_id, NEW.account_id, NEW.contact_id, v_ids);
  PERFORM public.contact_erased_lines(NEW.sub_account_id, NEW.account_id, v_certificates);
  RETURN NULL;
END
$$;

SELECT public.contact_erased_lines(l.sub_account_id, l.account_id, array_agg(DISTINCT l.record_id)) FROM activity_log_lines l
  JOIN contact_erasures e ON e.sub_account_id = l.sub_account_id AND e.account_id = l.account_id AND e.contact_id::text IN (l.before ->> 'contactId', l.after ->> 'contactId')
 WHERE l.record_kind = 'membership-certificate' GROUP BY l.sub_account_id, l.account_id;
UPDATE membership_members m SET invited_email = NULL, sign_in_email = NULL, version = m.version + 1 FROM contact_erasures e
 WHERE e.sub_account_id = m.sub_account_id AND e.account_id = m.account_id AND e.contact_id = m.contact_id AND (m.invited_email IS NOT NULL OR m.sign_in_email IS NOT NULL);
UPDATE tenancy.erase_rules SET rule = 'cleared', why = 'Memberships empties the invited and sign-in email; the profile stays.' WHERE relation = 'public.membership_members' AND col = 'contact_id';
