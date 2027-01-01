-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE ad_campaigns ADD COLUMN bidding jsonb;
--> statement-breakpoint
ALTER TABLE ad_sets ADD COLUMN cpc_bid_micros bigint CHECK (cpc_bid_micros > 0);
