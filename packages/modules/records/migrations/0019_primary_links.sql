-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE record_links ADD COLUMN primary_side text CHECK (primary_side IN ('from', 'to'));
CREATE INDEX record_links_primary_from ON record_links (sub_account_id, account_id, from_id) WHERE primary_side = 'from' AND deleted_at IS NULL;
CREATE INDEX record_links_primary_to ON record_links (sub_account_id, account_id, to_id) WHERE primary_side = 'to' AND deleted_at IS NULL;
