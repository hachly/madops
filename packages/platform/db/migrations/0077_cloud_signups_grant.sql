-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION tenancy.cloud_grant(p_account uuid, p_grant text, p_operator text, p_host text)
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
       AND g.data->'tools' IN ('["cloud.accounts.list","cloud.accounts.get","cloud.stuck.list","cloud.partners.list"]',
                               '["cloud.accounts.list","cloud.accounts.get","cloud.stuck.list","cloud.partners.list","cloud.signups.list"]')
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

CREATE FUNCTION tenancy.iso_ms(at timestamptz) RETURNS text
  LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
  AS $$ SELECT to_char(at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') $$;
REVOKE ALL ON FUNCTION tenancy.iso_ms(timestamptz) FROM PUBLIC, mados_app;
