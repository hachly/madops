-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE account_creations
  ADD COLUMN country text CHECK (country ~ '^[A-Z]{2}$'),
  ADD COLUMN method text CHECK (method IN ('email', 'google', 'microsoft', 'apple'));

CREATE FUNCTION accounts_creation_origin(p_country text, p_method text) RETURNS void
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_made uuid := tenancy.created_account();
  v_from uuid := tenancy.created_from();
BEGIN
  IF v_made IS NULL OR v_from IS NULL THEN
    RAISE EXCEPTION 'only the transaction that created an Account records where it signed up' USING ERRCODE = 'insufficient_privilege';
  END IF;
  UPDATE public.account_creations c SET country = p_country, method = p_method
   WHERE c.account_id = v_from AND c.id = v_made AND c.made_by = 'signup' AND c.answer IS NULL;
END
$$;
REVOKE ALL ON FUNCTION accounts_creation_origin(text, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION accounts_creation_origin(text, text) TO mados_app;

UPDATE account_creations c
   SET country = CASE WHEN e.data->>'country' ~ '^[A-Z]{2}$' THEN e.data->>'country' END,
       method = CASE WHEN e.data->>'emailFrom' IN ('typed', 'email-code') THEN 'email'
                     WHEN e.data->>'emailFrom' IN ('google', 'microsoft', 'apple') THEN e.data->>'emailFrom' END
  FROM outbox_events e
 WHERE e.event_type = 'accounts.created' AND e.account_id = c.id AND c.made_by = 'signup';
