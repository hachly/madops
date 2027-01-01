-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE slack_connections RENAME TO integration_connections;
ALTER TABLE integration_connections RENAME COLUMN channels TO places;
ALTER TABLE integration_connections RENAME COLUMN channel_ids TO place_ids;
ALTER TABLE integration_connections ADD COLUMN provider text NOT NULL DEFAULT 'slack' CHECK (provider ~ '^[a-z][a-z0-9-]{0,39}$');
ALTER TABLE integration_connections ADD COLUMN token_turn bigint NOT NULL DEFAULT 0;
ALTER TABLE integration_connections ADD COLUMN refresh_until timestamptz;
CREATE INDEX integration_connections_workspace ON integration_connections (provider, workspace) WHERE status = 'connected';

ALTER TABLE slack_posts RENAME TO integration_results;
ALTER TABLE integration_results RENAME COLUMN channel TO place;

UPDATE tenancy.move_rules SET relation = 'public.integration_connections', why = 'The Sub-account''s connected work apps and what was made in them go with it.' WHERE relation = 'public.slack_connections';
UPDATE tenancy.move_rules SET relation = 'public.integration_results', why = 'The Sub-account''s connected work apps and what was made in them go with it.' WHERE relation = 'public.slack_posts';

CREATE VIEW slack_connections WITH (security_invoker = true) AS
  SELECT sub_account_id, account_id, id, workspace, places AS channels, status, connected_by, connected_at, version, token_secret_id, workspace_name, place_ids AS channel_ids
  FROM integration_connections WHERE provider = 'slack';
GRANT SELECT, INSERT, UPDATE ON slack_connections TO mados_app;

CREATE VIEW slack_posts WITH (security_invoker = true) AS
  SELECT sub_account_id, account_id, id, connection_id, place AS channel, link, posted_by_kind, posted_by_id, posted_at
  FROM integration_results;
GRANT SELECT, INSERT ON slack_posts TO mados_app;

CREATE OR REPLACE FUNCTION public.integrations_connection_change(p_id uuid, p_secret_id uuid) RETURNS boolean
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
BEGIN
  IF NOT (permissions.caller_runs_tool_of('integrations') OR (p_secret_id IS NULL AND t.principal_kind = 'workflow' AND EXISTS (
        SELECT 1 FROM tenancy.provider_connections c
         WHERE c.account_id = t.account_id AND c.id = p_id AND c.module = 'integrations' AND c.revoked_at IS NULL
           AND c.sub_account_id = ANY (t.sub_account_ids)
           AND EXISTS (SELECT 1 FROM public.integration_connections s
                        WHERE s.sub_account_id = c.sub_account_id AND s.account_id = c.account_id AND s.provider = c.provider
                          AND c.ref IN (s.workspace, s.workspace || ' ' || s.sub_account_id) AND s.status = 'revoked')
           AND NOT EXISTS (SELECT 1 FROM public.integration_connections s
                            WHERE s.sub_account_id = c.sub_account_id AND s.account_id = c.account_id AND s.provider = c.provider
                              AND c.ref IN (s.workspace, s.workspace || ' ' || s.sub_account_id) AND s.status = 'connected')))) THEN
    RAISE EXCEPTION 'only a call that runs an integrations tool its caller may take, or a workflow taking a revoked connection away, changes this connection' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN tenancy.provider_connection_change(p_id, p_secret_id, 'integrations');
END
$$;
