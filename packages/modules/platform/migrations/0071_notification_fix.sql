-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE platform_inbox ADD COLUMN fix jsonb;
COMMENT ON COLUMN platform_inbox.fix IS 'Where what it tells of is done, when that is outside the app: the label and the address.';
