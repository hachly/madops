-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.payments ADD COLUMN method_name text;
GRANT INSERT (method_name), UPDATE (method_name) ON payments.payments TO mados_app;
