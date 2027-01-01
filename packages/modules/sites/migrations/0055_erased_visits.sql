-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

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
  UPDATE public.sites_submissions s SET source = s.source - '{click,visit}'::text[]
   WHERE s.sub_account_id = NEW.sub_account_id AND s.account_id = NEW.account_id AND s.contact_id = NEW.contact_id AND s.source ?| '{click,visit}';
  UPDATE public.sites_form_checkouts w SET source = w.source - '{click,visit}'::text[]
   WHERE w.sub_account_id = NEW.sub_account_id AND w.account_id = NEW.account_id AND w.contact_id = NEW.contact_id AND w.source ?| '{click,visit}';
  DELETE FROM public.sites_device_contacts c
   WHERE c.sub_account_id = NEW.sub_account_id AND c.account_id = NEW.account_id AND (c.contact_id = NEW.contact_id OR c.visitor_hash = ANY (v_devices));
  UPDATE public.sites_captured_submissions w SET device_hash = NULL
   WHERE w.sub_account_id = NEW.sub_account_id AND w.account_id = NEW.account_id AND w.device_hash = ANY (v_devices);
  UPDATE public.sites_visitor_choices c SET visitor_hash = encode(sha256(convert_to(gen_random_uuid()::text, 'UTF8')), 'hex')
   WHERE c.sub_account_id = NEW.sub_account_id AND c.account_id = NEW.account_id AND c.visitor_hash = ANY (v_devices);
  RETURN NULL;
END
$$;
