-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE public.data_export_parts (
  account_id uuid NOT NULL REFERENCES public.accounts (id),
  export_id uuid NOT NULL,
  entry integer NOT NULL CHECK (entry > 0),
  position integer NOT NULL CHECK (position > 0),
  sub_account_id uuid,
  name text NOT NULL CHECK (name <> ''),
  content bytea,
  storage_key text,
  PRIMARY KEY (account_id, export_id, entry, position),
  FOREIGN KEY (sub_account_id, account_id) REFERENCES public.sub_accounts (id, account_id),
  CHECK ((content IS NULL) <> (storage_key IS NULL)),
  CHECK (storage_key IS NULL OR sub_account_id IS NOT NULL)
);
CREATE INDEX data_export_parts_by_sub_account ON public.data_export_parts (sub_account_id) WHERE sub_account_id IS NOT NULL;

ALTER TABLE public.data_export_parts ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.data_export_parts FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON public.data_export_parts TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_adds ON public.data_export_parts FOR INSERT TO mados_app
  WITH CHECK (account_id = tenancy.account_id() AND (sub_account_id = tenancy.sub_account_id()
    OR (tenancy.sub_account_id() IS NULL AND (sub_account_id IS NULL OR sub_account_id = ANY (tenancy.sub_account_ids())))));
GRANT INSERT ON public.data_export_parts TO mados_app;

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.data_export_parts', 'dropped', 'An export made for the Account it leaves.');

CREATE INDEX platform_objects_data_exports ON public.platform_objects (created_at) WHERE kind = 'data-export' AND data ->> 'status' = 'running';

CREATE OR REPLACE FUNCTION public.platform_object_writers(p_kind text) RETURNS text[]
  LANGUAGE sql IMMUTABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
  SELECT coalesce((SELECT w.tools FROM (VALUES
    ('setting', ARRAY['settings.record-labels.set', 'retention.set', 'tracking.set', 'settings.general.set', 'notifications.defaults.set', 'send-limits.set', 'settings.business-hours.set', 'settings.gemini-search.set']),
    ('custom-value', ARRAY['custom-values.create', 'custom-values.update', 'custom-values.delete']),
    ('developer-app', ARRAY['developer-apps.create', 'developer-apps.update', 'developer-apps.secret.rotate', 'developer-apps.delete']),
    ('webhook-subscription', ARRAY['webhooks.subscriptions.create', 'webhooks.subscriptions.delete', 'webhooks.subscriptions.resume', 'apps.uninstall', 'keys.revoke', 'webhooks.dispatch.settle']),
    ('webhook-delivery', ARRAY['webhooks.dispatch.settle']),
    ('data-export', ARRAY['data-exports.start', 'data-exports.step']),
    ('activity-export', ARRAY['activity-log.export']),
    ('erasure-request', ARRAY['erasure-requests.create', 'erasure-requests.complete', 'erasure-requests.decline']),
    ('operator-access', ARRAY['operator-access.request']),
    ('own-provider', ARRAY['own-providers.connect', 'own-providers.numbers.choose', 'own-providers.check', 'own-providers.disconnect']),
    ('script', ARRAY['scripts.create', 'scripts.publish', 'scripts.rollback', 'scripts.switches.set']),
    ('script-source', ARRAY['scripts.create', 'scripts.publish']),
    ('scripts-all', ARRAY['scripts.switches.set']),
    ('sign-in', ARRAY['auth.mfa.require', 'auth.sso.connect', 'auth.sso.enforce', 'auth.sso.disconnect', 'auth.sso.keep', 'users.owner.invite', 'users.remove', 'users.restore', 'users.role.set', 'users.reach.set']),
    ('notification-text', ARRAY['notifications.send', 'notifications.dispatch.settle']),
    ('import', ARRAY['imports.start', 'imports.run', 'imports.remove', 'imports.sources.start', 'imports.resume']),
    ('import-connection', ARRAY['imports.sources.connect', 'imports.sources.disconnect', 'imports.sources.start', 'imports.run']),
    ('relay-connection', ARRAY['relay-connection.start', 'relay-connection.finish', 'relay-connection.disconnect', 'relay-connection.switch']),
    ('relay-backup', ARRAY['relay-backups.start', 'relay-backups.delete']),
    ('relay-own-payments', ARRAY['relay-payments.open']),
    ('later-auth-device', ARRAY['auth.device.sign-in', 'auth.device.sign-out']),
    ('later-notifications-push', ARRAY['notifications.push.register']),
    ('later-branded-apps', ARRAY['branded-apps.configure', 'branded-apps.build']),
    ('menu-layout', ARRAY['menu.layouts.create', 'menu.layouts.update', 'menu.layouts.delete', 'menu.layouts.assign']),
    ('menu-assignments', ARRAY['menu.layouts.assign']),
    ('announcement', ARRAY['announcements.create', 'announcements.update', 'announcements.publish', 'announcements.unpublish', 'announcements.delete'])
  ) AS w (kind, tools) WHERE w.kind = p_kind), ARRAY[]::text[])
$$;
