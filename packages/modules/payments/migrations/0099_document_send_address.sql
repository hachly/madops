-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION payments.document_signature_stands() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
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
