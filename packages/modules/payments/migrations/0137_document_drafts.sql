-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.documents ADD COLUMN body jsonb CHECK (body IS NULL OR jsonb_typeof(body) = 'object');
COMMENT ON COLUMN payments.documents.body IS 'Its own words, once its draft was changed; null while they are its template version''s.';

ALTER TABLE payments.documents ALTER COLUMN shown_sha256 DROP NOT NULL;

ALTER TABLE payments.estimates ADD COLUMN withdrawn_at timestamptz;

CREATE FUNCTION payments.choice_open(lines jsonb) RETURNS boolean
  LANGUAGE sql IMMUTABLE
  SET search_path = pg_catalog, pg_temp
  AS $$ SELECT coalesce(jsonb_path_exists(lines, '$.lines[*] ? (@.optional == true && !exists(@.chosen))'), false) $$;
REVOKE ALL ON FUNCTION payments.choice_open(jsonb) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION payments.choice_open(jsonb) TO mados_app;

CREATE OR REPLACE FUNCTION payments.document_frozen() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  IF OLD.status = 'draft' AND NEW.status = 'draft' AND OLD.sender_signed_at IS NULL AND NEW.sender_signed_at IS NULL THEN
    RETURN NEW;
  END IF;
  IF OLD.status = NEW.status AND (
       (OLD.status = 'sent' AND NEW.shown_sha256 IS NULL AND NEW.shown_pdf IS NOT DISTINCT FROM OLD.shown_pdf AND payments.choice_open(OLD.shown_lines) AND NOT payments.choice_open(NEW.shown_lines))
       OR (OLD.shown_sha256 IS NULL AND NEW.shown_sha256 IS NOT NULL AND NEW.shown_lines IS NOT DISTINCT FROM OLD.shown_lines)) THEN
    OLD.shown_pdf := NEW.shown_pdf;
    OLD.shown_sha256 := NEW.shown_sha256;
    OLD.shown_lines := NEW.shown_lines;
  END IF;
  IF (NEW.shown_pdf, NEW.shown_sha256, NEW.template_id, NEW.template_version, NEW.project_id, NEW.project_version, NEW.title, NEW.record_kind, NEW.record_id, NEW.items, NEW.payment, NEW.shown_lines, NEW.shown_values, NEW.sender_role)
     IS DISTINCT FROM (OLD.shown_pdf, OLD.shown_sha256, OLD.template_id, OLD.template_version, OLD.project_id, OLD.project_version, OLD.title, OLD.record_kind, OLD.record_id, OLD.items, OLD.payment, OLD.shown_lines, OLD.shown_values, OLD.sender_role)
     AND NOT (
       OLD.status <> 'completed' AND NEW.status <> 'completed'
       AND (NEW.shown_sha256, NEW.template_id, NEW.template_version, NEW.project_id, NEW.project_version, NEW.title, NEW.record_kind, NEW.record_id, NEW.items, NEW.payment, NEW.shown_lines, NEW.sender_role)
           IS NOT DISTINCT FROM (OLD.shown_sha256, OLD.template_id, OLD.template_version, OLD.project_id, OLD.project_version, OLD.title, OLD.record_kind, OLD.record_id, OLD.items, OLD.payment, OLD.shown_lines, OLD.sender_role)
       AND (NEW.shown_pdf IS NULL OR NEW.shown_pdf IS NOT DISTINCT FROM OLD.shown_pdf)
       AND (NEW.shown_values IS NULL OR NEW.shown_values IS NOT DISTINCT FROM OLD.shown_values)
       AND EXISTS (
         SELECT 1 FROM payments.document_recipients r
           JOIN public.contact_erasures e ON e.sub_account_id = r.sub_account_id AND e.account_id = r.account_id AND e.contact_id = r.contact_id
          WHERE r.sub_account_id = OLD.sub_account_id AND r.account_id = OLD.account_id AND r.document_id = OLD.id)) THEN
    RAISE EXCEPTION 'A document keeps what its recipients were shown: it cannot change once made.' USING ERRCODE = 'check_violation';
  END IF;
  IF NEW.shown_pdf IS NULL AND OLD.shown_pdf IS NOT NULL AND OLD.body IS NOT NULL THEN
    NEW.body := '{}'::jsonb;
  ELSIF NEW.body IS DISTINCT FROM OLD.body THEN
    RAISE EXCEPTION 'A document keeps what its recipients were shown: it cannot change once made.' USING ERRCODE = 'check_violation';
  END IF;
  IF OLD.sender_signed_at IS NOT NULL
     AND (NEW.sender_fills, NEW.sender_signature, NEW.sender_signed_by, NEW.sender_signed_at) IS DISTINCT FROM (OLD.sender_fills, OLD.sender_signature, OLD.sender_signed_by, OLD.sender_signed_at) THEN
    RAISE EXCEPTION 'A signature or a decline stands as given.' USING ERRCODE = 'check_violation';
  END IF;
  IF OLD.status = 'completed' AND (
       (NEW.status, NEW.signed_pdf, NEW.sha256, NEW.completed_at, NEW.expires_on, NEW.deleted_at) IS DISTINCT FROM (OLD.status, OLD.signed_pdf, OLD.sha256, OLD.completed_at, OLD.expires_on, OLD.deleted_at)
       OR (OLD.invoice_id IS NOT NULL AND NEW.invoice_id IS DISTINCT FROM OLD.invoice_id)) THEN
    RAISE EXCEPTION 'A completed document is frozen: what was signed cannot change.' USING ERRCODE = 'check_violation';
  END IF;
  RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION payments.document_frozen() FROM PUBLIC;

CREATE OR REPLACE FUNCTION payments.document_signature_stands() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  IF OLD.status = 'waiting' AND NEW.status = 'waiting' AND NEW.document_id = OLD.document_id
     AND EXISTS (SELECT 1 FROM payments.documents d
                  WHERE d.sub_account_id = OLD.sub_account_id AND d.account_id = OLD.account_id AND d.id = OLD.document_id AND d.status = 'draft') THEN
    RETURN NEW;
  END IF;
  IF (NEW.document_id, NEW.contact_id, NEW.role, NEW.field_role, NEW.shown_name) IS NOT DISTINCT FROM (OLD.document_id, OLD.contact_id, OLD.role, OLD.field_role, OLD.shown_name)
     AND (NEW.shown_email IS NOT DISTINCT FROM OLD.shown_email
          OR (OLD.status NOT IN ('signed', 'declined') AND NEW.status NOT IN ('signed', 'declined') AND NEW.shown_email <> ''
              AND NOT EXISTS (SELECT 1 FROM payments.documents d
                               WHERE d.sub_account_id = OLD.sub_account_id AND d.account_id = OLD.account_id AND d.id = OLD.document_id AND d.status = 'completed')))
     AND (OLD.status NOT IN ('signed', 'declined')
          OR (NEW.status, NEW.signature, NEW.signed_at, NEW.decline_reason, NEW.sign_order, NEW.deleted_at, NEW.fills) IS NOT DISTINCT FROM (OLD.status, OLD.signature, OLD.signed_at, OLD.decline_reason, OLD.sign_order, OLD.deleted_at, OLD.fills)) THEN
    RETURN NEW;
  END IF;
  IF NEW.contact_id IN (OLD.contact_id, OLD.id)
     AND (NEW.document_id, NEW.role, NEW.field_role, NEW.status, NEW.signed_at, NEW.sign_order, NEW.deleted_at) IS NOT DISTINCT FROM (OLD.document_id, OLD.role, OLD.field_role, OLD.status, OLD.signed_at, OLD.sign_order, OLD.deleted_at)
     AND (NEW.shown_name IS NULL OR NEW.shown_name IS NOT DISTINCT FROM OLD.shown_name)
     AND (NEW.shown_email IS NULL OR NEW.shown_email IS NOT DISTINCT FROM OLD.shown_email)
     AND (NEW.signature IS NULL OR NEW.signature IS NOT DISTINCT FROM OLD.signature)
     AND (NEW.fills IS NULL OR NEW.fills IS NOT DISTINCT FROM OLD.fills)
     AND (NEW.decline_reason IS NULL OR NEW.decline_reason IS NOT DISTINCT FROM OLD.decline_reason)
     AND EXISTS (SELECT 1 FROM public.contact_erasures e WHERE e.sub_account_id = OLD.sub_account_id AND e.account_id = OLD.account_id AND e.contact_id = OLD.contact_id)
     AND ((NEW.shown_name, NEW.shown_email, NEW.signature, NEW.fills, NEW.decline_reason) IS NOT DISTINCT FROM (OLD.shown_name, OLD.shown_email, OLD.signature, OLD.fills, OLD.decline_reason)
          OR NOT EXISTS (SELECT 1 FROM payments.documents d
                          WHERE d.sub_account_id = OLD.sub_account_id AND d.account_id = OLD.account_id AND d.id = OLD.document_id AND d.status = 'completed')) THEN
    RETURN NEW;
  END IF;
  RAISE EXCEPTION 'A signature or a decline stands as given.' USING ERRCODE = 'check_violation';
END
$$;
REVOKE ALL ON FUNCTION payments.document_signature_stands() FROM PUBLIC;
