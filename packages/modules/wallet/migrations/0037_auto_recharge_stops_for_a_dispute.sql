-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE wallet.auto_recharge DROP CONSTRAINT auto_recharge_stopped_for_check;
ALTER TABLE wallet.auto_recharge ADD CONSTRAINT auto_recharge_stopped_for_check CHECK (stopped_for IN ('limit', 'daily_limit', 'declined', 'no_card', 'disputed'));
