-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE accounts ADD COLUMN currency text CHECK (currency ~ '^[A-Z]{3}$');
GRANT UPDATE (currency) ON accounts TO mados_app;
