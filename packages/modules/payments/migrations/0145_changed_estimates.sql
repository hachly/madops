-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.estimates ADD COLUMN changed_version bigint;
COMMENT ON COLUMN payments.estimates.changed_version IS 'The version that last changed what the customer accepts; whoever accepts must name this one or a later one as shown to them.';
