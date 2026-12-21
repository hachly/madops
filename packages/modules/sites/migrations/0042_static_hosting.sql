-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE sites_suspensions (
  site_key text PRIMARY KEY,
  suspended boolean NOT NULL,
  reason text NOT NULL
);
ALTER TABLE sites_suspensions ENABLE ROW LEVEL SECURITY;
ALTER TABLE sites_suspensions FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON sites_suspensions TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY operator_only ON sites_suspensions TO mados_app
  USING (tenancy.principal_kind() = 'operator' AND tenancy.account_id() = tenancy.install_account_id())
  WITH CHECK (tenancy.principal_kind() = 'operator' AND tenancy.account_id() = tenancy.install_account_id());
CREATE POLICY own_site ON sites_suspensions FOR SELECT TO mados_app
  USING (EXISTS (SELECT 1 FROM sites_projects p WHERE p.site_key = sites_suspensions.site_key));
GRANT SELECT, INSERT, UPDATE ON sites_suspensions TO mados_app;

CREATE TABLE sites_transfer (
  sub_account_id uuid PRIMARY KEY,
  account_id uuid NOT NULL,
  day date NOT NULL,
  bytes bigint NOT NULL,
  FOREIGN KEY (sub_account_id, account_id) REFERENCES sub_accounts (id, account_id)
);
ALTER TABLE sites_transfer ENABLE ROW LEVEL SECURITY;
ALTER TABLE sites_transfer FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON sites_transfer TO mados_migrator USING (true) WITH CHECK (true);
INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.sites_transfer', 'moves', 'Daily traffic follows the Sub-account.');

ALTER TABLE sites_versions ADD COLUMN hosting_bytes bigint NOT NULL DEFAULT 0;
ALTER TABLE sites_builds ADD COLUMN hosting_bytes bigint NOT NULL DEFAULT 0;
ALTER TABLE sites_previews ADD COLUMN hosting_bytes bigint NOT NULL DEFAULT 0;

CREATE FUNCTION sites_storage_problem(sub_id uuid, owner_id uuid, site_id uuid, extra bigint, reserve boolean DEFAULT true)
RETURNS text LANGUAGE plpgsql AS $$
DECLARE
  used bigint;
  own bigint;
BEGIN
  IF reserve THEN
    PERFORM pg_advisory_xact_lock(hashtextextended('sites-storage:' || sub_id, 0));
  END IF;
  SELECT sum(n), sum(n) FILTER (WHERE project_id = site_id) INTO used, own FROM (
    SELECT project_id, hosting_bytes AS n FROM sites_versions WHERE sub_account_id = sub_id AND account_id = owner_id AND hosting_bytes > 0
    UNION ALL SELECT project_id, hosting_bytes FROM sites_builds WHERE sub_account_id = sub_id AND account_id = owner_id AND hosting_bytes > 0
    UNION ALL SELECT project_id, hosting_bytes FROM sites_previews WHERE sub_account_id = sub_id AND account_id = owner_id AND hosting_bytes > 0 AND expires_at > now()
  ) kept;
  IF coalesce(own, 0) + extra > 250000000 THEN RETURN 'This Site would exceed 250 MB of stored versions, builds and previews.'; END IF;
  IF coalesce(used, 0) + extra > 1000000000 THEN RETURN 'This Sub-account would exceed 1 GB of stored Sites.'; END IF;
  RETURN NULL;
END
$$;

CREATE FUNCTION sites_stored_bytes(files jsonb) RETURNS bigint LANGUAGE sql IMMUTABLE AS $$
  SELECT octet_length(files::text) + coalesce(((files->>'static.upload')::jsonb->>'rawBytes')::bigint, 0)
$$;

CREATE FUNCTION sites_measure_upload() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
  problem text;
BEGIN
  IF NEW.files ? 'static.upload' OR (NEW.files->'_site.json'->>'body')::jsonb->>'static' = 'true' THEN
    NEW.hosting_bytes := sites_stored_bytes(NEW.files);
    problem := sites_storage_problem(NEW.sub_account_id, NEW.account_id, NEW.project_id, NEW.hosting_bytes);
    IF problem IS NOT NULL THEN RAISE EXCEPTION '%', problem; END IF;
    UPDATE sites_previews SET files = '{}'::jsonb
      WHERE sub_account_id = NEW.sub_account_id AND account_id = NEW.account_id AND hosting_bytes > 0 AND expires_at <= now();
  ELSE
    NEW.hosting_bytes := 0;
  END IF;
  RETURN NEW;
END
$$;

CREATE TRIGGER measure_upload BEFORE INSERT OR UPDATE OF files ON sites_versions FOR EACH ROW EXECUTE FUNCTION sites_measure_upload();
CREATE TRIGGER measure_upload BEFORE INSERT OR UPDATE OF files ON sites_builds FOR EACH ROW EXECUTE FUNCTION sites_measure_upload();
CREATE TRIGGER measure_upload BEFORE INSERT OR UPDATE OF files ON sites_previews FOR EACH ROW EXECUTE FUNCTION sites_measure_upload();
