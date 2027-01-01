-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE wallet.reservation ADD CONSTRAINT reservation_rebill_not_negative CHECK (rebill_bps IS NULL OR rebill_bps >= 0) NOT VALID;
