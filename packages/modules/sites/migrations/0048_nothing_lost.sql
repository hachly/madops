-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE sites_git_links ADD COLUMN pending jsonb CHECK (pending IS NULL OR jsonb_typeof(pending) = 'object');

ALTER TABLE sites_editor_sessions ADD COLUMN held_until timestamptz;

ALTER TABLE sites_submissions ADD COLUMN unused jsonb CHECK (unused IS NULL OR jsonb_typeof(unused) = 'array');

CREATE TABLE sites_captured_submissions (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  id uuid NOT NULL,
  captured_form_id uuid NOT NULL,
  answers jsonb NOT NULL CHECK (jsonb_typeof(answers) = 'object'),
  page_url text NOT NULL,
  site_key text NOT NULL,
  source jsonb NOT NULL CHECK (jsonb_typeof(source) = 'object'),
  country text,
  device_hash text,
  client_hash text,
  created_at timestamptz NOT NULL,
  PRIMARY KEY (sub_account_id, account_id, id),
  FOREIGN KEY (sub_account_id, account_id, captured_form_id) REFERENCES sites_captured_forms (sub_account_id, account_id, id)
);
CREATE INDEX sites_captured_submissions_by_form ON sites_captured_submissions (sub_account_id, captured_form_id, created_at);
CREATE INDEX sites_captured_submissions_by_age ON sites_captured_submissions (sub_account_id, created_at);
ALTER TABLE sites_captured_submissions ENABLE ROW LEVEL SECURITY;
ALTER TABLE sites_captured_submissions FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON sites_captured_submissions TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_in_scope ON sites_captured_submissions TO mados_app
  USING (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()))
  WITH CHECK (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()));
GRANT SELECT, INSERT, UPDATE, DELETE ON sites_captured_submissions TO mados_app;

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.sites_captured_submissions', 'moves', 'The outside submissions that wait for a mapping go with their Sub-account.');
INSERT INTO secrets.plain_columns (relation, column_name, why, bearer) VALUES
  ('public.sites_captured_submissions', 'site_key', 'The public key of the tracking script, printed in the page that sent the submission; it opens nothing.', false),
  ('public.sites_captured_submissions', 'page_url', 'The page the outside form was submitted on, kept with its campaign parameters only.', false);

CREATE OR REPLACE FUNCTION public.sites_forget_erased_words() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_submissions uuid[];
  v_registrants uuid[];
BEGIN
  WITH blanked AS (
    UPDATE public.sites_submissions s SET answers = '{}', unused = NULL, contact_id = NULL, device_hash = NULL, client_hash = NULL, version = s.version + 1, updated_at = now()
     WHERE s.sub_account_id = NEW.sub_account_id AND s.account_id = NEW.account_id AND s.contact_id = NEW.contact_id
     RETURNING s.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_submissions FROM blanked;
  UPDATE public.sites_form_emails e SET email = jsonb_set(e.email, '{text}', '""'), status = CASE WHEN e.status = 'waiting' THEN 'closed' ELSE e.status END, decided_at = coalesce(e.decided_at, now())
   WHERE e.sub_account_id = NEW.sub_account_id AND e.account_id = NEW.account_id AND e.submission_id = ANY (v_submissions);
  UPDATE public.sites_form_checkouts c SET answers = '{}', source = c.source - 'unused', contact_id = NULL, device_hash = NULL, client_hash = NULL, version = c.version + 1
   WHERE c.sub_account_id = NEW.sub_account_id AND c.account_id = NEW.account_id AND c.contact_id = NEW.contact_id;
  WITH blanked AS (
    UPDATE public.sites_webinar_registrants r SET email = 'erased-' || r.id::text || '@erased.invalid', contact_id = NULL, device_hash = NULL,
           token_hash = encode(sha256(convert_to(gen_random_uuid()::text, 'UTF8')), 'hex'), version = r.version + 1
     WHERE r.sub_account_id = NEW.sub_account_id AND r.account_id = NEW.account_id AND r.contact_id = NEW.contact_id
     RETURNING r.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_registrants FROM blanked;
  UPDATE public.sites_webinar_links l SET device_hash = NULL, token_hash = encode(sha256(convert_to(gen_random_uuid()::text, 'UTF8')), 'hex'), version = l.version + 1
   WHERE l.sub_account_id = NEW.sub_account_id AND l.account_id = NEW.account_id AND l.registrant_id = ANY (v_registrants);
  DELETE FROM public.sites_phone_codes p
   WHERE p.sub_account_id = NEW.sub_account_id AND p.account_id = NEW.account_id AND p.contact_id = NEW.contact_id;
  RETURN NULL;
END
$$;

CREATE OR REPLACE FUNCTION public.sites_forget_erased_devices() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_devices text[];
BEGIN
  SELECT coalesce(array_agg(DISTINCT d.hash), '{}') INTO v_devices FROM (
    SELECT s.device_hash AS hash FROM public.sites_submissions s
     WHERE s.sub_account_id = NEW.sub_account_id AND s.account_id = NEW.account_id AND s.contact_id = NEW.contact_id AND s.device_hash IS NOT NULL
    UNION
    SELECT c.visitor_hash FROM public.sites_device_contacts c
     WHERE c.sub_account_id = NEW.sub_account_id AND c.account_id = NEW.account_id AND c.contact_id = NEW.contact_id
    UNION
    SELECT v.visitor_hash FROM public.sites_visits v
     WHERE v.sub_account_id = NEW.sub_account_id AND v.account_id = NEW.account_id AND v.contact_id = NEW.contact_id AND v.visitor_hash IS NOT NULL
  ) d;
  UPDATE public.sites_visits v SET contact_id = NULL, visitor_hash = NULL, click_id = NULL, click_kind = NULL,
         properties = CASE WHEN v.kind = 'event' THEN NULL ELSE v.properties END
   WHERE v.sub_account_id = NEW.sub_account_id AND v.account_id = NEW.account_id
     AND (v.contact_id = NEW.contact_id OR v.visitor_hash = ANY (v_devices));
  UPDATE public.sites_submissions s SET device_hash = NULL
   WHERE s.sub_account_id = NEW.sub_account_id AND s.account_id = NEW.account_id AND s.device_hash = ANY (v_devices);
  UPDATE public.sites_submissions s SET source = s.source - 'click'
   WHERE s.sub_account_id = NEW.sub_account_id AND s.account_id = NEW.account_id AND s.contact_id = NEW.contact_id AND s.source ? 'click';
  UPDATE public.sites_form_checkouts w SET source = w.source - 'click'
   WHERE w.sub_account_id = NEW.sub_account_id AND w.account_id = NEW.account_id AND w.contact_id = NEW.contact_id AND w.source ? 'click';
  DELETE FROM public.sites_device_contacts c
   WHERE c.sub_account_id = NEW.sub_account_id AND c.account_id = NEW.account_id AND (c.contact_id = NEW.contact_id OR c.visitor_hash = ANY (v_devices));
  UPDATE public.sites_captured_submissions w SET device_hash = NULL
   WHERE w.sub_account_id = NEW.sub_account_id AND w.account_id = NEW.account_id AND w.device_hash = ANY (v_devices);
  UPDATE public.sites_visitor_choices c SET visitor_hash = encode(sha256(convert_to(gen_random_uuid()::text, 'UTF8')), 'hex')
   WHERE c.sub_account_id = NEW.sub_account_id AND c.account_id = NEW.account_id AND c.visitor_hash = ANY (v_devices);
  RETURN NULL;
END
$$;

CREATE FUNCTION public.sites_find_erased() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_addresses text[] := public.contact_addresses(OLD);
BEGIN
  DELETE FROM public.sites_captured_submissions w
   WHERE w.sub_account_id = NEW.sub_account_id AND w.account_id = NEW.account_id AND public.contact_answers_hold(w.answers, v_addresses);
  UPDATE public.sites_submissions s SET contact_id = NEW.id
   WHERE s.sub_account_id = NEW.sub_account_id AND s.account_id = NEW.account_id AND s.contact_id IS NULL AND public.contact_answers_hold(s.answers, v_addresses);
  UPDATE public.sites_form_checkouts c SET contact_id = NEW.id
   WHERE c.sub_account_id = NEW.sub_account_id AND c.account_id = NEW.account_id AND c.contact_id IS NULL AND public.contact_answers_hold(c.answers, v_addresses);
  UPDATE public.sites_webinar_registrants r SET contact_id = NEW.id
   WHERE r.sub_account_id = NEW.sub_account_id AND r.account_id = NEW.account_id AND r.contact_id IS NULL AND lower(btrim(r.email)) = ANY (v_addresses);
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION public.sites_find_erased() FROM PUBLIC;

CREATE TRIGGER sites_find_erased AFTER UPDATE OF erased_at ON public.contacts
  FOR EACH ROW WHEN (OLD.erased_at IS NULL AND NEW.erased_at IS NOT NULL) EXECUTE FUNCTION public.sites_find_erased();
