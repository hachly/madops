-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

DO $$
DECLARE
  v_found boolean := to_regclass('public.membership_members') IS NOT NULL;
  v_marked integer;
BEGIN
  IF v_found THEN
    CREATE TEMP TABLE typed_later ON COMMIT DROP AS
    WITH RECURSIVE typed AS (
      SELECT DISTINCT ON (l.account_id, l.record_id, v.address) l.account_id, l.record_id, v.address,
             coalesce((l.before -> 'emails') || (l.before -> 'phones') <> '[]'::jsonb, false)
             AND (a.principal_kind = 'visitor' OR a.action IN ('ad-leads.sync', 'ad-leads.receive', 'ad-leads.webhook.receive', 'sites.tracking.waiting.save'))
             AND NOT EXISTS (
               SELECT 1 FROM public.activity_log_lines m JOIN public.activity_log b ON b.account_id = m.account_id AND b.id = m.entry_id
                WHERE m.account_id = l.account_id AND m.sub_account_id = l.sub_account_id AND m.record_kind = 'contact' AND m.record_id = l.record_id
                  AND m.before IS NULL AND b.principal_kind = 'visitor' AND b.at > a.at - interval '1 hour') AS unproven
        FROM public.activity_log_lines l
        JOIN public.activity_log a ON a.account_id = l.account_id AND a.id = l.entry_id
        CROSS JOIN LATERAL (
          SELECT e ->> 'value' AS address FROM jsonb_path_query(l.after, '$.emails[*]') e
          UNION SELECT p ->> 'value' FROM jsonb_path_query(l.after, '$.phones[*]') p) v
       WHERE l.record_kind = 'contact' AND l.sub_account_id IS NOT NULL AND a.action NOT LIKE 'contacts.merge.%'
         AND NOT coalesce(jsonb_path_exists((l.before -> 'emails') || (l.before -> 'phones'), '$[*] ? (@.value == $v)', jsonb_build_object('v', v.address)), false)
       ORDER BY l.account_id, l.record_id, v.address, a.at DESC
    ), merges AS (
      SELECT kept.record_id AS kept_id, gone.record_id AS gone_id
        FROM public.activity_log a
        JOIN public.activity_log_lines kept ON kept.account_id = a.account_id AND kept.entry_id = a.id AND kept.record_kind = 'contact' AND kept.after ->> 'deletedAt' IS NULL
        JOIN public.activity_log_lines gone ON gone.account_id = a.account_id AND gone.entry_id = a.id AND gone.record_kind = 'contact' AND gone.after ->> 'deletedAt' IS NOT NULL
       WHERE a.action LIKE 'contacts.merge.%'
    ), sides (contact_id, side_id) AS (
      SELECT kept_id, gone_id FROM merges
      UNION
      SELECT s.contact_id, m.gone_id FROM sides s JOIN merges m ON m.kept_id = s.side_id
    )
    SELECT contact_id, address FROM (
      SELECT record_id AS contact_id, address, unproven FROM typed
      UNION ALL
      SELECT s.contact_id, t.address, t.unproven FROM sides s JOIN typed t ON t.record_id = s.side_id) t
     GROUP BY contact_id, address HAVING bool_and(unproven);
  END IF;

  ALTER TABLE contact_values ADD COLUMN IF NOT EXISTS confirmed boolean NOT NULL DEFAULT true;
  GRANT UPDATE (confirmed) ON contact_values TO mados_app;

  IF v_found THEN
    UPDATE contact_values v SET confirmed = false FROM typed_later t
     WHERE t.contact_id = v.contact_id AND t.address = v.value AND v.kind <> 'handle'
       AND NOT EXISTS (
         SELECT 1 FROM public.membership_members b
          WHERE b.account_id = v.account_id AND b.sub_account_id = v.sub_account_id AND b.contact_id = v.contact_id AND b.sign_in_email = lower(v.value));
    GET DIAGNOSTICS v_marked = ROW_COUNT;
    RAISE NOTICE 'addresses typed later by someone unproven: %', v_marked;
  END IF;
END
$$;
