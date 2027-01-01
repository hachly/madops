-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.conversations_text_volume(p_new_days integer, p_days integer)
  RETURNS TABLE (account_made timestamptz, first_day date, today date, counts integer[], per_day integer[])
  LANGUAGE sql STABLE SECURITY INVOKER SET search_path = pg_catalog, pg_temp
  AS $$ SELECT NULL::timestamptz, NULL::date, NULL::date, NULL::integer[], NULL::integer[] WHERE false $$;

CREATE OR REPLACE FUNCTION public.conversations_text_days_keep() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp
  AS $$ BEGIN RETURN NULL; END $$;
