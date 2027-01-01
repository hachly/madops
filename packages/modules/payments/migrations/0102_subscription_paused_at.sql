-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.subscriptions ADD COLUMN paused_at timestamptz;
GRANT INSERT (paused_at), UPDATE (paused_at, starts_at) ON payments.subscriptions TO mados_app;
