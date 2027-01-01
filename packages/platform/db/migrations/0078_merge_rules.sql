-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE tenancy.merge_rules (
  relation text NOT NULL CHECK (relation ~ '^[a-z_][a-z0-9_]*\.[a-z_][a-z0-9_]*$'),
  col text NOT NULL CHECK (col ~ '^[a-z_][a-z0-9_]*$'),
  rule text NOT NULL CHECK (rule IN ('moves', 'module', 'stays')),
  why text NOT NULL CHECK (btrim(why) <> ''),
  PRIMARY KEY (relation, col)
);
CREATE UNIQUE INDEX merge_rules_one_moving_column ON tenancy.merge_rules (relation) WHERE rule = 'moves';
ALTER TABLE tenancy.merge_rules ENABLE ROW LEVEL SECURITY;
ALTER TABLE tenancy.merge_rules FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON tenancy.merge_rules TO mados_migrator USING (true) WITH CHECK (true);
REVOKE ALL ON tenancy.merge_rules FROM PUBLIC;
COMMENT ON TABLE tenancy.merge_rules IS 'What merging one Contact into another does with each column that names a Contact: moves (the rows go to the kept Contact, and back when the merge is undone), module (its module''s own merge rule handles it), stays.';

CREATE FUNCTION tenancy.columns_without_merge_rule() RETURNS SETOF text
  LANGUAGE sql STABLE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT n.nspname || '.' || c.relname || '.' || a.attname
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace JOIN pg_attribute a ON a.attrelid = c.oid
    WHERE c.relkind IN ('r', 'p') AND NOT c.relispartition AND n.nspname NOT IN ('pg_catalog', 'information_schema', 'drizzle')
      AND a.attnum > 0 AND NOT a.attisdropped AND a.attname ~ '(^|_)(contact|record)_ids?$'
      AND NOT EXISTS (SELECT 1 FROM tenancy.merge_rules r WHERE r.relation = n.nspname || '.' || c.relname AND r.col = a.attname)
    ORDER BY 1
  $$;
REVOKE ALL ON FUNCTION tenancy.columns_without_merge_rule() FROM PUBLIC;

INSERT INTO tenancy.merge_rules (relation, col, rule, why) VALUES
  ('public.sites_visits', 'contact_id', 'moves', 'The pages this person opened.'),
  ('public.link_hits', 'contact_id', 'moves', 'The links this person clicked.'),
  ('public.metric_facts', 'contact_id', 'moves', 'What reports count for this person.'),
  ('public.video_testimonials', 'contact_id', 'moves', 'The videos this person was asked for or recorded.'),
  ('public.ad_leads', 'contact_id', 'moves', 'The ad forms this person filled in.'),
  ('public.ad_conversions', 'contact_id', 'moves', 'What the ad networks were told about this person.'),
  ('public.ad_click_contacts', 'contact_id', 'moves', 'The ad click that brought this person; the kept Contact''s own click wins.'),
  ('public.app_backend_users', 'contact_id', 'moves', 'This person''s sign-ins to the business''s own apps.'),
  ('public.ai_agent_log', 'contact_id', 'moves', 'This person''s talks with AI agents.'),
  ('public.ai_agent_texts', 'contact_id', 'moves', 'Texts AI agents sent this person, so none is sent twice.'),
  ('public.ai_agent_threads', 'contact_id', 'moves', 'Which AI agent answers this person''s conversation.'),
  ('public.ai_agent_work', 'contact_id', 'moves', 'What an AI agent still has to do for this person.'),
  ('public.ai_voice_calls', 'contact_id', 'moves', 'This person''s calls with AI agents.'),
  ('public.conversation_manual_actions', 'contact_id', 'moves', 'What staff still have to do by hand for this person.'),
  ('public.conversation_links', 'record_id', 'moves', 'Conversations linked to this person.'),
  ('public.record_file_folders', 'record_id', 'moves', 'The folders this person''s files are in.'),
  ('public.workflow_inbound_requests', 'contact_id', 'moves', 'Webhook calls that found or added this person.'),

  ('public.contact_values', 'contact_id', 'module', 'contacts.merge.apply works out the kept Contact''s emails and phones.'),
  ('public.contact_scores', 'contact_id', 'module', 'contacts.merge.apply adds the two scores.'),
  ('public.contact_score_events', 'contact_id', 'module', 'contacts.merge.apply moves them with the score.'),
  ('public.contact_visitor_field_values', 'contact_id', 'module', 'contacts.merge.apply carries those of the values it keeps.'),
  ('public.custom_field_index', 'record_id', 'module', 'Written with the kept Contact''s custom fields.'),
  ('public.record_state', 'record_id', 'module', 'contacts.merge.apply works out the kept Contact''s owner and custom fields.'),
  ('public.record_tags', 'record_id', 'module', 'contacts.merge.apply joins the tags.'),
  ('public.record_followers', 'record_id', 'module', 'contacts.merge.apply joins the followers.'),
  ('public.record_note_records', 'record_id', 'module', 'contacts.merge.apply moves the notes.'),
  ('public.record_files', 'record_id', 'module', 'contacts.merge.apply moves the files.'),
  ('public.affiliates', 'contact_id', 'module', 'Affiliates: one enrolment per program.'),
  ('public.affiliate_referrals', 'contact_id', 'module', 'Affiliates: marks self-referrals.'),
  ('public.affiliate_commissions', 'customer_contact_id', 'module', 'Affiliates moves the commissions still open.'),
  ('public.ai_agent_contacts_off', 'contact_id', 'module', 'AI agents: off for either Contact is off for the kept one.'),
  ('public.bookings', 'contact_id', 'module', 'Calendars moves the appointments.'),
  ('public.channel_handles', 'contact_id', 'module', 'Conversations moves them with the conversations.'),
  ('public.conversations', 'contact_id', 'module', 'Conversations folds the two threads into one.'),
  ('public.messages', 'contact_id', 'module', 'Conversations moves them with their conversation.'),
  ('public.tickets', 'contact_id', 'module', 'Conversations moves them with their conversation.'),
  ('public.email_messages', 'contact_id', 'module', 'Email moves them.'),
  ('public.opportunities', 'contact_id', 'module', 'Opportunities moves them.'),
  ('public.projects', 'record_id', 'module', 'Tasks moves them.'),
  ('public.tasks', 'record_ids', 'module', 'Tasks moves them.'),
  ('public.task_series', 'record_ids', 'module', 'Tasks moves them.'),
  ('public.reviews', 'contact_id', 'module', 'Marketing moves them.'),
  ('public.review_requests', 'contact_id', 'module', 'Marketing moves them.'),
  ('public.review_feedback', 'contact_id', 'module', 'Marketing moves them.'),
  ('public.sites_submissions', 'contact_id', 'module', 'Sites moves them.'),
  ('public.sites_form_checkouts', 'contact_id', 'module', 'Sites moves them.'),
  ('public.sites_webinar_registrants', 'contact_id', 'module', 'Sites: one registration per webinar.'),
  ('public.sites_device_contacts', 'contact_id', 'module', 'Sites moves the devices this person was seen on.'),
  ('public.workflow_enrollments', 'record_id', 'module', 'Workflows moves the running ones.'),
  ('engine.enrollment', 'record_id', 'module', 'Workflows moves them with the Enrollment.'),
  ('payments.cards', 'contact_id', 'module', 'Payments moves them.'),
  ('payments.checkouts', 'contact_id', 'module', 'Payments moves them.'),
  ('payments.gift_cards', 'contact_id', 'module', 'Payments moves them.'),
  ('payments.invoices', 'contact_id', 'module', 'Payments moves them.'),
  ('payments.order_review_links', 'contact_id', 'module', 'Payments moves them.'),
  ('payments.orders', 'contact_id', 'module', 'Payments moves them.'),
  ('payments.payments', 'contact_id', 'module', 'Payments moves them.'),
  ('payments.product_reviews', 'contact_id', 'module', 'Payments: one review per product.'),
  ('payments.schedules', 'contact_id', 'module', 'Payments moves them.'),
  ('payments.subscriptions', 'contact_id', 'module', 'Payments moves them.'),

  ('payments.card_links', 'contact_id', 'stays', 'A merge waits for an open one; the rest are used or expired.'),
  ('payments.document_events', 'contact_id', 'stays', 'Who did what to a signed document never changes.'),
  ('payments.document_recipients', 'contact_id', 'stays', 'Who signed a document never changes; a merge waits for an open one.'),
  ('payments.documents', 'record_id', 'stays', 'What a document was made for never changes.'),
  ('engine.dispatch', 'contact_id', 'stays', 'Whom a message went to when it was sent.'),
  ('engine.held_event', 'record_id', 'stays', 'An event names the Record it happened to.'),
  ('engine.pending', 'record_id', 'stays', 'An event names the Record it happened to.'),
  ('engine.scheduled_event', 'record_id', 'stays', 'An event names the Record it happened to.'),
  ('public.outbox_events', 'record_id', 'stays', 'An event names the Record it happened to.'),
  ('public.activity_log_lines', 'record_id', 'stays', 'The Activity log is never rewritten.'),
  ('public.bulk_job_items', 'record_id', 'stays', 'What a past bulk action did.'),
  ('public.platform_inbox', 'record_id', 'stays', 'A past notice names what it was about.'),
  ('public.platform_notifications', 'record_id', 'stays', 'A past notice names what it was about.'),
  ('public.search_values', 'record_id', 'stays', 'Each Record''s own index, in the trash with it.'),
  ('public.workflow_test_runs', 'record_id', 'stays', 'A past test run.'),
  ('public.consent_entries', 'contact_id', 'stays', 'Consent belongs to the phone or email, whoever holds it.'),
  ('public.contact_erasures', 'contact_id', 'stays', 'Names the Contact that was erased.'),
  ('public.contact_data_exports', 'contact_id', 'stays', 'A copy of what that Contact held then; erasing the kept Contact erases it too.'),
  ('public.contact_exports', 'contact_ids', 'stays', 'Names the Contacts in a past export.'),
  ('public.contact_imports', 'verify_contact_ids', 'stays', 'Names the Contacts of a past import.'),
  ('public.conversations', 'also_matched_contact_ids', 'stays', 'Who else held the sender''s address then.'),
  ('public.ad_audience_members', 'contact_id', 'stays', 'The audience''s next sync takes the merged Contact out and the kept one in.'),
  ('public.ai_agent_codes', 'contact_id', 'stays', 'A code lives for minutes.'),
  ('public.sites_phone_codes', 'contact_id', 'stays', 'A code lives for minutes.'),
  ('public.membership_attempts', 'contact_id', 'stays', 'A Member is never merged away.'),
  ('public.membership_badge_awards', 'contact_id', 'stays', 'A Member is never merged away.'),
  ('public.membership_certificates', 'contact_id', 'stays', 'A Member is never merged away.'),
  ('public.membership_completions', 'contact_id', 'stays', 'A Member is never merged away.'),
  ('public.membership_dms', 'from_contact_id', 'stays', 'A Member is never merged away.'),
  ('public.membership_dms', 'to_contact_id', 'stays', 'A Member is never merged away.'),
  ('public.membership_entitlements', 'contact_id', 'stays', 'A Member is never merged away.'),
  ('public.membership_file_shares', 'contact_id', 'stays', 'A Member is never merged away.'),
  ('public.membership_group_members', 'contact_id', 'stays', 'A Member is never merged away.'),
  ('public.membership_links', 'contact_id', 'stays', 'A Member is never merged away.'),
  ('public.membership_members', 'contact_id', 'stays', 'A Member is never merged away.'),
  ('public.membership_points', 'contact_id', 'stays', 'A Member is never merged away.'),
  ('public.membership_progress', 'contact_id', 'stays', 'A Member is never merged away.'),
  ('public.membership_rsvps', 'contact_id', 'stays', 'A Member is never merged away.'),
  ('public.membership_votes', 'contact_id', 'stays', 'A Member is never merged away.'),
  ('public.membership_watch_events', 'contact_id', 'stays', 'A Member is never merged away.');
