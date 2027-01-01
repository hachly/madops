-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE ad_campaigns ADD COLUMN budget_at text NOT NULL DEFAULT 'campaign' CHECK (budget_at IN ('campaign', 'ad-set'));
ALTER TABLE ad_campaigns ADD COLUMN share_budget boolean NOT NULL DEFAULT false;
ALTER TABLE ad_campaigns ADD COLUMN special_ad_categories text[] NOT NULL DEFAULT '{}';
ALTER TABLE ad_campaigns ALTER COLUMN budget DROP NOT NULL;

ALTER TABLE ad_sets ADD COLUMN budget jsonb CHECK (budget IS NULL OR jsonb_typeof(budget) = 'object');
ALTER TABLE ad_sets ADD COLUMN instagram_ref text;
ALTER TABLE ad_sets ADD COLUMN conversion_location text;
ALTER TABLE ad_sets ADD COLUMN placements jsonb CHECK (placements IS NULL OR jsonb_typeof(placements) = 'array');

COMMENT ON COLUMN ad_campaigns.budget_at IS 'Where the budget sits: the Ad campaign (budget) or each of its Ad sets (ad_sets.budget).';
COMMENT ON COLUMN ad_sets.placements IS 'The placements picked by hand, by the network''s names; null for the network''s automatic ones.';
