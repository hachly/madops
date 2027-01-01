-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE tenancy.erase_rules (
  relation text NOT NULL CHECK (relation ~ '^[a-z_][a-z0-9_]*\.[a-z_][a-z0-9_]*$'),
  col text NOT NULL CHECK (col ~ '^[a-z_][a-z0-9_]*$'),
  rule text NOT NULL CHECK (rule IN ('cleared', 'module', 'kept')),
  why text NOT NULL CHECK (btrim(why) <> ''),
  PRIMARY KEY (relation, col)
);
ALTER TABLE tenancy.erase_rules ENABLE ROW LEVEL SECURITY;
ALTER TABLE tenancy.erase_rules FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON tenancy.erase_rules TO mados_migrator USING (true) WITH CHECK (true);
REVOKE ALL ON tenancy.erase_rules FROM PUBLIC;
COMMENT ON TABLE tenancy.erase_rules IS 'What erasing a Contact does with each column that names one: cleared (in the erasure''s own transaction), module (by its module''s job right after), kept (why says the reason, or that it is not decided yet). The why names what goes and what stays.';

CREATE FUNCTION tenancy.columns_without_erase_rule() RETURNS SETOF text
  LANGUAGE sql STABLE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT n.nspname || '.' || c.relname || '.' || a.attname
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace JOIN pg_attribute a ON a.attrelid = c.oid
    WHERE c.relkind IN ('r', 'p') AND NOT c.relispartition AND n.nspname NOT IN ('pg_catalog', 'information_schema', 'drizzle')
      AND a.attnum > 0 AND NOT a.attisdropped AND a.attname ~ '(^|_)(contact|record)_ids?$'
      AND NOT EXISTS (SELECT 1 FROM tenancy.erase_rules r WHERE r.relation = n.nspname || '.' || c.relname AND r.col = a.attname)
    ORDER BY 1
  $$;
REVOKE ALL ON FUNCTION tenancy.columns_without_erase_rule() FROM PUBLIC;

INSERT INTO tenancy.erase_rules (relation, col, rule, why) VALUES
  ('public.contact_values', 'contact_id', 'cleared', 'contact_erase deletes them.'),
  ('public.contact_scores', 'contact_id', 'cleared', 'contact_erase deletes it.'),
  ('public.contact_score_events', 'contact_id', 'cleared', 'contact_erase deletes them.'),
  ('public.contact_data_exports', 'contact_id', 'cleared', 'contact_erase empties the file; the row names only who made it and when.'),
  ('public.contact_exports', 'contact_ids', 'cleared', 'contact_erase empties the file; the row names only who made it and when.'),
  ('public.custom_field_index', 'record_id', 'cleared', 'record_erase_shared deletes it.'),
  ('public.record_state', 'record_id', 'cleared', 'record_erase_shared empties the custom fields and the owner.'),
  ('public.record_tags', 'record_id', 'cleared', 'record_erase_shared deletes them.'),
  ('public.record_followers', 'record_id', 'cleared', 'record_erase_shared deletes them.'),
  ('public.record_files', 'record_id', 'cleared', 'record_erase_shared empties the files and their names.'),
  ('public.record_note_records', 'record_id', 'cleared', 'record_erase_shared empties the notes that are about nobody else.'),
  ('public.bookings', 'contact_id', 'cleared', 'Calendars empties the answers, guests, names and reminders; the time stays.'),
  ('public.opportunities', 'contact_id', 'cleared', 'Opportunities empties the name and source; the amount and stages stay.'),
  ('public.tasks', 'record_ids', 'cleared', 'Tasks empties those about nobody else and takes the Contact off the rest.'),
  ('public.task_series', 'record_ids', 'cleared', 'Tasks empties those about nobody else and takes the Contact off the rest.'),
  ('public.metric_facts', 'contact_id', 'cleared', 'Reporting unlinks them; the counts stay.'),
  ('public.sites_submissions', 'contact_id', 'cleared', 'Sites empties the answers and unlinks them.'),
  ('public.sites_form_checkouts', 'contact_id', 'cleared', 'Sites empties the answers and unlinks them.'),
  ('public.sites_webinar_registrants', 'contact_id', 'cleared', 'Sites empties the email and unlinks it.'),
  ('public.sites_phone_codes', 'contact_id', 'cleared', 'Sites deletes them.'),
  ('public.sites_device_contacts', 'contact_id', 'cleared', 'Sites deletes them.'),
  ('public.sites_visits', 'contact_id', 'cleared', 'Sites unlinks them.'),
  ('public.ad_leads', 'contact_id', 'cleared', 'Marketing empties the answers; the row stays, or the networks next read brings the lead back.'),
  ('public.ad_conversions', 'contact_id', 'cleared', 'Marketing empties the click.'),
  ('public.ad_click_contacts', 'contact_id', 'cleared', 'Marketing empties the click.'),
  ('public.ai_agent_codes', 'contact_id', 'cleared', 'AI deletes them.'),
  ('public.affiliates', 'contact_id', 'cleared', 'Affiliates empties the payout email; the enrolment, its coupon and what it earned stay.'),
  ('public.membership_certificates', 'contact_id', 'cleared', 'Memberships empties the name, the text and the public pages token.'),
  ('public.membership_visits', 'contact_id', 'cleared', 'Memberships empties the reasons; the counts stay.'),
  ('payments.card_links', 'contact_id', 'cleared', 'Payments ends them.'),
  ('payments.cards', 'contact_id', 'cleared', 'Payments removes the card and its token.'),
  ('payments.checkouts', 'contact_id', 'cleared', 'Payments empties the email, phone and address.'),
  ('payments.gift_cards', 'contact_id', 'cleared', 'Payments empties the email; the balance stays.'),
  ('payments.order_review_links', 'contact_id', 'cleared', 'Payments ends them.'),
  ('payments.product_reviews', 'contact_id', 'cleared', 'Payments empties and hides them.'),
  ('payments.schedules', 'contact_id', 'cleared', 'Payments ends them.'),
  ('payments.subscriptions', 'contact_id', 'cleared', 'Payments ends them and removes the cards token.'),
  ('payments.orders', 'contact_id', 'cleared', 'Payments empties the delivery address; the rest is kept as a financial record.'),
  ('payments.document_events', 'contact_id', 'cleared', 'Payments unlinks them; a completed documents history is kept with it.'),
  ('payments.document_recipients', 'contact_id', 'cleared', 'Payments unlinks and empties them; a completed document keeps its name, email and signature.'),
  ('public.contact_visitor_field_values', 'contact_id', 'cleared', 'Contacts deletes them.'),
  ('public.search_values', 'record_id', 'cleared', 'Follows the Contact, whose own values are emptied.'),

  ('public.conversations', 'contact_id', 'module', 'conversations.erasures puts them in the trash and empties what they hold.'),
  ('public.messages', 'contact_id', 'module', 'conversations.erasures empties them.'),
  ('public.tickets', 'contact_id', 'module', 'conversations.erasures empties the subject.'),
  ('public.channel_handles', 'contact_id', 'module', 'conversations.erasures deletes them.'),
  ('public.email_messages', 'contact_id', 'module', 'email.erasures empties them.'),
  ('public.consent_entries', 'contact_id', 'module', 'consent.erasures empties and unlinks them; the opt-outs fingerprint stays, so it holds.'),
  ('public.ai_agent_log', 'contact_id', 'module', 'live-ai-agents.contacts.erased empties it.'),
  ('public.ai_agent_texts', 'contact_id', 'module', 'live-ai-agents.contacts.erased empties them.'),
  ('public.ai_agent_work', 'contact_id', 'module', 'live-ai-agents.contacts.erased empties it.'),
  ('public.app_backend_users', 'contact_id', 'module', 'sites.backend.users.erase-linked empties them and deletes their rows.'),
  ('public.video_testimonials', 'contact_id', 'module', 'testimonials.erase-linked empties them and their video.'),
  ('public.workflow_enrollments', 'record_id', 'module', 'workflows.enrollments.erase.follow ends them and empties their log.'),
  ('public.workflow_test_runs', 'record_id', 'module', 'workflows.enrollments.erase.follow empties their steps.'),
  ('engine.enrollment', 'record_id', 'module', 'workflows.enrollments.erase.follow ends it.'),
  ('engine.pending', 'record_id', 'module', 'workflows.enrollments.erase.follow ends it.'),
  ('public.platform_inbox', 'record_id', 'module', 'Notifications empties the title and body.'),
  ('public.platform_notifications', 'record_id', 'module', 'Notifications empties the title and body.'),
  ('public.activity_log_lines', 'record_id', 'module', 'contacts.erasures empties the values; who did what and when stays.'),
  ('public.ad_audience_members', 'contact_id', 'module', 'Marketing takes the person out of the networks audience, then deletes the hashes.'),

  ('payments.invoices', 'contact_id', 'kept', 'A financial record, kept for the business''s books and tax under an id that names no one.'),
  ('payments.payments', 'contact_id', 'kept', 'A financial record, kept for the business''s books and tax under an id that names no one.'),
  ('payments.documents', 'record_id', 'kept', 'A completed document is the business''s legal record; any other is withdrawn.'),
  ('public.affiliate_commissions', 'customer_contact_id', 'kept', 'A financial record, kept for the business''s books and tax under an id that names no one.'),
  ('public.contact_erasures', 'contact_id', 'kept', 'Names the Contact that was erased, so a restore erases it again.'),
  ('engine.dispatch', 'contact_id', 'kept', 'What a send was for, who it went out as and how it ended, under an id that names no one.'),
  ('engine.held_event', 'record_id', 'kept', 'An event names the Record it happened to by its id.'),
  ('engine.scheduled_event', 'record_id', 'kept', 'An event names the Record it happened to by its id.'),
  ('public.outbox_events', 'record_id', 'kept', 'An event names the Record it happened to by its id.'),
  ('public.ai_agent_contacts_off', 'contact_id', 'kept', 'Only ids, marks and times; the id names no one once its Contact is erased.'),
  ('public.ai_agent_threads', 'contact_id', 'kept', 'Only ids, marks and times; the id names no one once its Contact is erased.'),
  ('public.bulk_job_items', 'record_id', 'kept', 'Kept: the outcome''s reason, which can hold the person''s name.'),
  ('public.calendar_waitlist', 'contact_id', 'kept', 'Only ids, marks and times; the id names no one once its Contact is erased.'),
  ('public.conversation_links', 'record_id', 'kept', 'Only ids, marks and times; the id names no one once its Contact is erased.'),
  ('public.integration_results', 'record_id', 'kept', 'The outside item''s link, number and state, under an id that names no one.'),
  ('public.link_hits', 'contact_id', 'kept', 'The click with its device, country, region and city, under an id that names no one.'),
  ('public.membership_badge_awards', 'contact_id', 'kept', 'Only ids, marks and times; the id names no one once its Contact is erased.'),
  ('public.membership_completions', 'contact_id', 'kept', 'Only ids, marks and times; the id names no one once its Contact is erased.'),
  ('public.membership_entitlements', 'contact_id', 'kept', 'Only ids, marks and times; the id names no one once its Contact is erased.'),
  ('public.membership_links', 'contact_id', 'kept', 'Only ids, marks and times; the id names no one once its Contact is erased.'),
  ('public.membership_progress', 'contact_id', 'kept', 'Only ids, marks and times; the id names no one once its Contact is erased.'),
  ('public.membership_rsvps', 'contact_id', 'kept', 'Only ids, marks and times; the id names no one once its Contact is erased.'),
  ('public.membership_votes', 'contact_id', 'kept', 'Only ids, marks and times; the id names no one once its Contact is erased.'),
  ('public.membership_watch_events', 'contact_id', 'kept', 'Only ids, marks and times; the id names no one once its Contact is erased.'),
  ('public.workflow_inbound_requests', 'contact_id', 'kept', 'Only ids, marks and times; the id names no one once its Contact is erased.'),
  ('public.contact_imports', 'verify_contact_ids', 'kept', 'Only ids, marks and times; the id names no one once its Contact is erased.'),
  ('public.conversations', 'also_matched_contact_ids', 'kept', 'Only ids, marks and times; the id names no one once its Contact is erased.'),
  ('public.affiliate_referrals', 'contact_id', 'kept', 'Kept: the hash of the customer''s email.'),
  ('public.ai_voice_calls', 'contact_id', 'kept', 'Kept: the caller''s number and the words of the call.'),
  ('public.conversation_manual_actions', 'contact_id', 'kept', 'Kept: the message staff were to send.'),
  ('public.membership_attempts', 'contact_id', 'kept', 'Kept: a Member''s quiz answers.'),
  ('public.membership_dms', 'from_contact_id', 'kept', 'Kept: a Member''s private messages.'),
  ('public.membership_dms', 'to_contact_id', 'kept', 'Kept: a Member''s private messages.'),
  ('public.membership_file_shares', 'contact_id', 'kept', 'Kept: the files shared with a Member.'),
  ('public.membership_group_members', 'contact_id', 'kept', 'Kept: a Member''s answers on joining a community.'),
  ('public.membership_members', 'contact_id', 'kept', 'Kept: a Member''s profile and sign-in emails.'),
  ('public.membership_points', 'contact_id', 'kept', 'Kept: the note staff wrote on points.'),
  ('public.projects', 'record_id', 'kept', 'Kept: the name and description of a project made for this person.'),
  ('public.record_file_folders', 'record_id', 'kept', 'Kept: the folder names; the files are emptied.'),
  ('public.review_feedback', 'contact_id', 'kept', 'Kept: the private feedback the person wrote.'),
  ('public.review_requests', 'contact_id', 'kept', 'Kept: the words the person was asked with.'),
  ('public.reviews', 'contact_id', 'kept', 'Kept: the review with its author, as it stands on the review site.');
