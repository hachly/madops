-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE affiliate_contact_merges ADD COLUMN moved jsonb NOT NULL DEFAULT '{}';
COMMENT ON COLUMN affiliate_contact_merges.moved IS 'Per table with a "moves" rule in tenancy.merge_rules: the keys of the rows this merge took to the kept Contact. Taking the merge back returns them.';

CREATE FUNCTION public.contact_rows_follow_merge() RETURNS trigger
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
REVOKE ALL ON FUNCTION public.contact_rows_follow_merge() FROM PUBLIC;

CREATE TRIGGER contact_rows_follow_merge AFTER INSERT OR UPDATE OF kept_id OR DELETE ON affiliate_contact_merges
  FOR EACH ROW EXECUTE FUNCTION public.contact_rows_follow_merge();

CREATE FUNCTION public.contact_kept(p_sub_account uuid, p_account uuid, p_contact uuid) RETURNS uuid
  LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
    WITH RECURSIVE held AS (
      SELECT p_contact AS id, 0 AS steps
      UNION ALL
      SELECT m.kept_id, h.steps + 1 FROM held h
        JOIN public.affiliate_contact_merges m ON m.sub_account_id = p_sub_account AND m.account_id = p_account AND m.merged_id = h.id
       WHERE h.steps < 100 AND NOT EXISTS (
         SELECT 1 FROM public.records r WHERE r.sub_account_id = p_sub_account AND r.account_id = p_account AND r.id = h.id AND r.deleted_at IS NULL))
    SELECT id FROM held ORDER BY steps DESC LIMIT 1
  $$;
REVOKE ALL ON FUNCTION public.contact_kept(uuid, uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.contact_kept(uuid, uuid, uuid) TO mados_app;

DO $$
DECLARE
  m record;
BEGIN
  FOR m IN
    SELECT a.sub_account_id, a.account_id, a.id FROM public.affiliate_contact_merges a
     WHERE NOT EXISTS (SELECT 1 FROM public.records r WHERE r.sub_account_id = a.sub_account_id AND r.account_id = a.account_id AND r.id = a.merged_id AND r.deleted_at IS NULL)
     ORDER BY a.id
  LOOP
    UPDATE public.affiliate_contact_merges a SET kept_id = a.kept_id WHERE a.sub_account_id = m.sub_account_id AND a.account_id = m.account_id AND a.id = m.id;
  END LOOP;
END
$$;
