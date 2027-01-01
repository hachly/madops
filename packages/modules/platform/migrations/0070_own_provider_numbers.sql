-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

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
    ('data-export', ARRAY['data-exports.start']),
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
