-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.contact_rows_follow_merge() RETURNS trigger
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  r record;
  v_key text;
  v_keys jsonb;
  v_moved jsonb := '{}';
BEGIN
  FOR r IN SELECT m.relation, m.col, to_regclass(m.relation) AS rel FROM tenancy.merge_rules m WHERE m.rule = 'moves' ORDER BY m.relation LOOP
    CONTINUE WHEN r.rel IS NULL;
    SELECT string_agg(format('t.%I::text', a.attname), ' || '' '' || ' ORDER BY k.ord) INTO v_key
      FROM pg_index i, unnest(i.indkey::int2[]) WITH ORDINALITY k(attnum, ord), pg_attribute a
     WHERE i.indrelid = r.rel AND i.indisprimary AND a.attrelid = r.rel AND a.attnum = k.attnum AND a.attname NOT IN ('sub_account_id', 'account_id', r.col);
    EXECUTE format('SELECT 1 FROM %s t WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.%I = ANY ($3) ORDER BY (%s) COLLATE "C" FOR NO KEY UPDATE', r.rel, r.col, coalesce(v_key, ''''''))
      USING coalesce(NEW.sub_account_id, OLD.sub_account_id), coalesce(NEW.account_id, OLD.account_id), ARRAY[OLD.kept_id, NEW.merged_id];
    IF TG_OP <> 'INSERT' AND OLD.moved ? r.relation THEN
      EXECUTE format('UPDATE %s t SET %2$I = $4 WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.%2$I = $3 AND $5 ? (%3$s)', r.rel, r.col, coalesce(v_key, ''''''))
        USING OLD.sub_account_id, OLD.account_id, OLD.kept_id, OLD.merged_id, OLD.moved -> r.relation;
    END IF;
    IF TG_OP <> 'DELETE' THEN
      EXECUTE format('WITH gone AS (UPDATE %s t SET %2$I = $4 WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.%2$I = $3%4$s RETURNING %3$s AS key) SELECT jsonb_agg(key) FROM gone',
          r.rel, r.col, coalesce(v_key, ''''''),
          CASE WHEN v_key IS NULL THEN format(' AND NOT EXISTS (SELECT 1 FROM %s k WHERE k.sub_account_id = $1 AND k.account_id = $2 AND k.%I = $4)', r.rel, r.col) ELSE '' END)
        INTO v_keys USING NEW.sub_account_id, NEW.account_id, NEW.merged_id, NEW.kept_id;
      IF v_keys IS NOT NULL THEN
        v_moved := v_moved || jsonb_build_object(r.relation, v_keys);
      END IF;
    END IF;
  END LOOP;
  IF TG_OP <> 'DELETE' THEN
    UPDATE public.affiliate_contact_merges SET moved = v_moved
     WHERE sub_account_id = NEW.sub_account_id AND account_id = NEW.account_id AND merged_id = NEW.merged_id;
  END IF;
  RETURN NULL;
END
$$;
