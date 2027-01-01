-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION phone.number_cap() RETURNS TABLE (cap integer, held integer, lifts_at timestamptz)
  LANGUAGE sql STABLE SECURITY INVOKER SET search_path = pg_catalog, pg_temp
  AS $$ SELECT NULL::integer, NULL::integer, NULL::timestamptz WHERE false $$;
