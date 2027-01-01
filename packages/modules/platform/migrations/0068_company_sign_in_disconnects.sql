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
    ('own-provider', ARRAY['own-providers.connect', 'own-providers.check', 'own-providers.disconnect']),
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

CREATE FUNCTION public.platform_company_sign_in_domains(p_data jsonb) RETURNS jsonb
  LANGUAGE sql IMMUTABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
  SELECT coalesce(CASE WHEN p_data ? 'connectedBefore' THEN p_data -> 'emailDomains' ELSE p_data -> 'provenDomains' END, '[]'::jsonb)
$$;
REVOKE ALL ON FUNCTION public.platform_company_sign_in_domains(jsonb) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.platform_company_sign_in_domains(jsonb) TO mados_app;

CREATE FUNCTION public.platform_company_sign_in_ended() RETURNS trigger
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  UPDATE public.users u
     SET sessions_ended_at = greatest(coalesce(u.sessions_ended_at, '-infinity'), date_trunc('second', clock_timestamp()) + interval '1 second'), permission_version = u.permission_version + 1
   WHERE u.account_id = OLD.account_id AND u.deactivated_at IS NULL
     AND public.platform_company_sign_in_domains(OLD.data) ? lower(substring(u.email::text FROM '[^@]*$'));
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION public.platform_company_sign_in_ended() FROM PUBLIC;

CREATE TRIGGER platform_company_sign_in_disconnected
  AFTER UPDATE ON public.platform_objects
  FOR EACH ROW
  WHEN (OLD.kind = 'sign-in' AND OLD.data ->> 'what' = 'sso' AND OLD.deleted_at IS NULL AND NEW.deleted_at IS NOT NULL)
  EXECUTE FUNCTION public.platform_company_sign_in_ended();
CREATE TRIGGER platform_company_sign_in_removed
  AFTER DELETE ON public.platform_objects
  FOR EACH ROW
  WHEN (OLD.kind = 'sign-in' AND OLD.data ->> 'what' = 'sso' AND OLD.deleted_at IS NULL)
  EXECUTE FUNCTION public.platform_company_sign_in_ended();

CREATE FUNCTION public.platform_company_sign_in_decide(p_id uuid, p_disconnect boolean) RETURNS SETOF public.platform_objects
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_xact xid8 := pg_current_xact_id_if_assigned();
BEGIN
  IF t.account_id IS NULL OR NOT EXISTS (
    SELECT 1 FROM public.account_user_roles r JOIN public.users u ON u.account_id = r.account_id AND u.id = r.user_id
     WHERE r.account_id = t.account_id AND r.user_id = permissions.caller_user() AND r.built_in = 'owner' AND u.deactivated_at IS NULL
  ) OR NOT EXISTS (
    SELECT 1 FROM tenancy.call_claims c
     WHERE c.backend = pg_backend_pid() AND c.xact = v_xact AND c.place = tenancy.claim_place(t)
       AND c.tool = ANY (public.platform_object_writers('sign-in'))
       AND permissions.caller_may_tool(c.tool)
  ) THEN
    RAISE EXCEPTION 'only an Owner disconnects or keeps a company sign-in' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN QUERY
    UPDATE public.platform_objects o
       SET deleted_at = CASE WHEN p_disconnect THEN now() END,
           data = CASE WHEN p_disconnect THEN o.data ELSE o.data || '{"kept": true}'::jsonb END,
           version = o.version + 1, updated_at = now()
     WHERE o.account_id = t.account_id AND o.id = p_id AND o.kind = 'sign-in' AND o.data ->> 'what' = 'sso' AND o.deleted_at IS NULL
    RETURNING o.*;
END
$$;
REVOKE ALL ON FUNCTION public.platform_company_sign_in_decide(uuid, boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.platform_company_sign_in_decide(uuid, boolean) TO mados_app;

CREATE FUNCTION public.platform_company_sign_in_proven(p_id uuid, p_domains text[]) RETURNS SETOF public.platform_objects
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_xact xid8 := pg_current_xact_id_if_assigned();
BEGIN
  IF t.account_id IS NULL OR (t.principal_kind IS DISTINCT FROM 'system' AND NOT EXISTS (
    SELECT 1 FROM tenancy.call_claims c
     WHERE c.backend = pg_backend_pid() AND c.xact = v_xact AND c.place = tenancy.claim_place(t)
       AND c.tool = 'auth.sso.check' AND permissions.caller_may_tool(c.tool)
  )) THEN
    RAISE EXCEPTION 'only the check of a company sign-in''s domains records them' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN QUERY
    UPDATE public.platform_objects o
       SET data = o.data || jsonb_build_object('provenDomains', (
             SELECT coalesce(jsonb_agg(d.name ORDER BY d.n), '[]'::jsonb) FROM jsonb_array_elements_text(o.data -> 'emailDomains') WITH ORDINALITY AS d (name, n)
              WHERE d.name = ANY (p_domains) OR coalesce(o.data -> 'provenDomains', '[]'::jsonb) ? d.name)),
           version = o.version + 1, updated_at = now()
     WHERE o.account_id = t.account_id AND o.id = p_id AND o.kind = 'sign-in' AND o.data ->> 'what' = 'sso' AND o.deleted_at IS NULL
    RETURNING o.*;
END
$$;
REVOKE ALL ON FUNCTION public.platform_company_sign_in_proven(uuid, text[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.platform_company_sign_in_proven(uuid, text[]) TO mados_app;

CREATE OR REPLACE FUNCTION recovery.platform_apply(p_entry jsonb) RETURNS void
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_account uuid := (p_entry->>'accountId')::uuid;
  v_ref jsonb := coalesce(p_entry->'ref', '{}'::jsonb);
BEGIN
  CASE p_entry->>'eventType'
    WHEN 'keys.revoked' THEN
      UPDATE public.platform_objects SET data = jsonb_set(data, '{status}', '"revoked"')
       WHERE account_id = v_account AND kind = 'key' AND id = (v_ref->>'keyId')::uuid AND data->>'status' IS DISTINCT FROM 'revoked';
    WHEN 'grants.revoked' THEN
      UPDATE public.platform_objects SET data = jsonb_set(data, '{status}', '"revoked"')
       WHERE account_id = v_account AND kind = 'grant' AND id = (v_ref->>'grantId')::uuid AND data->>'status' = 'active';
    WHEN 'apps.uninstalled' THEN
      UPDATE public.platform_objects SET data = jsonb_set(data, '{status}', '"uninstalled"')
       WHERE account_id = v_account AND kind = 'app' AND id = (v_ref->>'appId')::uuid AND data->>'status' IS DISTINCT FROM 'uninstalled';
    WHEN 'users.removed' THEN
      UPDATE public.users SET deactivated_at = coalesce((v_ref->>'removedAt')::timestamptz, (p_entry->>'at')::timestamptz, now())
       WHERE account_id = v_account AND id = (v_ref->>'userId')::uuid AND deactivated_at IS NULL;
      UPDATE public.platform_objects SET data = jsonb_set(data, '{status}', '"ended"')
       WHERE account_id = v_account AND kind = 'grant' AND data->>'sponsorId' = v_ref->>'userId' AND data->>'status' = 'active';
    WHEN 'operator-access.revoked' THEN
      UPDATE tenancy.operator_access SET revoked_at = coalesce(revoked_at, (p_entry->>'at')::timestamptz, now())
       WHERE account_id = v_account AND id = (v_ref->>'accessId')::uuid;
      UPDATE public.platform_objects SET data = jsonb_set(data, '{status}', '"revoked"')
       WHERE account_id = v_account AND kind = 'operator-access' AND id = (v_ref->>'accessId')::uuid AND data->>'status' IS DISTINCT FROM 'revoked';
    WHEN 'keys.rotated' THEN
      UPDATE public.platform_objects
         SET data = data || jsonb_build_object('secretHash', v_ref->>'secretHash', 'previousSecretHash', v_ref->>'previousSecretHash',
                                               'previousValidUntil', v_ref->>'previousValidUntil', 'lastFour', v_ref->>'lastFour')
       WHERE account_id = v_account AND kind = 'key' AND id = (v_ref->>'keyId')::uuid AND coalesce(v_ref->>'secretHash', '') <> ''
         AND data->>'secretHash' IS DISTINCT FROM v_ref->>'secretHash' AND data->>'status' IS DISTINCT FROM 'revoked';
    WHEN 'developer-apps.secret.rotated' THEN
      UPDATE public.platform_objects SET data = jsonb_set(data, '{clientSecretHash}', to_jsonb(v_ref->>'clientSecretHash'))
       WHERE account_id = v_account AND kind = 'developer-app' AND id = (v_ref->>'developerAppId')::uuid AND coalesce(v_ref->>'clientSecretHash', '') <> ''
         AND data->>'clientSecretHash' IS DISTINCT FROM v_ref->>'clientSecretHash';
    WHEN 'auth.sso.disconnected' THEN
      UPDATE public.platform_objects SET deleted_at = coalesce((p_entry->>'at')::timestamptz, now()), version = version + 1
       WHERE account_id = v_account AND kind = 'sign-in' AND id = (v_ref->>'connectionId')::uuid AND data->>'what' = 'sso' AND deleted_at IS NULL;
    ELSE
      NULL;
  END CASE;
END
$$;

INSERT INTO recovery.journal_types (event_type, kind, applier, why) VALUES
  ('auth.sso.disconnected', 'revocation', 'recovery.platform_apply(jsonb)', 'A disconnected company sign-in stays disconnected: no restore lets anyone in through it again.');

INSERT INTO engine.due_tools (tool, why, planned_by) VALUES
  ('auth.sso.recheck', 'Looks again for the DNS record that proves a company sign-in''s email domain.', '{auth.sso.connect}');

UPDATE public.platform_objects o
   SET data = o.data || jsonb_build_object('connectedBefore', to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')) || coalesce((
         SELECT jsonb_build_object('connectedBy', maker.id)
           FROM (SELECT coalesce(e.on_behalf_of, e.principal_id) AS id
                   FROM public.activity_log_lines l JOIN public.activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
                  WHERE l.account_id = o.account_id AND l.sub_account_id IS NULL AND l.record_kind = 'platform.sign-in' AND l.record_id = o.id
                  ORDER BY e.at, e.id LIMIT 1) AS made
           JOIN public.users maker ON maker.account_id = o.account_id AND maker.id::text = made.id), '{}'::jsonb),
       version = o.version + 1
 WHERE o.kind = 'sign-in' AND o.data ->> 'what' = 'sso';
