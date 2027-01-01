-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE sites_visits
  ADD COLUMN click_id text CHECK (click_id IS NULL OR length(click_id) BETWEEN 1 AND 500),
  ADD COLUMN click_kind text CHECK (click_kind IS NULL OR click_kind IN ('gclid', 'fbclid', 'msclkid', 'ttclid')),
  ADD CONSTRAINT sites_visits_click_whole CHECK ((click_id IS NULL) = (click_kind IS NULL));

CREATE INDEX sites_visits_clicks ON sites_visits (sub_account_id, visitor_hash, at DESC) WHERE click_id IS NOT NULL;

CREATE OR REPLACE FUNCTION public.sites_forget_erased_devices() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_devices text[];
BEGIN
  SELECT coalesce(array_agg(DISTINCT s.device_hash), '{}') INTO v_devices
    FROM public.sites_submissions s
   WHERE s.sub_account_id = NEW.sub_account_id AND s.account_id = NEW.account_id AND s.contact_id = NEW.contact_id AND s.device_hash IS NOT NULL;
  UPDATE public.sites_visits v SET contact_id = NULL, visitor_hash = NULL, click_id = NULL, click_kind = NULL
   WHERE v.sub_account_id = NEW.sub_account_id AND v.account_id = NEW.account_id
     AND (v.contact_id = NEW.contact_id OR v.visitor_hash = ANY (v_devices));
  UPDATE public.sites_submissions s SET device_hash = NULL
   WHERE s.sub_account_id = NEW.sub_account_id AND s.account_id = NEW.account_id AND s.device_hash = ANY (v_devices);
  UPDATE public.sites_submissions s SET source = s.source - 'click'
   WHERE s.sub_account_id = NEW.sub_account_id AND s.account_id = NEW.account_id AND s.contact_id = NEW.contact_id AND s.source ? 'click';
  UPDATE public.sites_form_checkouts w SET source = w.source - 'click'
   WHERE w.sub_account_id = NEW.sub_account_id AND w.account_id = NEW.account_id AND w.contact_id = NEW.contact_id AND w.source ? 'click';
  UPDATE public.sites_visitor_choices c SET visitor_hash = encode(sha256(convert_to(gen_random_uuid()::text, 'UTF8')), 'hex')
   WHERE c.sub_account_id = NEW.sub_account_id AND c.account_id = NEW.account_id AND c.visitor_hash = ANY (v_devices);
  RETURN NULL;
END
$$;
