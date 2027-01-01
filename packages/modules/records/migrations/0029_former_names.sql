-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE tags ADD COLUMN former_names text[] NOT NULL DEFAULT '{}';
ALTER TABLE field_definitions ADD COLUMN former_options jsonb NOT NULL DEFAULT '{}';

CREATE FUNCTION public.tags_keep_former_name() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  NEW.former_names := ARRAY(SELECT DISTINCT n FROM unnest(OLD.former_names || lower(OLD.name)) n WHERE n <> lower(NEW.name));
  RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION public.tags_keep_former_name() FROM PUBLIC;
CREATE TRIGGER tags_keep_former_name BEFORE UPDATE OF name ON tags
  FOR EACH ROW WHEN (lower(OLD.name) <> lower(NEW.name) AND OLD.former_names = NEW.former_names) EXECUTE FUNCTION public.tags_keep_former_name();

CREATE FUNCTION public.tag_called(p_sub_account uuid, p_account uuid, p_name text) RETURNS uuid
  LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT t.id FROM public.tags t
     WHERE t.sub_account_id = p_sub_account AND t.account_id = p_account AND t.deleted_at IS NULL
       AND (lower(t.name) = lower(p_name) OR lower(p_name) = ANY (t.former_names))
     ORDER BY lower(t.name) <> lower(p_name), t.version DESC, t.id LIMIT 1
$$;
REVOKE ALL ON FUNCTION public.tag_called(uuid, uuid, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.tag_called(uuid, uuid, text) TO mados_app;
