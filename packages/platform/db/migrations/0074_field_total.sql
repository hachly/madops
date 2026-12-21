-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

-- Keep the live index's left-to-right arithmetic and leave non-finite totals unindexed.
CREATE FUNCTION tenancy.field_total(terms double precision[], subtract boolean) RETURNS double precision
  LANGUAGE plpgsql IMMUTABLE STRICT
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  total double precision := terms[1];
BEGIN
  FOR i IN 2..cardinality(terms) LOOP
    total := CASE WHEN subtract THEN total - terms[i] ELSE total + terms[i] END;
  END LOOP;
  RETURN total;
EXCEPTION WHEN numeric_value_out_of_range THEN
  RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION tenancy.field_total(double precision[], boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION tenancy.field_total(double precision[], boolean) TO mados_app;
