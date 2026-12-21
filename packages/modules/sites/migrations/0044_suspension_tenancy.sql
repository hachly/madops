-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

-- contract: none the running release has no suspensions, and site_key is already unique on projects.
ALTER TABLE sites_projects ADD UNIQUE (sub_account_id, account_id, site_key);
ALTER TABLE sites_suspensions ADD COLUMN sub_account_id uuid, ADD COLUMN account_id uuid;

UPDATE sites_suspensions s SET sub_account_id = p.sub_account_id, account_id = p.account_id
FROM sites_projects p WHERE p.site_key = s.site_key;

ALTER TABLE sites_suspensions
  ALTER COLUMN sub_account_id SET NOT NULL,
  ALTER COLUMN account_id SET NOT NULL,
  ADD UNIQUE (sub_account_id, account_id, site_key),
  ADD FOREIGN KEY (sub_account_id, account_id, site_key)
    REFERENCES sites_projects (sub_account_id, account_id, site_key) DEFERRABLE INITIALLY IMMEDIATE;

ALTER POLICY own_site ON sites_suspensions
  USING (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()));
ALTER POLICY operator_only ON sites_suspensions
  USING (tenancy.principal_kind() = 'operator' AND tenancy.account_id() = tenancy.install_account_id() AND tenancy.sub_account_id() IS NULL)
  WITH CHECK (tenancy.principal_kind() = 'operator' AND tenancy.account_id() = tenancy.install_account_id() AND tenancy.sub_account_id() IS NULL);

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.sites_suspensions', 'moves', 'A Site stays suspended when its Sub-account moves.');
