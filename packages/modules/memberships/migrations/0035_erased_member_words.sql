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
  UPDATE public.membership_members m SET invited_email = NULL, sign_in_email = NULL, profile = '{}', version = m.version + 1
   WHERE m.sub_account_id = NEW.sub_account_id AND m.account_id = NEW.account_id AND m.contact_id = NEW.contact_id
     AND (m.invited_email IS NOT NULL OR m.sign_in_email IS NOT NULL OR m.profile <> '{}');
  UPDATE public.membership_group_members g SET answers = '[]', version = g.version + 1
   WHERE g.sub_account_id = NEW.sub_account_id AND g.account_id = NEW.account_id AND g.contact_id = NEW.contact_id AND g.answers <> '[]';
  WITH noted AS (
    UPDATE public.membership_points p SET note = NULL
     WHERE p.sub_account_id = NEW.sub_account_id AND p.account_id = NEW.account_id AND p.contact_id = NEW.contact_id AND p.note IS NOT NULL
     RETURNING p.id)
  SELECT v_certificates || ARRAY(
    SELECT md5(g.community_id::text || ':' || g.contact_id::text)::uuid FROM public.membership_group_members g
     WHERE g.sub_account_id = NEW.sub_account_id AND g.account_id = NEW.account_id AND g.contact_id = NEW.contact_id
    UNION ALL SELECT id FROM noted) INTO v_certificates;
  UPDATE public.membership_attempts a SET answers = a.answers - 'answers' - 'text', version = a.version + 1
   WHERE a.sub_account_id = NEW.sub_account_id AND a.account_id = NEW.account_id AND a.contact_id = NEW.contact_id AND a.answers ?| ARRAY['answers', 'text'];
  PERFORM public.contact_erasure_blank(NEW.sub_account_id, NEW.account_id, NEW.contact_id, v_ids);
  PERFORM public.contact_erased_lines(NEW.sub_account_id, NEW.account_id, v_certificates);
  RETURN NULL;
END
$$;

SELECT public.contact_erased_lines(x.sub_account_id, x.account_id, array_agg(x.id)) FROM (
  SELECT sub_account_id, account_id, contact_id, md5(community_id::text || ':' || contact_id::text)::uuid AS id FROM membership_group_members
  UNION ALL SELECT sub_account_id, account_id, contact_id, id FROM membership_points WHERE note IS NOT NULL) x
  JOIN contact_erasures e USING (sub_account_id, account_id, contact_id) GROUP BY x.sub_account_id, x.account_id;
UPDATE membership_members m SET profile = '{}', version = m.version + 1 FROM contact_erasures e
 WHERE e.sub_account_id = m.sub_account_id AND e.account_id = m.account_id AND e.contact_id = m.contact_id AND m.profile <> '{}';
UPDATE membership_group_members g SET answers = '[]', version = g.version + 1 FROM contact_erasures e
 WHERE e.sub_account_id = g.sub_account_id AND e.account_id = g.account_id AND e.contact_id = g.contact_id AND g.answers <> '[]';
UPDATE membership_points p SET note = NULL FROM contact_erasures e
 WHERE e.sub_account_id = p.sub_account_id AND e.account_id = p.account_id AND e.contact_id = p.contact_id AND p.note IS NOT NULL;
UPDATE membership_attempts a SET answers = a.answers - 'answers' - 'text', version = a.version + 1 FROM contact_erasures e
 WHERE e.sub_account_id = a.sub_account_id AND e.account_id = a.account_id AND e.contact_id = a.contact_id AND a.answers ?| ARRAY['answers', 'text'];

UPDATE tenancy.erase_rules r SET rule = 'cleared', why = x.why FROM (VALUES
  ('public.membership_members', 'Memberships empties the profile and the invited and sign-in email.'),
  ('public.membership_group_members', 'Memberships empties the answers on joining.'),
  ('public.membership_points', 'Memberships empties the note; the points stay.'),
  ('public.membership_attempts', 'Memberships empties the answers; the score stays.')) x(relation, why)
 WHERE r.relation = x.relation AND r.col = 'contact_id';
