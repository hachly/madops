-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE ads DROP CONSTRAINT ads_delivery_check, ADD CONSTRAINT ads_delivery_check CHECK (delivery IN ('draft', 'in-review', 'active', 'held', 'paused', 'rejected', 'ended'));
ALTER TABLE ad_sets DROP CONSTRAINT ad_sets_delivery_check, ADD CONSTRAINT ad_sets_delivery_check CHECK (delivery IN ('draft', 'in-review', 'active', 'held', 'paused', 'rejected', 'ended'));
ALTER TABLE ad_campaigns DROP CONSTRAINT ad_campaigns_delivery_check, ADD CONSTRAINT ad_campaigns_delivery_check CHECK (delivery IN ('draft', 'in-review', 'active', 'held', 'paused', 'rejected', 'ended'));
ALTER TABLE ad_sets ADD COLUMN audience_left_out text;
