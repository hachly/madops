-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE ad_campaigns (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  id uuid NOT NULL,
  ad_account_id uuid NOT NULL,
  name text NOT NULL CHECK (btrim(name) <> ''),
  objective text NOT NULL,
  budget jsonb NOT NULL CHECK (jsonb_typeof(budget) = 'object'),
  external_ref text,
  delivery text NOT NULL DEFAULT 'draft' CHECK (delivery IN ('draft', 'in-review', 'active', 'paused', 'rejected', 'ended')),
  delivery_reason text,
  outside boolean NOT NULL DEFAULT false,
  synced jsonb,
  changed_here jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(changed_here) = 'object'),
  conflict jsonb,
  synced_at timestamptz,
  notes text NOT NULL DEFAULT '',
  created_by text NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  deleted_at timestamptz,
  version bigint NOT NULL DEFAULT 1 CHECK (version > 0),
  PRIMARY KEY (sub_account_id, account_id, id),
  FOREIGN KEY (sub_account_id, account_id, ad_account_id) REFERENCES ad_accounts (sub_account_id, account_id, id)
);
CREATE UNIQUE INDEX ad_campaigns_external ON ad_campaigns (sub_account_id, account_id, ad_account_id, external_ref) WHERE external_ref IS NOT NULL;

CREATE TABLE ad_sets (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  id uuid NOT NULL,
  ad_campaign_id uuid NOT NULL,
  ad_account_id uuid NOT NULL,
  name text NOT NULL CHECK (btrim(name) <> ''),
  audience_id uuid,
  page_ref text,
  starts_at timestamptz,
  ends_at timestamptz,
  targeting jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(targeting) = 'object'),
  external_ref text,
  delivery text NOT NULL DEFAULT 'draft' CHECK (delivery IN ('draft', 'in-review', 'active', 'paused', 'rejected', 'ended')),
  delivery_reason text,
  outside boolean NOT NULL DEFAULT false,
  synced jsonb,
  changed_here jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(changed_here) = 'object'),
  conflict jsonb,
  synced_at timestamptz,
  created_by text NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  deleted_at timestamptz,
  version bigint NOT NULL DEFAULT 1 CHECK (version > 0),
  PRIMARY KEY (sub_account_id, account_id, id),
  FOREIGN KEY (sub_account_id, account_id, ad_campaign_id) REFERENCES ad_campaigns (sub_account_id, account_id, id),
  FOREIGN KEY (sub_account_id, account_id, ad_account_id) REFERENCES ad_accounts (sub_account_id, account_id, id),
  FOREIGN KEY (sub_account_id, account_id, audience_id) REFERENCES ad_audiences (sub_account_id, account_id, id)
);
CREATE UNIQUE INDEX ad_sets_external ON ad_sets (sub_account_id, account_id, ad_account_id, external_ref) WHERE external_ref IS NOT NULL;
CREATE INDEX ad_sets_campaign ON ad_sets (sub_account_id, account_id, ad_campaign_id);

ALTER TABLE ads ADD COLUMN ad_set_id uuid;
ALTER TABLE ads ADD CONSTRAINT ads_ad_set FOREIGN KEY (sub_account_id, account_id, ad_set_id) REFERENCES ad_sets (sub_account_id, account_id, id);
CREATE INDEX ads_ad_set ON ads (sub_account_id, account_id, ad_set_id) WHERE ad_set_id IS NOT NULL;

ALTER TABLE ad_days ADD COLUMN leads bigint NOT NULL DEFAULT 0 CHECK (leads >= 0);
ALTER TABLE ad_days ADD COLUMN conversions bigint NOT NULL DEFAULT 0 CHECK (conversions >= 0);

CREATE TABLE ad_rules (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  id uuid NOT NULL,
  ad_account_id uuid NOT NULL,
  name text NOT NULL CHECK (btrim(name) <> ''),
  level text NOT NULL CHECK (level IN ('campaign', 'ad-set', 'ad')),
  target_ids uuid[] NOT NULL DEFAULT '{}',
  metric text NOT NULL CHECK (metric IN ('cost-per-lead', 'cost-per-conversion', 'cpc', 'ctr', 'spend', 'leads', 'conversions', 'clicks', 'impressions')),
  op text NOT NULL CHECK (op IN ('above', 'below')),
  value numeric NOT NULL CHECK (value >= 0),
  days integer NOT NULL CHECK (days BETWEEN 1 AND 90),
  action text NOT NULL CHECK (action IN ('pause', 'notify')),
  active boolean NOT NULL DEFAULT true,
  last_run jsonb,
  set_by text NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  deleted_at timestamptz,
  version bigint NOT NULL DEFAULT 1 CHECK (version > 0),
  PRIMARY KEY (sub_account_id, account_id, id),
  FOREIGN KEY (sub_account_id, account_id, ad_account_id) REFERENCES ad_accounts (sub_account_id, account_id, id)
);

DO $$
DECLARE t text;
BEGIN
  FOREACH t IN ARRAY ARRAY['ad_campaigns', 'ad_sets', 'ad_rules'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
    EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY', t);
    EXECUTE format('CREATE POLICY migrator_all ON %I TO mados_migrator USING (true) WITH CHECK (true)', t);
    EXECUTE format(
      'CREATE POLICY app_in_scope ON %I TO mados_app
         USING (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()))
         WITH CHECK (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()))',
      t);
  END LOOP;
END
$$;

GRANT SELECT, INSERT, UPDATE ON ad_campaigns, ad_sets, ad_rules TO mados_app;

WITH made AS (
  SELECT a.sub_account_id, a.account_id, a.id AS ad_id, a.ad_account_id, gen_random_uuid() AS campaign_id, gen_random_uuid() AS set_id,
         c.name, c.content, c.scheduled_at, c.ends_at, c.outside, c.created_by, c.created_at, c.deleted_at,
         CASE WHEN a.delivery = 'rejected' THEN 'draft' ELSE a.delivery END AS delivery
    FROM ads a JOIN campaigns c ON c.sub_account_id = a.sub_account_id AND c.account_id = a.account_id AND c.id = a.id
   WHERE a.ad_set_id IS NULL
), campaigns_made AS (
  INSERT INTO ad_campaigns (sub_account_id, account_id, id, ad_account_id, name, objective, budget, delivery, outside, created_by, created_at, deleted_at)
  SELECT sub_account_id, account_id, campaign_id, ad_account_id, coalesce(nullif(btrim(name), ''), 'Ad campaign'), coalesce(content ->> 'objective', ''),
         coalesce(content -> 'budget', '{"kind": "daily", "amountMicros": 0}'::jsonb), delivery, outside, created_by, created_at, deleted_at
    FROM made
  RETURNING id
), sets_made AS (
  INSERT INTO ad_sets (sub_account_id, account_id, id, ad_campaign_id, ad_account_id, name, audience_id, page_ref, starts_at, ends_at, delivery, outside, created_by, created_at, deleted_at)
  SELECT m.sub_account_id, m.account_id, m.set_id, m.campaign_id, m.ad_account_id, coalesce(nullif(btrim(m.name), ''), 'Ad set'),
         (SELECT au.id FROM ad_audiences au WHERE au.sub_account_id = m.sub_account_id AND au.account_id = m.account_id AND au.id::text = m.content ->> 'audienceId'),
         m.content ->> 'pageRef', m.scheduled_at, m.ends_at, m.delivery, m.outside, m.created_by, m.created_at, m.deleted_at
    FROM made m JOIN campaigns_made cm ON cm.id = m.campaign_id
  RETURNING id
)
UPDATE ads a SET ad_set_id = m.set_id
  FROM made m JOIN sets_made s ON s.id = m.set_id
 WHERE a.sub_account_id = m.sub_account_id AND a.account_id = m.account_id AND a.id = m.ad_id;

INSERT INTO engine.due_tools (tool, why, planned_by) VALUES
  ('ad-rules.check', 'An ad rule checked every hour against its objects'' figures: what passes it is paused at its network, or named in Needs attention.', '{ad-rules.create,ad-rules.update}');

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.ad_campaigns', 'moves', 'The Sub-account''s Ad campaigns go with it.'),
  ('public.ad_sets', 'moves', 'The Sub-account''s Ad sets go with it.'),
  ('public.ad_rules', 'moves', 'The Sub-account''s ad rules go with it.');

COMMENT ON COLUMN ads.ad_set_id IS 'The Ad set the ad sits in; null only for a row an earlier release wrote, which the code gives an Ad campaign and an Ad set of its own.';
