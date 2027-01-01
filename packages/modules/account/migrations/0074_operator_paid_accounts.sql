-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION accounts_create_by_operator(p_name text, p_kind text, p_owner_email text, p_trial_days int, OUT made_account uuid, OUT made_brand uuid, OUT first_answer jsonb)
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  SELECT m.made_account, m.made_brand, m.first_answer INTO made_account, made_brand, first_answer
    FROM public.accounts_create_by_operator(p_name, p_kind, p_owner_email) m;
  IF made_brand IS NOT NULL AND p_trial_days IS NOT NULL THEN
    UPDATE public.accounts SET operator_trial_days = p_trial_days WHERE id = made_account;
  END IF;
END
$$;
REVOKE ALL ON FUNCTION accounts_create_by_operator(text, text, text, int) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION accounts_create_by_operator(text, text, text, int) TO mados_app;
