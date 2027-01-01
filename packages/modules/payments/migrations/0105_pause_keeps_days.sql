-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.subscriptions ADD COLUMN keeps_days boolean NOT NULL DEFAULT false;
GRANT INSERT (keeps_days), UPDATE (keeps_days) ON payments.subscriptions TO mados_app;

UPDATE payments.subscriptions SET keeps_days = true WHERE status = 'paused' AND renewals = 0 AND checkout_id IS NOT NULL AND starts_at > paused_at;
