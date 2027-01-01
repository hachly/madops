-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE wallet.reservation VALIDATE CONSTRAINT reservation_rebill_not_negative;
ALTER TABLE wallet.reservation DROP CONSTRAINT reservation_rebill_bps_check;
