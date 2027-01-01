-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.checkouts
  DROP CONSTRAINT checkouts_status_check,
  ADD CONSTRAINT checkouts_status_check CHECK (status IN ('open', 'paid', 'failed', 'abandoned', 'recovered', 'closed'));
