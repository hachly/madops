-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.invoices ADD COLUMN billed_company jsonb CHECK (jsonb_typeof(billed_company) = 'array');
GRANT INSERT (billed_company), UPDATE (billed_company) ON payments.invoices TO mados_app;
ALTER TABLE payments.schedules ADD COLUMN company_id uuid;
