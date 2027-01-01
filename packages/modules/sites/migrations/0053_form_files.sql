-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE sites_form_uploads (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  id uuid NOT NULL,
  form_id uuid NOT NULL,
  question text NOT NULL,
  visitor text NOT NULL,
  client_hash text,
  file_name text NOT NULL CHECK (char_length(file_name) <= 255),
  content_type text NOT NULL CHECK (char_length(content_type) <= 200),
  size bigint NOT NULL CHECK (size > 0),
  content bytea,
  created_at timestamptz NOT NULL,
  PRIMARY KEY (sub_account_id, account_id, id),
  FOREIGN KEY (sub_account_id, account_id, form_id) REFERENCES sites_forms (sub_account_id, account_id, id)
);
COMMENT ON COLUMN sites_form_uploads.content IS 'Null once sent with a submission: the row then only counts towards the form''s day.';
CREATE INDEX sites_form_uploads_by_form ON sites_form_uploads (sub_account_id, form_id, created_at);
ALTER TABLE sites_form_uploads ENABLE ROW LEVEL SECURITY;
ALTER TABLE sites_form_uploads FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON sites_form_uploads TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_in_scope ON sites_form_uploads TO mados_app
  USING (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()))
  WITH CHECK (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()));
GRANT SELECT, INSERT, UPDATE, DELETE ON sites_form_uploads TO mados_app;

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.sites_form_uploads', 'moves', 'A visitor''s files waiting to be sent go with their form.');

CREATE OR REPLACE FUNCTION public.sites_forget_erased_words() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_submissions uuid[];
  v_waiting uuid[];
  v_keys text[];
  v_registrants uuid[];
BEGIN
  WITH blanked AS (
    UPDATE public.sites_submissions s SET answers = '{}', unused = NULL, contact_id = NULL, device_hash = NULL, client_hash = NULL, version = s.version + 1, updated_at = now()
     WHERE s.sub_account_id = NEW.sub_account_id AND s.account_id = NEW.account_id AND s.contact_id = NEW.contact_id
     RETURNING s.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_submissions FROM blanked;
  UPDATE public.sites_form_emails e SET email = jsonb_set(e.email, '{text}', '""'), status = CASE WHEN e.status = 'waiting' THEN 'closed' ELSE e.status END, decided_at = coalesce(e.decided_at, now())
   WHERE e.sub_account_id = NEW.sub_account_id AND e.account_id = NEW.account_id AND e.submission_id = ANY (v_submissions);
  WITH blanked AS (
    UPDATE public.sites_form_checkouts c SET answers = '{}', source = c.source - 'unused', contact_id = NULL, device_hash = NULL, client_hash = NULL, version = c.version + 1
     WHERE c.sub_account_id = NEW.sub_account_id AND c.account_id = NEW.account_id AND c.contact_id = NEW.contact_id
     RETURNING c.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_waiting FROM blanked;
  WITH gone AS (
    UPDATE public.owned_files o SET name = 'erased', deleted_at = coalesce(o.deleted_at, now()), version = o.version + 1
     WHERE o.sub_account_id = NEW.sub_account_id AND o.account_id = NEW.account_id AND o.owner_kind = 'sites-submission' AND o.owner_id = ANY (v_submissions || v_waiting)
     RETURNING o.storage_key)
  SELECT coalesce(array_agg(storage_key), '{}') INTO v_keys FROM gone;
  UPDATE public.record_file_blobs b SET content = '\x'::bytea
   WHERE b.sub_account_id = NEW.sub_account_id AND b.account_id = NEW.account_id AND b.storage_key = ANY (v_keys);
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
