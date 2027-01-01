-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

DROP TRIGGER record_links_primary_sides ON record_links;
DROP FUNCTION record_links_primary_sides();
DROP INDEX record_links_primary_from;
DROP INDEX record_links_primary_to;
ALTER TABLE record_links DROP COLUMN primary_side;
