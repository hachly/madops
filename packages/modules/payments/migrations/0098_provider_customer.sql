-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.payments ADD COLUMN provider_customer text;
GRANT INSERT (provider_customer) ON payments.payments TO mados_app;
