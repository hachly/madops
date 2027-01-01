-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION identity.host_client(p_host text, p_client_id text)
  RETURNS TABLE (surface text, audience text, app_client_id text)
  LANGUAGE plpgsql STABLE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
#variable_conflict use_column
BEGIN
  RETURN QUERY
    SELECT c.surface, c.audience, c.app_client_id FROM identity.clients c
    JOIN identity.hosts h ON h.account_id = c.account_id AND h.brand_id = c.brand_id AND h.host = c.host
    WHERE c.host = p_host AND c.client_id = p_client_id AND h.removed_at IS NULL;
END
$$;

CREATE OR REPLACE FUNCTION identity.subject_user(p_host text, p_subject text)
  RETURNS uuid
  LANGUAGE plpgsql STABLE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  RETURN (
    SELECT s.user_id FROM identity.subjects s
    JOIN identity.hosts h ON h.account_id = s.account_id
    WHERE h.host = p_host AND h.removed_at IS NULL AND s.subject = p_subject);
END
$$;
