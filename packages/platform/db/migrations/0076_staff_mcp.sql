-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION tenancy.cloud_grant(p_account uuid, p_grant text, p_operator text, p_host text)
  RETURNS TABLE (client_id text, front_client_id text, created_at timestamptz, expires_at timestamptz)
  LANGUAGE plpgsql STABLE SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  RETURN QUERY
    SELECT c.service_client_id, c.front_client_id, g.created_at, (g.data->>'expiresAt')::timestamptz
      FROM public.platform_objects g
      JOIN public.users u ON u.account_id = g.account_id AND u.id = g.user_id AND u.deactivated_at IS NULL
      JOIN identity.mcp_clients c ON c.account_id = g.account_id AND c.host = p_host AND c.service_client_id = g.data->>'clientId'
      JOIN public.activity_log_lines l ON l.account_id = g.account_id AND l.sub_account_id IS NULL
        AND l.record_kind = 'platform.grant' AND l.record_id = g.id AND l.version_before IS NULL
      JOIN public.activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id AND e.action = 'auth.connect.approve'
        AND e.principal_kind = 'user' AND e.principal_id = p_operator AND e.on_behalf_of IS NULL
     WHERE g.account_id = p_account AND p_account = tenancy.install_account_id() AND g.id = p_grant::uuid
       AND g.kind = 'grant' AND g.deleted_at IS NULL AND g.sub_account_id IS NULL
       AND (u.sessions_ended_at IS NULL OR u.sessions_ended_at < g.created_at)
       AND u.id::text = p_operator AND g.data->>'sponsorId' = p_operator
       AND g.data @> '{"status":"active","accountScope":true,"access":"read-draft"}'
       AND g.data->'tools' = '["cloud.accounts.list","cloud.accounts.get","cloud.stuck.list","cloud.partners.list"]'
       AND g.data->'subAccountIds' = '[]' AND g.data->'withoutTools' = '[]' AND NOT g.data ? 'heldSince'
       AND CASE WHEN l.after = g.data || jsonb_build_object('userId', g.user_id, 'subAccountId', NULL, 'deletedAt', NULL)
                THEN (g.data->>'expiresAt')::timestamptz > statement_timestamp() ELSE false END
       AND (c.front_client_id IS NOT NULL OR NOT EXISTS (
         SELECT 1 FROM public.platform_objects newer
          WHERE newer.account_id = g.account_id AND newer.user_id = g.user_id AND newer.kind = 'grant'
            AND newer.data->>'clientId' = c.service_client_id AND newer.created_at > g.created_at
       ));
END
$$;
REVOKE ALL ON FUNCTION tenancy.cloud_grant(uuid, text, text, text) FROM PUBLIC, mados_app;

CREATE OR REPLACE FUNCTION tenancy.require_cloud_operator() RETURNS void
  LANGUAGE plpgsql STABLE SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
BEGIN
  IF t.account_id = tenancy.install_account_id() AND t.sub_account_id IS NULL THEN
    IF t.principal_kind = 'operator' AND t.on_behalf_of IS NULL THEN
      RETURN;
    END IF;
    IF t.principal_kind = 'connected-assistant' AND EXISTS (
      SELECT 1 FROM tenancy.grant_claims g
       WHERE g.backend = pg_backend_pid() AND g.xact = pg_current_xact_id_if_assigned()
         AND g.claim->>'cloud' = t.principal_id AND g.claim->>'operator' = t.on_behalf_of
    ) THEN
      IF EXISTS (SELECT 1 FROM tenancy.cloud_grant(t.account_id, t.principal_id, t.on_behalf_of, current_setting('mados.request_host', true))) THEN
        RETURN;
      END IF;
    END IF;
  END IF;
  RAISE EXCEPTION 'Cloud overview requires a staff Operator' USING ERRCODE = 'insufficient_privilege';
END
$$;
