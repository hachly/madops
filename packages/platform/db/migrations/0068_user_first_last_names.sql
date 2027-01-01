-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE public.users
  ADD COLUMN first_name text NOT NULL DEFAULT '',
  ADD COLUMN last_name text NOT NULL DEFAULT '',
  ADD COLUMN name_version bigint NOT NULL DEFAULT 1;

UPDATE public.users u
   SET first_name = btrim(left(coalesce((regexp_match(btrim(u.name), '^(\S+)'))[1], btrim(u.name)), 100)),
       last_name = btrim(left(coalesce((regexp_match(btrim(u.name), '^\S+\s+(.*)$'))[1], ''), 100));

ALTER TABLE public.users
  ADD CONSTRAINT users_first_name_shape CHECK (first_name = btrim(first_name) AND length(first_name) <= 100),
  ADD CONSTRAINT users_last_name_shape CHECK (last_name = btrim(last_name) AND length(last_name) <= 100);

CREATE FUNCTION tenancy.users_names() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_name text;
BEGIN
  NEW.first_name := btrim(coalesce(NEW.first_name, ''));
  NEW.last_name := btrim(coalesce(NEW.last_name, ''));
  IF TG_OP = 'UPDATE' AND NEW.first_name = OLD.first_name AND NEW.last_name = OLD.last_name AND NEW.name = OLD.name THEN
    RETURN NEW;
  END IF;
  IF (TG_OP = 'INSERT' AND (NEW.first_name <> '' OR NEW.last_name <> ''))
     OR (TG_OP = 'UPDATE' AND (NEW.first_name <> OLD.first_name OR NEW.last_name <> OLD.last_name)) THEN
    NEW.name := btrim(concat_ws(' ', nullif(NEW.first_name, ''), nullif(NEW.last_name, '')));
  ELSE
    v_name := btrim(NEW.name);
    NEW.first_name := btrim(left(coalesce((regexp_match(v_name, '^(\S+)'))[1], v_name), 100));
    NEW.last_name := btrim(left(coalesce((regexp_match(v_name, '^\S+\s+(.*)$'))[1], ''), 100));
  END IF;
  IF TG_OP = 'UPDATE' THEN
    NEW.name_version := OLD.name_version + 1;
  END IF;
  RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION tenancy.users_names() FROM PUBLIC;

CREATE TRIGGER users_names BEFORE INSERT OR UPDATE ON public.users
  FOR EACH ROW EXECUTE FUNCTION tenancy.users_names();
