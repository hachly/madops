-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE ad_accounts ADD COLUMN sync_campaigns boolean NOT NULL DEFAULT true;
ALTER TABLE ad_accounts ADD COLUMN dataset_ref text;

ALTER TABLE ad_audiences ALTER COLUMN smart_list_id DROP NOT NULL;
ALTER TABLE ad_audiences ADD COLUMN source jsonb CHECK (source IS NULL OR jsonb_typeof(source) = 'object');

CREATE TABLE ad_templates (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  id uuid NOT NULL,
  name text NOT NULL CHECK (btrim(name) <> ''),
  network text NOT NULL,
  objective text NOT NULL,
  category text,
  tags text[] NOT NULL DEFAULT '{}',
  favorite boolean NOT NULL DEFAULT false,
  definition jsonb NOT NULL CHECK (jsonb_typeof(definition) = 'object'),
  created_by text NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  deleted_at timestamptz,
  version bigint NOT NULL DEFAULT 1 CHECK (version > 0),
  PRIMARY KEY (sub_account_id, account_id, id),
  FOREIGN KEY (sub_account_id, account_id) REFERENCES sub_accounts (id, account_id)
);

ALTER TABLE ad_templates ENABLE ROW LEVEL SECURITY;
ALTER TABLE ad_templates FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON ad_templates TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_in_scope ON ad_templates TO mados_app
  USING (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()))
  WITH CHECK (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()));
GRANT SELECT, INSERT, UPDATE ON ad_templates TO mados_app;

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.ad_templates', 'moves', 'The Sub-account''s ad templates go with it.');

ALTER TABLE ad_campaigns ADD COLUMN template_id uuid;
ALTER TABLE ad_campaigns ADD CONSTRAINT ad_campaigns_template FOREIGN KEY (sub_account_id, account_id, template_id) REFERENCES ad_templates (sub_account_id, account_id, id);
CREATE INDEX ad_campaigns_template ON ad_campaigns (sub_account_id, account_id, template_id) WHERE template_id IS NOT NULL;
