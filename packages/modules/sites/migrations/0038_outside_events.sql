-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE sites_visits DROP CONSTRAINT sites_visits_kind_check;
ALTER TABLE sites_visits
  ADD CONSTRAINT sites_visits_kind_check CHECK (kind IN ('page-view', 'product-view', 'cart-add', 'event')),
  ADD COLUMN event_name text CHECK (event_name IS NULL OR length(event_name) BETWEEN 1 AND 100),
  ADD COLUMN properties jsonb CHECK (properties IS NULL OR (jsonb_typeof(properties) = 'object' AND octet_length(properties::text) <= 4096)),
  ADD COLUMN event_key text CHECK (event_key IS NULL OR event_key ~ '^[A-Za-z0-9_-]{8,64}$'),
  ADD CONSTRAINT sites_visits_event_whole CHECK ((kind = 'event') = (event_name IS NOT NULL));

CREATE UNIQUE INDEX sites_visits_event_key ON sites_visits (sub_account_id, account_id, event_key) WHERE event_key IS NOT NULL;
CREATE INDEX sites_visits_events ON sites_visits (sub_account_id, at DESC) WHERE kind = 'event';
CREATE INDEX sites_visits_events_by_name ON sites_visits (sub_account_id, event_name, at DESC) WHERE kind = 'event';

ALTER TABLE sites_tracking ADD COLUMN consent jsonb CHECK (consent IS NULL OR jsonb_typeof(consent) = 'object');

ALTER TABLE sites_visitor_choices
  ALTER COLUMN project_id DROP NOT NULL,
  ADD COLUMN host text CHECK (host IS NULL OR length(host) BETWEEN 1 AND 253),
  ADD CONSTRAINT sites_visitor_choices_where CHECK (project_id IS NOT NULL OR host IS NOT NULL);

CREATE TABLE sites_device_contacts (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  visitor_hash text NOT NULL CHECK (visitor_hash ~ '^[0-9a-f]{64}$'),
  id uuid NOT NULL,
  contact_id uuid NOT NULL,
  host text NOT NULL CHECK (length(host) BETWEEN 1 AND 253),
  at timestamptz NOT NULL,
  version bigint NOT NULL DEFAULT 1 CHECK (version > 0),
  PRIMARY KEY (sub_account_id, account_id, visitor_hash),
  UNIQUE (sub_account_id, account_id, id),
  FOREIGN KEY (sub_account_id, account_id) REFERENCES sub_accounts (id, account_id)
);
CREATE INDEX sites_device_contacts_by_contact ON sites_device_contacts (sub_account_id, contact_id);
ALTER TABLE sites_device_contacts ENABLE ROW LEVEL SECURITY;
ALTER TABLE sites_device_contacts FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON sites_device_contacts TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_in_scope ON sites_device_contacts TO mados_app
  USING (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()))
  WITH CHECK (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()));
GRANT SELECT, INSERT, UPDATE, DELETE ON sites_device_contacts TO mados_app;

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.sites_device_contacts', 'moves', 'The devices that named a Contact of the Sub-account go with it.');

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
  UPDATE public.sites_visitor_choices c SET visitor_hash = encode(sha256(convert_to(gen_random_uuid()::text, 'UTF8')), 'hex')
   WHERE c.sub_account_id = NEW.sub_account_id AND c.account_id = NEW.account_id AND c.visitor_hash = ANY (v_devices);
  RETURN NULL;
END
$$;
